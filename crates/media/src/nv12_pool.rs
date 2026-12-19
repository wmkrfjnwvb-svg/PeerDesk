//! VideoToolbox 回读后的内存画面，和系统像素缓冲的锁及生命周期无关。

use std::sync::Arc;

use peerdesk_core::{frame::Nv12, Error};

// 窗口最新画面、等待上传和正在解码各一帧。忙时正常分配，不等界面、不扩池。
const MAX_FRAMES: usize = 3;

#[derive(Default)]
pub(crate) struct Nv12Pool {
    frames: Vec<Arc<Nv12>>,
}

impl Nv12Pool {
    pub(crate) fn configured(value: Option<&std::ffi::OsStr>) -> Option<Self> {
        value.is_some_and(|v| v == "1").then(Self::default)
    }

    pub(crate) fn copy(
        &mut self,
        size: (u16, u16),
        y: (&[u8], usize),
        uv: (&[u8], usize),
    ) -> Result<Arc<Nv12>, Error> {
        let (w, h) = (size.0 & !1, size.1 & !1);
        self.frames.retain(|f| (f.width(), f.height()) == (w, h));
        for frame in &mut self.frames {
            // 只有池独占时才写。界面或其它线程仍持有的旧帧保持不变。
            if let Some(pixels) = Arc::get_mut(frame) {
                pixels.replace_planes(y, uv);
                return Ok(Arc::clone(frame));
            }
        }
        let frame = Arc::new(Nv12::from_planes(w, h, y.0, y.1, uv.0, uv.1)?);
        if self.frames.len() < MAX_FRAMES {
            self.frames.push(Arc::clone(&frame));
        }
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_requires_explicit_opt_in() {
        for value in [None, Some("0"), Some("true")] {
            assert!(Nv12Pool::configured(value.map(std::ffi::OsStr::new)).is_none());
        }
        assert!(Nv12Pool::configured(Some(std::ffi::OsStr::new("1"))).is_some());
    }

    #[test]
    fn released_pixels_are_reused_but_shown_frames_are_immutable() {
        let mut pool = Nv12Pool::default();
        let copy = |pool: &mut Nv12Pool, value| {
            pool.copy((4, 2), (&[value; 8], 4), (&[128; 4], 4)).unwrap()
        };
        let shown = copy(&mut pool, 42);
        let next = copy(&mut pool, 101);
        let pixels = next.data().as_ptr();
        let retained = Arc::downgrade(&next);
        drop(next);
        assert!(retained.upgrade().is_some(), "已释放的画面应留给下一帧");
        drop(retained);
        let replacement = copy(&mut pool, 201);
        assert_eq!(replacement.data().as_ptr(), pixels);
        assert_eq!(replacement.planes(), (&[201; 8][..], &[128; 4][..]));
        assert_eq!(shown.planes(), (&[42; 8][..], &[128; 4][..]));
    }

    #[test]
    fn changing_size_releases_cached_frames_without_invalidating_readers() {
        let mut pool = Nv12Pool::default();
        let frames: Vec<_> = (1..=4)
            .map(|value| pool.copy((2, 2), (&[value; 4], 2), (&[128; 2], 2)).unwrap())
            .collect();
        assert_eq!(
            frames.iter().filter(|f| Arc::strong_count(f) > 1).count(),
            3
        );
        let resized = pool.copy((5, 3), (&[7; 8], 4), (&[51; 4], 4)).unwrap();
        assert_eq!((resized.width(), resized.height()), (4, 2));
        for (frame, value) in frames.iter().zip(1..=4) {
            assert_eq!(Arc::strong_count(frame), 1);
            assert_eq!(frame.planes().0, &[value; 4]);
        }
        assert!(pool.copy((1, 2), (&[], 0), (&[], 0)).is_err());
    }

    #[test]
    fn recycled_luma_and_chroma_match_fresh_copies_with_padding_and_short_planes() {
        let mut pool = Nv12Pool::default();
        let y = [
            1, 2, 3, 4, 99, 99, 5, 6, 7, 8, 99, 99, 9, 10, 11, 12, 99, 99, 13, 14, 15, 16,
        ];
        let uv = [20, 30, 40, 50, 99, 60, 70, 80, 90];
        for (y, uv) in [(&y[..], &uv[..]), (&y[..7], &uv[..2]), (&[][..], &[][..])] {
            let actual = pool.copy((4, 4), (y, 6), (uv, 5)).unwrap();
            let expected = Nv12::from_planes(4, 4, y, 6, uv, 5).unwrap();
            assert_eq!(*actual, expected);
        }
    }
}
