//! 实时画面链路的骨架（2026-11-30，`docs/research/Z-skeleton.md`）：照 WebRTC 的模块搭，里面先是空实现或透传。
//!
//! - [`net`]：网络控制（WebRTC `GoogCcNetworkController`）。只读发包记录、反馈和时钟。
//! - [`send`]：发送端（码率分配、适配、编码参数、丢帧判断、纠错、重传记录、节奏器）。
//! - [`recv`]：接收端（报回到达、组帧、补包、显示时机、关键帧请求）。
//! - [`measure`]：量尺，每帧每个阶段的时刻。
//! - [`config`]、[`phase`]：用户设置（约束）、连接阶段（设计 §4.6、§7）。
//!
//! 规矩：目标码率只能在 [`net`] 里构造，编码参数只能在 [`send::encoder`] 里构造；每一拍按固定顺序求值，不回头。
//! 先让流程跑通，再按目标一个一个填：清晰度第一，延迟第二。

pub mod config;
pub mod measure;
pub mod net;
pub mod phase;
pub mod recv;
pub mod send;
pub mod types;

#[cfg(test)]
mod tests {
    use super::config::UserConstraints;
    use super::measure::{FrameTimes, Stage};
    use super::net::{GoogCc, NetworkController};
    use super::recv::ReceiveSide;
    use super::send::SendSide;
    use super::types::{Bps, Bytes, PacketKind, SentPacket};
    use crate::time::Time;

    /// 一帧走完整条链路：发送端定参数 → 节奏器发出 → 接收端组帧、报回 → 网络控制收反馈；各阶段打时间。
    #[test]
    fn one_frame_goes_through_the_whole_skeleton() {
        let mut send = SendSide::new(
            GoogCc::new(Bps(8_000_000)),
            60,
            30,
            UserConstraints::default(),
        );
        let mut recv = ReceiveSide::default();
        let mut times = FrameTimes::default();
        times.mark(Stage::Captured, Time::from_millis(0));

        send.net.on_interval(Time::from_millis(0));
        let update = send.net.update();
        assert_eq!(
            (
                update.target(),
                update.pacing(),
                update.probes().len(),
                update.congestion_window()
            ),
            (Bps(8_000_000), Bps(8_000_000), 0, None),
            "空的网络控制：保持起始码率、不探测、不限在途"
        );
        let params = send.tick(Time::from_millis(0), Bytes(0));
        assert_eq!(
            params.map(|p| (p.target(), p.qp_max(), p.frame_bytes_cap())),
            Some((Bps(8_000_000), 30, Bytes(16_666))),
            "8 Mbps、60 帧：每帧上限 8e6 / 8 / 60"
        );
        send.content.on_change(300);
        if let Some(p) = params {
            send.on_encoded(&p, Bytes(12_000), 6_000, 26);
        }
        times.mark(Stage::Encoded, Time::from_millis(6));
        assert_eq!(send.fec.protection_permille(), 0);

        for seq in 1..=2 {
            send.pacer.enqueue(SentPacket {
                seq,
                at: Time::from_millis(6),
                size: Bytes(1200),
                kind: PacketKind::Video,
                app_limited: false,
            });
        }
        let mut shown = None;
        while let Some(p) = send.pacer.next(Time::from_millis(6)) {
            send.net.on_sent(&p);
            times.mark(Stage::Sent, Time::from_millis(6));
            let arrived = Time::from_millis(14);
            times.mark(Stage::Arrived, arrived);
            if let Some((frame, at)) = recv.on_packet(arrived, p.seq, 1, p.seq == 2) {
                shown = Some((frame, at));
            }
        }
        assert_eq!(
            shown,
            Some((1, Time::from_millis(14))),
            "最后一个包到了就齐、不缓冲"
        );
        assert!(recv.nack.missing().is_empty());
        assert_eq!(send.history.resend(&[1]), vec![1]);
        recv.keyframe.on_decode_error();
        assert!(
            recv.keyframe.take() && !recv.keyframe.take(),
            "关键帧请求只报一次"
        );

        let feedback = recv.feedback.take();
        assert_eq!(feedback.len(), 2);
        send.net.on_feedback(Time::from_millis(20), &feedback);
        assert_eq!(send.net.update().target(), Bps(8_000_000));
        times.mark(Stage::Decoded, Time::from_millis(17));
        times.mark(Stage::Shown, Time::from_millis(20));
        assert_eq!(times.total_us(), Some(20_000));
    }
}
