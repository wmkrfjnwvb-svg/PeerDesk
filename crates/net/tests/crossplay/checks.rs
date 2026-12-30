//! 回环实验对照器的独立检查。只处理合成像素和虚拟时间，不建立连接。
use super::link::{Lane, Profile};
use super::scene::{identify, stamp, timeline, Scene, HEIGHT, WIDTH};
use peerdesk_core::screen::Screen;
use std::time::{Duration, Instant};

#[test]
fn ids_survive_half_size_and_reject_broken_complement() {
    for id in [0, 1, 72, 255, 256, 511] {
        let mut frame = Screen::new(WIDTH, HEIGHT, 0x999999);
        stamp(&mut frame, id);
        let small = frame.downscale(WIDTH / 2, HEIGHT / 2).unwrap();
        assert_eq!(identify(&small), Some(id));
        frame.fill(0, 0, WIDTH, 24, 0);
        assert_eq!(identify(&frame), None);
    }
}

#[test]
fn schedule_preserves_all_operations_and_video_changes_between_them() {
    for scene in [Scene::Switch, Scene::Scroll, Scene::Motion] {
        let plan = timeline(scene);
        let first: Vec<_> = plan.iter().filter(|s| s.subframe == 0).collect();
        assert_eq!(first.len(), 72);
        assert_eq!(first[24].offset_ms, 24 * 173);
        assert_eq!(first[25].offset_ms, 24 * 173 + 43);
        assert_eq!(first[71].offset_ms, 47 * 173 + 43);
        assert_eq!(plan.len() > 72, scene == Scene::Motion);
        assert!(plan.windows(2).all(|pair| pair[0].due() < pair[1].due()));
        for step in first {
            assert_eq!(scene.decode(&scene.input(step.op)), Some(step.op));
        }
    }
}

#[test]
fn rate_and_loss_act_on_whole_datagrams_and_only_in_their_own_lane() {
    let start = Instant::now();
    let mut lane = Lane::new(start);
    let arrival = start + Duration::from_secs(3);
    let one = lane
        .offer(Profile::Step, Some(start), arrival, 1200)
        .unwrap();
    let two = lane
        .offer(Profile::Step, Some(start), arrival, 1200)
        .unwrap();
    assert_eq!(one - arrival, Duration::from_micros(24_800));
    assert_eq!(two - one, Duration::from_micros(4_800));
    let mut other = Lane::new(start);
    for n in 1..=101 {
        let at = start + Duration::from_millis(n * 10);
        let result = other.offer(Profile::Loss, Some(start), at, 1200);
        assert_eq!(result.is_none(), n == 100);
    }
    assert_eq!(other.lost, 1);
    assert_eq!(lane.lost, 0);
}
