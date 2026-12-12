//! 被控端同时服务哪些连接（不碰网络，可测试）。
//!
//! 规则（产品负责人 12-06：终端、文件各走各的连接，不挤画面的流量）：
//! - 一次只服务一个控制端（按设备指纹认）。别的控制端连上来排队，等这个控制端的连接全断了再服务。
//! - 同一个控制端最多同时有三条连接：画面一条、终端一条、文件一条（按握手时说的用途分位置）。
//! - 同一个位置上来了新连接（中继升级直连、网络变了重连），旧的那条结束，不等它超时。
//! - 这个控制端最后一条连接结束时，才算“会话结束”（界面回到等待连接）；被新连接替换掉的不算。

use peerdesk_core::proto::Purpose;

/// 一条连接占的位置：画面、或某一种不要画面的用途。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// 要画面（含键鼠、声音、剪贴板）。
    Picture,
    /// 不要画面，只要这些用途（终端、文件……）。
    Quiet(Purpose),
}

impl Slot {
    /// 握手时控制端说的用途占哪个位置。
    #[must_use]
    pub const fn of(purpose: Purpose) -> Self {
        if purpose.picture() {
            Slot::Picture
        } else {
            Slot::Quiet(purpose)
        }
    }
}

/// 新连接到了以后怎么办。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrive {
    /// 服务它，它是这个控制端的第一条连接（界面显示“有人连上来”）。编号用来认这条连接。
    First(u64),
    /// 服务它，这个控制端已经有别的连接在用。
    Joined(u64),
    /// 别的控制端正在用：排队。
    Wait,
}

/// 一条连接结束以后怎么办。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gone {
    /// 被同一位置上的新连接替换掉了：不报告。
    Replaced,
    /// 这个控制端还有别的连接在用：不报告。
    StillUsed,
    /// 这个控制端最后一条连接：报告会话结束，开始服务排队的控制端。
    Last,
    /// 不认识的编号（已经结束过）：什么都不做。
    Unknown,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    id: u64,
    /// 握手读到用途以后才有。
    slot: Option<Slot>,
    replaced: bool,
}

/// 被控端现在服务的控制端和它的连接。
#[derive(Debug, Default)]
pub struct Slots {
    active: Option<[u8; 32]>,
    entries: Vec<Entry>,
    next: u64,
}

impl Slots {
    /// 设备指纹是 `who` 的控制端连上来一条连接。
    pub fn arrive(&mut self, who: [u8; 32]) -> Arrive {
        match self.active {
            Some(active) if active != who => Arrive::Wait,
            Some(_) => Arrive::Joined(self.add()),
            None => {
                self.active = Some(who);
                Arrive::First(self.add())
            }
        }
    }

    fn add(&mut self) -> u64 {
        self.next = self.next.wrapping_add(1);
        self.entries.push(Entry {
            id: self.next,
            slot: None,
            replaced: false,
        });
        self.next
    }

    /// 连接 `id` 握手读到用途、占 `slot`：返回同一位置上要结束的旧连接（替换掉，它们结束时不报告）。
    pub fn claim(&mut self, id: u64, slot: Slot) -> Vec<u64> {
        let mut old = Vec::new();
        for e in &mut self.entries {
            if e.id == id {
                e.slot = Some(slot);
            } else if e.slot == Some(slot) && (!e.replaced || slot == Slot::Picture) {
                // 已要求关闭不代表已释放键鼠。若中间一次切屏先超时或断开，
                // 再次接管仍要等待未结束的原画面，直到 end 移除它。
                e.replaced = true;
                old.push(e.id);
            }
        }
        old
    }

    /// 连接 `id` 结束了。
    pub fn end(&mut self, id: u64) -> Gone {
        let Some(at) = self.entries.iter().position(|e| e.id == id) else {
            return Gone::Unknown;
        };
        let gone = self.entries.remove(at);
        if !self.entries.is_empty() {
            return if gone.replaced {
                Gone::Replaced
            } else {
                Gone::StillUsed
            };
        }
        self.active = None;
        // 最后一条：即使它是被替换的（替换它的那条握手失败、先结束了），也要报告，界面才回到等待连接
        Gone::Last
    }

    /// 现在服务的控制端（没有连接时为 `None`）。
    #[must_use]
    pub const fn active(&self) -> Option<[u8; 32]> {
        self.active
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const A: [u8; 32] = [1; 32];
    const B: [u8; 32] = [2; 32];

    /// 服务了的连接的编号；排队（`Wait`）没有编号。
    fn id(a: Arrive) -> Option<u64> {
        match a {
            Arrive::First(i) | Arrive::Joined(i) => Some(i),
            Arrive::Wait => None,
        }
    }

    /// 来的应当是这个控制端的第一条连接。
    fn first(s: &mut Slots, who: [u8; 32]) -> u64 {
        let a = s.arrive(who);
        assert!(matches!(a, Arrive::First(_)), "应当是第一条：{a:?}");
        id(a).unwrap()
    }

    /// 来的应当是同一个控制端的又一条连接。
    fn joined(s: &mut Slots, who: [u8; 32]) -> u64 {
        let a = s.arrive(who);
        assert!(matches!(a, Arrive::Joined(_)), "应当加入已有的：{a:?}");
        id(a).unwrap()
    }

    #[test]
    fn picture_terminal_and_files_of_one_controller_run_side_by_side() {
        let mut s = Slots::default();
        let p = first(&mut s, A);
        let t = joined(&mut s, A);
        let f = joined(&mut s, A);
        assert!(s.claim(p, Slot::of(Purpose::PICTURE)).is_empty());
        assert!(s.claim(t, Slot::of(Purpose::TERMINAL)).is_empty());
        assert!(s.claim(f, Slot::of(Purpose::FILES)).is_empty());
        // 关掉终端、文件不影响画面，也不算会话结束
        assert_eq!(s.end(t), Gone::StillUsed);
        assert_eq!(s.end(f), Gone::StillUsed);
        assert_eq!(s.active(), Some(A));
        assert_eq!(s.end(p), Gone::Last);
        assert_eq!(s.active(), None);
        assert_eq!(s.end(p), Gone::Unknown, "结束过的不再算");
    }

    #[test]
    fn a_new_connection_for_the_same_slot_replaces_the_old_one() {
        let mut s = Slots::default();
        let old = first(&mut s, A);
        assert!(s.claim(old, Slot::Picture).is_empty());
        // 中继升级直连：同一个控制端又要画面
        let new = joined(&mut s, A);
        assert_eq!(s.claim(new, Slot::Picture), vec![old]);
        assert_eq!(s.end(old), Gone::Replaced, "被替换的不报告会话结束");
        assert_eq!(s.end(new), Gone::Last);
        // 终端换通道也一样；终端和文件互不替换
        let t1 = first(&mut s, A);
        let f = joined(&mut s, A);
        let t2 = joined(&mut s, A);
        assert!(s.claim(t1, Slot::of(Purpose::TERMINAL)).is_empty());
        assert!(s.claim(f, Slot::of(Purpose::FILES)).is_empty());
        assert_eq!(s.claim(t2, Slot::of(Purpose::TERMINAL)), vec![t1]);
        // 替换只发生一次
        assert!(s.claim(t2, Slot::of(Purpose::TERMINAL)).is_empty());
    }

    #[test]
    fn a_replaced_connection_still_reports_the_end_when_it_is_the_last_one() {
        let mut s = Slots::default();
        let old = first(&mut s, A);
        let new = joined(&mut s, A);
        assert!(s.claim(old, Slot::Picture).is_empty());
        assert_eq!(s.claim(new, Slot::Picture), vec![old]);
        // 新的那条认证失败先结束了
        assert_eq!(s.end(new), Gone::StillUsed);
        assert_eq!(s.end(old), Gone::Last);
    }

    #[test]
    fn a_failed_screen_switch_cannot_skip_the_original_input_owner_on_retry() {
        let mut s = Slots::default();
        let original = first(&mut s, A);
        let files = joined(&mut s, A);
        let switching = joined(&mut s, A);
        assert!(s.claim(original, Slot::Picture).is_empty());
        assert!(s.claim(files, Slot::of(Purpose::FILES)).is_empty());
        assert_eq!(s.claim(switching, Slot::Picture), vec![original]);
        // 切换已超时，原画面仍持有按下的键鼠。第三条画面也必须等待它。
        assert_eq!(s.end(switching), Gone::StillUsed);
        let retry = joined(&mut s, A);
        assert_eq!(s.claim(retry, Slot::Picture), vec![original]);
        // 连续再切一次，要等全部未结束的旧画面，不影响文件通道。
        let last = joined(&mut s, A);
        assert_eq!(s.claim(last, Slot::Picture), vec![original, retry]);
        assert_eq!(s.end(original), Gone::Replaced);
        assert_eq!(s.end(retry), Gone::Replaced);
        assert_eq!(s.end(last), Gone::StillUsed);
        assert_eq!(s.end(files), Gone::Last);
    }

    #[test]
    fn another_controller_waits_until_the_first_one_is_gone() {
        let mut s = Slots::default();
        let a = first(&mut s, A);
        assert_eq!(s.arrive(B), Arrive::Wait);
        assert_eq!(id(s.arrive(B)), None, "排队的没有编号");
        // 握手前就断了（还没占位置）也能结束
        assert_eq!(s.end(a), Gone::Last);
        first(&mut s, B);
        assert_eq!(s.arrive(A), Arrive::Wait);
    }
}
