#![allow(clippy::unwrap_used)]

use super::*;

const WIDTH: usize = 320;
const HEIGHT: usize = 240;

fn screen(probe: &TextProbe, phase: TextPhase) -> Vec<u8> {
    let mut pixels = vec![0x0001_0203; WIDTH * HEIGHT];
    probe.render(phase, &mut pixels).unwrap();
    assert!(pixels.iter().take(48 * WIDTH).all(|&p| p == 0x0001_0203));
    pixels
        .into_iter()
        .map(|p| u8::try_from(p & 255).unwrap())
        .collect()
}

#[test]
fn uncompressed_baseline_and_scroll_preserve_the_actual_pixels() {
    let probe = TextProbe::new(320, 240, 0).unwrap();
    for scroll_px in [0, 1, 23, 24, 25, u32::MAX] {
        let phase = TextPhase {
            revision: 0,
            scroll_px,
        };
        let score = probe.score(phase, &screen(&probe, phase)).unwrap();
        assert_eq!(score.rows.len(), 6);
        assert_eq!(score.chars, 6 * 19);
        assert_eq!(score.critical_digits, 6 * 8);
        assert_eq!(score.critical_errors, 0);
        assert_eq!(score.psnr_db, 99.0);
        assert!((score.ssim - 1.0).abs() < 1e-10);
        assert_eq!(score.edge_mse, 0.0);
        // A classifier tie on an original glyph is retained as a rejection.
        assert_eq!(score.edits, score.unknown);
        for row in score.rows {
            assert!(row.y >= TOP && row.y + 22 <= TOP + PANEL_HEIGHT);
            assert_eq!(row.recognized.chars().count(), 19);
        }
    }
}

#[test]
fn a_sharp_old_amount_cannot_pass_as_a_new_one() {
    let probe = TextProbe::new(320, 240, 1).unwrap();
    let old = TextPhase::default();
    let new = TextPhase { revision: 1, ..old };
    let screen = screen(&probe, old);
    let original = probe.score(old, &screen).unwrap();
    let stale = probe.score(new, &screen).unwrap();
    assert!(stale.critical_errors > 0);
    assert!(stale.edits > original.edits);
    assert!(stale.psnr_db < original.psnr_db);
    assert!(stale.ssim < original.ssim);
    assert!(stale.edge_mse > 0.0);
    for (a, b) in stale.rows.iter().zip(original.rows) {
        assert_eq!(a.recognized, b.recognized);
        assert_ne!(a.expected, b.expected);
    }
}

#[test]
fn no_picture_and_blank_picture_are_distinct_and_both_fail() {
    let probe = TextProbe::new(320, 240, 2).unwrap();
    let phase = TextPhase::default();
    let missing = probe.missing(phase).unwrap();
    assert!(missing.psnr_db.is_nan() && missing.ssim.is_nan() && missing.edge_mse.is_nan());
    let blank = probe.score(phase, &vec![255; WIDTH * HEIGHT]).unwrap();
    assert!(blank.psnr_db.is_finite() && blank.ssim.is_finite() && blank.edge_mse.is_finite());
    for sample in [missing, blank] {
        assert_eq!(sample.chars, sample.unknown);
        assert_eq!(sample.chars, sample.edits);
        assert_eq!(sample.critical_digits, sample.critical_errors);
        let mut csv = Vec::new();
        sample.write_rows(&mut csv, "world,500000").unwrap();
        let output = String::from_utf8(csv).unwrap();
        assert_eq!(output.lines().count(), 6);
        for row in output.lines() {
            assert!(row.starts_with("world,500000,"));
            assert_eq!(
                row.split(',').count(),
                2 + TextScore::ROW_HEADER.split(',').count()
            );
        }
    }
}

#[test]
fn rejects_invalid_buffers_and_counts_characters_not_bytes() {
    assert!(TextProbe::new(319, 240, 0).is_err());
    let probe = TextProbe::new(320, 240, 0).unwrap();
    assert!(probe.render(TextPhase::default(), &mut []).is_err());
    assert!(probe.score(TextPhase::default(), &[]).is_err());
    assert_eq!(score::edit_distance("订单支付", "订单支"), 1);
    assert_eq!(score::edit_distance("未末", "末未"), 2);
    assert_eq!(score::edit_distance("金额101", "金额0101"), 1);
    assert_eq!(score::edit_distance("口令1234", ""), 6);
}
