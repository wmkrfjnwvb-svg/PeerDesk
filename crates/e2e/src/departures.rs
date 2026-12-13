use peerdesk_core::cc::delivery::Unreported;
use peerdesk_core::cc::report::PacketKind;
use peerdesk_core::media::admission::Opportunity;
use peerdesk_core::media::{Outgoing, FLAG_PARITY};
use peerdesk_core::pacer::Credit;
use peerdesk_core::Time;
use std::io::{self, Write};

/// 每个会话按出队批次保存一次账目，不复制帧体或分片内容。
#[derive(Debug, Clone, Default)]
pub struct Departures {
    pub freshness: crate::quality::Freshness,
    pub debug: crate::frame_path::debug::DebugLog,
    batches: Vec<Batch>,
    attempts: Vec<Attempt>,
    arrivals: Vec<(u32, Time)>,
    pub receipts: crate::frame_path::receipts::Receipts,
}

#[derive(Debug, Clone)]
struct Batch {
    at: Time,
    bps: u64,
    credit: Credit,
    packets: Vec<Packet>,
}

#[derive(Debug, Clone, Copy)]
struct Packet {
    seq: u32,
    wire_bytes: u64,
    kind: PacketKind,
    parity: bool,
    fragment: Option<(u32, u16)>,
}

#[derive(Clone, Copy, Debug)]
struct Attempt {
    at: Time,
    source_changed: bool,
    slot: Opportunity,
    queued_bytes: usize,
    unreported: Option<Unreported>,
}

impl Departures {
    pub(crate) fn opportunity(
        &mut self,
        at: Time,
        source_changed: bool,
        slot: Opportunity,
        queued_bytes: usize,
        unreported: Option<Unreported>,
    ) {
        self.attempts.push(Attempt {
            at,
            source_changed,
            slot,
            queued_bytes,
            unreported,
        });
    }

    /// 与机会表按行配对，保留未启用反馈和确实没有待回报包的差别。
    pub fn write_unreported(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "at_us,interval_us,original_bytes,other_media_bytes,retry_bytes,probe_bytes,older_bytes,previous_path_bytes")?;
        for attempt in &self.attempts {
            let at = attempt.at.micros();
            if let Some(bytes) = attempt.unreported {
                writeln!(
                    out,
                    "{at},{},{},{},{},{},{},{}",
                    bytes.interval_us,
                    bytes.original,
                    bytes.other_media,
                    bytes.retry,
                    bytes.probe,
                    bytes.older,
                    bytes.previous_path
                )?;
            } else {
                writeln!(out, "{at},NA,NA,NA,NA,NA,NA,NA")?;
            }
        }
        Ok(())
    }

    /// 每个采集时点都记录，包括未开始编码的机会。积压的变化与本次新变化分列。
    pub fn write_opportunities(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "at_us,source_changed,pending_change,encoder_request,loss_notice,view_change,restore_native,decision,encoding,due,pacer_busy,key_pending,recent_bytes,rate_window_bytes,frame_floor_bytes,queued_bytes,input_slot_busy,awaiting_input_receipt")?;
        for attempt in &self.attempts {
            let demand = attempt.slot.demand;
            let slot = attempt.slot;
            let limit = slot.admission;
            writeln!(
                out,
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                attempt.at.micros(),
                attempt.source_changed,
                demand.changed,
                demand.encoder,
                demand.loss_notice,
                demand.refresh.view,
                demand.refresh.restore,
                crate::motion::decision(slot.decision()),
                slot.encoding,
                slot.due,
                slot.pacer_busy,
                limit.key_pending,
                limit.recent_bytes,
                limit.rate_window_bytes,
                limit.frame_floor_bytes,
                attempt.queued_bytes,
                limit.input_slot_busy,
                limit.awaiting_input_receipt,
            )?;
        }
        out.flush()
    }

    pub(crate) fn begin(&mut self, at: Time, bps: u64, credit: Credit) {
        self.batches.push(Batch {
            at,
            bps,
            credit,
            packets: Vec::new(),
        });
    }

    pub(crate) fn packet(&mut self, seq: u32, wire_bytes: u64, packet: &Outgoing) {
        if let Some(batch) = self.batches.last_mut() {
            batch.packets.push(Packet {
                seq,
                wire_bytes,
                kind: packet.kind,
                parity: packet.flags & FLAG_PARITY != 0,
                fragment: packet.fragment,
            });
        }
    }

    pub(crate) fn arrived(&mut self, seq: u32, now: Time) {
        self.arrivals.push((seq, now));
    }

    /// 按实际接收次序，便于保留乱序和重复抵达。
    pub fn write_arrivals(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "seq,arrived_us")?;
        for (seq, now) in &self.arrivals {
            writeln!(out, "{seq},{}", now.micros())?;
        }
        out.flush()
    }

    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "at_us,batch,seq,kind,group,frame,fragment,wire_bytes,rate_bps,queued_packets,tokens_before,tokens_ready,tokens_after")?;
        for (index, batch) in self.batches.iter().enumerate() {
            let c = batch.credit;
            for packet in &batch.packets {
                write!(out, "{},{},{},", batch.at.micros(), index + 1, packet.seq)?;
                packet.write_identity(&mut out)?;
                writeln!(
                    out,
                    ",{},{},{},{},{},{}",
                    packet.wire_bytes, batch.bps, c.queued_packets, c.before, c.ready, c.after
                )?;
            }
        }
        out.flush()
    }
}

impl Packet {
    fn write_identity(self, out: &mut impl Write) -> io::Result<()> {
        match self.kind {
            PacketKind::Probe(id) => write!(out, "probe,{id},")?,
            PacketKind::Retransmit => write!(out, "rtx,NA,")?,
            PacketKind::Media if self.parity => write!(out, "parity,NA,")?,
            PacketKind::Media => write!(out, "original,NA,")?,
        }
        match self.fragment {
            Some((frame, part)) => write!(out, "{frame},{part}"),
            None => write!(out, "NA,NA"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::cc::probe::ProbeCluster;
    use peerdesk_core::pacer::Pacer;

    #[test]
    fn queued_work_and_the_actual_gate_are_both_visible() {
        use peerdesk_core::media::{MediaSender, SenderConfig};
        use peerdesk_core::video::Codec;
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_view(Some((640, 360)));
        let now = Time(110);
        let demand = tx.frame_demand(true);
        let slot = tx.request_frame(now, demand, true, true);
        let mut log = Departures::default();
        log.opportunity(now, false, slot, 72, tx.unreported_wire(now));
        let mut raw = Vec::new();
        log.write_opportunities(&mut raw).unwrap();
        let csv = String::from_utf8(raw).unwrap();
        let data = csv.lines().nth(1).unwrap();
        assert!(data
            .starts_with("110,false,true,false,false,true,false,encoding,true,true,true,false,"));
        let header = csv.lines().next().unwrap();
        assert_eq!(header.split(',').count(), data.split(',').count());
        let fields: std::collections::BTreeMap<_, _> =
            header.split(',').zip(data.split(',')).collect();
        assert_eq!(fields.get("queued_bytes"), Some(&"72"));
        assert_eq!(fields.get("input_slot_busy"), Some(&"false"));
        assert_eq!(fields.get("awaiting_input_receipt"), Some(&"false"));
        assert_eq!(tx.frame_demand(true), demand);
        assert_eq!(tx.unreported_wire(now), None);
        tx.set_reports(false);
        tx.observe_delivery();
        assert_eq!(tx.unreported_wire(now), None);
        tx.set_reports(true);
        let wire = tx.unreported_wire(now);
        log.opportunity(now, false, slot, 72, wire);
        let mut csv = Vec::new();
        log.write_unreported(&mut csv).unwrap();
        let csv = String::from_utf8(csv).unwrap();
        let mut lines = csv.lines().skip(1);
        assert_eq!(lines.next(), Some("110,NA,NA,NA,NA,NA,NA,NA"));
        assert_eq!(
            lines.next().unwrap(),
            format!("110,{},0,0,0,0,0,0", wire.unwrap().interval_us)
        );
    }

    #[test]
    fn probe_and_media_rows_keep_the_real_wire_sequence_and_one_credit_settlement() {
        let mut log = Departures::default();
        let mut pacer = Pacer::new(Time(0));
        pacer.push_probe(ProbeCluster {
            id: 11,
            target_bps: 1_000_000,
            packets: 1,
        });
        pacer.push(vec![Outgoing {
            flags: 0,
            body: vec![0; 60],
            kind: PacketKind::Media,
            fragment: Some((81, 4)),
        }]);
        let batch = pacer.dispatch(Time(80), 800_000);
        log.begin(Time(80), 800_000, batch.credit);
        log.packet(u32::MAX, 1200, &batch.packets[0]);
        log.packet(0, 80, &batch.packets[1]);
        let mut raw = Vec::new();
        log.write(&mut raw).unwrap();
        let text = String::from_utf8(raw).unwrap();
        assert_eq!(
            text.lines().skip(1).collect::<Vec<_>>(),
            [
                "80,1,4294967295,probe,11,NA,NA,1200,800000,1,9223372036854775807,4800,4740",
                "80,1,0,original,NA,81,4,80,800000,1,9223372036854775807,4800,4740",
            ]
        );
    }
}
