//! 启动 Chrome 进程，把调试管道接到它的 fd 3、4 上。
//!
//! Chrome 的 `--remote-debugging-pipe` 固定从 fd 3 读、往 fd 4 写。业内常规做法是 fork 之后、exec 之前
//! 用 dup2 把管道放到 3、4（Node/Puppeteer 的 `stdio: [.., 'pipe', 'pipe']`，Rust 里是 `pre_exec` 加 dup2）。
//! `pre_exec` 要写 unsafe，而项目规定 unsafe 只能出现在平台层和媒体层，所以这里换一种等价的做法：
//! 管道先作为 `/bin/sh` 的 stdin、stdout，再由 sh 的重定向放到 3、4，然后 `exec` 成 Chrome：
//!
//! ```text
//! /bin/sh -c 'exec "$0" "$@" 3<&0 4>&1 0</dev/null 1>&2' <chrome> <参数...>
//! ```
//!
//! - 重定向从左到右做：fd 3 = 原 stdin（我们写、Chrome 读的管道），fd 4 = 原 stdout（Chrome 写、我们读），
//!   然后 stdin 换成 /dev/null，stdout 并到 stderr。dup 出来的 fd 不带 close-on-exec，Chrome 能拿到；
//! - `exec` 让 sh 原地变成 Chrome，进程号不变，杀进程、等退出码都直接对 Chrome；
//! - Chrome 的路径和参数作为 `$0`、`$@` 传，不拼进脚本，路径里的空格（`Google Chrome.app`）不用转义；
//! - std 的 `std::io::pipe()` 建的两端都带 close-on-exec，别的子进程（例如同时启动的另一个 Chrome）不会继承。
//!
//! Chrome 的 stderr 一直读到一个环形缓冲里：Chrome 起不来时，它自己的输出是最直接的原因（以 root 运行要关沙箱、
//! 缺共享库、同一个目录已经有 Chrome 在用等）。

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::Error;

/// stderr 留最后多少行。
const TAIL_LINES: usize = 40;
/// 每行最多留多少字符（Chrome 偶尔输出很长的一行）。
const LINE_CHARS: usize = 400;

/// Chrome 最后输出的几行。
#[derive(Debug, Default)]
pub(crate) struct StderrTail {
    lines: Mutex<VecDeque<String>>,
    /// 流读完了（Chrome 和它的子进程都关了 stderr）。
    finished: AtomicBool,
}

impl StderrTail {
    fn lock(&self) -> MutexGuard<'_, VecDeque<String>> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn push(&self, line: &str) {
        let line: String = line.trim_end().chars().take(LINE_CHARS).collect();
        let mut lines = self.lock();
        if lines.len() == TAIL_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    /// 最后 `n` 行，用换行连起来。
    pub(crate) fn last(&self, n: usize) -> String {
        let lines = self.lock();
        let skip = lines.len().saturating_sub(n);
        lines
            .iter()
            .skip(skip)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 读完一个流（在单独的线程里跑，直到 Chrome 退出、流结束）。
    pub(crate) fn drain(&self, stream: impl std::io::Read) {
        let mut reader = BufReader::new(stream);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            self.push(&String::from_utf8_lossy(&line));
            line.clear();
        }
        self.finished.store(true, Ordering::Release);
    }

    /// 等流读完，最多等 `limit`。进程刚退出时，读 stderr 的线程可能还没把最后几行收进来。
    fn wait_finished(&self, limit: Duration) {
        let deadline = Instant::now() + limit;
        while !self.finished.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// 启动好的 Chrome：进程、调试管道的两端、stderr。
#[derive(Debug)]
pub(crate) struct ChromeProcess {
    child: Mutex<Child>,
    pid: u32,
    tail: Arc<StderrTail>,
}

/// 退出状态的中文说明。
pub(crate) fn describe_status(status: ExitStatus) -> String {
    if let Some(code) = status.code() {
        return format!("退出码 {code}");
    }
    signal_of(status).map_or_else(|| status.to_string(), |s| format!("被信号 {s} 结束"))
}

#[cfg(unix)]
fn signal_of(status: ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(&status)
}

#[cfg(not(unix))]
fn signal_of(_status: ExitStatus) -> Option<i32> {
    None
}

impl ChromeProcess {
    fn lock(&self) -> MutexGuard<'_, Child> {
        self.child.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 进程号。
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// Chrome 最后输出的几行。
    pub(crate) fn stderr_tail(&self, n: usize) -> String {
        self.tail.last(n)
    }

    /// 已经退出时返回退出状态。
    pub(crate) fn try_status(&self) -> Option<ExitStatus> {
        self.lock().try_wait().ok().flatten()
    }

    /// 等进程退出，最多等 `limit`。
    pub(crate) fn wait_for_exit(&self, limit: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.try_status() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 管道断开时的说明：等一小会儿看进程是不是退出了，带上退出状态和 Chrome 最后的输出。
    pub(crate) fn describe_close(&self, pipe_reason: &str) -> String {
        let exited = self.wait_for_exit(Duration::from_millis(500));
        if exited.is_some() {
            self.tail.wait_finished(Duration::from_millis(500));
        }
        let state = exited.map_or_else(|| "进程还在运行".to_owned(), describe_status);
        let tail = self.stderr_tail(5);
        if tail.is_empty() {
            format!("{pipe_reason}（{state}）")
        } else {
            format!("{pipe_reason}（{state}）。Chrome 最后的输出：\n{tail}")
        }
    }

    /// 立刻结束进程并回收，不留僵尸进程。已经退出的直接回收。释放时也会调用。
    ///
    /// 只杀主进程就够了：实测（Linux，Chromium 153）主进程被杀后，渲染、GPU、网络这些子进程
    /// 在 0.1 秒内全部自己退出（它们和主进程之间的通道断了）。测试里按专属目录查进程验证没有残留。
    pub(crate) fn kill(&self) {
        let mut child = self.lock();
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

impl Drop for ChromeProcess {
    fn drop(&mut self) {
        self.kill();
    }
}

/// 一次启动的结果：进程，以及 Chrome 的 fd 4（我们读）和 fd 3（我们写）。
#[derive(Debug)]
pub(crate) struct Spawned {
    pub(crate) process: Arc<ChromeProcess>,
    pub(crate) from_chrome: std::io::PipeReader,
    pub(crate) to_chrome: std::io::PipeWriter,
}

/// 启动 Chrome，调试管道接到 fd 3、4。
#[cfg(unix)]
pub(crate) fn spawn(program: &Path, args: &[OsString]) -> Result<Spawned, Error> {
    use std::process::{Command, Stdio};

    // Chrome 从 fd 3 读：我们写 to_chrome，Chrome 读 chrome_in。
    let (chrome_in, to_chrome) = std::io::pipe().map_err(|e| Error::io("建管道", &e))?;
    // Chrome 往 fd 4 写：Chrome 写 chrome_out，我们读 from_chrome。
    let (from_chrome, chrome_out) = std::io::pipe().map_err(|e| Error::io("建管道", &e))?;
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(r#"exec "$0" "$@" 3<&0 4>&1 0</dev/null 1>&2"#)
        .arg(program)
        .args(args)
        .stdin(Stdio::from(chrome_in))
        .stdout(Stdio::from(chrome_out))
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| Error::io("启动 /bin/sh", &e))?;
    // 子进程那一端的管道必须在这里关掉（Command 里还拿着），否则 Chrome 退出后我们读不到结束。
    drop(command);
    // 上面要了 stderr 的管道，一定有；没有就当启动失败。
    let stderr = child.stderr.take();
    let pid = child.id();
    let tail = Arc::new(StderrTail::default());
    // 先把进程交给 ChromeProcess：下面任何一步失败返回时，它被释放，进程随之被杀掉。
    let process = Arc::new(ChromeProcess {
        child: Mutex::new(child),
        pid,
        tail: Arc::clone(&tail),
    });
    let stderr = stderr.ok_or(Error::Invalid("拿不到 Chrome 的输出管道".into()))?;
    std::thread::Builder::new()
        .name("chrome-stderr".into())
        .spawn(move || tail.drain(stderr))
        .map_err(|e| Error::io("启动读 Chrome 输出的线程", &e))?;
    Ok(Spawned {
        process,
        from_chrome,
        to_chrome,
    })
}

/// Windows 上 Chrome 的调试管道要用继承句柄的办法传（不是 fd 3、4），下一步做。
#[cfg(not(unix))]
pub(crate) fn spawn(_program: &Path, _args: &[OsString]) -> Result<Spawned, Error> {
    Err(Error::Unsupported(
        "Windows 上还不能启动专属 Chrome（调试管道的接法和 macOS、Linux 不同，下一步做）",
    ))
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn sh(script: &str) -> Spawned {
        // 用 sh 自己当“Chrome”：验证 fd 3、4 接对了。
        spawn(
            Path::new("/bin/sh"),
            &[OsString::from("-c"), OsString::from(script)],
        )
        .unwrap()
    }

    #[test]
    fn fd3_and_fd4_are_the_pipes() {
        // 从 fd 3 读一行，加上前缀写回 fd 4；stdout 的内容进 stderr，不混进管道。
        let mut s =
            sh("echo to-stdout; read line <&3; printf 'got:%s' \"$line\" >&4; echo to-stderr >&2");
        s.to_chrome.write_all(b"hello\n").unwrap();
        drop(s.to_chrome);
        let mut out = String::new();
        s.from_chrome.read_to_string(&mut out).unwrap();
        assert_eq!(out, "got:hello");
        let status = s.process.wait_for_exit(Duration::from_secs(5)).unwrap();
        assert!(status.success());
        assert_eq!(describe_status(status), "退出码 0");
        // stderr 的线程可能还在收尾。
        s.process.tail.wait_finished(Duration::from_secs(5));
        assert_eq!(s.process.stderr_tail(10), "to-stdout\nto-stderr");
    }

    #[test]
    fn exit_is_seen_as_end_of_pipe() {
        let mut s = sh("echo boom >&2; exit 3");
        let mut out = Vec::new();
        // Chrome 退出后读端立刻结束：我们自己没有留着子进程那一端。
        s.from_chrome.read_to_end(&mut out).unwrap();
        assert!(out.is_empty());
        let reason = s.process.describe_close("管道断了");
        assert!(reason.starts_with("管道断了（退出码 3）"), "{reason}");
        assert!(reason.contains("boom"), "{reason}");
    }

    #[test]
    fn kill_ends_the_process_and_reaps_it() {
        let s = sh("exec sleep 30");
        assert!(s.process.try_status().is_none());
        assert!(s.process.pid() > 0);
        assert_eq!(s.process.describe_close("还没断"), "还没断（进程还在运行）");
        s.process.kill();
        let status = s.process.try_status().unwrap();
        assert_eq!(describe_status(status), "被信号 9 结束");
        // 再杀一次不出错。
        s.process.kill();
    }

    #[test]
    fn missing_program_is_reported_by_the_shell() {
        let s = spawn(Path::new("/nonexistent/chrome"), &[]).unwrap();
        let status = s.process.wait_for_exit(Duration::from_secs(5)).unwrap();
        assert_eq!(describe_status(status), "退出码 127");
        s.process.tail.wait_finished(Duration::from_secs(5));
        let tail = s.process.stderr_tail(3);
        assert!(tail.contains("/nonexistent/chrome"), "{tail}");
    }

    #[test]
    fn tail_keeps_the_last_lines_and_cuts_long_ones() {
        let tail = StderrTail::default();
        for i in 0..50 {
            tail.push(&format!("line {i}\n"));
        }
        assert_eq!(tail.last(2), "line 48\nline 49");
        assert_eq!(tail.last(100).lines().count(), TAIL_LINES);
        tail.push(&"长".repeat(1000));
        assert_eq!(tail.last(1).chars().count(), LINE_CHARS);
        tail.drain(&b"a\nb"[..]);
        assert_eq!(tail.last(2), "a\nb");
    }

    #[test]
    fn statuses_without_code() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(describe_status(ExitStatus::from_raw(9)), "被信号 9 结束");
        // 暂停（WIFSTOPPED）既没有退出码也不是被信号结束：照系统的说法写。
        assert!(describe_status(ExitStatus::from_raw(0x137f)).contains("19"));
    }

    #[test]
    fn dropping_the_process_kills_it() {
        let s = sh("exec sleep 30");
        let pid = s.process.pid();
        drop(s);
        // 回收过了：/proc 里没有这个进程（macOS 没有 /proc，这一条只在 Linux 上有意义）。
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }
}
