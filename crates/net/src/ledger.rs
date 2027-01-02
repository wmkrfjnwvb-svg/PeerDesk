//! 诊断行的公共部分：一段时间里的样本怎么汇总、能力位叫什么名字、这台机器是什么。
//!
//! 为什么：实机测一轮很贵，一轮的日志要能回答全部问题（每个问题看哪一行见
//! `docs/research/log-contract.md`）。给程序取数的行都写成 `名字 v=1 键=值`，单位写在键里；
//! 样本一律写成 `中位/95 分位/最大/个数`，没有样本写 `NA/NA/NA/0`。改字段的含义要升版本号。
use std::fmt::{self, Display, Write};

use peerdesk_core::proto::Caps;

/// 十秒里最多留这么多个样本（60 帧每秒时只有 600 个），只防异常情况占内存。
const MAX_SAMPLES: usize = 4096;
/// 多久写一次汇总（微秒）。
pub(crate) const EVERY_US: u64 = 10_000_000;
/// 编码后不小于这么多字节的帧单独写一行。20 Mbps 上要占线 20 毫秒。
pub(crate) const LARGE: usize = 50_000;
/// 一段汇总时间里最多写这么多行大帧，其余只计数：全屏视频每帧都这么大。
pub(crate) const LARGE_LINES: u32 = 12;
/// 起步的时间线最晚这时候写（连上之后的微秒数）。
pub(crate) const START_LIMIT_US: u64 = 6_000_000;

/// 一段时间里的样本。写出来就清空。
#[derive(Debug, Default)]
pub(crate) struct Samples {
    values: Vec<u64>,
    count: u64,
    max: u64,
}

impl Samples {
    pub(crate) fn add(&mut self, value: u64) {
        self.count = self.count.saturating_add(1);
        self.max = self.max.max(value);
        if self.values.len() < MAX_SAMPLES {
            self.values.push(value);
        }
    }

    /// `中位/95 分位/最大/个数`。
    pub(crate) fn take(&mut self) -> String {
        let mut all = std::mem::take(self);
        all.values.sort_unstable();
        let at = |permille: usize| {
            let last = all.values.len().saturating_sub(1);
            all.values.get(last * permille / 1000).copied()
        };
        match (at(500), at(950)) {
            (Some(mid), Some(high)) => format!("{mid}/{high}/{}/{}", all.max, all.count),
            _ => "NA/NA/NA/0".to_owned(),
        }
    }
}

/// 没有就写 `NA`，不拿 0 充数。
pub(crate) struct Na<T>(pub Option<T>);

impl<T: Display> Display for Na<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(value) => value.fmt(f),
            None => f.write_str("NA"),
        }
    }
}

/// 两端都开着的能力，按名字。第 24 到 26 位在控制端是被控端的系统，不在这里写。
pub(crate) fn caps_names(caps: Caps) -> String {
    const NAMES: [(Caps, &str); 18] = [
        (Caps::H264, "h264"),
        (Caps::H264_SAME_SOURCE, "h264_same_source"),
        (Caps::YUV444, "yuv444"),
        (Caps::OFFICE_RGB, "office_rgb"),
        (Caps::OFFICE_REPAIR, "office_repair"),
        (Caps::INPUT_STAMP, "input_stamp"),
        (Caps::STAGE_TIMING, "stage_timing"),
        (Caps::FEC_RS, "fec_rs"),
        (Caps::HOST_STATS, "host_stats"),
        (Caps::VIEW_SIZE, "view_size"),
        (Caps::TRANSPORT_CC, "transport_cc"),
        (Caps::PROBE_ID, "probe_id"),
        (Caps::SHARP_START, "sharp_start"),
        (Caps::LATENCY_TRIAL, "latency_trial"),
        (Caps::CLIPBOARD, "clipboard"),
        (Caps::AUDIO, "audio"),
        (Caps::FILE_BROWSE, "files"),
        (Caps::TERMINAL, "terminal"),
    ];
    let mut text = String::new();
    for (cap, name) in NAMES {
        if caps.has(cap) {
            let comma = if text.is_empty() { "" } else { "," };
            let _ = write!(text, "{comma}{name}");
        }
    }
    text
}

/// 两端算出来相同的会话号，写进每一行，用来对起来。
pub(crate) fn sid_of(link: &crate::Link) -> String {
    let [a, b, c, d, ..] = link.session_id().unwrap_or_default();
    format!("{:08x}", u32::from_be_bytes([a, b, c, d]))
}

/// 写一行这台机器的系统和处理器型号。Mac 上要问一次系统，不在会话线程上等。
pub(crate) fn log_machine() {
    std::thread::spawn(|| {
        static CPU: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let cpu = CPU.get_or_init(|| cpu().unwrap_or_else(|| "NA".to_owned()));
        crate::note!(
            info,
            "machine v=1 os={} arch={} cores={} cpu={cpu:?}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::thread::available_parallelism().map_or(0, std::num::NonZero::get)
        );
    });
}

fn cpu() -> Option<String> {
    let text = if cfg!(target_os = "macos") {
        let out = std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "machdep.cpu.brand_string"])
            .output()
            .ok()?;
        String::from_utf8(out.stdout).ok()?
    } else if cfg!(target_os = "windows") {
        std::env::var("PROCESSOR_IDENTIFIER").ok()?
    } else {
        let info = std::fs::read_to_string("/proc/cpuinfo").ok()?;
        let line = info.lines().find(|l| l.starts_with("model name"))?;
        line.split_once(':')?.1.to_owned()
    };
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_report_the_middle_the_tail_and_the_worst_then_start_over() {
        let mut s = Samples::default();
        for v in 1..=100 {
            s.add(v);
        }
        assert_eq!(s.take(), "50/95/100/100");
        assert_eq!(s.take(), "NA/NA/NA/0", "没有样本不能写成 0");
        s.add(7);
        assert_eq!(s.take(), "7/7/7/1");
    }

    #[test]
    fn capabilities_are_named() {
        let caps = Caps::H264.with(Caps::SHARP_START).with(Caps::PROBE_TRAIN);
        assert_eq!(caps_names(caps), "h264,sharp_start");
    }
}
