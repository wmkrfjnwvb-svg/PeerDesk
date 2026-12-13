//! 同源细化的一次交网额度。绝不以接收进度代替确认。
use super::Requests;
use crate::media::{budget, flight::Flight, Outgoing};
use crate::proto::HEADER_LEN;
use crate::time::Time;

fn wire(packet: &Outgoing) -> u64 {
    u64::try_from(packet.body.len().saturating_add(HEADER_LEN)).unwrap_or(u64::MAX)
}

pub(in crate::media) struct Step {
    frame: u32,
    original_count: usize,
    remaining: u64,
}

impl Step {
    pub(in crate::media) fn publish(
        frame: u32,
        bps: u64,
        original_count: usize,
        packets: &[Outgoing],
    ) -> Self {
        // 完整数据报，原片与校验都算。此处只预留，没有假设已实际交网。
        let remaining = packets.iter().fold(budget::refine_bytes(bps), |left, p| {
            left.saturating_sub(wire(p))
        });
        Self {
            frame,
            original_count,
            remaining,
        }
    }

    // 在写入本次进度前判断。只认仍在途、首次或严格前进、恰好要齐全部尾片的单帧请求。
    // 已到数包括校验，不能单独用它推断原片序号。截断、整帧、混合请求均不限制。
    fn advancing(&self, now: Time, flight: &Flight, requests: &Requests) -> bool {
        let [(frame, count)] = requests.progress.as_slice() else {
            return false;
        };
        let Some(pending) = flight.frames().next_back() else {
            return false;
        };
        if *frame != self.frame
            || pending.id != self.frame
            || *count == 0
            || now.since(pending.published) >= budget::REFINE_STEP_US
            || pending.progress.is_some_and(|(_, last)| *count <= last)
        {
            return false;
        }
        let suffix = usize::from(*count)..self.original_count;
        suffix.len() == requests.missing.len()
            && requests
                .missing
                .iter()
                .zip(suffix)
                .all(|(&(f, i), expected)| f == self.frame && usize::from(i) == expected)
    }

    /// 停滞或任何不符合条件的补片请求立即交回普通修复，不能在下一轮重新开账。
    pub(in crate::media) fn for_report<'a>(
        active: &'a mut Option<Self>,
        now: Time,
        flight: &Flight,
        requests: &Requests,
    ) -> Option<&'a mut Self> {
        if requests.missing.is_empty() {
            return None;
        }
        if !active.as_ref()?.advancing(now, flight, requests) {
            *active = None;
        }
        active.as_mut()
    }

    pub(super) fn reserve(&mut self, packet: &Outgoing) -> Result<(), u64> {
        self.remaining = self
            .remaining
            .checked_sub(wire(packet))
            .ok_or(self.remaining)?;
        Ok(())
    }
}
