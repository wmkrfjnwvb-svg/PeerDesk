//! 序号只对一次握手有效。跨连接只使用内核的完整输出身份匹配，
//! 不向界面泄露名称或身份摘要，不把缺失的屏幕替换为另一块屏。
use peerdesk_net::{
    monitors::{choose, Monitor},
    NetError,
};

#[derive(Debug, Default)]
pub(super) struct Screens {
    selected: Option<Monitor>,
    offered: Vec<Monitor>,
}

impl Screens {
    pub(super) fn clear(&mut self) {
        self.offered.clear();
    }

    pub(super) fn accept(&mut self, list: &[Monitor], default: u8) -> Result<u8, NetError> {
        self.clear();
        let index = if self.selected.is_some() {
            choose(list, self.selected)?
        } else {
            default
        };
        if !list.is_empty() {
            let selected = list
                .get(usize::from(index))
                .copied()
                .ok_or(NetError::Protocol("显示器序号越界"))?;
            // 首次选择也不能保留歧义，否则随后自动换路可能串屏。
            choose(list, Some(selected))?;
            self.selected = Some(selected);
            self.offered.extend_from_slice(list);
        }
        Ok(index)
    }

    pub(super) fn requested(&self, index: i32) -> Option<Monitor> {
        let target = *self.offered.get(usize::try_from(index).ok()?)?;
        if self.selected == Some(target) || choose(&self.offered, Some(target)).is_err() {
            return None;
        }
        Some(target)
    }

    pub(super) fn reserve(&mut self, target: Monitor) {
        self.selected = Some(target);
        self.clear();
    }
}

pub(crate) fn json(list: &[Monitor]) -> String {
    list.iter()
        .map(|m| {
            format!(
                r#"{{"x":{},"y":{},"width":{},"height":{}}}"#,
                m.x, m.y, m.width, m.height
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unplug_replacement_and_ambiguous_targets_never_fall_back() {
        let mut screens = Screens::default();
        let a = Monitor::new("a", 0, 0, 800, 600, 1.);
        let b = Monitor::new("b", -800, 0, 800, 600, 1.);
        let c = Monitor::new("c", -800, 0, 800, 600, 1.);
        assert!(screens.accept(&[a, b], 2).is_err());
        assert!(screens.accept(&[a, a], 0).is_err());
        assert_eq!(screens.accept(&[a, b, b], 0).unwrap(), 0);
        assert!(screens.requested(1).is_none());
        assert_eq!(screens.accept(&[a, b], 0).unwrap(), 0);
        screens.reserve(screens.requested(1).unwrap());
        assert!(screens.requested(0).is_none());
        assert!(screens.accept(&[], 0).is_err());
        assert!(screens.accept(&[a, c], 0).is_err());
        assert!(screens.accept(&[b, b], 0).is_err());
        assert_eq!(screens.accept(&[b, a], 1).unwrap(), 0);
        screens.clear();
        assert!(screens.requested(1).is_none());
    }
}
