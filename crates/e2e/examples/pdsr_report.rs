//! 把一次真实会话的两份记录（被控端、控制端各一份 `.pdsr`）合成一份报告：每帧从采集到显示的全过程、
//! 每个码率决定、和仿真同口径的汇总。只在本地跑。
//!
//! 用法：`pdsr_report <被控端.pdsr> [<控制端.pdsr>] [--frames 输出.csv] [--decisions]`
//! 两个文件的顺序不限（按文件头里的角色认）；只给被控端文件也行，控制端相关的列和汇总留空。
//! 会话号都有而且不同时拒绝合并。
//!
//! 输出：
//! 1. 文件信息和时钟对齐（估计出来的偏移、误差上界、漂移；同一台机器上还对照两份文件的墙上开始时间）；
//! 2. 每秒一行的表：出帧数、字节、发送码率、码率控制的码率和容量、QP 中位数、显示帧数、显示帧之间最长间隔；
//! 3. 汇总：采集到显示的等待（和仿真一样：画面变了到包含这次变化的画面显示出来，p50/p95/最大，超过
//!    [`FREEZE_US`] 的次数）、没显示出来的帧、测量结论分布、决定条数；
//! 4. `--frames`：每帧一行的 CSV，被控端和控制端按帧号合并，时间都是被控端的记录时间（微秒）；
//! 5. `--decisions`：逐条列出码率控制的决定（带发生的时间）。
//!
//! 对齐方法和各列含义见 `peerdesk_e2e::pdsr_join` 的模块文档和 `docs/research/Q-redesign/m1-recorder.md`。

use std::io::Write as _;

use peerdesk_core::record::{FrameClass, Recording, Role, ViewResult};
use peerdesk_e2e::pdsr_join::{
    align, join, per_second, percentile, same_session, summarize, tasks_without_frame, Alignment,
    FrameRow,
};
use peerdesk_e2e::FREEZE_US;

/// 微秒写成“毫秒，一位小数”。
fn ms(us: u64) -> String {
    format!("{}.{}", us / 1000, us % 1000 / 100)
}

fn ms_signed(us: i64) -> String {
    let sign = if us < 0 { "-" } else { "" };
    format!("{sign}{}", ms(us.unsigned_abs()))
}

fn kbps(bps: u64) -> u64 {
    bps / 1000
}

fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(String::new, |v| v.to_string())
}

fn class_name(c: FrameClass) -> &'static str {
    match c {
        FrameClass::Content => "content",
        FrameClass::Refine => "refine",
        FrameClass::Key => "key",
    }
}

fn result_name(r: Option<ViewResult>) -> &'static str {
    match r {
        Some(ViewResult::Shown) => "shown",
        Some(ViewResult::NoPicture) => "no_picture",
        Some(ViewResult::DecodeFailed) => "decode_failed",
        None => "",
    }
}

fn load(path: &str) -> Result<Recording, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}：读不出来：{e}"))?;
    Recording::parse(&bytes).map_err(|e| format!("{path}：不是会话记录：{e}"))
}

fn describe(path: &str, rec: &Recording, out: &mut impl std::io::Write) {
    let m = &rec.meta;
    let _ = writeln!(
        out,
        "# {path}\n  角色 {:?}，系统 {:?}，版本 {} {}，编码 {}，估计器 {}，帧率 {}，墙上开始 {} µs\n  \
         {} 条记录，损坏 {:?}，{}",
        m.role,
        m.os,
        m.program_version.as_deref().unwrap_or("?"),
        m.commit.as_deref().unwrap_or("?"),
        m.codec.as_deref().unwrap_or("?"),
        m.estimator.as_deref().unwrap_or("?"),
        m.fps.map_or("?".to_owned(), |f| f.to_string()),
        m.wall_start_us,
        rec.entries.len(),
        rec.stats,
        rec.end().map_or_else(
            || "没有结束记录（进程崩了或被杀）".to_owned(),
            |e| format!("{:?}，时长 {} ms", e.reason, e.duration_us / 1000)
        )
    );
}

fn print_alignment(
    host: &Recording,
    ctrl: &Recording,
    a: &Alignment,
    out: &mut impl std::io::Write,
) {
    let _ = writeln!(
        out,
        "\n## 时钟对齐（偏移 = 控制端记录时间 − 被控端记录时间）\n  \
         偏移 {} ms，误差上界 {}，最小往返 {}，用了 {} 个到达样本，最小差 {} ms",
        ms_signed(a.offset_us),
        a.bound_us
            .map_or("未知（没有往返时间）".to_owned(), |b| format!(
                "± {} ms",
                ms(b)
            )),
        a.min_rtt_us
            .map_or("无".to_owned(), |r| format!("{} ms", ms(r))),
        a.samples,
        ms_signed(a.min_diff_us),
    );
    let _ = writeln!(
        out,
        "  漂移（后半段最小差 − 前半段）：{}",
        a.drift_us.map_or("样本太少，没算".to_owned(), |d| format!(
            "{} ms",
            ms_signed(d)
        ))
    );
    let wall = i64::try_from(host.meta.wall_start_us)
        .unwrap_or(i64::MAX)
        .saturating_sub(i64::try_from(ctrl.meta.wall_start_us).unwrap_or(i64::MAX));
    let _ = writeln!(
        out,
        "  对照：被控端墙上开始 − 控制端墙上开始 = {} ms。两台机器的墙上时钟本来就差得多时没有意义；\
         同一台机器上它应当等于上面的偏移，现在相差 {} µs（误差上界 {}；两份文件读墙上时间的时刻本身差几十微秒）",
        ms_signed(wall),
        wall.abs_diff(a.offset_us),
        a.bound_us.map_or("未知".to_owned(), |b| format!("{b} µs")),
    );
}

fn print_seconds(
    host: &Recording,
    ctrl: Option<&Recording>,
    rows: &[FrameRow],
    out: &mut impl std::io::Write,
) {
    let _ = writeln!(
        out,
        "\n## 每秒（被控端记录时间）\n  秒 | 出帧 | 字节 | 发送 kbps | 码率 kbps | 容量 kbps | QP 中位 | 显示帧 | 显示最长间隔 ms"
    );
    for r in per_second(host, ctrl, rows) {
        let _ = writeln!(
            out,
            "{:>4} | {:>4} | {:>8} | {:>9} | {:>9} | {:>9} | {:>7} | {:>6} | {:>10}",
            r.sec,
            r.frames,
            r.bytes,
            r.bytes * 8 / 1000,
            r.rate_bps.map_or("-".to_owned(), |v| kbps(v).to_string()),
            r.capacity_bps
                .map_or("-".to_owned(), |v| kbps(v).to_string()),
            r.qp_median.map_or("-".to_owned(), |v| v.to_string()),
            r.shown.map_or("-".to_owned(), |v| v.to_string()),
            r.longest_gap_us.map_or("-".to_owned(), ms),
        );
    }
}

fn print_summary(
    host: &Recording,
    ctrl: Option<&Recording>,
    rows: &[FrameRow],
    out: &mut impl std::io::Write,
) {
    let s = summarize(host, ctrl, rows);
    let _ = writeln!(
        out,
        "\n## 汇总（口径和仿真一样：画面变了到包含这次变化的画面显示出来；卡顿 = 等待超过 {} ms）",
        FREEZE_US / 1000
    );
    let _ = writeln!(
        out,
        "  出帧 {} 个（{} 字节），另有 {} 个编码任务没出帧；决定 {} 条",
        s.frames_sent,
        s.bytes,
        tasks_without_frame(host),
        s.decisions
    );
    if ctrl.is_none() {
        let _ = writeln!(out, "  没有控制端文件：等待、显示、丢失这几项算不了");
    } else {
        let q = |p: usize| {
            s.waits_us
                .get(..)
                .and_then(|w| percentile(w, p))
                .map_or("-".to_owned(), ms)
        };
        let _ = writeln!(
            out,
            "  变化帧的等待（{} 次，不含第一幅画面）：p50 {} / p95 {} / 最大 {} ms；超过 {} ms 的 {} 次",
            s.waits_us.len(),
            q(50),
            q(95),
            q(100),
            FREEZE_US / 1000,
            s.over_freeze
        );
        let l = |p: usize| percentile(&s.latency_us, p).map_or("-".to_owned(), ms);
        let _ = writeln!(
            out,
            "  第一幅画面 {} ms；显示的每一帧从采集到显示：p50 {} / p95 {} / 最大 {} ms",
            s.first_picture_us.map_or("-".to_owned(), ms),
            l(50),
            l(95),
            l(100)
        );
        let _ = writeln!(
            out,
            "  显示 {} 帧；发出了但控制端没有结局（丢了或没到）{} 帧；解码失败 {} 帧；解码没出新画面 {} 帧",
            opt(s.shown),
            opt(s.never_shown),
            s.decode_failed,
            s.no_picture
        );
    }
    let verdicts: Vec<String> = s.verdicts.iter().map(|(n, c)| format!("{n} {c}")).collect();
    let _ = writeln!(out, "  码率控制对画面帧的测量结论：{}", verdicts.join("，"));
}

fn write_csv(path: &str, rows: &[FrameRow]) -> std::io::Result<()> {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    writeln!(
        f,
        "frame_id,captured_us,class,budget_bytes,bytes,qp,rate_bps,link_bps,encode_us,encoded_us,\
         first_send_us,last_send_us,first_arrival_us,last_arrival_us,first_packet_us,decoded_us,shown_us,\
         result,verdict,capacity_after_bps,wait_us,assembly_us,decode_queue_us,decode_us,handoff_us,present_us"
    )?;
    for r in rows {
        writeln!(
            f,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            r.frame_id,
            opt(r.captured_us),
            class_name(r.class),
            opt(r.budget_bytes),
            r.bytes,
            opt(r.qp),
            opt(r.rate_bps),
            opt(r.link_bps),
            opt(r.encode_us),
            r.encoded_us,
            opt(r.first_send_us),
            opt(r.last_send_us),
            opt(r.first_arrival_us),
            opt(r.last_arrival_us),
            opt(r.first_packet_us),
            opt(r.decoded_us),
            opt(r.shown_us),
            result_name(r.result),
            r.verdict.map_or("", |v| v.name()),
            opt(r.capacity_after_bps),
            opt(r.wait_us()),
            opt(r.assembly_us),
            opt(r.decode_queue_us),
            opt(r.decode_us),
            opt(r.handoff_us),
            opt(r.present_us),
        )?;
    }
    f.flush()
}

fn run(args: &[String], out: &mut impl std::io::Write) -> Result<(), String> {
    let (mut files, mut csv, mut decisions) = (Vec::new(), None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--frames" => csv = Some(it.next().ok_or("--frames 后面要给输出文件名")?.clone()),
            "--decisions" => decisions = true,
            _ => files.push(a.clone()),
        }
    }
    if files.is_empty() || files.len() > 2 {
        return Err(
            "用法：pdsr_report <被控端.pdsr> [<控制端.pdsr>] [--frames 输出.csv] [--decisions]"
                .into(),
        );
    }
    let mut loaded = Vec::new();
    for path in &files {
        let rec = load(path)?;
        describe(path, &rec, out);
        loaded.push(rec);
    }
    // 按角色认：顺序不限
    let (mut host, mut ctrl) = (None, None);
    for rec in loaded {
        match rec.meta.role {
            Role::Host if host.is_none() => host = Some(rec),
            Role::Controller if ctrl.is_none() => ctrl = Some(rec),
            Role::Host | Role::Controller => return Err("两个文件的角色相同，不是一对".into()),
        }
    }
    let host = host.ok_or("没有被控端的记录文件")?;
    match ctrl.as_ref().and_then(|c| same_session(&host, c)) {
        Some(false) => return Err("两个文件的会话号不同，不是同一次会话".into()),
        None if ctrl.is_some() => {
            let _ = writeln!(
                out,
                "  注意：有一份没有会话号（老版本写的），确认不了是同一次会话"
            );
        }
        Some(true) | None => {}
    }
    let alignment = match &ctrl {
        Some(c) => match align(&host, c) {
            Ok(a) => {
                print_alignment(&host, c, &a, out);
                Some(a)
            }
            Err(e) => {
                let _ = writeln!(out, "\n## 时钟对齐失败：{e}\n  只用被控端文件的内容出报告");
                None
            }
        },
        None => None,
    };
    // 对不齐时不能把控制端的时间换到被控端的时钟上：按只有被控端处理
    let ctrl = ctrl.filter(|_| alignment.is_some());
    let offset = alignment.as_ref().map_or(0, |a| a.offset_us);
    let rows = join(&host, ctrl.as_ref(), offset);
    print_seconds(&host, ctrl.as_ref(), &rows, out);
    print_summary(&host, ctrl.as_ref(), &rows, out);
    if decisions {
        let _ = writeln!(out, "\n## 决定");
        for (at, d) in host.decisions() {
            let _ = writeln!(out, "  {:>9} ms  {}", ms(at), d.text);
        }
    }
    if let Some(path) = csv {
        write_csv(&path, &rows).map_err(|e| format!("{path}：写不出来：{e}"))?;
        let _ = writeln!(out, "\n逐帧表（{} 行）写到 {path}", rows.len());
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = std::io::stdout().lock();
    if let Err(e) = run(&args, &mut out) {
        let _ = out.flush();
        let _ = writeln!(std::io::stderr(), "{e}");
        std::process::exit(1);
    }
}
