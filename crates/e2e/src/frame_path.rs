//! H.264 每帧从发布到实际呈现的证据。只在跟踪时使用，不参与收发端决策。
pub mod debug;
pub mod receipts;
use std::collections::BTreeMap;
use std::io::{self, Write};

use peerdesk_core::cc::delivery::{Evidence, State};
use peerdesk_core::cc::report::PacketKind;
use peerdesk_core::media::budget::FrameBudget;
use peerdesk_core::media::{FrameJob, Outcome, Outgoing, Pending, Settlement, FLAG_PARITY};
use peerdesk_core::video::{EncodeTiming, EncodedFrame, FrameHeader};
use peerdesk_core::Time;

const BUDGET_COLUMNS: &str = concat!(
    "link_bps,fps_cap,interval_us,frame_raw_bytes,loss_permille,base_fec_permille,extra_fec_permille,",
    "after_fec_bytes,safety_permille,after_profile_bytes,queue_delay_us,",
    "encoder_interval_us,encoder_raw_bytes,encoder_budget_bytes,",
    "rate_evidence,rate_age_us,rate_stale_after_us,queued_bytes,big_frame_us,shadow_big_bytes,",
    "original_state,original_packets,original_frames,original_send_us,original_recv_us,original_age_us,original_bps"
);

/// 只在 H.264 追踪中采集，随开编任务一起保存；无输出任务整体丢弃。
#[derive(Debug, Clone)]
pub(crate) struct BudgetTrace {
    pub plan: FrameBudget,
    pub original: Option<Evidence>,
    pub queued_bytes: usize,
}

impl BudgetTrace {
    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        let plan = &self.plan;
        let inputs = &plan.inputs;
        let evidence = match plan.rate_age_us {
            None => "unconfirmed",
            Some(_) if plan.rate_stale() => "expired",
            Some(_) => "current",
        };
        write!(
            out,
            ",{},{},{},{},{},{},{},{},{},{},{},{},{},{},{evidence},{},{},{},{},{}",
            inputs.link_bps,
            inputs.fps,
            plan.interval_us,
            plan.frame.raw_bytes,
            number(inputs.feedback.map(|f| f.loss_permille)),
            inputs.profile.fec_permille,
            inputs.extra_fec_permille(),
            plan.frame.after_fec_bytes,
            inputs.profile.safety_permille,
            plan.frame.after_profile_bytes,
            number(inputs.feedback.map(|f| f.queue_delay_us)),
            plan.encoder_interval_us,
            plan.encoder.raw_bytes,
            plan.encoder.bytes,
            number(plan.rate_age_us),
            plan.rate_stale_after_us,
            self.queued_bytes,
            plan.big_frame_us,
            number(plan.shadow_big_bytes(self.queued_bytes))
        )?;
        let Some(sample) = self.original else {
            return write!(out, ",NA,NA,NA,NA,NA,NA,NA");
        };
        let (state, bps) = match sample.state {
            State::Empty => ("empty", None),
            State::Stale => ("stale", None),
            State::Sparse => ("sparse", None),
            State::Batched => ("batched", None),
            State::Measured { bps } => ("measured", Some(bps)),
        };
        let span = |us| number((sample.packets > 0).then_some(us));
        write!(
            out,
            ",{state},{},{},{},{},{},{}",
            sample.packets,
            sample.frames,
            span(sample.send_us),
            span(sample.receive_us),
            number(sample.age_us),
            number(bps)
        )
    }
}

#[derive(Debug, Clone, Default)]
struct Record {
    budget: Option<BudgetTrace>,
    capture: u64,
    ready: u64,
    key: bool,
    bytes: u64,
    details: Option<String>,
    pending: Option<Pending>,
    first_send: Option<u64>,
    last_send: Option<u64>,
    media: u64,
    parity: u64,
    retry: u64,
    queue_drop: u64,
    random_drop: u64,
    verdict: Option<(&'static str, u64)>,
    shown: Option<(u64, f64)>,
    trigger: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct FramePath {
    rows: BTreeMap<u32, Record>,
    pub departures: Option<crate::departures::Departures>,
}

impl FramePath {
    pub(crate) fn new(trace_departures: bool) -> Self {
        Self {
            departures: trace_departures.then(crate::departures::Departures::default),
            ..Self::default()
        }
    }

    pub(crate) fn inline(
        &mut self,
        id: u32,
        now: Time,
        key: bool,
        bytes: u64,
        budget: Option<BudgetTrace>,
    ) {
        self.rows.insert(
            id,
            Record {
                budget,
                capture: now.micros(),
                ready: now.micros(),
                key,
                bytes,
                ..Record::default()
            },
        );
    }

    pub(crate) fn encoded(
        &mut self,
        now: Time,
        job: &FrameJob,
        data: &EncodedFrame,
        timing: EncodeTiming,
        budget: Option<BudgetTrace>,
    ) {
        let size = FrameHeader::parse(&data.payload).map_or_else(
            |_| "NA,NA".into(),
            |(h, _)| format!("{},{}", h.width, h.height),
        );
        let lost = job
            .lost
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join("|");
        let details = format!(
            "{size},{},{},{},{},{},\"{}\"",
            number(data.qp),
            job.budget,
            job.rate_bps,
            job.scale_permille,
            lost,
            timing.key_reason.replace('"', "\"\"")
        );
        self.rows.insert(
            job.frame_id,
            Record {
                budget,
                capture: job.started.micros(),
                ready: now.micros(),
                key: data.key,
                bytes: u64::try_from(data.payload.len()).unwrap_or(u64::MAX),
                details: Some(details),
                ..Record::default()
            },
        );
    }

    pub(crate) fn sent(
        &mut self,
        now: Time,
        packet: &Outgoing,
        bytes: u64,
        queued_out: bool,
        lost: bool,
    ) {
        let Some(row) = packet.fragment.and_then(|(id, _)| self.rows.get_mut(&id)) else {
            return;
        };
        row.first_send.get_or_insert(now.micros());
        row.last_send = Some(now.micros());
        row.queue_drop += u64::from(queued_out);
        row.random_drop += u64::from(lost);
        match packet.kind {
            PacketKind::Media if packet.flags & FLAG_PARITY != 0 => row.parity += bytes,
            PacketKind::Media => row.media += bytes,
            PacketKind::Retransmit => row.retry += bytes,
            PacketKind::Probe(_) => {}
        }
    }

    /// 只有有效反馈才能改变进度和请求时钟。结算后保留最后一次快照。
    pub(crate) fn feedback(&mut self, pending: &Pending) {
        if let Some(row) = self.rows.get_mut(&pending.id) {
            row.pending = Some(*pending);
        }
    }

    pub(crate) fn settled(&mut self, now: Time, event: Settlement) {
        peerdesk_core::trace::network::event(
            "flight.settle",
            peerdesk_core::trace::network::Key::Frame(event.id),
            || format!("result={:?}", event.result),
        );

        let verdict = match event.result {
            Outcome::Delivered => "ack",
            Outcome::Abandoned => "skipped",
            Outcome::OutsideWindow => "outside_window",
            Outcome::Unconfirmed => "timeout",
        };
        if let Some(row) = self.rows.get_mut(&event.id) {
            row.verdict.get_or_insert((verdict, now.micros()));
        }
    }

    pub(crate) fn shown(&mut self, now: Time, id: u32, psnr: f64, trigger: Option<u32>) {
        if let Some(row) = self.rows.get_mut(&id) {
            row.shown = Some((now.micros(), psnr));
            row.trigger = trigger;
        }
    }

    /// 写出实际交付的帧号与触发解码的数据报所属帧号。异步呈现没有同步触发包。
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out,"frame_id,captured_us,encoded_us,key,payload_bytes,width,height,qp,budget_bytes,rate_bps,scale_permille,lost_ids,key_reason,first_send_us,last_send_us,media_bytes,parity_bytes,retry_bytes,queue_dropped,link_lost,verdict,settled_us,trigger_frame,shown_us,luma_psnr_db,{BUDGET_COLUMNS},last_progress_us,progress_fragments,last_request_us,active_us")?;
        for (id, r) in &self.rows {
            write!(
                out,
                "{id},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                r.capture,
                r.ready,
                r.key,
                r.bytes,
                r.details.as_deref().unwrap_or("NA,NA,NA,NA,NA,NA,NA,NA"),
                number(r.first_send),
                number(r.last_send),
                r.media,
                r.parity,
                r.retry,
                r.queue_drop,
                r.random_drop,
                r.verdict.map_or("NA", |v| v.0),
                number(r.verdict.map(|v| v.1)),
                number(r.trigger),
                number(r.shown.map(|v| v.0)),
                number(r.shown.map(|v| v.1))
            )?;
            if let Some(budget) = &r.budget {
                budget.write(&mut out)?;
            } else {
                for _ in BUDGET_COLUMNS.split(',') {
                    write!(out, ",NA")?;
                }
            }
            let progress = r.pending.and_then(|f| f.progress);
            let request = r.pending.and_then(|f| f.requested);
            writeln!(
                out,
                ",{},{},{},{}",
                number(progress.map(|(t, _)| t.micros())),
                number(progress.map(|(_, n)| n)),
                number(request.map(Time::micros)),
                r.pending.map_or(r.ready, |f| f.active_at().micros())
            )?;
        }
        out.flush()
    }
}

fn number(value: Option<impl ToString>) -> String {
    value.map_or_else(|| "NA".into(), |v| v.to_string())
}
