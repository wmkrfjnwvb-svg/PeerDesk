//! 理想显示器每拍取最新可用画面。同刻按实际交付先后顺序，末尾不补拍。
#[derive(Debug, Copy, Clone)]
pub(super) struct Picture {
    pub at: u64,
    pub id: u32,
    pub captured: u64,
    pub psnr: f64,
}

pub(super) fn sample(shown: &[Picture], hz: u32, end: u64) -> Vec<(u64, Picture)> {
    let mut pending = shown.iter().copied().peekable();
    let mut picks = Vec::new();
    for t in (0_u64..)
        .map(|i| i * 1_000_000 / u64::from(hz))
        .take_while(|t| *t < end)
    {
        let mut latest = None;
        while pending.peek().is_some_and(|p| p.at <= t) {
            latest = pending.next();
        }
        if let Some(picture) = latest {
            picks.push((t, picture));
        }
    }
    picks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic(at: u64, id: u32) -> Picture {
        Picture {
            at,
            id,
            captured: 0,
            psnr: 32.0,
        }
    }

    #[test]
    fn coalesces_and_never_shows_future_or_repeated_frames() {
        let shown = [
            pic(10, 1),
            pic(16_666, 2),
            pic(16_666, 3),
            pic(33_334, 4),
            pic(99_999, 5),
        ];
        let picks = sample(&shown, 60, 100_000);
        let ids: Vec<_> = picks.iter().map(|(at, p)| (*at, p.id)).collect();
        assert_eq!(ids, [(16_666, 3), (50_000, 4)]);
        assert!(sample(&[], 360, 100_000).is_empty());
    }
}
