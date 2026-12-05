//! 伪终端胶水：只调用系统接口（portable-pty：Unix 的 openpty，Windows 的 ConPTY），不含逻辑。
//! 选 shell、环境变量在 [`crate::shell`]，输出缓冲、背压在别处，都是纯逻辑、都有单元测试；
//! 这个文件由 `crates/term/tests/pty.rs` 用真实的 `/bin/sh` 验证，因此不计入覆盖率
//! （见 `scripts/coverage.sh`）。
//!
//! - 读和写各用独立的句柄：ConPTY 要求输入输出各一个线程，否则会死锁；
//!   这里读句柄交给调用者的读线程，写句柄只在 [`Pty::write_all`] 里用。
//! - 退出码：被信号杀死时 portable-pty 的 `ExitStatus::signal()` 只有 `strsignal` 的文字，
//!   由 [`crate::shell::signal_exit_code`] 认成 128 加信号号；认不出来时按它给的退出码（1）。
//! - 关闭会话：Unix 先给整个进程组发 SIGHUP（交互式 shell 会把它转给后台作业），
//!   再对前台进程组和 shell 自己的组发 SIGKILL，并找出后台作业一并杀掉（Linux 按会话号 `pgrep -s`，macOS 顺着父子关系用 `ps` 找），
//!   所以 `sleep 100`、`cat`、`cmd &` 之类的子进程都会被清掉。没有 `pgrep`（Linux）或 `ps`（macOS）时后台作业会留下。
//!   Windows 上关闭伪控制台会终止进程树。

use std::io::{self, Read, Write};

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

use crate::shell::ShellSpec;

/// 终端大小（字符数和每格像素数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dims {
    /// 列数。
    pub cols: u16,
    /// 行数。
    pub rows: u16,
    /// 格子宽（像素，未知为 0）。
    pub cell_w: u16,
    /// 格子高（像素，未知为 0）。
    pub cell_h: u16,
}

impl Dims {
    fn size(self) -> PtySize {
        PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: self.cols.saturating_mul(self.cell_w),
            pixel_height: self.rows.saturating_mul(self.cell_h),
        }
    }
}

fn io_err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// 一个运行中的 shell。
pub struct Pty {
    /// 释放后为 `None`（见 [`Pty::release`]）。
    master: Option<Box<dyn MasterPty + Send>>,
    child: Box<dyn Child + Send + Sync>,
}

/// 写给 shell 的一端。单独拿出来，好放到自己的线程里：shell 不读输入时写会阻塞，
/// 不能卡住读输出和改大小。
pub struct PtyWriter {
    writer: Box<dyn Write + Send>,
}

impl std::fmt::Debug for PtyWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PtyWriter")
    }
}

impl PtyWriter {
    /// 把键盘、粘贴等输入写给 shell。
    pub fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes)?;
        self.writer.flush()
    }
}

impl std::fmt::Debug for Pty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pty")
            .field("pid", &self.child.process_id())
            .finish_non_exhaustive()
    }
}

impl Pty {
    /// 启动 shell。返回的读句柄交给读线程（读到 0 字节或出错就是 shell 那一端关了），写句柄交给写线程。
    pub fn spawn(
        spec: &ShellSpec,
        dims: Dims,
    ) -> io::Result<(Self, Box<dyn Read + Send>, PtyWriter)> {
        let pair = native_pty_system().openpty(dims.size()).map_err(io_err)?;
        let mut cmd = CommandBuilder::new(&spec.program);
        cmd.args(&spec.args);
        cmd.env_clear();
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        if let Some((_, home)) = spec
            .env
            .iter()
            .find(|(k, _)| k == "HOME" || k == "USERPROFILE")
        {
            cmd.cwd(home);
        }
        let child = pair.slave.spawn_command(cmd).map_err(io_err)?;
        // 子进程已经拿到从端；我们这边的从端句柄必须关掉，否则 shell 退出后读不到 EOF。
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(io_err)?;
        let writer = pair.master.take_writer().map_err(io_err)?;
        Ok((
            Self {
                master: Some(pair.master),
                child,
            },
            reader,
            PtyWriter { writer },
        ))
    }

    /// 改窗口大小（Unix 上 shell 收到 SIGWINCH）。
    pub fn resize(&self, dims: Dims) -> io::Result<()> {
        match &self.master {
            Some(m) => m.resize(dims.size()).map_err(io_err),
            None => Ok(()),
        }
    }

    /// 释放伪终端（丢掉 master）。进程已经退出、输出也读完以后调用。
    ///
    /// Windows 的 ConPTY 在子进程退出后输出管道不会自己结束，要等 `ClosePseudoConsole`：
    /// portable-pty 里它在 `PsuedoCon` 的 `Drop`（`win/psuedocon.rs` 第 73–77 行），而 `PsuedoCon`
    /// 只被 master 持有（`win/conpty.rs` 的 `Inner`，从端在 `spawn` 里已经丢掉），所以丢掉 master 就关了，
    /// 读线程随后读到 EOF。关闭可能要等输出排空，放到单独的线程里做，免得卡住调用者。
    pub fn release(&mut self) {
        if let Some(master) = self.master.take() {
            std::thread::spawn(move || drop(master));
        }
    }

    /// shell 退出了的话返回退出码。
    pub fn exit_code(&mut self) -> Option<i32> {
        let status = self.child.try_wait().ok().flatten()?;
        // 被信号杀死：128 加信号号（shell 的惯例）；认不出是哪个信号时按 portable-pty 给的退出码（1）。
        let by_signal = status.signal().and_then(crate::shell::signal_exit_code);
        by_signal.or_else(|| i32::try_from(status.exit_code()).ok())
    }

    /// shell 的进程号。
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// 结束整个进程树。
    pub fn kill_tree(&mut self) {
        #[cfg(unix)]
        {
            use nix::sys::signal::{killpg, Signal};
            use nix::unistd::Pid;
            // 后台作业（`cmd &`）在 shell 的会话里，但不在前台进程组里（交互式 shell 给每个作业单开一个组），
            // 光靠 killpg 够不到，要单独找出来杀掉。
            // 必须在杀 shell 之前找：macOS 是顺着父子关系从 shell 往下找的，shell 一死，后台作业就被 launchd 收养
            // （父进程号变成 1），再找就找不到了，作业漏杀（2026-12-05 Mac CI：`sleep 300 &` 杀完 3 秒后还活着）。
            let sid = self.child.process_id().and_then(|p| i32::try_from(p).ok());
            let jobs = sid.map_or_else(Vec::new, |sid| {
                // Linux：按会话号找（shell 是会话首进程，会话号等于它的进程号）。
                // macOS：`pgrep -s` 在 BSD 的进程表里认不到会话号（进程表只有指向内核会话结构的指针，
                // 没有会话号字段），找不到后台作业；改成顺着父子关系从 shell 往下找。
                if cfg!(target_os = "linux") {
                    pgrep_session(sid)
                } else {
                    ps_descendants(sid)
                }
            });
            let groups = [
                self.master.as_ref().and_then(|m| m.process_group_leader()),
                sid,
            ];
            for g in groups.into_iter().flatten().filter(|g| *g > 1) {
                let _ = killpg(Pid::from_raw(g), Signal::SIGHUP);
                let _ = killpg(Pid::from_raw(g), Signal::SIGKILL);
            }
            let own = nix::unistd::getpgrp().as_raw();
            for (pid, pgid) in jobs {
                // 作业自己的进程组一起杀（组里还有它的子进程）；绝不动我们自己的组。
                if pgid > 1 && pgid != own {
                    let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
                }
                if pid > 1 {
                    let _ = nix::sys::signal::kill(Pid::from_raw(pid), Signal::SIGKILL);
                }
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 会话 `sid` 里的进程（进程号，进程组号：`pgrep` 不给组号，填 0）。Linux 用。
#[cfg(unix)]
fn pgrep_session(sid: i32) -> Vec<(i32, i32)> {
    let listed = std::process::Command::new("pgrep")
        .args(["-s", &sid.to_string()])
        .output();
    listed
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|l| l.trim().parse::<i32>().ok())
                .map(|p| (p, 0))
                .collect()
        })
        .unwrap_or_default()
}

/// `root` 的所有后代进程（进程号，进程组号），用 `ps -axo pid=,ppid=,pgid=` 的输出（Linux 和 macOS 都支持）。
#[cfg(unix)]
fn ps_descendants(root: i32) -> Vec<(i32, i32)> {
    std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,pgid="])
        .output()
        .map(|out| descendants(&String::from_utf8_lossy(&out.stdout), root))
        .unwrap_or_default()
}

/// 从 `ps` 的“进程号 父进程号 进程组号”三列里，找出 `root` 往下的所有后代（不含 `root` 自己）。
#[cfg(unix)]
fn descendants(table: &str, root: i32) -> Vec<(i32, i32)> {
    let rows: Vec<(i32, i32, i32)> = table
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace().map(|w| w.parse::<i32>());
            Some((f.next()?.ok()?, f.next()?.ok()?, f.next()?.ok()?))
        })
        .collect();
    let mut found: Vec<(i32, i32)> = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for (pid, ppid, pgid) in &rows {
            if *ppid == parent && *pid != root && !found.iter().any(|(p, _)| p == pid) {
                found.push((*pid, *pgid));
                parents.push(*pid);
            }
        }
    }
    found
}

/// 用户数据库里当前用户的登录 shell 和家目录（Unix）。
#[cfg(unix)]
#[must_use]
pub fn passwd_shell() -> Option<String> {
    use nix::unistd::{Uid, User};
    User::from_uid(Uid::current())
        .ok()
        .flatten()
        .map(|u| u.shell.to_string_lossy().into_owned())
}

/// Windows 没有登录 shell 的概念。
#[cfg(not(unix))]
#[must_use]
pub fn passwd_shell() -> Option<String> {
    None
}

/// 在 PATH 里找程序（Windows 选 shell 用）。
#[must_use]
pub fn find_in_path(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// 当前用户该用的 shell 启动参数：按系统选 shell，继承当前进程的环境。
#[must_use]
pub fn default_shell_spec() -> ShellSpec {
    use crate::shell::{shell_spec, unix_shell, windows_shell, HostOs};
    let os = HostOs::current();
    let inherited: Vec<(String, String)> = std::env::vars().collect();
    let shell = if os == HostOs::Windows {
        windows_shell(&find_in_path)
    } else {
        unix_shell(
            passwd_shell().as_deref(),
            std::env::var("SHELL").ok().as_deref(),
            &|p| std::path::Path::new(p).is_file(),
        )
    };
    shell_spec(&shell, &inherited, os)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn descendants_follow_parent_links_and_skip_the_root() {
        let table = "  10 1 10\n 11 10 11\n 12 11 11\n 13 1 13\nbad line\n 14 12 14\n";
        let mut got = descendants(table, 10);
        got.sort_unstable();
        assert_eq!(got, vec![(11, 11), (12, 11), (14, 14)]);
        assert!(descendants(table, 99).is_empty());
    }

    #[test]
    fn ps_finds_a_real_child_process() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let me = i32::try_from(std::process::id()).unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        let found = ps_descendants(me);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(found.iter().any(|(p, _)| *p == pid), "{found:?}");
    }
}
