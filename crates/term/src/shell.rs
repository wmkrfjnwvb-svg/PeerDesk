//! 启动哪个 shell、带什么环境变量（设计文档第 5 节）。纯逻辑：系统信息由调用者传入，所以能测。
//! 真正启动进程的是 [`crate::pty`]（系统接口胶水）。

/// 主机操作系统。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOs {
    /// Linux。
    Linux,
    /// macOS。
    Macos,
    /// Windows。
    Windows,
}

impl HostOs {
    /// 当前编译目标。
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            HostOs::Windows
        } else if cfg!(target_os = "macos") {
            HostOs::Macos
        } else {
            HostOs::Linux
        }
    }
}

/// 要启动的 shell。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSpec {
    /// 程序路径。
    pub program: String,
    /// 参数（Unix 登录 shell 是 `-l`）。
    pub args: Vec<String>,
    /// 环境变量（完整的，启动时不再继承别的）。
    pub env: Vec<(String, String)>,
}

/// 在 Windows 服务（SYSTEM）里运行时拒绝的原因。永远不给 SYSTEM shell；
/// 以登录用户的令牌启动是以后的步骤。
pub const SERVICE_MODE_REFUSAL: &str =
    "无人值守的服务模式下暂不支持终端，之后会加上。现在请改用桌面程序（登录用户启动）的被控端";

/// shell 被信号杀死时的退出码：按 shell 的惯例是 128 加信号号。
///
/// portable-pty 0.9 的 `ExitStatus::signal()` 给的是 `strsignal` 的文字（Linux 是 "Killed"、"Terminated"，
/// macOS 是 "Killed: 9"，取不到文字时是 "Signal 9"），不是数字，所以这里按文字认；认不出来的返回 `None`，
/// 调用者按退出码 1 报告。
#[must_use]
pub fn signal_exit_code(name: &str) -> Option<i32> {
    let lower = name.to_ascii_lowercase();
    if let Some(n) = lower
        .strip_prefix("signal ")
        .and_then(|n| n.trim().parse::<i32>().ok())
    {
        return Some(128 + n);
    }
    // macOS 的 "Killed: 9"、"Terminated: 15"：冒号后面直接是信号号。
    if let Some(n) = lower
        .rsplit_once(": ")
        .and_then(|(_, n)| n.trim().parse::<i32>().ok())
    {
        return Some(128 + n);
    }
    let table: [(&str, i32); 13] = [
        ("hangup", 1),
        ("interrupt", 2),
        ("quit", 3),
        ("illegal instruction", 4),
        ("abort", 6),
        ("bus error", 7),
        ("floating point", 8),
        ("killed", 9),
        ("segmentation", 11),
        ("broken pipe", 13),
        ("alarm", 14),
        ("terminated", 15),
        ("user defined signal 1", 10),
    ];
    table
        .iter()
        .find(|(n, _)| lower.contains(n))
        .map(|(_, code)| 128 + code)
}

/// 选 Unix 的登录 shell：用户数据库里的 shell 优先，其次环境变量 `SHELL`，最后 `/bin/sh`。
/// `exists` 检查路径是否是存在的文件（用户数据库里可能写着已经卸载的 shell）。
#[must_use]
pub fn unix_shell(
    passwd_shell: Option<&str>,
    env_shell: Option<&str>,
    exists: &dyn Fn(&str) -> bool,
) -> String {
    [passwd_shell, env_shell]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty() && exists(s))
        .unwrap_or("/bin/sh")
        .to_owned()
}

/// 选 Windows 的 shell：pwsh → powershell → cmd。`find` 在 PATH 里找程序，返回完整路径。
#[must_use]
pub fn windows_shell(find: &dyn Fn(&str) -> Option<String>) -> String {
    ["pwsh.exe", "powershell.exe"]
        .into_iter()
        .find_map(find)
        .unwrap_or_else(|| "cmd.exe".to_owned())
}

fn lookup<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn is_utf8(locale: &str) -> bool {
    let l = locale.to_ascii_lowercase();
    l.contains("utf-8") || l.contains("utf8")
}

fn set(env: &mut Vec<(String, String)>, key: &str, value: &str) {
    env.retain(|(k, _)| k != key);
    env.push((key.to_owned(), value.to_owned()));
}

/// 终端里的环境变量：继承用户的（含语言设置），再设终端相关的几个。
///
/// macOS 上从图形程序启动的进程常常没有 `LANG`，shell 会按 C 区域处理，中文变成乱码
/// （RustDesk 1.4.7 修的就是这个）：没有任何一项指向 UTF-8 时，设 `LANG=en_US.UTF-8`
/// 并去掉会盖住它的 `LC_ALL`。
#[must_use]
pub fn terminal_env(inherited: &[(String, String)], os: HostOs) -> Vec<(String, String)> {
    let mut env = inherited.to_vec();
    set(&mut env, "TERM", "xterm-256color");
    set(&mut env, "COLORTERM", "truecolor");
    set(&mut env, "TERM_PROGRAM", "PeerDesk");
    if os == HostOs::Macos {
        let utf8 = ["LC_ALL", "LC_CTYPE", "LANG"]
            .into_iter()
            .find_map(|k| lookup(&env, k).filter(|v| !v.is_empty()))
            .is_some_and(is_utf8);
        if !utf8 {
            env.retain(|(k, _)| k != "LC_ALL" && k != "LC_CTYPE");
            set(&mut env, "LANG", "en_US.UTF-8");
        }
    }
    env
}

/// 拼出启动参数。`shell` 是已经选好的程序路径。
#[must_use]
pub fn shell_spec(shell: &str, inherited: &[(String, String)], os: HostOs) -> ShellSpec {
    let args = if os == HostOs::Windows {
        Vec::new()
    } else {
        vec!["-l".to_owned()]
    };
    ShellSpec {
        program: shell.to_owned(),
        args,
        env: terminal_env(inherited, os),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn unix_shell_prefers_passwd_then_env_then_sh() {
        let all = |_: &str| true;
        let none = |_: &str| false;
        let only_zsh = |p: &str| p == "/bin/zsh";
        assert_eq!(
            unix_shell(Some("/bin/fish"), Some("/bin/zsh"), &all),
            "/bin/fish"
        );
        assert_eq!(
            unix_shell(Some("/bin/fish"), Some("/bin/zsh"), &only_zsh),
            "/bin/zsh"
        );
        assert_eq!(unix_shell(None, Some("/bin/zsh"), &all), "/bin/zsh");
        assert_eq!(unix_shell(Some(""), None, &all), "/bin/sh");
        assert_eq!(
            unix_shell(Some("/bin/fish"), Some("/bin/zsh"), &none),
            "/bin/sh"
        );
    }

    #[test]
    fn signal_names_map_to_shell_exit_codes() {
        for (name, code) in [
            ("Killed", 137),
            ("Terminated", 143),
            ("Hangup", 129),
            ("Interrupt", 130),
            ("Segmentation fault", 139),
            ("Aborted", 134),
            ("Abort trap: 6", 134),
            ("Killed: 9", 137),
            ("Signal 31", 159),
            ("Broken pipe", 141),
            ("Quit", 131),
            ("Illegal instruction", 132),
            ("Bus error", 135),
            ("Floating point exception", 136),
            ("Alarm clock", 142),
            ("User defined signal 1", 138),
        ] {
            assert_eq!(signal_exit_code(name), Some(code), "{name}");
        }
        assert_eq!(signal_exit_code("???"), None);
    }

    #[test]
    fn windows_shell_order() {
        let both = |n: &str| Some(format!("C:\\x\\{n}"));
        assert_eq!(windows_shell(&both), "C:\\x\\pwsh.exe");
        let ps_only = |n: &str| (n == "powershell.exe").then(|| "C:\\ps.exe".to_owned());
        assert_eq!(windows_shell(&ps_only), "C:\\ps.exe");
        assert_eq!(windows_shell(&|_| None), "cmd.exe");
    }

    #[test]
    fn terminal_variables_are_set_and_user_values_replaced() {
        let e = terminal_env(
            &env(&[("TERM", "dumb"), ("HOME", "/h"), ("LANG", "zh_CN.UTF-8")]),
            HostOs::Linux,
        );
        assert_eq!(lookup(&e, "TERM"), Some("xterm-256color"));
        assert_eq!(lookup(&e, "COLORTERM"), Some("truecolor"));
        assert_eq!(lookup(&e, "TERM_PROGRAM"), Some("PeerDesk"));
        assert_eq!(lookup(&e, "HOME"), Some("/h"));
        assert_eq!(lookup(&e, "LANG"), Some("zh_CN.UTF-8"));
        assert_eq!(e.iter().filter(|(k, _)| k == "TERM").count(), 1);
    }

    #[test]
    fn macos_gets_a_utf8_locale_when_missing() {
        let lang = |e: &[(String, String)]| lookup(e, "LANG").map(str::to_owned);
        // 没有任何语言设置。
        let e = terminal_env(&env(&[]), HostOs::Macos);
        assert_eq!(lang(&e).as_deref(), Some("en_US.UTF-8"));
        // C 区域：改成 UTF-8，并去掉盖住它的 LC_ALL。
        let e = terminal_env(&env(&[("LANG", "C"), ("LC_ALL", "C")]), HostOs::Macos);
        assert_eq!(lang(&e).as_deref(), Some("en_US.UTF-8"));
        assert_eq!(lookup(&e, "LC_ALL"), None);
        // 已经是 UTF-8（各种写法）：不动。
        for (k, v) in [
            ("LANG", "zh_CN.UTF-8"),
            ("LC_ALL", "en_US.utf8"),
            ("LC_CTYPE", "UTF-8"),
        ] {
            let e = terminal_env(&env(&[(k, v)]), HostOs::Macos);
            assert_eq!(lookup(&e, k), Some(v));
            assert_eq!(lookup(&e, "LANG").filter(|_| k != "LANG"), None, "{k}");
        }
        // 其他系统不替用户改语言。
        let e = terminal_env(&env(&[("LANG", "C")]), HostOs::Linux);
        assert_eq!(lang(&e).as_deref(), Some("C"));
        let e = terminal_env(&env(&[]), HostOs::Windows);
        assert_eq!(lang(&e), None);
    }

    #[test]
    fn spec_uses_login_flag_on_unix_only() {
        let s = shell_spec("/bin/zsh", &env(&[("A", "1")]), HostOs::Linux);
        assert_eq!(s.program, "/bin/zsh");
        assert_eq!(s.args, vec!["-l"]);
        assert_eq!(lookup(&s.env, "A"), Some("1"));
        let w = shell_spec("pwsh.exe", &[], HostOs::Windows);
        assert!(w.args.is_empty());
        assert!(SERVICE_MODE_REFUSAL.contains("服务模式"));
        let _ = HostOs::current();
    }
}
