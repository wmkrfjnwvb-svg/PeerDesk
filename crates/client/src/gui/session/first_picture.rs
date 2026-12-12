//! 观看端本机的首次提交。时钟不出本机，画面编号只计交给这个窗口的解码输出。
//! 音视频会话的解码确认、egui 提交、显卡呈现是不同的事件。
use std::time::Instant;

#[derive(Default, Debug)]
pub(super) struct FirstPicture {
    requested: Option<Instant>,
    connected: Option<Instant>,
    first: Option<Instant>,
    latest: Option<Instant>,
    ordinal: u64,
}

/// 与帧槽中被选中的画面一起交给界面，新图替换时必须同时替换此记录。
#[derive(Clone, Copy, Debug)]
pub(in crate::gui) struct Selection {
    requested: Option<Instant>,
    connected: Instant,
    first: Instant,
    latest: Instant,
    taken: Instant,
    ordinal: u64,
}

impl FirstPicture {
    pub(super) fn requested(at: Instant) -> Self {
        Self {
            requested: Some(at),
            ..Self::default()
        }
    }

    pub(super) fn connect(&mut self, at: Instant) {
        // 一个手柄可能先走中继再升级直连。第二次握手没有新的用户请求。
        let requested = if self.connected.is_none() {
            self.requested
        } else {
            None
        };
        *self = Self {
            requested,
            connected: Some(at),
            ..Self::default()
        };
    }

    pub(super) fn receive(&mut self, at: Instant) {
        if self.connected.is_some() {
            self.first.get_or_insert(at);
            self.latest = Some(at);
            self.ordinal = self.ordinal.saturating_add(1);
        }
    }

    pub(super) fn select(&self, taken: Instant) -> Option<Selection> {
        Some(Selection {
            requested: self.requested,
            connected: self.connected?,
            first: self.first?,
            latest: self.latest?,
            taken,
            ordinal: self.ordinal,
        })
    }

    pub(super) fn finish(&mut self) {
        *self = Self::default();
    }
}

impl Selection {
    pub(in crate::gui) fn summary(self, connection: u64, submitted: Instant) -> String {
        let us = |end: Instant, start| end.saturating_duration_since(start).as_micros();
        let visit = self.requested.map_or_else(
            || "换路或重连".to_owned(),
            |at| {
                format!(
                    "启动至握手 {}，启动至提交 {}",
                    us(self.connected, at),
                    us(submitted, at)
                )
            },
        );
        format!(
            "观看端首幅提交（微秒） 连接 {connection}，{visit}，握手至首幅解码交付 {}，选用第 {} 幅，首幅至选中帧交付 {}，帧槽等待 {}，取到至提交 {}，握手至提交 {}",
            us(self.first, self.connected), self.ordinal, us(self.latest, self.first),
            us(self.taken, self.latest), us(submitted, self.taken), us(submitted, self.connected),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn selection_belongs_to_the_submitted_picture_even_if_a_newer_one_arrives() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut trace = FirstPicture::requested(start);
        trace.connect(at(100));
        assert!(trace.select(at(101)).is_none());
        trace.receive(at(200));
        trace.receive(at(210));
        let selected = trace.select(at(230)).unwrap();
        trace.receive(at(240));
        let line = selected.summary(1, at(260));
        for part in [
            "启动至握手 100000",
            "启动至提交 260000",
            "握手至首幅解码交付 100000",
            "选用第 2 幅",
            "首幅至选中帧交付 10000",
            "帧槽等待 20000",
            "取到至提交 30000",
            "握手至提交 160000",
        ] {
            assert!(line.contains(part), "{line}");
        }
        trace.finish();
        trace.receive(at(270));
        assert!(trace.select(at(280)).is_none());
    }

    #[test]
    fn interrupted_handshake_has_no_inherited_visit_or_pixels() {
        let now = Instant::now();
        let mut trace = FirstPicture::requested(now);
        trace.connect(now);
        trace.receive(now);
        trace.connect(now);
        assert!(trace.select(now).is_none());
        trace.receive(now);
        let line = trace.select(now).unwrap().summary(2, now);
        assert!(line.contains("连接 2，换路或重连"));
        assert!(!line.contains("启动至"));
        assert!(line.contains("选用第 1 幅"));
    }
}
