//! 两种视频引擎共用一套画面权限、输入确认和业务流处理。
//! next 只在可取消的读上等待。控制流写入必须在外层 select 选中之后进行。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use peerdesk_core::input::InputReceiver;
use peerdesk_core::proto::{Caps, Channel, Control};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::{serve_tool_stream, FileResult, HostOptions, InputSink, SessionInput, ToolContext};
use crate::stream::{read_kind, StreamKind};
use crate::{Link, NetError};

pub(super) enum Update {
    Continue,
    Input(u32),
    #[cfg(not(feature = "webrtc"))]
    Feedback(u8, Vec<u8>),
    Ping(u64),
}

pub(super) struct PictureIo {
    receiver: InputReceiver,
    pub input: SessionInput,
    pub input_events: u64,
    pub input_denied: u64,
    pub bad_datagrams: u64,
    pub view: Arc<AtomicU32>,
    pub video_share: Arc<crate::side::VideoShare>,
    pub file_tasks: Vec<JoinHandle<Result<Vec<FileResult>, NetError>>>,
    pub stop_clip: watch::Sender<bool>,
}

impl PictureIo {
    pub fn new(sink: Box<dyn InputSink>) -> Self {
        Self {
            receiver: InputReceiver::new(),
            input: SessionInput::new(sink),
            input_events: 0,
            input_denied: 0,
            bad_datagrams: 0,
            view: Arc::new(AtomicU32::new(0)),
            video_share: Arc::new(crate::side::VideoShare::default()),
            file_tasks: Vec::new(),
            stop_clip: watch::channel(false).0,
        }
    }

    pub async fn next(
        &mut self,
        link: &Arc<Link>,
        opts: &HostOptions,
        caps: Caps,
        control: &mut mpsc::Receiver<Control>,
    ) -> Result<Update, String> {
        tokio::select! {
            biased;
            msg = control.recv() => match msg {
                Some(Control::Ping { nonce }) => Ok(Update::Ping(nonce)),
                Some(Control::Bye) => Err(crate::reason::PEER_ENDED.to_owned()),
                None => Err(link.lost_reason().unwrap_or_else(|| crate::reason::PEER_ENDED.to_owned())),
                Some(
                    Control::Hello { .. }
                    | Control::Accept { .. }
                    | Control::Reject { .. }
                    | Control::Pong { .. }
                    | Control::AuthStart { .. }
                    | Control::AuthProof { .. }
                    | Control::PowerRequest { .. }
                    | Control::PowerReply { .. },
                ) => Ok(Update::Continue),
            },
            datagram = link.recv() => {
                match datagram {
                    Ok((header, payload)) => match header.channel {
                        Channel::Input => {
                            if let Ok(events) = self.receiver.on_packet(&payload) {
                                let count = u64::try_from(events.len()).unwrap_or(u64::MAX);
                                let seq = self.receiver.next_expected();
                                let mut update = Update::Continue;
                                if opts.permissions.input {
                                    for event in &events {
                                        self.input.inject(event);
                                    }
                                    if events.iter().any(peerdesk_core::reaction::counts) {
                                        update = Update::Input(seq);
                                    }
                                    self.input_events = self.input_events.saturating_add(count);
                                } else {
                                    self.input_denied = self.input_denied.saturating_add(count);
                                }
                                // 拒绝输入也要确认已收，避免控制端无穷重发。
                                link.send(Channel::Input, &seq.to_be_bytes()).map_err(|e| e.to_string())?;
                                return Ok(update);
                            }
                        }
                        #[cfg(not(feature = "webrtc"))]
                        Channel::Control => return Ok(Update::Feedback(header.flags, payload)),
                        #[cfg(feature = "webrtc")]
                        Channel::Control => {}
                        Channel::Cursor | Channel::Video | Channel::Clipboard | Channel::File | Channel::Audio => {}
                    },
                    Err(NetError::Closed(why)) => return Err(why),
                    Err(_) => {}
                }
                self.bad_datagrams = self.bad_datagrams.saturating_add(1);
                Ok(Update::Continue)
            }
            stream = link.accept_stream() => {
                let (send, recv) = stream.map_err(|e| e.to_string())?;
                self.spawn_stream(link, opts, caps, send, recv);
                Ok(Update::Continue)
            }
        }
    }

    fn spawn_stream(
        &mut self,
        link: &Arc<Link>,
        opts: &HostOptions,
        caps: Caps,
        send: quinn::SendStream,
        mut recv: quinn::RecvStream,
    ) {
        let tools = ToolContext::new(opts, link, caps);
        let view_only = opts.view_only;
        let clipboard = opts
            .clipboard
            .clone()
            .filter(|_| opts.permissions.clipboard && caps.has(Caps::CLIPBOARD));
        let file_permission = opts.permissions.files;
        let audio = opts
            .audio
            .clone()
            .filter(|_| opts.permissions.audio && caps.has(Caps::AUDIO));
        let view = Arc::clone(&self.view);
        let link = Arc::clone(link);
        let video_share = Arc::clone(&self.video_share);
        let mut stopped = self.stop_clip.subscribe();
        self.file_tasks.push(tokio::spawn(async move {
            let kind = read_kind(&mut recv).await?;
            if view_only && kind != StreamKind::View {
                return Err(NetError::Protocol("被控端仅允许观看画面"));
            }
            match kind {
                kind @ (StreamKind::File
                | StreamKind::Browse
                | StreamKind::Terminal
                | StreamKind::Power) => serve_tool_stream(kind, send, recv, &tools, &link).await,
                StreamKind::Clipboard => {
                    let Some(clipboard) = clipboard else {
                        return Err(NetError::Protocol("没有协商剪贴板，或者本机不允许"));
                    };
                    tokio::select! {
                        r = crate::clipsync::channel::host(
                            send, recv, clipboard.0, link, caps, file_permission, video_share,
                        ) => r?,
                        _ = stopped.wait_for(|stop| *stop) => {}
                    }
                    Ok(Vec::new())
                }
                StreamKind::Audio => {
                    let Some(audio) = audio else {
                        return Err(NetError::Protocol("没有协商声音，或者本机不允许"));
                    };
                    let stop = async move {
                        let _ = stopped.wait_for(|stop| *stop).await;
                    };
                    crate::audio::send(&link, audio.0.as_ref(), recv, stop).await?;
                    drop(send);
                    Ok(Vec::new())
                }
                StreamKind::View if !caps.has(Caps::VIEW_SIZE) => {
                    Err(NetError::Protocol("没有协商画面区域"))
                }
                StreamKind::View => {
                    let mut buf = [0u8; 4];
                    loop {
                        tokio::select! {
                            r = recv.read_exact(&mut buf) => {
                                if r.is_err() {
                                    break;
                                }
                                view.store(u32::from_be_bytes(buf), Ordering::Relaxed);
                            }
                            _ = stopped.wait_for(|stop| *stop) => break,
                        }
                    }
                    drop(send);
                    Ok(Vec::new())
                }
                StreamKind::Control
                | StreamKind::Signal
                | StreamKind::Crash
                | StreamKind::SessionLog
                | StreamKind::QualityLog
                | StreamKind::Update => Err(NetError::Protocol("会话里不该出现这种流")),
            }
        }));
    }
}
