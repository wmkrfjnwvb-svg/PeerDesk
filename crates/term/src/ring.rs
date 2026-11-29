//! 输出环形缓冲：PTY 输出的字节按 u64 序号编号，容量固定，满了丢最旧的。
//!
//! 重新接入时控制端报告它已经收到的序号 `have`（下一个想要的字节）。如果 `have` 之后的字节还在
//! 缓冲里，就能精确续传，控制端的 scrollback 不会出现缺口（Eternal Terminal 的做法）；
//! 否则要发快照（设计文档第 2 节）。

use std::collections::VecDeque;

/// 默认容量：4 MB。
pub const DEFAULT_CAPACITY: usize = 4 * 1024 * 1024;

/// 环形缓冲。
#[derive(Debug, Clone)]
pub struct Ring {
    buf: VecDeque<u8>,
    capacity: usize,
    /// 缓冲里第一个字节的序号。
    start: u64,
}

/// 从某个序号起还留着的输出。因为是环形的，最多分成两段，按顺序拼起来就是完整的输出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resume<'a> {
    /// 前一段。
    pub first: &'a [u8],
    /// 后一段（可能为空）。
    pub second: &'a [u8],
}

impl Resume<'_> {
    /// 总字节数。
    #[must_use]
    pub const fn len(&self) -> usize {
        self.first.len() + self.second.len()
    }

    /// 是不是没有任何字节（`have` 正好等于缓冲末尾，什么都不用补发）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.first.is_empty() && self.second.is_empty()
    }

    /// 拼成一块连续的内存。
    #[must_use]
    pub fn to_vec(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(self.len());
        v.extend_from_slice(self.first);
        v.extend_from_slice(self.second);
        v
    }

    /// 按不超过 `max` 字节切块，依次给出，每块不会跨过两段的边界之外再多拷贝。
    #[must_use]
    pub fn chunks(&self, max: usize) -> Vec<Vec<u8>> {
        let all = self.to_vec();
        all.chunks(max.max(1)).map(<[u8]>::to_vec).collect()
    }
}

impl Ring {
    /// 创建，第一个字节的序号是 `start`。容量至少 1。
    #[must_use]
    pub fn new(capacity: usize, start: u64) -> Self {
        let capacity = capacity.max(1);
        Self {
            buf: VecDeque::with_capacity(capacity.min(64 * 1024)),
            capacity,
            start,
        }
    }

    /// 缓冲里第一个字节的序号（更早的已经丢了）。
    #[must_use]
    pub const fn start(&self) -> u64 {
        self.start
    }

    /// 下一个字节的序号（也就是到目前为止收到的字节总数加初始序号）。
    #[must_use]
    pub fn end(&self) -> u64 {
        self.start
            .saturating_add(u64::try_from(self.buf.len()).unwrap_or(u64::MAX))
    }

    /// 缓冲里现有多少字节。
    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// 是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// 容量。
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// 追加输出。超出容量时丢弃最旧的字节。返回这批字节第一个字节的序号。
    pub fn push(&mut self, bytes: &[u8]) -> u64 {
        let at = self.end();
        // 一批比整个缓冲还大：只有最后 capacity 字节有意义。
        let skip = bytes.len().saturating_sub(self.capacity);
        let bytes = bytes.get(skip..).unwrap_or_default();
        if skip > 0 {
            self.start = self
                .start
                .saturating_add(u64::try_from(self.buf.len()).unwrap_or(u64::MAX))
                .saturating_add(u64::try_from(skip).unwrap_or(u64::MAX));
            self.buf.clear();
        }
        let overflow = (self.buf.len() + bytes.len()).saturating_sub(self.capacity);
        if overflow > 0 {
            self.buf.drain(..overflow);
            self.start = self
                .start
                .saturating_add(u64::try_from(overflow).unwrap_or(u64::MAX));
        }
        self.buf.extend(bytes);
        at
    }

    /// 从序号 `have` 起的全部输出。
    ///
    /// 返回 `None` 表示不能精确续传：`have` 比缓冲里最旧的字节还早（已经被覆盖），或者比缓冲末尾
    /// 还晚（控制端比主机多，只可能是主机重启过或者数据对不上）。两种情况都应该发快照。
    #[must_use]
    pub fn since(&self, have: u64) -> Option<Resume<'_>> {
        if have < self.start || have > self.end() {
            return None;
        }
        let skip = usize::try_from(have - self.start).ok()?;
        let (a, b) = self.buf.as_slices();
        if skip >= a.len() {
            Some(Resume {
                first: b.get(skip - a.len()..)?,
                second: &[],
            })
        } else {
            Some(Resume {
                first: a.get(skip..)?,
                second: b,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_numbers_and_exact_resume() {
        let mut r = Ring::new(16, 100);
        assert!(r.is_empty());
        assert_eq!(r.start(), 100);
        assert_eq!(r.end(), 100);
        assert_eq!(r.push(b"hello"), 100);
        assert_eq!(r.push(b" world"), 105);
        assert_eq!(r.end(), 111);
        assert_eq!(r.len(), 11);
        assert_eq!(r.capacity(), 16);
        assert_eq!(r.since(100).unwrap().to_vec(), b"hello world");
        assert_eq!(r.since(105).unwrap().to_vec(), b" world");
        let tail = r.since(111).unwrap();
        assert!(tail.is_empty());
        assert_eq!(tail.len(), 0);
        // 控制端比主机多：不能续传。
        assert!(r.since(112).is_none());
        assert!(r.since(99).is_none());
    }

    #[test]
    fn old_bytes_are_dropped_and_resume_fails_for_them() {
        let mut r = Ring::new(8, 0);
        r.push(b"0123456");
        assert_eq!(r.push(b"789AB"), 7);
        // 容量 8：留下 "456789AB"，序号 4..12。
        assert_eq!((r.start(), r.end(), r.len()), (4, 12, 8));
        assert!(r.since(3).is_none());
        assert_eq!(r.since(4).unwrap().to_vec(), b"456789AB");
        assert_eq!(r.since(9).unwrap().to_vec(), b"9AB");
    }

    #[test]
    fn wraparound_gives_two_slices_in_order() {
        let mut r = Ring::new(8, 0);
        r.push(b"abcdefgh");
        r.push(b"ij");
        r.push(b"kl");
        // 内部已经绕过圈了：不管怎么分段，拼起来必须按序号顺序。
        for have in r.start()..=r.end() {
            let got = r.since(have).unwrap().to_vec();
            let all = b"efghijkl";
            let from = usize::try_from(have - r.start()).unwrap();
            assert_eq!(got, &all[from..], "have={have}");
        }
        let res = r.since(r.start()).unwrap();
        assert_eq!(res.len(), 8);
        let chunks = res.chunks(3);
        assert_eq!(chunks.concat(), b"efghijkl");
        assert_eq!(chunks.len(), 3);
        assert_eq!(res.chunks(0).len(), 8, "块大小 0 按 1 处理");
    }

    #[test]
    fn a_push_larger_than_capacity_keeps_the_tail() {
        let mut r = Ring::new(4, 10);
        r.push(b"ab");
        let at = r.push(b"0123456789");
        assert_eq!(at, 12);
        assert_eq!((r.start(), r.end()), (18, 22));
        assert_eq!(r.since(18).unwrap().to_vec(), b"6789");
        assert!(r.since(12).is_none());
    }

    #[test]
    fn exactly_full_and_zero_capacity() {
        let mut r = Ring::new(4, 0);
        r.push(b"abcd");
        assert_eq!((r.start(), r.end()), (0, 4));
        r.push(b"e");
        assert_eq!((r.start(), r.end()), (1, 5));
        let r0 = Ring::new(0, 0);
        assert_eq!(r0.capacity(), 1);
        let mut r0 = r0;
        r0.push(b"xyz");
        assert_eq!(r0.since(2).unwrap().to_vec(), b"z");
    }

    #[test]
    fn default_capacity_is_4mb() {
        assert_eq!(DEFAULT_CAPACITY, 4 << 20);
    }

    /// 和一个朴素实现逐步对照：任意长度的推入，任意 `have`。
    #[test]
    fn matches_a_naive_model() {
        let mut r = Ring::new(37, 5);
        let mut model: Vec<u8> = Vec::new();
        let mut seed = 12345u32;
        for step in 0..200u32 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let n = usize::try_from(seed >> 16).unwrap() % 20;
            let chunk: Vec<u8> = (0..n)
                .map(|i| u8::try_from((step as usize + i) % 251).unwrap())
                .collect();
            r.push(&chunk);
            model.extend_from_slice(&chunk);
            let keep = model.len().min(37);
            let tail = &model[model.len() - keep..];
            let start = 5 + (model.len() - keep) as u64;
            assert_eq!(r.start(), start);
            assert_eq!(r.since(start).unwrap().to_vec(), tail);
            assert!(r.since(start.saturating_sub(1)).is_none() || start == 0);
        }
    }
}
