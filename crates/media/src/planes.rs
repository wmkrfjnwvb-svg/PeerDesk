//! 编码器独占一份 I420 缓冲。只有同一幅不可变的共享画面和同一目标尺寸可以复用内容。
use crate::{color, even_pixels, micros_since, Error, Screen};
use std::sync::{Arc, Weak};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) enum Rgb<'a> {
    Shared(&'a Arc<Screen>),
    Borrowed(&'a Screen),
}

impl<'a> Rgb<'a> {
    pub(super) fn screen(self) -> &'a Screen {
        match self {
            Self::Shared(frame) => frame,
            Self::Borrowed(screen) => screen,
        }
    }

    fn shared(self) -> Option<&'a Arc<Screen>> {
        match self {
            Self::Shared(frame) => Some(frame),
            Self::Borrowed(_) => None,
        }
    }
}

struct Prepared {
    // 不延长像素生命周期。释放后即使地址再用也不会命中。
    source: Weak<Screen>,
    target: (u16, u16),
    coded: (usize, usize),
}

impl Prepared {
    fn hit(&self, source: Rgb<'_>, target: (u16, u16)) -> Option<(usize, usize)> {
        let current = source.shared()?;
        (self.target == target && Arc::ptr_eq(current, &self.source.upgrade()?))
            .then_some(self.coded)
    }
}

#[derive(Default)]
pub(super) struct Planes {
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    last: Option<Prepared>,
}

impl Planes {
    pub(super) fn slices(&self) -> (&[u8], &[u8], &[u8]) {
        (&self.y, &self.u, &self.v)
    }

    /// 色度平面的像素数是亮度的四分之一。按整行宏块复制，末行可以不满 16 像素。
    pub(super) fn reveal(&mut self, source: &Self, begin: usize, end: usize) {
        for (dst, src, span) in [
            (&mut self.y, &source.y, begin..end),
            (&mut self.u, &source.u, begin / 4..end / 4),
            (&mut self.v, &source.v, begin / 4..end / 4),
        ] {
            if let Some((out, pixels)) = dst.get_mut(span.clone()).zip(src.get(span)) {
                out.copy_from_slice(pixels);
            }
        }
    }

    pub(super) fn readback(&mut self, nv12: &[u8], w: usize, h: usize) {
        self.last = None;
        color::nv12_to_i420(nv12, w, h, &mut self.y, &mut self.u, &mut self.v);
    }

    pub(super) fn prepare(
        &mut self,
        source: Rgb<'_>,
        target: (u16, u16),
    ) -> Result<Preparation, Error> {
        if let Some(coded) = self.last.as_ref().and_then(|last| last.hit(source, target)) {
            return Ok(Preparation {
                coded,
                scale_us: 0,
                total_us: 0,
            });
        }
        let started = Instant::now();
        let screen = source.screen();
        let scaled;
        let (rgb, scale_us) = if target == (screen.width(), screen.height()) {
            (screen, 0)
        } else {
            scaled = screen.downscale(target.0, target.1)?;
            (&scaled, micros_since(started))
        };
        let (w, h, pixels) = even_pixels(rgb);
        color::rgb_to_i420(&pixels, w, &mut self.y, &mut self.u, &mut self.v);
        let coded = (w, h);
        self.last = source.shared().map(|frame| Prepared {
            source: Arc::downgrade(frame),
            target,
            coded,
        });
        Ok(Preparation {
            coded,
            scale_us,
            total_us: micros_since(started),
        })
    }
}

pub(super) struct Preparation {
    pub coded: (usize, usize),
    pub scale_us: u64,
    pub total_us: u64,
}
