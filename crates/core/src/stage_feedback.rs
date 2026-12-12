//! 认证会话内的阶段观测；不拥有任何网络容量后验。
use crate::{
    video::{FrameHeader, FRAME_HEADER_LEN},
    wire::{Reader, Writer},
    Error, Time,
};
use std::collections::VecDeque;
/// 只在Control通道且协商出STAGE_TIMING时解释；Video的标志/序号空间不变。
pub const CONTROL_FLAG: u8 = 4;
pub const MAX_RECORD: usize = 128;
/// 只保身份不保载荷。低帧率保持原有 64 条记录；高帧率按时间换算条数。
pub const IDENTITIES: usize = 64;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurationUs(Option<u32>);
impl DurationUs {
    pub const UNKNOWN: Self = Self(None);
    pub fn measured(us: u64) -> Self {
        Self(u32::try_from(us).ok().filter(|n| *n < u32::MAX))
    }
    pub const fn get(self) -> Option<u32> {
        self.0
    }
    fn write(self, w: &mut Writer) {
        w.u32(self.0.unwrap_or(u32::MAX));
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let n = r.u32()?;
        Ok(Self((n != u32::MAX).then_some(n)))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub frame: u32,
    pub reference: u32,
    pub header: FrameHeader,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeResult {
    Picture,
    NoPicture,
    Failed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    Encoded {
        identity: Identity,
        service: DurationUs,
        busy: DurationUs,
        scale: DurationUs,
        convert: DurationUs,
        encode: DurationUs,
        wait: DurationUs,
    },
    ReceiveDone {
        identity: Identity,
        result: DecodeResult,
        assembly: DurationUs,
        queue: DurationUs,
        service: DurationUs,
    },
}
impl Record {
    pub const fn identity(self) -> Identity {
        match self {
            Self::Encoded { identity, .. } | Self::ReceiveDone { identity, .. } => identity,
        }
    }
    /// net与仿真完成点共用，只传同一任务实测/模型本地差值，不跨机减钟。
    pub fn receive_done(
        identity: Identity,
        result: DecodeResult,
        assembly: Option<u64>,
        queue: Option<u64>,
        service: Option<u64>,
    ) -> Self {
        let d = |x: Option<u64>| x.map_or(DurationUs::UNKNOWN, DurationUs::measured);
        Self::ReceiveDone {
            identity,
            result,
            assembly: d(assembly),
            queue: d(queue),
            service: d(service),
        }
    }
    pub fn encode(self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(match self {
            Self::Encoded { .. } => 1,
            Self::ReceiveDone { .. } => 2,
        });
        let id = self.identity();
        w.u32(id.frame)
            .u32(id.reference)
            .bytes(&id.header.frame(&[]));
        match self {
            Self::Encoded {
                service,
                busy,
                scale,
                convert,
                encode,
                wait,
                ..
            } => {
                for d in [service, busy, scale, convert, encode, wait] {
                    d.write(&mut w)
                }
            }
            Self::ReceiveDone {
                result,
                assembly,
                queue,
                service,
                ..
            } => {
                w.u8(match result {
                    DecodeResult::Picture => 1,
                    DecodeResult::NoPicture => 2,
                    DecodeResult::Failed => 3,
                });
                for d in [assembly, queue, service] {
                    d.write(&mut w)
                }
            }
        };
        w.into_vec()
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_RECORD {
            return Err(Error::Inconsistent("stage record过大"));
        }
        let mut r = Reader::new(bytes);
        let kind = r.u8()?;
        let frame = r.u32()?;
        let reference = r.u32()?;
        let (header, _) = FrameHeader::parse(r.take(FRAME_HEADER_LEN)?)?;
        if header.width == 0 || header.height == 0 {
            return Err(Error::Inconsistent("stage尺寸为空"));
        }
        let independent = header.key || header.codec == crate::video::Codec::Tile;
        if independent != (frame == reference) {
            return Err(Error::Inconsistent("stage引用身份不合法"));
        }
        let identity = Identity {
            frame,
            reference,
            header,
        };
        let record = match kind {
            1 => Self::Encoded {
                identity,
                service: DurationUs::read(&mut r)?,
                busy: DurationUs::read(&mut r)?,
                scale: DurationUs::read(&mut r)?,
                convert: DurationUs::read(&mut r)?,
                encode: DurationUs::read(&mut r)?,
                wait: DurationUs::read(&mut r)?,
            },
            2 => {
                let result = match r.u8()? {
                    1 => DecodeResult::Picture,
                    2 => DecodeResult::NoPicture,
                    3 => DecodeResult::Failed,
                    _ => return Err(Error::Inconsistent("未知decode结果")),
                };
                Self::ReceiveDone {
                    identity,
                    result,
                    assembly: DurationUs::read(&mut r)?,
                    queue: DurationUs::read(&mut r)?,
                    service: DurationUs::read(&mut r)?,
                }
            }
            _ => return Err(Error::Inconsistent("未知stage类型")),
        };
        r.finish()?;
        Ok(record)
    }
}
/// age是发送端本地完成到本次提交的驻留；不是跨钟绝对时间。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub feedback: Option<Vec<u8>>,
    pub record: Record,
    pub report_age: DurationUs,
}
impl Envelope {
    /// 放不下返回None，调用者保留完整原feedback并另择正常机会发stage；不截report。
    pub fn encode(&self, max_payload: usize) -> Option<Vec<u8>> {
        let stage = self.record.encode();
        if stage.len() > MAX_RECORD {
            return None;
        }
        let feedback = self.feedback.as_deref().unwrap_or(&[]);
        let len = u16::try_from(feedback.len()).ok()?;
        let mut w = Writer::new();
        w.u8(1).u16(len).bytes(feedback);
        self.report_age.write(&mut w);
        w.u16(u16::try_from(stage.len()).ok()?).bytes(&stage);
        let bytes = w.into_vec();
        (bytes.len() <= max_payload).then_some(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        if r.u8()? != 1 {
            return Err(Error::Inconsistent("未知stage envelope版本"));
        }
        let n = usize::from(r.u16()?);
        let raw = r.take(n)?;
        let feedback = (!raw.is_empty()).then(|| raw.to_vec());
        let report_age = DurationUs::read(&mut r)?;
        let n = usize::from(r.u16()?);
        let record = Record::decode(r.take(n)?)?;
        r.finish()?;
        Ok(Self {
            feedback,
            record,
            report_age,
        })
    }
}
fn newer(a: u32, b: u32) -> bool {
    let d = a.wrapping_sub(b);
    d != 0 && d < 0x8000_0000
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    pub record: Record,
    pub report_age: DurationUs,
    pub received_at: Time,
}
#[derive(Debug, Default)]
pub struct Latest {
    value: Option<Observation>,
}
impl Latest {
    pub const fn get(&self) -> Option<Observation> {
        self.value
    }
    pub fn observe(&mut self, now: Time, record: Record, age: DurationUs) -> Result<bool, Error> {
        if !matches!(record, Record::ReceiveDone { .. }) {
            return Err(Error::Inconsistent("本单元Latest只接ReceiveDone"));
        }
        if let Some(old) = self.value {
            let (a, b) = (record.identity().frame, old.record.identity().frame);
            if a == b {
                if record != old.record {
                    return Err(Error::Inconsistent("同frame阶段快照矛盾"));
                }
                return Ok(false);
            }
            if !newer(a, b) {
                return Ok(false);
            }
        }
        self.value = Some(Observation {
            record,
            report_age: age,
            received_at: now,
        });
        Ok(true)
    }
    /// 只是本地可证明年龄下界；网络在途未知，不能当deadline授权。
    pub fn age_lower_bound(&self, now: Time) -> Option<u64> {
        let v = self.value?;
        Some(
            now.since(v.received_at)
                .saturating_add(u64::from(v.report_age.get()?)),
        )
    }
}
/// 按顺序发出普通控制包及带阶段记录的控制包。合并时只有后者。
#[derive(Debug, Default)]
pub struct ControlBatch {
    pub network: Option<Vec<u8>>,
    pub stage: Option<Vec<u8>>,
    /// 相对单发原反馈增加的数据报字节，计入额外的包头。
    pub added: usize,
}

#[derive(Debug, Default)]
pub struct Outbox {
    pending: Option<(Record, Time)>,
    dirty: bool,
}
impl Outbox {
    pub fn offer(&mut self, record: Record, finished_at: Time) {
        if self
            .pending
            .is_none_or(|(old, _)| newer(record.identity().frame, old.identity().frame))
        {
            self.pending = Some((record, finished_at));
            self.dirty = true;
        }
    }
    pub const fn dirty(&self) -> bool {
        self.dirty
    }
    pub fn envelope(&self, now: Time, feedback: Option<Vec<u8>>) -> Option<Envelope> {
        if !self.dirty {
            return None;
        }
        let (record, at) = self.pending?;
        Some(Envelope {
            feedback,
            record,
            report_age: DurationUs::measured(now.since(at)),
        })
    }
    /// 同一份网络反馈只能消费一次。合并超长时先发原包，再试单独发送耗时记录。
    /// 只有调用方确实提交了阶段包，才调用 submitted 清除待发状态。
    #[must_use]
    pub fn prepare(&self, now: Time, network: Option<Vec<u8>>, limit: usize) -> ControlBatch {
        use crate::proto::HEADER_LEN;
        if !self.dirty() {
            return ControlBatch {
                network,
                ..ControlBatch::default()
            };
        }
        if let Some(bytes) = self
            .envelope(now, network.clone())
            .and_then(|e| e.encode(limit))
        {
            let original = network
                .as_ref()
                .map_or(0, |packet| packet.len() + HEADER_LEN);
            return ControlBatch {
                network: None,
                added: bytes.len() + HEADER_LEN - original,
                stage: Some(bytes),
            };
        }
        let stage = self.envelope(now, None).and_then(|e| e.encode(limit));
        let added = stage.as_ref().map_or(0, |packet| packet.len() + HEADER_LEN);
        ControlBatch {
            network,
            stage,
            added,
        }
    }

    pub fn submitted(&mut self) {
        self.dirty = false;
    }
}
#[derive(Debug, Clone, Copy)]
pub struct SentIdentity {
    pub identity: Identity,
    pub first_submit: Option<Time>,
    #[cfg(feature = "receiver-drain")]
    assembled: bool,
}
#[derive(Debug)]
pub struct IdentityRing {
    frames: VecDeque<SentIdentity>,
    limit: usize,
}

impl Default for IdentityRing {
    fn default() -> Self {
        Self::for_sender(0)
    }
}

impl IdentityRing {
    /// 保留半秒的发送历史，另留一格给恰好越过边界的新帧。采用本端允许的
    /// 帧率上限，防止临时降帧时淘汰仍在途的旧记录。外部参数不能无限扩容。
    pub(crate) fn for_sender(fps: u32) -> Self {
        let max = crate::view_fps::ViewFps::Fps360.cap().unwrap_or_default();
        let recent = fps.min(max).div_ceil(2) + 1;
        Self {
            frames: VecDeque::new(),
            limit: IDENTITIES.max(usize::try_from(recent).unwrap_or(IDENTITIES)),
        }
    }

    pub fn register(&mut self, identity: Identity) {
        if self
            .frames
            .back()
            .is_some_and(|x| !newer(identity.frame, x.identity.frame))
        {
            return;
        }
        self.frames.push_back(SentIdentity {
            identity,
            first_submit: None,
            #[cfg(feature = "receiver-drain")]
            assembled: false,
        });
        while self.frames.len() > self.limit {
            self.frames.pop_front();
        }
    }
    pub fn submitted(&mut self, frame: u32, at: Time) {
        if let Some(x) = self
            .frames
            .iter_mut()
            .rev()
            .find(|x| x.identity.frame == frame)
        {
            x.first_submit.get_or_insert(at);
        }
    }
    pub fn cancel(&mut self, frame: u32) {
        self.frames.retain(|x| x.identity.frame != frame);
    }
    /// 组帧确认只能来自发送端在途表本次实际结算的 delivered 位。
    #[cfg(feature = "receiver-drain")]
    pub(crate) fn assembled(&mut self, id: u32) {
        if let Some(frame) = self
            .frames
            .iter_mut()
            .rev()
            .find(|f| f.identity.frame == id)
        {
            frame.assembled = frame.first_submit.is_some();
        }
    }

    /// 只认已提交的连续参考链，不把未提交、撤销、跨格式或新关键帧当作排队工作。
    #[cfg(feature = "receiver-drain")]
    pub(crate) fn successors(&self, id: Identity) -> (u32, u32) {
        let mut frames = self.frames.iter();
        if !frames.any(|x| x.identity == id && x.first_submit.is_some()) {
            return (0, 0);
        }
        let (mut count, mut confirmed) = (0, 0);
        let mut reference = id.frame;
        for frame in frames {
            let next = frame.identity;
            if frame.first_submit.is_none()
                || next.reference != reference
                || next.header != id.header
                || next.header.key
            {
                break;
            }
            reference = next.frame;
            if frame.assembled && confirmed == count {
                confirmed += 1;
            }
            count += 1;
        }
        (count, confirmed)
    }

    pub fn known_submitted(&self, identity: Identity) -> Option<SentIdentity> {
        self.frames
            .iter()
            .find(|x| x.identity == identity && x.first_submit.is_some())
            .copied()
    }
}

#[cfg(test)]
mod tests;
