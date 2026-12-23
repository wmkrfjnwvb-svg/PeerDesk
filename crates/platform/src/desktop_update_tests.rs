//! 校验移动和重绘的顺序，以及不能安全复用前帧的边界。
#![allow(clippy::unwrap_used)]
use crate::{
    desktop_update::{Update, LIMIT},
    pixel::bgra_to_screen,
};
use peerdesk_core::screen::Screen;

fn before() -> Screen {
    Screen::from_pixels(4, 3, (1..=12).collect()).unwrap()
}

#[test]
fn vertical_scroll_uses_previous_screen_then_paints_over_moves() {
    let plan = Update::plan(
        (4, 3),
        [((0, 1), [0, 0, 4, 2])].into_iter(),
        [[0, 2, 4, 3], [3, 0, 4, 1]].into_iter(),
    )
    .unwrap();
    assert_eq!((plan.moved_pixels, plan.dirty_pixels), (8, 5));
    assert!(!plan.gpu_partial());
    assert_eq!(plan.copies(true).count(), 2);
    assert_eq!(plan.copies(false).count(), 3);
    let old = before();
    let mut mapped = vec![0xee; 56];
    mapped[12..16].copy_from_slice(&[1, 2, 3, 4]);
    mapped[40..56].copy_from_slice(&[9, 8, 7, 6].repeat(4));
    let output = plan
        .rebuild(&old, Some(Screen::new(4, 3, 0x777777)), &mapped, 20)
        .unwrap();
    assert_eq!(
        output.pixels(),
        &[5, 6, 7, 0x030201, 9, 10, 11, 12, 0x070809, 0x070809, 0x070809, 0x070809]
    );
    assert_eq!(old.pixels(), before().pixels());
}

#[test]
fn move_only_reads_from_one_snapshot_even_if_sources_were_overwritten() {
    let plan = Update::plan(
        (4, 3),
        [((2, 0), [0, 0, 2, 1]), ((0, 0), [2, 0, 4, 1])].into_iter(),
        [].into_iter(),
    )
    .unwrap();
    assert!(plan.gpu_partial());
    assert_eq!(plan.copies(true).count(), 0);
    let result = plan
        .rebuild(&before(), Some(Screen::new(3, 4, 55)), &[], 0)
        .unwrap();
    assert_eq!(result.pixels(), &[3, 4, 1, 2, 5, 6, 7, 8, 9, 10, 11, 12]);
    let one = Update::plan((4, 3), [((0, 1), [1, 1, 3, 2])].into_iter(), [].into_iter()).unwrap();
    assert_eq!(
        one.rebuild(&before(), None, &[], 0).unwrap().pixels(),
        &[1, 2, 3, 4, 5, 5, 6, 8, 9, 10, 11, 12]
    );
}

#[test]
fn dirty_only_matches_full_bgra_and_rejects_bad_buffers() {
    let plan = Update::plan((4, 3), [].into_iter(), [[2, 1, 4, 3]].into_iter()).unwrap();
    let mut data = (1u32..=12).flat_map(u32::to_le_bytes).collect::<Vec<_>>();
    data[24..32].fill(99);
    data[40..48].fill(11);
    let reference = bgra_to_screen(None, 4, 3, &data, 16).unwrap();
    let old = before();
    assert_eq!(
        plan.rebuild(&old, None, &data, 16).unwrap().pixels(),
        reference.pixels()
    );
    assert!(plan
        .rebuild(&Screen::new(3, 4, 0), None, &data, 16)
        .is_none());
    for pitch in [0, 15, 17, usize::MAX] {
        assert!(plan.rebuild(&old, None, &data, pitch).is_none());
    }
    assert!(plan.rebuild(&old, None, &data[..47], 16).is_none());
}

#[test]
fn unsafe_or_expensive_plans_fall_back_to_full_copy() {
    let empty = || [].into_iter();
    assert!(Update::plan((4, 3), empty(), [].into_iter()).is_none());
    for r in [
        [0, 0, 4, 2],
        [-1, 0, 1, 1],
        [0, -1, 1, 1],
        [3, 0, 5, 1],
        [0, 2, 1, 4],
        [0, 0, 0, 1],
        [0, 1, 1, 1],
    ] {
        assert!(Update::plan((4, 3), empty(), [r].into_iter()).is_none());
    }
    for src in [(3, 0), (0, 3), (-1, 0), (0, -1), (i32::MAX, 0)] {
        assert!(Update::plan((4, 3), [(src, [0, 1, 2, 2])].into_iter(), [].into_iter()).is_none());
    }
    let overlap = [((0, 0), [0, 0, 2, 1]), ((0, 1), [1, 0, 3, 1])];
    assert!(Update::plan((4, 3), overlap.into_iter(), [].into_iter()).is_none());
    assert!(Update::plan((40, 40), empty(), [[0, 0, 1, 1]; LIMIT + 1].into_iter()).is_none());
    assert!(Update::plan((40, 40), empty(), [[0, 0, 1, 1]; LIMIT].into_iter()).is_some());
    assert!(Update::plan(
        (65535, 65535),
        empty(),
        [[65534, 65534, 65535, 65535]].into_iter()
    )
    .is_some());
}
