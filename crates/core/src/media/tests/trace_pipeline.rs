//! 对照接收报告、链路实际交付和整帧结算。观察本身不应移动丢包序列。
use super::*;
use crate::sim::{Link, Net};
use crate::trace::network::{self, Observer, Row};
use crate::trace::TraceId;
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct Journal(RefCell<Vec<(&'static str, String)>>);

impl Observer for Journal {
    fn clock(&self, _: Time) {}
    fn record(&self, r: Row<'_>) {
        self.0.borrow_mut().push((r.label, r.detail.to_owned()));
    }
}

fn simulated_link() -> (Time, u32, u64) {
    let mut net = Net::new(5);
    net.set_link(
        0,
        1,
        Link {
            rate_bps: Some(8_000_000),
            max_queue_us: 0,
            delay_us: 25_000,
            ..Link::ideal()
        },
    );
    let send = network::call("first_send");
    net.send(0, 1, 1194, 4128);
    net.send(0, 1, 1200, 4129);
    net.set_link(
        0,
        1,
        Link {
            loss_permille: 1000,
            ..Link::ideal()
        },
    );
    net.send(0, 1, 1194, 4130);
    assert_eq!(net.stats().lost, 1);
    let event = net.pop().unwrap();
    assert!(net.pop().is_none());
    assert_eq!(net.stats().queue_dropped, 1);
    (
        send.returning(event.at),
        event.payload,
        net.rng().next_u64(),
    )
}

#[test]
fn a_queue_drop_and_a_random_loss_have_distinct_causes_and_tracing_preserves_draws() {
    let journal = Rc::new(Journal::default());
    let expected = simulated_link();
    assert_eq!((expected.0, expected.1), (Time(26_194), 4128));
    let actual = network::observe(TraceId(5), journal.clone(), simulated_link);
    assert_eq!(actual, expected);
    let rows = journal.0.borrow();
    let names = rows.iter().map(|r| r.0).collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "first_send",
            "sim.link",
            "sim.draw",
            "sim.queue",
            "sim.schedule",
            "sim.link",
            "sim.draw",
            "sim.queue",
            "sim.link",
            "sim.draw",
            "first_send"
        ]
    );
    assert!(rows[3].1.contains("wait_us=0 max_us=0 drop=false"));
    assert!(rows[7].1.contains("wait_us=1194 max_us=0 drop=true"));
    assert!(rows[9].1.ends_with("hit=true"));
    assert_eq!(rows[10].1, format!("return={:?}", actual.0));
}

#[test]
fn received_fragments_change_measurement_but_do_not_confirm_a_reference() {
    let journal = Rc::new(Journal::default());
    network::observe(TraceId(8), journal.clone(), || {
        activity::rgb_across_path_change(true);
    });
    let rows = journal.0.borrow();
    for name in ["flight.expiry", "probe.check", "history.resolve"] {
        assert!(rows.iter().any(|r| r.0 == name), "missing {name}");
    }
}

#[test]
fn a_receipt_can_price_part_of_a_burst_without_refreshing_the_full_rate() {
    let run = |track| {
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        tx.set_profile(Profile::WIRELESS);
        if track {
            tx.observe_delivery();
        }
        let report = |recv_bytes_per_s| Feedback {
            recv_bytes_per_s,
            ..Feedback::default()
        };
        tx.on_feedback(Time(1), &report(100_000));
        tx.on_feedback(Time(2_000_010), &report(25_000));
        let job = tx.start_frame(Time(2_000_011), 50_000);
        (job.rate_stale, job.rate_bps, job.budget, job.burst_limit)
    };
    let journal = Rc::new(Journal::default());
    let actual = network::observe(TraceId(5), journal.clone(), || run(true));
    assert_eq!(actual, run(false));
    assert!(actual.0);
    let rows = journal.0.borrow();
    let last = |name| rows.iter().rev().find(|v| v.0 == name).unwrap().1.as_str();
    assert!(last("rate.receipt").ends_with("qualified=false"));
    let budget = last("rate.budget");
    assert!(budget.contains("receipt_us=Some(2000010)"));
    assert!(budget.contains("rate_age_us=Some(2000010)"));
    assert!(budget.contains("change_bytes=Some(3996)"), "{budget}");
}

#[test]
fn admission_trace_identifies_when_only_a_request_keeps_a_frame_charged() {
    use super::activity::{awaiting_receipt, report};

    let journal = Rc::new(Journal::default());
    let mut tx = awaiting_receipt();
    report(&mut tx, Time(10_000), &[(1, PROGRESS | 2)]);
    report(&mut tx, Time(90_000), &[(1, PROGRESS | 2), (1, 3)]);
    report(&mut tx, Time(120_000), &[(1, 4)]);
    network::observe(TraceId(12), journal.clone(), || {
        for (at, expected) in [
            (159_999, tx.in_flight()),
            (160_000, tx.in_flight()),
            (240_000, 0),
        ] {
            assert_eq!(tx.admission(Time(at)).recent_bytes, expected);
        }
    });
    let rows = journal.0.borrow();
    let charges = rows
        .iter()
        .filter(|r| r.0 == "flight.admission")
        .map(|r| r.1.as_str())
        .collect::<Vec<_>>();
    assert_eq!(charges.len(), 3);
    assert!(charges[0].contains("request_only=false"));
    assert!(charges[1].contains("request_only=true"));
    assert!(charges[1].contains("progress_us=Some(10000) request_us=Some(90000)"));
    assert!(charges[2].contains("request_only=false"));
    assert!(charges[2].contains("charged_bytes=0"));
}

#[test]
fn a_repair_trace_reports_the_actual_shortened_service_window() {
    for (confirmed, window_us) in [(true, 24_891), (false, 40_000)] {
        let log = Rc::new(Journal::default());
        let allowance = network::observe(TraceId(42), log.clone(), || {
            let mut tx = lifecycle::tail_sender(confirmed);
            tx.cfg.deadline_us = 60_000;
            tx.on_feedback_datagram(Time(236_072), &lifecycle::advancing_report())
                .unwrap();
            tx.rate_bps() * window_us / 8_000_000
        });
        let rows = log.0.borrow();
        let entry = rows.iter().find(|r| r.0 == "repair.window").unwrap();
        assert!(entry.1.contains(&format!("tail={confirmed}")));
        assert!(entry.1.contains("queue_us=4109"));
        assert!(entry.1.contains("deadline_us=60000"));
        assert!(entry.1.contains(&format!("allowance_bytes={allowance}")));
    }
}
