//! 只在单路软件 H.264 回放中启用。每个副本跟随实际提交，首次试编后立即销毁。
//! 不把试编结果送回正式编码器。输出只含标量，不记录或保存像素与码流。
use crate::backend::{
    EncodedOut, EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted,
};
use crate::soft::OpenH264Backend;
use crate::{qp, Time};
use std::cell::RefCell;

#[derive(Debug)]
pub struct Attempt {
    pub frame_id: u32,
    pub at_us: u64,
    pub submitted: u64,
    pub qp: u8,
    pub limit: u64,
    pub estimate: u64,
    pub bytes: usize,
    pub key: bool,
}

struct Replay {
    copies: Vec<OpenH264Backend>,
    steps: Vec<Attempt>,
    submitted: u64,
}

thread_local! {
    static ACTIVE: RefCell<Option<Result<Replay, &'static str>>> = const { RefCell::new(None) };
}

/// 每个被拒绝的细化步骤最多试编一次。副本数由回放方显式指定。
///
/// # Errors
/// 不支持嵌套、异步或多路编码。副本用尽、后端失败或任何前缀差异使本次测量无效。
pub fn capture<T>(
    copies: usize,
    run: impl FnOnce() -> T,
) -> Result<(T, Vec<Attempt>), &'static str> {
    if !(1..=8).contains(&copies) || ACTIVE.with_borrow(Option::is_some) {
        return Err("一次只测一个回放，需指定 1 至 8 个副本");
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ACTIVE.set(None);
        }
    }
    let _reset = Reset;
    ACTIVE.set(Some(Ok(Replay {
        copies: (0..copies).map(|_| OpenH264Backend::new()).collect(),
        steps: Vec::new(),
        submitted: 0,
    })));
    let result = run();
    let replay = ACTIVE.take().ok_or("试编上下文丢失")??;
    if replay.submitted == 0 {
        return Err("本线程没有实际编码");
    }
    Ok((result, replay.steps))
}

fn observe(update: impl FnOnce(&mut Replay) -> Result<(), &'static str>) {
    ACTIVE.with_borrow_mut(|slot| {
        let Some(Ok(replay)) = slot else { return };
        if let Err(reason) = update(replay) {
            *slot = Some(Err(reason));
        }
    });
}

pub(super) fn configure(size: (u16, u16), rates: Rates, fresh: bool) {
    observe(|replay| {
        for copy in &mut replay.copies {
            if fresh {
                copy.reconfigure(size, rates).map_err(|_| "副本配置失败")?;
            } else {
                copy.set_rates(rates).map_err(|_| "副本更新速率失败")?;
            }
        }
        Ok(())
    });
}

fn encode(
    copy: &mut OpenH264Backend,
    input: FrameInput<'_>,
    ask: FrameAsk,
) -> Result<EncodedOut, &'static str> {
    match copy.submit(input, ask) {
        Ok(Submitted::Ready(Finished::Frame(frame))) if frame.token == ask.token => Ok(frame),
        _ => Err("副本没有同步输出对应帧"),
    }
}

pub(super) fn submitted(input: FrameInput<'_>, ask: FrameAsk, expected: &EncodedOut) {
    observe(|replay| {
        for copy in &mut replay.copies {
            let actual = encode(copy, input, ask)?;
            if actual.key != expected.key
                || actual.qp != expected.qp
                || actual.data != expected.data
            {
                return Err("试编前的真实提交与副本不一致");
            }
        }
        replay.submitted = ask.token;
        Ok(())
    });
}

pub(super) fn blocked(
    id: u32,
    at: Option<Time>,
    step: Option<qp::Step>,
    input: FrameInput<'_>,
    budget: usize,
) {
    observe(|replay| {
        let s = step.ok_or("缺少细化决策")?;
        let qp = s.top.checked_sub(1).ok_or("无法再降一级")?;
        let mut copy = replay.copies.pop().ok_or("副本数量不足")?;
        let ask = FrameAsk {
            token: replay.submitted.wrapping_add(1),
            budget,
            qp: Some(qp),
            keyframe: false,
        };
        let frame = encode(&mut copy, input, ask)?;
        replay.steps.push(Attempt {
            frame_id: id,
            at_us: at.ok_or("没有发送时钟")?.micros(),
            submitted: replay.submitted,
            qp,
            limit: s.limit.ok_or("没有单步上限")?,
            estimate: s.last_bytes.ok_or("没有单步预测")?,
            bytes: frame.data.len(),
            key: frame.key,
        });
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_evidence_is_not_an_empty_success() {
        for count in [0, 1, 9] {
            assert!(capture(count, || ()).is_err());
        }
    }

    #[test]
    fn prefix_difference_invalidates_the_entire_run() {
        let replay = capture(1, || {
            let size = (64, 64);
            configure(
                size,
                Rates {
                    bps: 1_000_000,
                    fps: 30,
                },
                true,
            );
            let input = FrameInput::I420 {
                y: &[0; 4096],
                u: &[128; 1024],
                v: &[128; 1024],
            };
            let ask = FrameAsk {
                token: 1,
                qp: Some(30),
                budget: 10000,
                keyframe: true,
            };
            submitted(
                input,
                ask,
                &EncodedOut {
                    token: 1,
                    key: true,
                    data: vec![1],
                    qp: Some(30),
                    timing: Default::default(),
                },
            );
        });
        assert_eq!(replay.err(), Some("试编前的真实提交与副本不一致"));
    }
}
