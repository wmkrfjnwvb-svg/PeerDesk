//! 会话表：主机上的终端会话，最多 8 个。纯逻辑，时间由调用者传入。
//!
//! - 会话和流是两回事：[`SessionTable::detach`]（流断了、标签页关了）不会杀会话，
//!   只有 [`SessionTable::close`]（控制端发了 `Close`）或者 shell 退出才会让会话消失。
//! - 同一个会话同一时间只有一个接入者。重新接入（`Attach`）会顶掉旧的：网络断开时主机往往
//!   还不知道旧流已经死了，新连接不能被它挡住。被顶掉的接入号返回给调用者，让它关掉旧流。
//! - shell 退出后会话先留着（标记 `exited`），让断线期间退出的会话在重新接入时还能看到退出码；
//!   控制端收到 `Exit` 后调用 [`SessionTable::remove_exited`] 才真正移除。

use crate::proto::{SessionInfo, MAX_SESSIONS};

/// 接入号：每次接入分配一个新的，用来识别“这个流是不是还是当前接入者”。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttachId(u64);

/// 会话表的错误。`message()` 给出能直接放进 `Refused` 的原因，写清楚怎么办。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    /// 已经有 8 个会话了。
    Full,
    /// 没有这个会话。
    NoSuchSession(u32),
}

impl SessionError {
    /// 拒绝的种类。
    #[must_use]
    pub const fn code(&self) -> crate::proto::RefuseCode {
        match self {
            SessionError::Full => crate::proto::RefuseCode::TooManySessions,
            SessionError::NoSuchSession(_) => crate::proto::RefuseCode::NoSuchSession,
        }
    }

    /// 原因（中文，说明怎么办）。
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            SessionError::Full => format!(
                "这台电脑上已经有 {MAX_SESSIONS} 个终端会话，达到上限。请先重新接入并关闭一个不用的会话"
            ),
            SessionError::NoSuchSession(id) => format!(
                "没有编号为 {id} 的终端会话：它可能已经结束，或者被控端程序重启过（重启后会话不会保留）。请新开一个"
            ),
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    info: SessionInfo,
    exit_code: Option<i32>,
    attached: Option<AttachId>,
}

/// 会话表。
#[derive(Debug, Clone, Default)]
pub struct SessionTable {
    entries: Vec<Entry>,
    next_id: u32,
    next_attach: u64,
}

/// 新开会话的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opened {
    /// 会话号。
    pub id: u32,
    /// 接入号。
    pub attach: AttachId,
    /// 表满时为了腾位置移除的已退出会话。
    pub evicted: Option<u32>,
}

/// 接入的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attached {
    /// 新的接入号。
    pub attach: AttachId,
    /// 被顶掉的旧接入者（调用者应当关掉它的流）。
    pub replaced: Option<AttachId>,
    /// 会话已经退出：调用者应当发 `Exit`，然后 [`SessionTable::remove_exited`]。
    pub exit_code: Option<i32>,
}

impl SessionTable {
    /// 空表。会话号从 1 开始，不重复使用。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_id: 1,
            next_attach: 1,
        }
    }

    fn find(&self, id: u32) -> Result<&Entry, SessionError> {
        self.entries
            .iter()
            .find(|e| e.info.id == id)
            .ok_or(SessionError::NoSuchSession(id))
    }

    fn find_mut(&mut self, id: u32) -> Result<&mut Entry, SessionError> {
        self.entries
            .iter_mut()
            .find(|e| e.info.id == id)
            .ok_or(SessionError::NoSuchSession(id))
    }

    fn new_attach(&mut self) -> AttachId {
        let id = AttachId(self.next_attach);
        self.next_attach += 1;
        id
    }

    /// 现有会话数（含已退出但还没移除的）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否没有会话。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 新开一个会话并接入。表满时先把最早退出的会话挤掉；没有已退出的就报错。
    pub fn open(&mut self, now_ms: u64) -> Result<Opened, SessionError> {
        let mut evicted = None;
        if self.entries.len() >= MAX_SESSIONS {
            let pos = self
                .entries
                .iter()
                .position(|e| e.exit_code.is_some())
                .ok_or(SessionError::Full)?;
            evicted = Some(self.entries.remove(pos).info.id);
        }
        let id = self.next_id;
        self.next_id += 1;
        let attach = self.new_attach();
        self.entries.push(Entry {
            info: SessionInfo {
                id,
                title: String::new(),
                started_ms: now_ms,
                last_output_ms: now_ms,
                exited: false,
            },
            exit_code: None,
            attached: Some(attach),
        });
        Ok(Opened {
            id,
            attach,
            evicted,
        })
    }

    /// 重新接入。已有的接入者被顶掉。
    pub fn attach(&mut self, id: u32) -> Result<Attached, SessionError> {
        self.find(id)?;
        let attach = self.new_attach();
        let entry = self.find_mut(id)?;
        let replaced = entry.attached.replace(attach);
        Ok(Attached {
            attach,
            replaced,
            exit_code: entry.exit_code,
        })
    }

    /// 接入者走了（流断了、标签页关了）。只有当前接入者的断开才算数，旧流迟到的断开通知忽略。
    /// 返回是否真的解除了接入。**不会**结束会话。
    pub fn detach(&mut self, id: u32, attach: AttachId) -> bool {
        match self.find_mut(id) {
            Ok(entry) if entry.attached == Some(attach) => {
                entry.attached = None;
                true
            }
            Ok(_) | Err(_) => false,
        }
    }

    /// 控制端要求结束会话：从表里移除。调用者随后杀掉整个进程树。
    pub fn close(&mut self, id: u32) -> Result<(), SessionError> {
        self.find(id)?;
        self.entries.retain(|e| e.info.id != id);
        Ok(())
    }

    /// 会话有了输出。
    pub fn output(&mut self, id: u32, now_ms: u64) {
        if let Ok(e) = self.find_mut(id) {
            e.info.last_output_ms = e.info.last_output_ms.max(now_ms);
        }
    }

    /// 标题变了（OSC 0/2）。
    pub fn set_title(&mut self, id: u32, title: &str) {
        if let Ok(e) = self.find_mut(id) {
            e.info.title =
                crate::proto::truncate_str(title, crate::proto::MAX_TITLE_LEN).to_owned();
        }
    }

    /// shell 退出了。会话留在表里，直到有人接入并收到 `Exit`。
    pub fn exited(&mut self, id: u32, code: i32) {
        if let Ok(e) = self.find_mut(id) {
            e.exit_code = Some(code);
            e.info.exited = true;
        }
    }

    /// `Exit` 已经发给控制端：移除已退出的会话。
    pub fn remove_exited(&mut self, id: u32) -> Result<(), SessionError> {
        let entry = self.find(id)?;
        if entry.exit_code.is_none() {
            return Ok(());
        }
        self.close(id)
    }

    /// 当前的接入者。
    #[must_use]
    pub fn attached(&self, id: u32) -> Option<AttachId> {
        self.find(id).ok().and_then(|e| e.attached)
    }

    /// 某个会话的信息。
    #[must_use]
    pub fn get(&self, id: u32) -> Option<&SessionInfo> {
        self.find(id).ok().map(|e| &e.info)
    }

    /// 会话列表（按开始时间从早到晚）。
    #[must_use]
    pub fn list(&self) -> Vec<SessionInfo> {
        self.entries.iter().map(|e| e.info.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_assigns_increasing_ids_and_attaches() {
        let mut t = SessionTable::new();
        assert!(t.is_empty());
        let a = t.open(1000).unwrap();
        let b = t.open(2000).unwrap();
        assert_eq!((a.id, b.id), (1, 2));
        assert_ne!(a.attach, b.attach);
        assert_eq!(t.attached(1), Some(a.attach));
        assert_eq!(t.len(), 2);
        let list = t.list();
        assert_eq!(list[0].started_ms, 1000);
        assert_eq!(list[0].last_output_ms, 1000);
        assert!(!list[0].exited);
        assert_eq!(t.get(2).unwrap().id, 2);
        assert!(t.get(3).is_none());
    }

    #[test]
    fn at_most_eight_sessions() {
        let mut t = SessionTable::new();
        for _ in 0..MAX_SESSIONS {
            t.open(0).unwrap();
        }
        let err = t.open(0).unwrap_err();
        assert_eq!(err, SessionError::Full);
        assert!(err.message().contains('8'));
        assert_eq!(t.len(), MAX_SESSIONS);
        // 关掉一个就能再开。
        t.close(3).unwrap();
        assert_eq!(t.open(0).unwrap().id, 9, "会话号不重复使用");
    }

    #[test]
    fn full_table_evicts_the_oldest_exited_session() {
        let mut t = SessionTable::new();
        for _ in 0..MAX_SESSIONS {
            t.open(0).unwrap();
        }
        t.exited(5, 1);
        t.exited(2, 0);
        // 表里先出现的已退出会话（序号 2）被挤掉。
        let opened = t.open(10).unwrap();
        assert_eq!(opened.evicted, Some(2));
        assert!(t.get(2).is_none());
        assert!(t.get(5).is_some());
        assert_eq!(t.len(), MAX_SESSIONS);
    }

    #[test]
    fn detach_never_kills_but_close_does() {
        let mut t = SessionTable::new();
        let o = t.open(0).unwrap();
        assert!(t.detach(o.id, o.attach));
        assert_eq!(t.attached(o.id), None);
        assert_eq!(t.len(), 1, "断开不杀会话");
        // 重复断开：没有变化。
        assert!(!t.detach(o.id, o.attach));
        let a = t.attach(o.id).unwrap();
        assert_eq!(a.replaced, None);
        assert_eq!(a.exit_code, None);
        t.close(o.id).unwrap();
        assert!(t.is_empty());
        assert_eq!(t.close(o.id), Err(SessionError::NoSuchSession(o.id)));
        assert!(!t.detach(o.id, a.attach));
    }

    #[test]
    fn attach_takes_over_and_stale_detach_is_ignored() {
        let mut t = SessionTable::new();
        let o = t.open(0).unwrap();
        // 网络断了但主机不知道；新连接顶掉旧的。
        let a = t.attach(o.id).unwrap();
        assert_eq!(a.replaced, Some(o.attach));
        // 旧流迟到的断开通知不能把新接入者踢掉。
        assert!(!t.detach(o.id, o.attach));
        assert_eq!(t.attached(o.id), Some(a.attach));
        assert!(t.detach(o.id, a.attach));
    }

    #[test]
    fn attach_to_missing_session_explains_what_to_do() {
        let mut t = SessionTable::new();
        let err = t.attach(42).unwrap_err();
        assert_eq!(err, SessionError::NoSuchSession(42));
        assert!(err.message().contains("42"));
        assert!(err.message().contains("重启"));
    }

    #[test]
    fn exited_sessions_stay_until_the_exit_is_delivered() {
        let mut t = SessionTable::new();
        let o = t.open(0).unwrap();
        t.detach(o.id, o.attach);
        t.exited(o.id, 130);
        assert!(t.get(o.id).unwrap().exited);
        // 重新接入时能拿到退出码。
        let a = t.attach(o.id).unwrap();
        assert_eq!(a.exit_code, Some(130));
        t.remove_exited(o.id).unwrap();
        assert!(t.is_empty());
        assert!(t.remove_exited(o.id).is_err());
        // 没退出的会话不会被 remove_exited 移除。
        let o2 = t.open(0).unwrap();
        t.remove_exited(o2.id).unwrap();
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn output_and_title_are_tracked() {
        let mut t = SessionTable::new();
        let o = t.open(100).unwrap();
        t.output(o.id, 500);
        t.output(o.id, 300);
        assert_eq!(t.get(o.id).unwrap().last_output_ms, 500, "时间不倒退");
        t.set_title(o.id, "vim main.rs");
        assert_eq!(t.get(o.id).unwrap().title, "vim main.rs");
        t.set_title(o.id, &"中".repeat(200));
        assert_eq!(t.get(o.id).unwrap().title.len(), 255);
        // 不存在的会话：忽略。
        t.output(99, 1);
        t.set_title(99, "x");
        t.exited(99, 0);
    }
}
