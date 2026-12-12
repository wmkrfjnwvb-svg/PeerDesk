//! 单会话接收端耗时回放。解码线程产生的回报须实际排队经过反向网络，
//! 只有发送端身份环接纳的回报可供发送逻辑使用。观测统计不返回控制器。
use super::*;
use peerdesk_core::{
    media::{Outgoing, StageDisposition},
    proto::{HEADER_LEN, MAX_DATAGRAM},
    stage_feedback::{Latest, Outbox, CONTROL_FLAG},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PeerReports {
    /// 含包头的全部反向控制流量，其中一部分可能没能到达发送端。
    pub reverse_bytes: u64,
    /// 因解码回报额外产生的字节。
    pub extra_bytes: u64,
    pub sent: u64,
    pub accepted: u64,
    pub ignored: u64,
    pub rejected: u64,
}

#[derive(Default)]
pub(super) struct Exchange {
    pub(super) outbox: Outbox,
    latest: Latest,
    totals: PeerReports,
}

impl Exchange {
    pub(super) fn receive(
        &mut self,
        tx: &mut MediaSender,
        now: Time,
        flags: u8,
        body: &[u8],
    ) -> Result<Option<Vec<Outgoing>>, Error> {
        let received = tx.on_control_feedback(now, flags, body, &mut self.latest)?;
        match received.stage {
            StageDisposition::Accepted => self.totals.accepted += 1,
            StageDisposition::Ignored => self.totals.ignored += 1,
            StageDisposition::Rejected => self.totals.rejected += 1,
            StageDisposition::Absent => {}
        }
        Ok(received.network)
    }
}

impl Pair<'_> {
    pub(super) fn return_feedback(
        &mut self,
        net: &mut impl Network<Packet>,
        network: Option<Vec<u8>>,
    ) -> Result<(), Error> {
        let Some(peer) = self.peer.as_ref() else {
            if let Some(body) = network {
                self.send_control(net, 0, &body)?;
            }
            return Ok(());
        };
        let batch = peer
            .outbox
            .prepare(self.now, network, MAX_DATAGRAM - HEADER_LEN);
        if let Some(body) = batch.network {
            self.send_control(net, 0, &body)?;
        }
        if let Some(body) = batch.stage {
            self.send_control(net, CONTROL_FLAG, &body)?;
            if let Some(peer) = self.peer.as_mut() {
                peer.outbox.submitted();
                peer.totals.sent += 1;
                peer.totals.extra_bytes += u64::try_from(batch.added).unwrap_or(u64::MAX);
            }
        }
        Ok(())
    }

    fn send_control(
        &mut self,
        net: &mut impl Network<Packet>,
        flags: u8,
        body: &[u8],
    ) -> Result<(), Error> {
        let header = Header {
            channel: Channel::Control,
            flags,
            conn_id: 0,
            seq: self.fb_seq,
            send_time: self.now,
        };
        self.fb_seq = self.fb_seq.wrapping_add(1);
        let bytes = encode_datagram(&header, body)?;
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        self.flow.feedback(size);
        if let Some(peer) = self.peer.as_mut() {
            peer.totals.reverse_bytes += size;
        }
        net.send(
            self.viewer,
            self.host,
            bytes.len(),
            Packet {
                pair: self.index,
                bytes,
            },
        );
        Ok(())
    }
}

/// 仅用于独立的真实 H.264 解码服务实验，不替换普通回放和历史世界。
pub fn run_with_reports(s: &Scenario) -> Result<(Outcome, PeerReports), Error> {
    let NetworkPlan::Layout1(steps) = &s.network else {
        return Err(Error::InvalidArgument("阶段回报实验需要单链路"));
    };
    if s.codec != CodecKind::H264 || s.decode_time == decode_time::DecodeTime::Zero {
        return Err(Error::InvalidArgument(
            "阶段回报实验需要 H.264 与非零解码时钟",
        ));
    }
    let spec = Spec {
        startup: None,
        s,
        start: Time::ZERO,
        reverse: false,
        extra: 0,
    };
    let mut pair = Pair::new(&spec, 0, false)?;
    pair.tx.enable_stage_timing();
    pair.peer = Some(Exchange::default());
    let net = Shared::new(Net::new(s.seed), vec![0]);
    advance_all(net, steps.clone(), std::slice::from_mut(&mut pair))?;
    let outcome = pair
        .outcome
        .ok_or(Error::Inconsistent("没有完成的会话"))?
        .outcome;
    let peer = pair.peer.ok_or(Error::Inconsistent("缺少反馈统计"))?;
    Ok((outcome, peer.totals))
}
