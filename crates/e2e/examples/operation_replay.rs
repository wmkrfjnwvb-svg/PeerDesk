//! cargo run -p peerdesk-e2e --example operation_replay -- [N1]
//! 同一交付保留每笔输入。按帧做准入实验的结果只输出在最早的一笔输入上。
use peerdesk_core::media::planner::Deadline;
use peerdesk_core::{governor::FpsGovernor, Time};
use peerdesk_e2e::operation::{Flight, History, Previous, Publication, Report};
use std::collections::BTreeMap;
use std::io::{self, Write};

const DATA: &str = include_str!("../bench/operation/win-mac.csv");
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug)]
struct Response<'a> {
    line: &'a str,
    key: (&'a str, u32),
    total: u64,
    post: u64,
    change: u64,
    dispatch: u64,
    decode: u64,
    rtt: u64,
    history: Option<Previous>,
}

fn response(line: &str) -> Result<Response<'_>> {
    let fields = line.split(',').collect::<Vec<_>>();
    let &[session, _, frame, total, rtt, _, _, change, dispatch, _, post, assembly, queue, decode, _, _, age, cost, bytes, link, key] =
        fields.as_slice()
    else {
        return Err("bad operation fixture".into());
    };
    let rtt = rtt.parse()?;
    let history = if age.is_empty() {
        None
    } else {
        Some(Previous {
            change_at_us: age.parse()?,
            injection_to_change_us: change.parse()?,
            cost_us: cost.parse()?,
            bytes: bytes.parse()?,
            key: match key {
                "1" => true,
                "0" => false,
                _ => return Err("bad key flag".into()),
            },
            link_bps: link.parse()?,
            rtt_us: rtt,
        })
    };
    let r = Response {
        line,
        key: (session, frame.parse()?),
        total: total.parse()?,
        post: post.parse()?,
        change: change.parse()?,
        dispatch: dispatch.parse()?,
        decode: decode.parse()?,
        rtt,
        history,
    };
    if r.key.1 <= 1
        || r.rtt == 0
        || r.post > r.total
        || assembly.parse::<u64>()? + queue.parse::<u64>()? + r.decode > r.post
    {
        return Err("inconsistent operation timestamps".into());
    }
    Ok(r)
}

type Key = (&'static str, u32);

fn histories(filter: Option<&str>) -> Result<BTreeMap<Key, History>> {
    let mut result = BTreeMap::new();
    let mut publications = BTreeMap::new();
    let mut sessions = BTreeMap::new();
    let mut steps = Vec::new();
    // 文本日志只统计已写出的整秒。PDSR 末尾可能还有未到下一次统计的出帧。
    let mut limits = BTreeMap::new();
    let mut snapshots = Vec::new();
    for line in include_str!("../bench/operation/caps.csv").lines().skip(1) {
        let fields = line.split(',').collect::<Vec<_>>();
        let &[name, through, fps] = fields.as_slice() else {
            return Err("bad fps sample".into());
        };
        if filter.is_some_and(|s| s != name) {
            continue;
        }
        let id = through.parse::<u32>()?;
        limits.insert(name, id);
        snapshots.push((name, id, fps.parse::<u32>()?));
    }
    for line in include_str!("../bench/operation/frames.csv")
        .lines()
        .skip(1)
    {
        let fields = line.split(',').collect::<Vec<_>>();
        let &[name, id, at, out, encode, size, budget] = fields.as_slice() else {
            return Err("bad frame history".into());
        };
        if filter.is_some_and(|s| s != name) {
            continue;
        }
        let (last, g) = sessions
            .entry(name)
            .or_insert_with(|| (0u32, FpsGovernor::new(60)));
        let id = id.parse::<u32>()?;
        if id != *last + 1 {
            return Err("missing frame".into());
        }
        *last = id;
        let start = Time(at.parse()?);
        let end = Time(out.parse()?);
        let size = size.parse()?;
        let budget = budget.parse()?;
        let encode_us = encode.parse()?;
        let from = g.fps();
        let before = g.clone();
        g.on_start(start);
        // VT 的逐帧统计 QP 来自码流解析，硬编当时传给调节器的是 None。
        let fps_after = g.on_frame(end, encode_us, true, size, budget, None);
        if fps_after != from && id <= *limits.get(name).ok_or("missing fps samples")? {
            let info = if fps_after < from {
                format!("{size},{budget}")
            } else {
                ",".to_string()
            };
            steps.push(format!("{name},{from},{fps_after},{info}"));
        }
        drop(g.take_change());
        publications.insert(
            (name, id),
            Publication {
                start,
                end,
                bytes: size,
            },
        );
        result.insert(
            (name, id),
            History {
                flight: None,
                before,
                start,
                budget,
                encode_us,
                fps_after,
                refinements: Vec::new(),
                receipt_us: None,
            },
        );
    }
    let reference = include_str!("../bench/operation/steps.csv")
        .lines()
        .skip(1)
        .filter(|l| filter.is_none_or(|s| l.split(',').next() == Some(s)))
        .collect::<Vec<_>>();
    if steps != reference {
        let n = steps
            .iter()
            .zip(&reference)
            .take_while(|(a, b)| a == b)
            .count();
        return Err(format!(
            "fps transition {} recorded {:?} modeled {:?}",
            n + 1,
            reference.get(n),
            steps.get(n)
        )
        .into());
    }
    for (name, id, recorded) in snapshots {
        let computed = if id == 0 {
            60
        } else {
            result
                .get(&(name, id))
                .ok_or("missing fps frame")?
                .fps_after
        };
        if computed != recorded {
            return Err(
                format!("{name} through {id}: expected {recorded} fps, got {computed}").into(),
            );
        }
    }
    for line in include_str!("../bench/operation/events.csv")
        .lines()
        .skip(1)
    {
        let fields = line.split(',').collect::<Vec<_>>();
        let &[name, frame, event, at, end] = fields.as_slice() else {
            return Err("bad replay event".into());
        };
        if filter.is_some_and(|s| s != name) {
            continue;
        }
        let id = frame.parse::<u32>()?.checked_sub(1).ok_or("zero frame")?;
        let h = result.get_mut(&(name, id)).ok_or("missing event history")?;
        let (start, finish) = (at.parse()?, end.parse()?);
        match event {
            "empty_refine" if finish >= start => h.refinements.push((start, finish)),
            "receipt" if start == finish && h.receipt_us.is_none() => h.receipt_us = Some(start),
            _ => return Err("invalid operation event".into()),
        }
    }
    for line in include_str!("../bench/operation/flight.csv")
        .lines()
        .skip(1)
    {
        let fields = line.split(',').collect::<Vec<_>>();
        let &[name, frame, first, capacity, at, rtt, queue, loss, bytes, rate, floor, received] =
            fields.as_slice()
        else {
            return Err("bad flight event".into());
        };
        if filter.is_some_and(|s| s != name) {
            continue;
        }
        let last = frame.parse::<u32>()?.checked_sub(1).ok_or("zero flight")?;
        let first = first.parse::<u32>()?;
        let base = first.checked_sub(1).ok_or("invalid base")?;
        let h = result
            .get_mut(&(name, last))
            .ok_or("missing flight frame")?;
        let rtt_us = rtt.parse()?;
        let capacity_bps = capacity.parse()?;
        if h.flight.is_none() {
            let older = (first..last)
                .map(|id| {
                    publications
                        .get(&(name, id))
                        .copied()
                        .ok_or("missing publication")
                })
                .collect::<std::result::Result<Vec<_>, _>>()?;
            h.flight = Some(Flight {
                older,
                capacity_bps,
                rtt_us,
                reports: Vec::new(),
                infer_progress: true,
            });
        }
        let f = h.flight.as_mut().ok_or("missing flight")?;
        let at = Time(at.parse()?);
        let floor = floor.parse::<u32>()?;
        if !(base..last).contains(&floor)
            || first.checked_add(u32::try_from(f.older.len())?) != Some(last)
            || f.capacity_bps != capacity_bps
            || f.rtt_us != rtt_us
            || rtt_us == 0
            || at
                < publications
                    .get(&(name, last))
                    .ok_or("missing last frame")?
                    .end
            || f.reports.last().is_some_and(|r| r.at >= at)
            || at >= h.start.plus(h.receipt_us.ok_or("missing receipt")?)
        {
            return Err("inconsistent flight trace".into());
        }
        f.reports.push(Report {
            at,
            before_bytes: bytes.parse()?,
            rate_bps: rate.parse()?,
            feedback: peerdesk_core::adaptive::Feedback {
                floor: floor - base,
                delivered: u32::MAX,
                queue_delay_us: queue.parse()?,
                loss_permille: loss.parse()?,
                recv_bytes_per_s: received.parse()?,
            },
        });
    }
    Ok(result)
}

fn replay(data: &str, session: Option<&str>, mut out: impl Write) -> Result<()> {
    let mut lines = data.lines();
    let header = lines.next().ok_or("missing header")?;
    if header != "session,window,frame,total,rtt,size,budget,change,dispatch,stamp_encode,post,assembly,queue,decode,jobs,empty,prev_age,prev_cost,prev_size,prev_link,prev_key" {
        return Err("invalid operation schema".into());
    }
    let rows = lines.map(response).collect::<Result<Vec<_>>>()?;
    let frames = histories(session)?;
    let mut earliest = BTreeMap::new();
    for (i, r) in rows.iter().enumerate() {
        if session.is_none_or(|s| r.key.0 == s) {
            let entry = earliest.entry(r.key).or_insert((i, r.total));
            if entry.1 < r.total {
                *entry = (i, r.total);
            }
        }
    }
    if earliest.is_empty() {
        return Err("no operation samples".into());
    }
    writeln!(out, "{header},primary,change_clock,operation_clock,pre,zero_dispatch,zero_dispatch_post,zero_decode,prior_fps,cold_wait,cold_grant,first,checks,old_wait,new_wait,old_grant,new_grant,diff_step")?;
    for (i, r) in rows.iter().enumerate() {
        let Some(&(index, _)) = earliest.get(&r.key) else {
            continue;
        };
        // 两个时钟都不使用本次任务的实际编解码成本。只比较计时起点。
        let d = Deadline {
            age_us: r.dispatch,
            rtt_us: r.rtt,
            queued_us: 0,
            encode_us: None,
            decode_us: None,
        };
        let pre = r.total - r.post;
        write!(
            out,
            "{},{},{},{},{},{},{},{}",
            r.line,
            u8::from(index == i),
            d.estimate_us(0),
            d.operation_estimate_us(r.change + r.dispatch),
            pre,
            r.total
                .checked_sub(r.dispatch)
                .ok_or("dispatch > elapsed")?,
            pre.checked_sub(r.dispatch).ok_or("dispatch > pre")?,
            r.total - r.decode
        )?;
        let history = frames
            .get(&(r.key.0, r.key.1 - 1))
            .ok_or("missing prior frame")?;
        write!(out, ",{}", history.fps_after)?;
        let Some(prev) = r.history.filter(|_| index == i) else {
            writeln!(out, ",,,,,,,,,")?;
            continue;
        };
        // 相同起点、上一帧编码和预算。对照组仅重置前序帧率状态。
        let reset = History {
            before: FpsGovernor::new(60),
            ..history.clone()
        };
        let (_, cold) = prev.compare(Some(&reset))?;
        let (old, new) = prev.compare(Some(history))?;
        let step = old
            .checks
            .iter()
            .zip(&new.checks)
            .position(|(a, b)| a != b)
            .or_else(|| {
                (old.checks.len() != new.checks.len())
                    .then_some(old.checks.len().min(new.checks.len()))
            });
        let grant = |run: &peerdesk_e2e::operation::Run| {
            run.checks
                .last()
                .and_then(|c| c.grant)
                .map(|v| v.to_string())
                .unwrap_or_default()
        };
        let wait = |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or_default();
        writeln!(
            out,
            ",{},{},{:?},{},{},{},{},{},{}",
            wait(cold.wait_us),
            grant(&cold),
            new.checks.first().ok_or("empty trace")?.decision,
            new.checks.len(),
            wait(old.wait_us),
            wait(new.wait_us),
            grant(&old),
            grant(&new),
            step.map(|v| (v + 1).to_string()).unwrap_or_default()
        )?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let session = args.next();
    if args.next().is_some() {
        return Err("usage: operation_replay [session]".into());
    }
    replay(DATA, session.as_deref(), io::stdout().lock())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_recovers_the_fps_steps_and_counts_shared_frames_once() -> Result<()> {
        let mut data = Vec::new();
        replay(DATA, None, &mut data)?;
        let text = String::from_utf8(data)?;
        let mut lines = text.lines();
        let header = lines
            .next()
            .ok_or("missing output")?
            .split(',')
            .collect::<Vec<_>>();
        let mut counts = (0, 0, 0);
        for line in lines {
            let fields = line.split(',').collect::<Vec<_>>();
            assert_eq!(fields.len(), header.len());
            let row = header
                .iter()
                .copied()
                .zip(fields)
                .collect::<BTreeMap<_, _>>();
            let value = |key| row.get(key).copied().ok_or("missing field");
            counts.0 += 1;
            if value("primary")? == "1" {
                counts.1 += 1;
            }
            if !value("first")?.is_empty() {
                assert_eq!(value("primary")?, "1");
                assert!(!value("new_wait")?.is_empty());
                counts.2 += 1;
            }
            if value("session")? == "N1" && value("frame")? == "713" {
                assert_eq!(value("first")?, "Encoding");
                assert_eq!(value("new_wait")?, "20225");
            }
            if value("session")? == "B2" && value("frame")? == "2612" {
                assert_eq!(value("first")?, "Network(Reference)");
                assert_eq!(value("new_wait")?, "147661");
            }
            if value("session")? == "N1" && value("frame")? == "135" {
                assert_eq!(value("prior_fps")?, "15");
                assert_eq!(value("dispatch")?, "51192");
                assert_eq!(value("cold_wait")?, "2438");
                assert_eq!(value("new_wait")?, "52436");
            }
        }
        assert_eq!(counts, (730, 626, 233));
        Ok(())
    }

    #[test]
    fn flight_window_needs_sender_rtt_and_evidence_of_progress() -> Result<()> {
        let row = DATA
            .lines()
            .find(|s| s.starts_with("B2,102,2051,"))
            .ok_or("missing operation")?;
        let r = response(row)?;
        let prev = r.history.ok_or("missing previous frame")?;
        let mut h = histories(Some("B2"))?
            .remove(&("B2", 2050))
            .ok_or("missing history")?;
        let (old, new) = prev.compare(Some(&h))?;
        assert_eq!(old, new);
        let initial = new.checks.first().ok_or("missing decision")?;
        assert_eq!(
            initial.decision,
            peerdesk_core::media::admission::Decision::Network(
                peerdesk_core::media::admission::Block::InFlight
            )
        );
        assert_eq!(
            (initial.queued, initial.recent_bytes, initial.window_bytes),
            (0, 273342, 268626)
        );
        assert_eq!(new.wait_us, Some(63804));
        assert_eq!(r.dispatch, 64098);
        let receipt = h.receipt_us.ok_or("missing receipt")?;
        for delta in [-10_000i64, 10_000] {
            h.receipt_us = Some(receipt.saturating_add_signed(delta));
            assert_eq!(
                prev.compare(Some(&h))?.1.wait_us,
                Some(63_804u64.saturating_add_signed(delta))
            );
        }
        h.receipt_us = Some(receipt);
        h.flight.as_mut().ok_or("missing flight")?.infer_progress = false;
        assert_eq!(prev.compare(Some(&h))?.1.wait_us, Some(0));
        let f = h.flight.as_mut().ok_or("missing flight")?;
        f.infer_progress = true;
        f.rtt_us = r.rtt;
        assert_eq!(prev.compare(Some(&h))?.1.wait_us, Some(0));
        h.flight
            .as_mut()
            .ok_or("missing flight")?
            .reports
            .first_mut()
            .ok_or("no report")?
            .before_bytes += 1;
        assert!(prev.compare(Some(&h)).is_err());
        Ok(())
    }

    // N1 #133 发布内容后，#134 静态工作刚好挡在 #135 操作前。
    // 从已知可开编的槽位单独测竞争，不把未记录的 VT 提交身份当作已知量。
    #[test]
    fn n1_competing_slot_only_yields_if_the_encoder_has_no_output_due() -> Result<()> {
        use peerdesk_core::media::planner::{Capture, Recheck};
        use peerdesk_core::media::{MediaSender, SenderConfig};
        use peerdesk_core::pacer::Pacer;
        use peerdesk_core::video::{Codec, EncodedFrame};
        let rows = histories(Some("N1"))?;
        let prior = rows.get(&("N1", 133)).ok_or("missing content")?;
        let idle = rows.get(&("N1", 134)).ok_or("missing static")?.start;
        let op = response(
            DATA.lines()
                .find(|l| l.starts_with("N1,9,135,"))
                .ok_or("missing op")?,
        )?;
        let change = idle.plus(op.history.ok_or("missing context")?.change_at_us);
        let injected = Time(change.micros() - op.change);
        assert_eq!((idle.since(injected), change.since(idle)), (30_049, 14_228));
        for (budget, pending) in [(false, false), (true, false), (true, true)] {
            let mut tx = MediaSender::detached(
                SenderConfig {
                    fps: 60,
                    // #133 当时的编码目标是 18,589,550 bps，估计器以容量初始化。
                    start_bps: 26_556_500,
                    ..SenderConfig::default()
                },
                Codec::H264,
            );
            tx.restore_replay_governor(prior.before.clone());
            let pacer = Pacer::new(prior.start);
            // #133 和反馈所记的本机 RTT。较早的网络占用在这个独立实验中保持为空。
            let mut job = tx.start_frame(prior.start, 127_822);
            job.budget = prior.budget;
            tx.set_encode_time(prior.encode_us, true);
            let image = EncodedFrame {
                payload: vec![0; 18985],
                key: false,
                qp: None,
            };
            let _ =
                tx.finish_capture(prior.start.plus(976), &job, Some(image), true, None, true)?;
            assert_eq!(tx.fps(), 15);
            if budget {
                tx.note_operation(injected);
            } else {
                tx.note_interaction(injected);
            }
            tx.set_output_pending(pending);
            let slot = tx.plan_frame(idle, &pacer, true, Capture::Idle, false);
            assert!(!slot.opportunity().admission.blocked(), "{slot:?}");
            if !budget || pending {
                assert!(slot.into_start().is_some());
                continue;
            }
            assert_eq!(slot.recheck(), Recheck::Cadence(idle.plus(16_000)));
            assert!(slot.into_start().is_none());
            tx.screen_changed(change);
            let plan = tx.plan_frame(
                change,
                &pacer,
                true,
                Capture::Operation { age_us: op.change },
                false,
            );
            let d = plan.resources().operation.ok_or("no operation clock")?;
            assert_eq!(
                (d.age_us, d.encode_us, d.rtt_us),
                (44_277, Some(976), 127_822)
            );
            assert!(d.at_risk(0));
            assert!(plan.into_start().is_some());
        }
        Ok(())
    }

    #[test]
    fn partial_input_is_not_a_valid_replay() {
        assert!(response("N1,1").is_err());
        assert!(replay(DATA, Some("not-a-session"), Vec::new()).is_err());
    }
}
