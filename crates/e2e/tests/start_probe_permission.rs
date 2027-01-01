//! 启动探测先经过首Key与丢包许可；逐包容量采样仍保留。
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use peerdesk_core::record::{MeasureVerdict, Recording};
use peerdesk_e2e::{run_recorded, world::World};
use std::path::Path;

#[test]
fn start_probe_waits_for_key_delivery_and_the_observed_loss_policy() {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/ms144/worlds/4470478e18e2e176.world");
    let mut w = World::load(&file).unwrap();
    // 仅保留真实回归world开头半秒；网络/随机流/画面不变，不重跑整场。
    w.scenario.phases.truncate(1);
    w.scenario.phases[0].frames = 15;
    // 清晰起步在首帧确认前就有速率结论，这里核对的是没有它（旧对端）时的等待次序
    w.scenario.sharp_start = false;
    let (o, bytes) = run_recorded(&w.scenario).unwrap();
    assert!(
        o.first_picture_ms.is_some() && o.bad == 0,
        "首Key必须真正传输/解码/显示"
    );
    let record = Recording::parse(&bytes).unwrap();
    let measured = record
        .measures()
        .find(|(_, m)| !m.probe && m.id == 1)
        .unwrap();
    assert_eq!(measured.1.verdict, MeasureVerdict::AtLeast);
    assert!(
        measured.1.lost > 0 && measured.1.capacity_after_bps > measured.1.capacity_before_bps,
        "有丢失但有效的真实逐包下界必须已采纳，不能靠丢弃测量禁用探测"
    );
    let ack = record.feedbacks().find(|(_, f)| f.floor >= 1).unwrap();
    assert!(measured.0 < ack.0, "用例必须真的在首Key ACK之前取得测量");
    assert!(
        ack.1.loss_permille > 0,
        "随后的真实丢包ACK必须触发原有等待期保护"
    );
    let first_probe = record
        .measures()
        .filter(|(_, m)| m.probe)
        .filter_map(|(at, m)| m.first_send_ago_us.map(|ago| at.saturating_sub(ago)))
        .min();
    assert!(first_probe.is_none(),
        "首Key未确认时不能发真实probe；随后丢包应取消尚未开始的探测：probe_send={first_probe:?}us，首图={:?}ms，ACK={}us/loss={}‰",
        o.first_picture_ms, ack.0, ack.1.loss_permille);
}
