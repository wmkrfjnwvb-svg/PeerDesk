use std::io::{self, Write};
use peerdesk_core::cc::report::PacketKind;
use peerdesk_core::media::{Outgoing, FLAG_PARITY};
use peerdesk_core::pacer::Credit;
use peerdesk_core::Time;
#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::pacer::Pacer;
    use peerdesk_core::cc::probe::ProbeCluster;

    #[test]
    fn probe_and_media_rows_keep_the_real_wire_sequence_and_one_credit_settlement() {
        let mut log = Departures::default();
        let mut pacer = Pacer::new(Time(0));
        pacer.push_probe(ProbeCluster { id: 11, target_bps: 1_000_000, packets: 1 });
        pacer.push(vec![Outgoing {
            flags: 0, body: vec![0; 60], kind: PacketKind::Media, fragment: Some((81, 4)),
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
