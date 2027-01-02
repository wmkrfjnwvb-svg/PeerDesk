//! 系统解码器走哪条路径，新路径不行时换回旧的（纯逻辑，Linux 上能测；真正调系统的在 `android/codec.rs`）。
//!
//! 两条路径解的是同一个系统解码器，差别只在怎么调它：
//! - [`Backend::Raw`]（默认）：自己的最小封装，能拿到真正上屏的时间；
//! - [`Backend::Compat`]：`ndk` 的封装，以前的版本一直用它。
//!
//! 为什么要留旧的：新路径在所有系统版本上都换掉了解码的入口，哪台手机上不行就是黑屏。所以新路径打不开、
//! 刚开始就出错、或者第一帧迟迟不出画面时，关掉它，把送过的帧在旧的上面重放一遍接着放
//!（重放不成就等对方补关键帧），这次访问余下的时间都用旧的。
//! 一次访问只换一次、不换回来；用户也可以在设置里直接选旧的（数据目录里的 [`COMPAT_FILE`]）。

use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use peerdesk_core::error::Error;
use peerdesk_core::frame::Picture;
use peerdesk_core::screen::Screen;
use peerdesk_core::video::{Codec, FrameHeader, VideoDecoder};

use crate::decoder_setup::{self, codec_params, is_software, Opt, SOFTWARE_DECODERS, TRIES};
use crate::pump::{Pump, SystemCodec, GIVE_UP};
use crate::timing::{DecoderInfo, Fallback, PhoneTimer};

/// 用户选了旧路径的标记文件名（在数据目录里，空文件）。Android 界面直接读写它，两边的名字必须一致。
pub const COMPAT_FILE: &str = "decoder-compat";
/// 第一帧送进去这么久还没有画面，就当新路径不行。比平时判断“等不来”宽一倍：刚启动的解码器出第一帧要慢一些。
pub const FIRST_PICTURE: Duration = GIVE_UP.saturating_mul(2);
/// 打开后这么多幅画面之内出错，算“刚开始就出错”。之后出错照旧：关掉，等关键帧重新打开。
const FIRST_FRAMES: u32 = 30;
/// 最多留这么多帧准备重放。正常留到 [`FIRST_FRAMES`] 幅画面出来为止，远到不了；到了就不留了，改等关键帧。
const SENT_MAX: usize = 120;
/// 重放时等输出，每次等这么久。
const REPLAY_WAIT: Duration = Duration::from_millis(5);

/// 怎么调系统解码器。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// 自己的封装。
    Raw,
    /// `ndk` 的封装。
    Compat,
}

impl Backend {
    /// 日志里的名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Compat => "compat",
        }
    }
}

/// 用户是不是在设置里选了旧路径。读不出来时用默认的。
#[must_use]
pub fn compat_requested(data_dir: &Path) -> bool {
    matches!(data_dir.join(COMPAT_FILE).try_exists(), Ok(true))
}

/// 一次访问里现在用哪条路径、为什么。断线重连、换线路会新建解码器，它们共用这一份。
#[derive(Clone, Debug)]
pub struct Selection(Arc<Mutex<(Backend, String)>>);

impl Selection {
    /// 新的一次访问。`manual`：用户在设置里选了旧路径。
    #[must_use]
    pub fn new(manual: bool) -> Self {
        let (backend, why) = if manual {
            (Backend::Compat, "manual")
        } else {
            (Backend::Raw, "default")
        };
        Self(Arc::new(Mutex::new((backend, why.to_owned()))))
    }

    /// 现在用哪条，为什么（`default`、`manual`、`fallback:原因`）。
    #[must_use]
    pub fn current(&self) -> (Backend, String) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 从新路径换到旧路径。已经是旧的就返回 `false`：一次访问只换一次。
    fn fall_back(&self, reason: &str) -> bool {
        let mut s = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if s.0 == Backend::Compat {
            return false;
        }
        *s = (Backend::Compat, format!("fallback:{reason}"));
        true
    }
}

/// 打不开系统解码器：卡在哪一步（`create`、`configure`、`start`），系统怎么说。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenError {
    /// 哪一步。
    pub stage: &'static str,
    /// 系统给的原因。
    pub detail: String,
}

/// 打开解码器要的东西。
#[derive(Debug, Clone, Copy)]
pub struct Setup<'a> {
    /// 解码器的名字。
    pub name: &'a str,
    /// 低延迟等设置。
    pub options: &'a [Opt],
    /// 画面尺寸。
    pub size: (u16, u16),
    /// SPS，带起始码。
    pub sps: &'a [u8],
    /// PPS，带起始码。
    pub pps: &'a [u8],
}

/// 系统提供的两个动作。
pub trait Platform: Send {
    /// 系统默认的 H.264 解码器叫什么（一般是硬件的）。
    fn default_name(&self) -> Option<String>;

    /// 按 `backend` 这条路径创建、配置、启动一个解码器。
    ///
    /// # Errors
    /// 系统没有这个解码器，或者不接受这些设置。
    fn open(
        &self,
        backend: Backend,
        setup: &Setup<'_>,
    ) -> Result<Box<dyn SystemCodec + Send>, OpenError>;
}

/// 打开了的解码器。
struct Open {
    codec: Box<dyn SystemCodec + Send>,
    backend: Backend,
    name: String,
    size: (u16, u16),
    pump: Pump,
    /// 开始打开的时间、送进第一帧的时间。
    began: Instant,
    fed: Option<Instant>,
    /// 出过几幅画面。
    shown: u32,
    /// 新路径还没站稳时，留着从最近的关键帧起送过的帧：换旧路径时重放。
    sent: Vec<Vec<u8>>,
}

impl Open {
    /// 新路径送进了第一帧、还没有出过画面：这时要一直盯着，到 [`FIRST_PICTURE`] 为止。
    fn unproven(&self) -> bool {
        self.backend == Backend::Raw && self.shown == 0 && self.fed.is_some()
    }

    /// 留一份准备重放。新路径站稳了（或者本来就是旧路径）就不留。
    fn keep(&mut self, key: bool, data: &[u8]) {
        if key {
            self.sent.clear();
        }
        let wanted = self.backend == Backend::Raw && self.shown < FIRST_FRAMES;
        // 缺了开头就不能重放，所以从关键帧开始，断了就等下一个关键帧
        if !wanted || self.sent.len() >= SENT_MAX {
            self.sent = Vec::new();
        } else if key || !self.sent.is_empty() {
            self.sent.push(data.to_vec());
        }
    }

    /// 记下一次进出的结果。新路径太久没有第一幅画面也算出错。
    fn settle(&mut self, shown: Result<u32, String>) -> Result<u32, Failure> {
        match shown {
            Ok(n) => {
                self.shown = self.shown.saturating_add(n);
                let waited = self.fed.map_or(Duration::ZERO, |t| t.elapsed());
                if self.unproven() && waited >= FIRST_PICTURE {
                    return Err(Failure {
                        reason: Some("no_output"),
                        detail: format!("第一帧送进去 {} 毫秒没有画面", waited.as_millis()),
                    });
                }
                Ok(n)
            }
            Err(detail) => Err(Failure {
                reason: (self.shown < FIRST_FRAMES).then_some("first_frames"),
                detail,
            }),
        }
    }
}

/// 解码器不能用了。`reason` 是要不要因此换路径；中途出的错不换。
struct Failure {
    reason: Option<&'static str>,
    detail: String,
}

/// 系统解码器，画面由系统直接画到屏幕上。解码器在第一个关键帧来时才打开，画面尺寸变了就重开。
pub struct SystemDecoder<P> {
    platform: P,
    selection: Selection,
    open: Option<Open>,
    timer: PhoneTimer,
    /// 打开失败的原因（日志和工具条用）。
    last_error: Option<String>,
}

impl<P> fmt::Debug for SystemDecoder<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemDecoder")
            .field("decoder", &self.open.as_ref().map(|o| o.name.as_str()))
            .finish_non_exhaustive()
    }
}

impl<P: Platform> SystemDecoder<P> {
    /// 新建。`selection` 是这次访问共用的那一份。
    #[must_use]
    pub fn new(platform: P, selection: Selection, timer: PhoneTimer) -> Self {
        timer.backend(selection.current().0.name());
        Self {
            platform,
            selection,
            open: None,
            timer,
            last_error: None,
        }
    }

    /// 打开一个解码器：先默认的，再系统软件解码器；每个按低延迟设置从多到少试。
    /// 新路径只试默认的那个：它打不开时先换旧路径再试一遍，不急着退到软件解码。
    fn try_open(
        &self,
        backend: Backend,
        why: &str,
        size: (u16, u16),
        (sps, pps): (&[u8], &[u8]),
    ) -> Result<Open, OpenError> {
        let software = match backend {
            Backend::Raw => &[][..],
            Backend::Compat => &SOFTWARE_DECODERS[..],
        };
        let names = self
            .platform
            .default_name()
            .into_iter()
            .chain(software.iter().map(|n| (*n).to_owned()));
        let mut last = OpenError {
            stage: "create",
            detail: "系统没有 H.264 解码器".to_owned(),
        };
        for name in names {
            for attempt in 0..TRIES {
                let options = decoder_setup::options(&name, attempt);
                let setup = Setup {
                    name: &name,
                    options: &options,
                    size,
                    sps,
                    pps,
                };
                let began = Instant::now();
                match self.platform.open(backend, &setup) {
                    Ok(codec) => {
                        log::info!("视频解码：{name}（低延迟设置第 {attempt} 档）");
                        self.timer.decoder_opened(&DecoderInfo {
                            name: &name,
                            kind: if is_software(&name) {
                                "software"
                            } else {
                                "hardware"
                            },
                            attempt,
                            size,
                            configure: Some(began.elapsed()),
                            backend: backend.name(),
                            why,
                        });
                        return Ok(Open {
                            codec,
                            backend,
                            name,
                            size,
                            pump: Pump::new(self.timer.clone()),
                            began,
                            fed: None,
                            shown: 0,
                            sent: Vec::new(),
                        });
                    }
                    Err(e) => {
                        last = OpenError {
                            stage: e.stage,
                            detail: format!(
                                "{name} 第 {attempt} 档打不开（{}）：{}",
                                e.stage, e.detail
                            ),
                        };
                        // 建都建不起来，和设置无关，不用一档一档试
                        if e.stage == "create" {
                            break;
                        }
                    }
                }
            }
        }
        Err(last)
    }

    /// 解码器不能用了：关掉；新路径该换就换成旧的，把 `sent`（从最近的关键帧起送过的）在旧路径上重放一遍。
    /// 不该换、或者重放也没有画面时报错，会话会等下一个关键帧，那时重新打开。
    fn fail(
        &mut self,
        size: (u16, u16),
        began: Instant,
        failure: Failure,
        sent: Vec<Vec<u8>>,
    ) -> Result<Option<Picture>, Error> {
        log::warn!("视频解码：{}，关掉解码器", failure.detail);
        let open = self.open.take();
        self.timer.decoder_failed(&failure.detail);
        let switched = failure
            .reason
            .filter(|reason| self.selection.fall_back(reason));
        if let Some(reason) = switched {
            self.timer.backend(Backend::Compat.name());
            self.timer.decoder_fallback(&Fallback {
                from: Backend::Raw.name(),
                to: Backend::Compat.name(),
                reason,
                open_ms: began.elapsed().as_millis(),
                fed_ms: open
                    .as_ref()
                    .and_then(|o| o.fed)
                    .map(|t| t.elapsed().as_millis()),
                shown: open.as_ref().map_or(0, |o| o.shown),
                detail: &failure.detail,
            });
        }
        self.last_error = Some(failure.detail);
        // 放掉它，屏幕才能接下一个解码器。放在写完日志之后：系统要是卡在这里，日志里也看得出为什么
        drop(open);
        if switched.is_some() {
            return self.replay(size, &sent);
        }
        Err(Error::Inconsistent("系统解码器出错，等关键帧重新打开"))
    }

    /// 在旧路径上把送过的帧重放一遍，等到最后一幅出来。
    ///
    /// 为什么不只等关键帧：协议里没有单独的“要关键帧”，要等后面的帧接不上，被控端才知道要补。
    /// 桌面不动就没有后面的帧，屏幕会一直黑着。
    fn replay(&mut self, size: (u16, u16), sent: &[Vec<u8>]) -> Result<Option<Picture>, Error> {
        let began = Instant::now();
        let (backend, why) = self.selection.current();
        let result = sent
            .first()
            .and_then(|key| codec_params(key))
            .ok_or_else(|| "没有留着关键帧".to_owned())
            .and_then(|(sps, pps)| {
                self.try_open(backend, &why, size, (&sps, &pps))
                    .map_err(|e| e.detail)
            })
            .and_then(|mut open| {
                for (i, data) in sent.iter().enumerate() {
                    open.shown += open.pump.feed(open.codec.as_mut(), data)?;
                    // 刚启动的解码器出第一幅慢，等它出来再送后面的，不然输入缓冲会塞满；送完了也要等到底。
                    // 有上限：一直没有进展时 `Pump` 自己会说不用等了
                    while (i == 0 || i + 1 == sent.len()) && open.pump.awaiting() {
                        open.shown += open.pump.wait(open.codec.as_mut(), REPLAY_WAIT)?;
                    }
                }
                if open.shown == 0 {
                    return Err("重放以后没有画面".to_owned());
                }
                Ok(open)
            });
        let shown = result.as_ref().map_or(0, |o| o.shown);
        self.timer.decoder_replayed(
            sent.len(),
            shown,
            began.elapsed(),
            result.as_ref().err().map(String::as_str),
        );
        match result {
            Ok(open) => {
                self.open = Some(open);
                self.last_error = None;
                Ok(Some(presented(size)))
            }
            Err(why) => {
                self.timer.decoder_failed(&why);
                self.last_error = Some(why);
                Err(Error::Inconsistent("换了解码路径还没有画面，等关键帧"))
            }
        }
    }

    /// 一次进出的结果换成画面。
    fn finish(&mut self, shown: Result<u32, String>) -> Result<Option<Picture>, Error> {
        let Some(open) = self.open.as_mut() else {
            return Ok(None);
        };
        let (size, began) = (open.size, open.began);
        match open.settle(shown) {
            Ok(0) => Ok(None),
            Ok(_) => Ok(Some(presented(size))),
            Err(failure) => {
                let sent = std::mem::take(&mut open.sent);
                self.fail(size, began, failure, sent)
            }
        }
    }
}

const fn presented(size: (u16, u16)) -> Picture {
    Picture::Presented {
        width: size.0,
        height: size.1,
    }
}

impl<P: Platform> VideoDecoder for SystemDecoder<P> {
    fn decode(&mut self, header: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
        // 画面直接到屏幕上，没有像素可以交出去
        self.decode_picture(header, data).map(|_| None)
    }

    fn screen(&self) -> Option<&Screen> {
        None
    }

    fn decode_picture(
        &mut self,
        header: &FrameHeader,
        data: &[u8],
    ) -> Result<Option<Picture>, Error> {
        if header.codec != Codec::H264 {
            return Err(Error::InvalidArgument("手机端只解 H.264"));
        }
        let size = (header.width, header.height);
        if self.open.as_ref().is_none_or(|o| o.size != size) {
            if !header.key {
                // 还没打开（或者尺寸变了）：等关键帧
                return Ok(None);
            }
            let Some((sps, pps)) = codec_params(data) else {
                return Err(Error::Inconsistent("关键帧里没有 SPS、PPS"));
            };
            // 刚连上时尺寸会变一两次：还没出过画面的话，等的时间接着算，不然每变一次就多黑一会
            let waiting = self.open.take().filter(Open::unproven).and_then(|o| o.fed);
            let (backend, why) = self.selection.current();
            let began = Instant::now();
            match self.try_open(backend, &why, size, (&sps, &pps)) {
                Ok(open) => {
                    self.open = Some(Open {
                        fed: waiting,
                        ..open
                    });
                    self.last_error = None;
                }
                Err(e) => {
                    let failure = Failure {
                        reason: Some(e.stage),
                        detail: e.detail,
                    };
                    return self.fail(size, began, failure, vec![data.to_vec()]);
                }
            }
        }
        let Some(open) = self.open.as_mut() else {
            return Ok(None);
        };
        open.fed.get_or_insert_with(Instant::now);
        open.keep(header.key, data);
        let shown = open.pump.feed(open.codec.as_mut(), data);
        self.finish(shown)
    }

    fn awaiting_output(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|o| o.pump.awaiting() || o.unproven())
    }

    fn wait_output(&mut self, wait: Duration) -> Result<Option<Picture>, Error> {
        let Some(open) = self.open.as_mut() else {
            return Ok(None);
        };
        let shown = open.pump.wait(open.codec.as_mut(), wait);
        self.finish(shown)
    }

    fn backend(&self) -> String {
        match &self.open {
            Some(o) if is_software(&o.name) => format!("系统软件解码 {}", o.name),
            Some(o) => format!("硬件解码 {}", o.name),
            None => self.last_error.clone().map_or_else(
                || "系统解码器（还没打开）".to_owned(),
                |e| format!("解码器打不开：{e}"),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// 打开过的：哪条路径、哪个解码器、设了几个键。
    type Opened = Arc<Mutex<Vec<(Backend, String, usize)>>>;

    /// 假的系统：新路径在 `raw` 这一步失败（`late`：出过很多幅之后才坏），记下打开过哪些。
    struct Fake {
        raw: Option<&'static str>,
        opened: Opened,
    }

    /// 送进去马上就出，出过 `good` 幅之后报错。
    struct Instantly {
        ready: Option<u64>,
        good: u32,
    }

    impl SystemCodec for Instantly {
        fn submit(&mut self, _: &[u8], pts: u64, _: Duration) -> Result<bool, String> {
            self.ready = Some(pts);
            Ok(true)
        }
        fn show_next(&mut self, _: Duration) -> Result<Option<u64>, String> {
            if self.ready.is_some() {
                self.good = self.good.checked_sub(1).ok_or("取解码结果失败")?;
            }
            Ok(self.ready.take())
        }
    }

    /// 收下，永远没有输出。
    struct Silent;

    impl SystemCodec for Silent {
        fn submit(&mut self, _: &[u8], _: u64, _: Duration) -> Result<bool, String> {
            Ok(true)
        }
        fn show_next(&mut self, wait: Duration) -> Result<Option<u64>, String> {
            std::thread::sleep(wait);
            Ok(None)
        }
    }

    impl Platform for Fake {
        fn default_name(&self) -> Option<String> {
            Some("c2.test.avc".to_owned())
        }
        fn open(
            &self,
            backend: Backend,
            setup: &Setup<'_>,
        ) -> Result<Box<dyn SystemCodec + Send>, OpenError> {
            self.opened
                .lock()
                .unwrap()
                .push((backend, setup.name.to_owned(), setup.options.len()));
            let detail = String::from("不行");
            match self.raw.filter(|_| backend == Backend::Raw) {
                Some("late") => Ok(Box::new(Instantly {
                    ready: None,
                    good: FIRST_FRAMES,
                })),
                Some("silent") => Ok(Box::new(Silent)),
                Some(stage) => Err(OpenError { stage, detail }),
                // 旧路径第一档也不行，要退一档；出一幅之后就坏
                None if setup.options.len() == 3 => Err(OpenError {
                    stage: "configure",
                    detail,
                }),
                None => Ok(Box::new(Instantly {
                    ready: None,
                    good: 1,
                })),
            }
        }
    }

    const HEADER: FrameHeader = FrameHeader {
        codec: Codec::H264,
        key: true,
        width: 64,
        height: 64,
    };
    const KEY: [u8; 18] = [
        0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 9, 9,
    ];

    fn decoder(raw: Option<&'static str>, selection: &Selection) -> (SystemDecoder<Fake>, Opened) {
        let opened = Arc::default();
        let platform = Fake {
            raw,
            opened: Arc::clone(&opened),
        };
        (
            SystemDecoder::new(platform, selection.clone(), PhoneTimer::new()),
            opened,
        )
    }

    #[test]
    fn an_error_after_many_good_frames_reopens_the_same_path() {
        let selection = Selection::new(false);
        let (mut d, opened) = decoder(Some("late"), &selection);
        for _ in 0..FIRST_FRAMES {
            assert!(d.decode_picture(&HEADER, &KEY).unwrap().is_some());
        }
        assert!(d.decode_picture(&HEADER, &KEY).is_err());
        assert_eq!(selection.current(), (Backend::Raw, "default".to_owned()));
        // 增量帧等着，关键帧重新打开
        let delta = FrameHeader {
            key: false,
            ..HEADER
        };
        assert!(d.decode_picture(&delta, &KEY).unwrap().is_none());
        assert!(d.decode_picture(&HEADER, &KEY).unwrap().is_some());
        assert!(opened.lock().unwrap().iter().all(|o| o.0 == Backend::Raw));
    }

    #[test]
    fn a_new_size_does_not_restart_the_wait_for_the_first_picture() {
        let selection = Selection::new(false);
        let (mut d, opened) = decoder(Some("silent"), &selection);
        let began = Instant::now();
        let mut width = HEADER.width;
        // 每 50 毫秒换一次尺寸，一直没有画面
        while selection.current().0 == Backend::Raw {
            assert!(d
                .decode_picture(&FrameHeader { width, ..HEADER }, &KEY)
                .is_ok());
            if selection.current().0 == Backend::Compat {
                break;
            }
            assert!(d.awaiting_output(), "没有下一帧也要接着看");
            assert!(began.elapsed() < FIRST_PICTURE * 2, "一直没有换");
            std::thread::sleep(Duration::from_millis(50));
            width += 2;
        }
        assert!(began.elapsed() >= FIRST_PICTURE);
        assert!(opened.lock().unwrap().len() > 3);
        assert_eq!(selection.current().1, "fallback:no_output");
    }

    #[test]
    fn the_old_path_keeps_trying_and_never_switches_back() {
        let selection = Selection::new(true);
        let (mut d, opened) = decoder(None, &selection);
        // 第一档配置不了就退一档；出错也还是旧路径
        for _ in 0..3 {
            assert!(d.decode_picture(&HEADER, &KEY).unwrap().is_some());
            assert!(d.decode_picture(&HEADER, &KEY).is_err());
        }
        assert_eq!(selection.current(), (Backend::Compat, "manual".to_owned()));
        let opened = opened.lock().unwrap();
        assert!(opened.iter().all(|o| o.0 == Backend::Compat));
        assert_eq!(opened.len(), 6);
    }

    #[test]
    fn a_fallback_is_shared_by_the_decoders_of_one_visit() {
        let selection = Selection::new(false);
        let (mut first, opened) = decoder(Some("configure"), &selection);
        // 同一个关键帧在旧路径上重放，当场就有画面
        assert!(first.decode_picture(&HEADER, &KEY).unwrap().is_some());
        // 新路径每一档都试过，只试默认的解码器；旧路径第一档不行、第二档打开
        let tries = usize::try_from(TRIES).unwrap();
        let paths: Vec<Backend> = opened.lock().unwrap().iter().map(|o| o.0).collect();
        let mut wanted = vec![Backend::Raw; tries];
        wanted.extend([Backend::Compat; 2]);
        assert_eq!(paths, wanted);
        let want = (Backend::Compat, "fallback:configure".to_owned());
        assert_eq!(selection.current(), want);
        // 断线重连新建的解码器直接用旧路径
        let (mut second, opened) = decoder(Some("configure"), &selection);
        assert!(second.decode_picture(&HEADER, &KEY).is_ok());
        assert!(opened
            .lock()
            .unwrap()
            .iter()
            .all(|o| o.0 == Backend::Compat));
        assert!(!selection.fall_back("no_output"), "只换一次");
        assert_eq!(selection.current(), want);
    }

    #[test]
    fn the_marker_file_selects_the_old_path() {
        let dir = std::env::temp_dir().join(format!("peerdesk-backend-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!compat_requested(&dir));
        std::fs::write(dir.join("decoder-compat"), b"").unwrap();
        assert!(compat_requested(&dir));
        let _ = std::fs::remove_dir_all(dir);
    }
}
