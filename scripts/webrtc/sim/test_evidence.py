"""Synthetic connection receipts. Does not start either transport."""

import csv
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from evidence import validate_connection


class Tests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        self.route = "relay=false"
        common = dict(scope="including_bootstrap", bound_us=2000, local_oversize=0,
                      quic_udp_sent_bytes=5100, quic_udp_received_bytes=5000,
                      quic_lost_packets=1, quic_sent_packets=14, rtt_us=0, mtu=1200)
        self.host = dict(common, peer="host", remote="198.18.0.2:41522", signals=2,
                         input_datagrams=3, input_resends="NA", synthetic_release=0, unacked="NA")
        self.viewer = dict(common, peer="viewer", remote="198.18.0.1:41522", signals=3,
                           input_datagrams=5, input_resends=2, synthetic_release="NA", unacked=1)
        self.sides = [self.host, self.viewer]
        self.events = [
            (3000, "true", "state", "connected"),
            (3000, "false", "state", "connected"),
            (4000, "true", "trace_start", "ideal_handshake"),
            (5000, "true", "applied", "id=1 moved=true"),
            (6000, "false", "decoded",
             "frame=1 source=Some(2) rtp=900 bytes=540 decode_wall_us=41 backend=软件 OpenH264"),
        ]

    def validate(self, needs_input=True, ipv6=False):
        (self.folder / "run.txt").write_text(self.route + "\n", encoding="utf-8")
        with (self.folder / "control.tsv").open("w", newline="", encoding="utf-8") as f:
            writer = csv.DictWriter(f, self.host.keys(), delimiter="\t")
            writer.writeheader()
            writer.writerows(self.sides)
        with (self.folder / "rtc.tsv").open("w", newline="", encoding="utf-8") as f:
            writer = csv.writer(f, delimiter="\t")
            writer.writerow(("world_us", "host", "event", "value"))
            writer.writerows(self.events)
        return validate_connection(self.folder, needs_input, ipv6)

    def test_no_periodic_stats_required_and_ack_counts_can_differ(self):
        self.assertEqual(self.validate(), 0)
        self.viewer["local_oversize"] = 1
        self.sides.reverse()
        self.assertEqual(self.validate(), 0)

    def test_passive_ipv6_relay_and_independent_decoder_events(self):
        self.route = "relay=true"
        self.host.update(remote="[2001:db8::2]:41522", input_datagrams=0)
        self.viewer.update(remote="[2001:db8::1]:41522", input_datagrams=0, input_resends=0, unacked=0)
        self.events.pop(3)
        self.events.extend([(7000, "true", "stats", "path=relay tx_bytes=620"),
                            (7000, "false", "stats", "sim_decode_rejected=1")])
        self.assertEqual(self.validate(False, True), 1)
        with self.assertRaises(ValueError):
            self.validate(True, True)
        with self.assertRaises(ValueError):
            self.validate(False, False)

    def test_control_rows_must_cover_both_peers(self):
        for sides in ([], [self.viewer], [self.host, self.host], self.sides * 2):
            self.sides = sides
            with self.assertRaises(ValueError):
                self.validate()

    def test_control_binding_and_application_roles(self):
        for side, key, bad in [
            (self.viewer, "remote", "198.18.0.2:41522"), (self.host, "bound_us", 0),
            (self.viewer, "bound_us", "NA"), (self.host, "signals", 0),
            (self.host, "signals", 1), (self.viewer, "signals", 1),
            (self.viewer, "signals", 130), (self.viewer, "quic_udp_sent_bytes", 0),
            (self.host, "quic_udp_received_bytes", 0), (self.viewer, "quic_lost_packets", -1),
            (self.host, "input_resends", 0), (self.viewer, "synthetic_release", 0),
            (self.host, "input_datagrams", 0), (self.viewer, "local_oversize", 3),
            (self.viewer, "input_resends", 5), (self.viewer, "unacked", 33),
        ]:
            with self.subTest(peer=side["peer"], key=key, value=bad):
                old = side[key]
                side[key] = bad
                with self.assertRaises(ValueError):
                    self.validate()
                side[key] = old
        with self.assertRaises(ValueError):
            self.validate(False)

    def test_both_connections_trace_input_and_picture_are_required(self):
        saved = self.events
        for i in range(len(saved)):
            self.events = saved[:i] + saved[i + 1:]
            with self.subTest(removed=i), self.assertRaises(ValueError):
                self.validate()

    def test_contradictions_cannot_be_repaired_by_later_success(self):
        for row in [(6000, "true", "trace_start", "ideal_handshake"),
                    (6000, "true", "decoded", self.events[-1][3]),
                    (6000, "false", "decoded", self.events[-1][3].replace("bytes=540", "bytes=0")),
                    (6000, "false", "stats", "path=relay"),
                    (6000, "false", "stats", "path=direct path=relay"),
                    (6000, "false", "stats", "path=direct sim_decode_rejected=1"),
                    (6000, "true", "stats", "sim_decode_rejected=1"),
                    (6000, "true", "applied", "id=1 moved=true"),
                    (6000, "false", "state", "failed"), (1000, "true", "state", "connected")]:
            self.events.append(row)
            with self.subTest(event=row), self.assertRaises(ValueError):
                self.validate()
            self.events.pop()

    def test_prebroadcast_rejection_is_distinct_from_decode_failure(self):
        self.events.insert(1, (3000, "true", "refresh", "native"))
        self.events.extend([
            (6000, "true", "push_rejected",
             "trace_us=2000 source=3 changed=true refresh=None previous_us=Some(5959)"),
            (6001, "true", "state", "connecting"),
            (6001, "true", "unconnected", "source=3"),
            (6100, "true", "state", "connected"),
            (6200, "true", "push_rejected",
             "trace_us=2200 source=3 changed=false refresh=Some(2) previous_us=Some(5959)"),
        ])
        self.assertEqual(self.validate(), 0)

    def test_previous_push_survives_consecutive_rejections_and_reconnection(self):
        def rejected(at, prior):
            return (at, "true", "push_rejected",
                    f"trace_us={at - 4000} source=3 changed=true refresh=None previous_us={prior}")
        self.events.insert(3, rejected(4000, "None"))
        self.events.extend([rejected(6000, "Some(5959)"),
                            (6010, "true", "state", "disconnected"),
                            (6100, "true", "state", "connected"),
                            rejected(6200, "Some(5959)")])
        for prior in ("None", "Some(4900)", "Some(6000)", "Some(6200)", "Some(6300)"):
            self.events.append(rejected(6300, prior))
            with self.subTest(prior=prior), self.assertRaises(ValueError):
                self.validate()
            self.events.pop()
        self.events.append(rejected(6300, "Some(6201)"))
        self.assertEqual(self.validate(), 0)
        self.events.append(rejected(6300, "Some(6201)"))
        with self.assertRaises(ValueError):
            self.validate()

    def test_malformed_or_misattributed_offers_are_rejected(self):
        offer = "trace_us=2000 source=3 changed=true refresh=None previous_us=Some(5959)"
        for event, value in (("refresh", "wrong"), ("unconnected", "source=3"),
                             ("push_rejected", offer.replace("2000", "6000")),
                             ("push_rejected", offer.replace("5959", "6001")),
                             ("push_rejected", offer.replace("5959", "3999")),
                             ("push_rejected", offer.replace("source=3", "source=0")),
                             ("push_rejected", offer + " extra")):
            self.events.append((6000, "true", event, value))
            with self.subTest(value=value), self.assertRaises(ValueError):
                self.validate()
            self.events.pop()
        self.events.append((6000, "false", "push_rejected", offer))
        with self.assertRaises(ValueError):
            self.validate()
        self.events[-1:] = [(6000, "true", "state", "disconnected"),
                            (6000, "true", "push_rejected", offer)]
        with self.assertRaises(ValueError):
            self.validate()


if __name__ == "__main__":
    unittest.main()
