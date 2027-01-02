//! 手机文件管理和交互式终端。每次显式打开工具时使用和远程控制相同的设备查找、
//! 指纹验证与口令握手，只请求工具对应的用途。界面线程永远不等待网络或 DNS。
mod files;
mod terminal;

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use peerdesk_core::auth::Auth;
use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::Picture;
use peerdesk_core::proto::{Caps, Purpose};
use peerdesk_core::session::SessionConfig;
use peerdesk_net::controller::LinkHook;
use peerdesk_net::viewer::{self, ViewEnv, ViewTarget};
use peerdesk_net::{Identity, Link, Node};
use tokio::sync::{mpsc, watch};

use crate::{json_string, ScreenSink};

enum Command {
    Places,
    List(String),
    CreateDir {
        dir: String,
        name: String,
    },
    Upload {
        local: PathBuf,
        remote: String,
        name: String,
    },
    Download {
        remote: String,
        name: String,
        destination: PathBuf,
    },
    Cancel,
    Input(String),
    Resize(u16, u16),
}

impl Command {
    fn parse(terminal: bool, op: &str, a: &str, b: &str, c: &str) -> Option<Self> {
        use peerdesk_core::browse::{check_name, MAX_PATH};
        if terminal {
            return match op {
                "input" if !a.is_empty() && a.len() <= 65536 => Some(Self::Input(a.to_owned())),
                "resize" => {
                    let (cols, rows) = (a.parse().ok()?, b.parse().ok()?);
                    ((8..=256).contains(&cols) && (2..=128).contains(&rows))
                        .then_some(Self::Resize(cols, rows))
                }
                _ => None,
            };
        }
        let path = |s: &str| !s.is_empty() && s.len() <= MAX_PATH && !s.contains('\0');
        let local = |s: &str| {
            let p = Path::new(s);
            path(s)
                && p.is_absolute()
                && !p.components().any(|c| c == std::path::Component::ParentDir)
        };
        match op {
            "places" => Some(Self::Places),
            "list" if path(a) => Some(Self::List(a.to_owned())),
            "mkdir" if path(a) && !b.trim().is_empty() && check_name(b).is_ok() => {
                Some(Self::CreateDir {
                    dir: a.to_owned(),
                    name: b.to_owned(),
                })
            }
            "upload"
                if local(a)
                    && path(b)
                    && check_name(c).is_ok()
                    && Path::new(a).file_name().and_then(|n| n.to_str()) == Some(c) =>
            {
                Some(Self::Upload {
                    local: PathBuf::from(a),
                    remote: b.to_owned(),
                    name: c.to_owned(),
                })
            }
            "download" if path(a) && check_name(b).is_ok() && local(c) => Some(Self::Download {
                remote: a.to_owned(),
                name: b.to_owned(),
                destination: PathBuf::from(c),
            }),
            "cancel" => Some(Self::Cancel),
            _ => None,
        }
    }
}

// 屏幕快照和进度是当前状态，积压时只保留最近一份。不能让未轮询的前台一直积攒终端输出。
#[derive(Clone, Default)]
struct Events(Arc<Mutex<VecDeque<(&'static str, String)>>>);

impl Events {
    fn send(&self, kind: &'static str, fields: String) {
        let mut queue = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(kind, "screen" | "progress")
            && queue.back().is_some_and(|(last, _)| *last == kind)
        {
            queue.pop_back();
        }
        if queue.len() >= 32 {
            queue.pop_front();
        }
        queue.push_back((kind, format!("{{\"type\":\"{kind}\"{fields}}}")));
    }
    fn message(&self, kind: &'static str, reason: &str) {
        self.send(kind, format!(",\"message\":{}", json_string(reason)));
    }
    fn pop(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .map(|(_, json)| json)
    }
}

/// 一个工具窗口对应一个句柄。释放句柄会撤销连接和未完成的工作。
pub struct ToolSession {
    commands: mpsc::Sender<Command>,
    events: Events,
    stop: watch::Sender<bool>,
    terminal: bool,
    renewal: Option<crate::GrantDesk>,
}

impl std::fmt::Debug for ToolSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolSession")
            .field("terminal", &self.terminal)
            .finish_non_exhaustive()
    }
}

impl ToolSession {
    /// 从与桌面会话相同的身份目录连接。设备查找和错误事件都在后台处理。
    #[must_use]
    pub fn start(
        directory: PathBuf,
        server: String,
        code: String,
        password: String,
        relay: String,
        pin: String,
        terminal: bool,
    ) -> Self {
        Self::start_with(
            directory,
            move || crate::session_target(&server, &code, relay, &pin),
            password,
            terminal,
        )
    }

    fn start_with(
        directory: PathBuf,
        resolve: impl FnOnce() -> Result<ViewTarget, String> + Send + 'static,
        password: String,
        terminal: bool,
    ) -> Self {
        let (commands, rx) = mpsc::channel(64);
        let (stop, cancel) = watch::channel(false);
        let events = Events::default();
        let renewal = crate::GrantDesk::for_secret(&password);
        let session = Self {
            commands,
            events: events.clone(),
            stop,
            terminal,
            renewal: renewal.clone(),
        };
        let worker = std::thread::Builder::new()
            .name("peerdesk-tools".into())
            .spawn(move || {
                let worker = Worker {
                    events: events.clone(),
                    commands: rx,
                    stop: cancel,
                    renewal,
                };
                let result =
                    resolve().and_then(|target| worker.run(directory, target, password, terminal));
                let end = match result {
                    Ok(()) => String::new(),
                    Err(message) => message,
                };
                events.message("ended", &end);
            });
        if let Err(e) = worker {
            session.events.message("ended", &e.to_string());
        }
        session
    }

    /// 非阻塞提交。参数无效、命令队列已满或工具已关闭时返回 false。
    #[must_use]
    pub fn send(&self, op: &str, a: &str, b: &str, c: &str) -> bool {
        Command::parse(self.terminal, op, a, b, c)
            .is_some_and(|cmd| self.commands.try_send(cmd).is_ok())
    }
    /// 交回 `credential_needed` 事件要的同账号新授权；`None` 表示没取到。从画面会话切到文件、终端时，
    /// 手里的授权常常已经过期，不换新就只会得到“密码错误”。
    pub fn credential(&self, ticket: Option<String>) {
        if let Some(desk) = &self.renewal {
            desk.answer(ticket);
        }
    }
    /// 取一项 JSON 事件，无事件时立即返回 None。
    #[must_use]
    pub fn poll(&self) -> Option<String> {
        self.events.pop()
    }
}

impl Drop for ToolSession {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

struct Worker {
    events: Events,
    commands: mpsc::Receiver<Command>,
    stop: watch::Receiver<bool>,
    renewal: Option<crate::GrantDesk>,
}

impl Worker {
    fn run(
        self,
        directory: PathBuf,
        target: ViewTarget,
        password: String,
        terminal: bool,
    ) -> Result<(), String> {
        if *self.stop.borrow() {
            return Ok(());
        }
        if directory.as_os_str().is_empty() || password.is_empty() {
            return Err("请输入连接密码".into());
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .map_err(display)?;
        let identity = Identity::load_or_create(&directory).map_err(display)?;
        let policy = Policy::recommended();
        rt.block_on(async move {
            let bind = viewer::bind_for(&target);
            let fallback = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0));
            let node = Node::bind_first(&[bind, fallback], &identity, &policy).map_err(display)?;
            let (link, mut available) = mpsc::unbounded_channel();
            let env = Arc::new(Env {
                link,
                renewal: self.renewal.clone().map(|desk| (desk, self.events.clone())),
                directory,
                purpose: if terminal {
                    Purpose::TERMINAL
                } else {
                    Purpose::FILES
                },
            });
            let (_tx, input) = mpsc::channel(1);
            let drive = viewer::drive(
                &node,
                &identity,
                &policy,
                target,
                Auth::Password(password),
                env,
                input,
            );
            let tool = self.connected(&mut available, terminal);
            let result = tokio::select! {
                result = drive => result.map_err(display).and_then(|summary| Err(summary.end)),
                result = tool => result,
            };
            node.close();
            let _ = tokio::time::timeout(Duration::from_millis(500), node.wait_idle()).await;
            result
        })
    }

    async fn connected(
        mut self,
        links: &mut mpsc::UnboundedReceiver<Option<Arc<Link>>>,
        terminal: bool,
    ) -> Result<(), String> {
        let link = tokio::select! {
            () = crate::stopped(&mut self.stop) => return Ok(()),
            result = tokio::time::timeout(Duration::from_secs(45), links.recv()) => {
                result.ok().flatten().flatten()
                    .ok_or_else(|| "工具连接未建立，请检查网络和对方版本".to_owned())?
            }
        };
        self.events.send(
            "ready",
            format!(
                ",\"fingerprint\":\"{}\"",
                peerdesk_net::identity::to_hex(link.peer_fingerprint())
            ),
        );
        let active = async {
            if terminal {
                terminal::run(&link, &mut self).await
            } else {
                files::run(&link, &mut self).await
            }
        };
        tokio::select! {
            result = active => result,
            _ = links.recv() => Err("工具连接已关闭，请重新连接".to_owned()),
        }
    }
}

fn display(e: impl std::fmt::Display) -> String {
    e.to_string()
}

struct Env {
    directory: PathBuf,
    link: mpsc::UnboundedSender<Option<Arc<Link>>>,
    purpose: Purpose,
    renewal: Option<(crate::GrantDesk, Events)>,
}

struct NoScreen;
impl ScreenSink for NoScreen {
    fn present(&mut self, _: &Picture) {}
}

impl ViewEnv for Env {
    fn event(&self, _: viewer::ViewEvent) {}
    fn renew(&self) -> Option<viewer::Renewal> {
        let (desk, events) = self.renewal.clone()?;
        Some(desk.ask(move || events.send("credential_needed", String::new())))
    }
    fn purpose(&self) -> Purpose {
        self.purpose
    }
    fn allow_direct_upgrade(&self) -> bool {
        // 文件和终端都绑定到本次认证的 QUIC 流，不把命令重放到另一条连接。
        false
    }
    fn sink(&self) -> Box<dyn ScreenSink> {
        Box::new(NoScreen)
    }
    fn session(&self, id: &Identity, policy: &Policy, auth: Auth) -> SessionConfig {
        // 现有桌面主机通过 FILE_BROWSE 交出工具连接。服务端仍会逐流核验用途和权限。
        SessionConfig {
            device_id: id.device_id(),
            region: String::new(),
            caps: crate::caps()
                .with(Caps::FILE_BROWSE)
                .with(Caps::FILE_CONFLICT)
                .with(Caps::TERMINAL),
            policy: policy.clone(),
            auth,
            binding: Vec::new(),
        }
    }
    fn clipboard(&self) -> Option<peerdesk_net::clipsync::ClipboardHandle> {
        None
    }
    fn audio(&self) -> Option<peerdesk_net::audio::AudioOut> {
        None
    }
    fn view(&self) -> Option<watch::Receiver<(u16, u16)>> {
        None
    }
    fn on_link(&self) -> Option<LinkHook> {
        let tx = self.link.clone();
        Some(LinkHook(Arc::new(move |link| {
            let _ = tx.send(link);
        })))
    }
    fn record(&self) -> Option<peerdesk_net::recorder::RecordSetup> {
        None
    }
    fn data_dir(&self) -> &Path {
        &self.directory
    }
}

#[cfg(test)]
mod tests;
