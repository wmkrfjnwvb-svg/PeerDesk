//! 编码耗时模型必须延后“完成编码”，不能只延后编码完成后的分片出发。
//! 此测试经实际会话记录检查任务完成时刻；不把模型时钟当成本机实际 CPU 性能。
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use peerdesk_core::record::{FrameClass, Recording};
use peerdesk_core::sim::Link;
use peerdesk_e2e::encode_time::{EncodeTime, Sampler};
use peerdesk_e2e::{run_recorded, Action, NetworkPlan, Phase, Scenario};

pub(crate) fn scenario() -> Scenario {
    let mut s = Scenario::fixed(
        "modeled-encode-completion",
        vec![Phase {
            action: Action::Idle,
            frames: 30,
        }],
    );
    s.width = 1440;
    s.height = 900;
    s.encode_time = EncodeTime::Openh264Office { median_us: 150_000 };
    s.network = NetworkPlan::Layout1(vec![(
        0,
        Link {
            rate_bps: Some(20_000_000),
            delay_us: 90_000,
            jitter_us: 3_000,
            ..Link::lan()
        },
    )]);
    s.trace = true;
    s
}

#[test]
fn modeled_encoding_publishes_completion_when_the_job_is_ready() {
    let s = scenario();
    let expected_ready = Sampler::new(s.encode_time, s.seed, 0).unwrap().next_us();
    assert_eq!(
        expected_ready, 112_650,
        "固定种子的模型首任务耗时改变，需重新审查时序用例"
    );
    let (o, bytes) = run_recorded(&s).unwrap();
    let r = Recording::parse(&bytes).unwrap();
    let (completed_at, first) = r
        .frames()
        .find(|(_, f)| f.class == FrameClass::Key)
        .unwrap();
    assert_eq!(completed_at, expected_ready,
        "会话把首关键帧在提交时当成已经完成；模型完成之前不能增加已完成帧、关键帧在途或 ACK 计时状态");
    assert_eq!(
        first.captured_ago_us,
        Some(expected_ready),
        "完成事件必须保留真正的采集时刻，不能借推迟采集起点改善首图指标"
    );
    assert!(
        o.first_picture_ms
            .is_some_and(|ms| ms > expected_ready as f64 / 1000.0),
        "真实像素首图必须经过模型编码完成以及网络传输"
    );
}
