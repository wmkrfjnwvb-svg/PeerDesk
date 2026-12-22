//! 普通图只保留原生像素引用。确有同源恢复时才转 RGB，不改解码参考或原始画面。
use super::{Filter, Hint, Proof};
use crate::frame::Picture;

/// 一条有序解码队列独占。新会话、失去输出或证据中断都丢掉旧图。
#[derive(Default, Debug)]
pub(crate) enum Presentation {
    #[default]
    Empty,
    Native {
        id: u32,
        hint: Hint,
        picture: Picture,
    },
    Repair(Filter),
}

impl Presentation {
    pub(crate) fn show(
        &mut self,
        id: u32,
        key: bool,
        hint: Option<Hint>,
        picture: Picture,
    ) -> Picture {
        let previous = std::mem::take(self);
        let Some(hint) = hint else { return picture };
        if !matches!(
            picture,
            Picture::Rgb(_) | Picture::Nv12(_) | Picture::Gpu(_)
        ) {
            return picture;
        }
        if let Some(mut filter) = previous.resume(id, key, hint, &picture) {
            if let Ok(rgb) = picture.to_screen() {
                let shown = filter.present(id, key, Some(hint), &rgb);
                if filter.recovering() {
                    *self = Self::Repair(filter);
                    return Picture::Rgb(shown);
                }
            }
        }
        *self = Self::Native {
            id,
            hint,
            picture: picture.clone(),
        };
        picture
    }

    fn resume(self, id: u32, key: bool, hint: Hint, picture: &Picture) -> Option<Filter> {
        match self {
            Self::Empty => None,
            Self::Repair(filter) => Some(filter),
            Self::Native {
                id: old,
                hint: prior,
                picture: cached,
            } => {
                let Proof::Whole(span) = hint.proof else {
                    return None;
                };
                let age = id.checked_sub(old)?;
                if !key
                    || age == 0
                    || age > u32::from(span)
                    || prior.qp >= hint.qp
                    || picture.size() != cached.size()
                {
                    return None;
                }
                let mut filter = Filter::default();
                filter.present(old, false, Some(prior), &cached.to_screen().ok()?);
                Some(filter)
            }
        }
    }
}

impl Filter {
    fn recovering(&self) -> bool {
        self.anchor.as_ref().is_some_and(|old| {
            old.pixel_quality.is_some() || old.quality.iter().any(|q| q.reference_qp > q.qp)
        })
    }
}
