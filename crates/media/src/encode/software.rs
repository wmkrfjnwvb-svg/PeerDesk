//! 每次软件开编冻结一份预算。选量化参数、判定重编、更新历史及日志共用这份计划。
//! 原图和亮度抽样只借用到本次调用结束，画面之外的决策不持有像素。
use crate::{
    backend, content::Area, encode_log, micros_since, qp, refine, EncodedFrame, Error, H264Encoder,
    Input, LumaDesc, Rates, PRIME_ABOVE,
};
use std::time::Instant;
mod detail;
pub(crate) use detail::Detail;

struct Picture<'a> {
    /// 帧头使用可见尺寸。后端配置时才用补齐偶数边界的尺寸。
    size: (u16, u16),
    source: Option<(u64, &'a LumaDesc)>,
    area: Option<Area>,
    budget: usize,
}

impl Picture<'_> {
    fn pixels(&self) -> u64 {
        u64::from(self.size.0) * u64::from(self.size.1)
    }
}

pub(crate) struct Plan {
    pub kind: qp::Kind,
    pub fresh: bool,
    pub force_key: bool,
    pub rate_from_sender: bool,
    pub bps: u64,
    pub budget: qp::Budget,
    pub limit: &'static str,
    pub cap: Option<u8>,
    pub choice: qp::Choice,
}

impl Plan {
    /// OpenH264 新开时先用默认 QP。只为明显更粗的首帧多做一次初始化。
    fn opening_qp(&self, default: Option<u8>) -> (u8, bool) {
        let selected = self.choice.qp;
        let Some(default) = default.filter(|_| self.fresh) else {
            return (selected, false);
        };
        if selected < default.saturating_add(PRIME_ABOVE) {
            (default, false)
        } else {
            (selected, selected != default)
        }
    }
}

/// 整屏超额时可用关键帧重编。首次和重编的时间都计入成本，但只发布、学习最后一份结果。
struct Output {
    data: Vec<u8>,
    key: bool,
    qp: u8,
    asked: u8,
    prime: bool,
    initial: backend::Timing,
    first_key: bool,
    first_bytes: u64,
    whole: bool,
    retry: Retry,
}

enum Retry {
    Ineligible,
    NotNeeded,
    Blocked(u8),
    Encoded(u64),
}

impl Output {
    fn compute_us(&self, start: Instant) -> u64 {
        if self.initial.setup_us == 0 {
            return micros_since(start);
        }
        // 新建后端为调整首帧 QP 预热的开销只记到 setup。
        let extra = if let Retry::Encoded(us) = self.retry {
            us
        } else {
            0
        };
        self.initial.compute_us.saturating_add(extra)
    }

    fn record(
        &self,
        encoder: &H264Encoder,
        plan: &Plan,
        quote: &refine::Quote,
        area: Option<Area>,
    ) {
        let (retry, retry_qp, retry_us) = match self.retry {
            Retry::Ineligible => ("ineligible", None, None),
            Retry::NotNeeded => ("not_needed", None, None),
            Retry::Blocked(q) => ("blocked_by_cap", Some(q), None),
            Retry::Encoded(us) => ("encoded", Some(self.qp), Some(us)),
        };
        let Self {
            asked,
            prime,
            whole,
            key,
            first_bytes: bytes,
            qp,
            data,
            ..
        } = self;
        let converged = encoder.qp.converged();
        encode_log::record(encoder.frame_id, encoder.frame_at, format_args!(
            "outcome=encoded {plan} asked={asked} prime={prime} setup_us={} first_us={} first_key={} first_bytes={bytes} whole={whole} retry={retry} retry_qp={} retry_us={} final_qp={qp} final_bytes={} key={key} converged={converged}{quote} area_points={} area_detail={}",
            self.initial.setup_us, self.initial.compute_us, self.first_key, encode_log::Value(retry_qp),
            encode_log::Value(retry_us), data.len(),
            encode_log::Value(area.map(|a| a.by_points)), encode_log::Value(area.map(|a| a.by_detail))
        ));
    }
}

impl H264Encoder {
    pub(super) fn software_picture(
        &mut self,
        input: Input<'_>,
        size: (u16, u16),
        coded: (u16, u16),
        changed: bool,
        bps: u64,
        budget: usize,
    ) -> Result<Option<EncodedFrame>, Error> {
        let encoding = Instant::now();
        let fresh = self.configure_software(coded, bps)?;
        let kind = qp::Kind::for_input(fresh || self.force_key, changed);
        let area = self.sample_area(input, kind);
        // 交给软件后端的是转好的平面，还是内容描述里这个编码尺寸的那一份
        let source = match input {
            Input::Described(c) => Some((
                c.version,
                c.luma_at(coded).ok_or(Error::InvalidArgument(
                    "内容描述里没有这个编码尺寸的亮度抽样",
                ))?,
            )),
            Input::Rgb(_) | Input::Gpu(_) => None,
        };
        let picture = Picture {
            size,
            source,
            area,
            budget,
        };
        let mut plan = self.software_plan(&picture, kind, fresh);
        let Some(mut quote) = self.admit_software(&plan) else {
            return Ok(None);
        };
        self.plan_rows(&mut plan, &mut quote, input, coded);
        let output = self.run_software(&picture, &plan)?;
        self.replay_previous();
        self.timing.encode_us = output.compute_us(encoding);
        let frame = self.commit_software(&picture, &plan, &output, &quote);
        self.keep_reference(&plan, input, coded, output);
        Ok(Some(frame))
    }

    fn configure_software(&mut self, coded: (u16, u16), bps: u64) -> Result<bool, Error> {
        let fresh = self.soft.size() != Some(coded);
        // 尺寸变了（或上一帧出错复位了）：重新配置，从关键帧开始；否则只告诉后端现在的码率、帧率。
        self.bps = bps;
        let rates = Rates {
            bps: self.bps,
            fps: self.fps,
        };
        if fresh {
            self.soft
                .reconfigure(coded, rates)
                .map_err(|_| Error::Inconsistent("创建 H.264 编码器失败"))?;
        } else {
            self.soft
                .set_rates(rates)
                .map_err(|_| Error::Inconsistent("H.264 编码失败"))?;
        }
        Ok(fresh)
    }

    fn sample_area(&mut self, input: Input<'_>, kind: qp::Kind) -> Option<Area> {
        if kind == qp::Kind::Refine {
            return None;
        }
        let area = match input {
            Input::Rgb(rgb) => self.area.observe(rgb.screen()),
            Input::Described(c) => self
                .area
                .observe_sample(c.size, &c.area_pixels, &c.area_detail),
            Input::Gpu(_) => return None,
        };
        // 关键帧也更新抽样历史，当前画面按整幅计。
        (kind == qp::Kind::Change).then_some(area)
    }

    fn software_plan(&mut self, picture: &Picture<'_>, kind: qp::Kind, fresh: bool) -> Plan {
        let target = u64::try_from(picture.budget).unwrap_or(u64::MAX);
        let key_allowed = self.burst_bytes(kind, target, self.bps);
        let cap = self.wide_cap(self.bps);
        self.qp.set_limits(cap, self.refine_step());
        let budget = qp::Budget {
            target,
            key_allowed,
            queue: self.queue_evidence(kind, target),
        };
        let choice = self.choose_quality(kind, budget, picture.pixels(), picture.area);
        Plan {
            kind,
            fresh,
            force_key: self.force_key,
            rate_from_sender: self.rate_bps.is_some(),
            bps: self.bps,
            budget,
            limit: self.burst_reason(kind, key_allowed),
            cap,
            choice,
        }
    }

    fn burst_reason(&self, kind: qp::Kind, key_allowed: u64) -> &'static str {
        if self
            .burst_limit
            .is_some_and(|bytes| u64::try_from(bytes) == Ok(key_allowed))
        {
            "input"
        } else if self.big_frame_us == 0 {
            "unlimited"
        } else if self.rate_stale && kind != qp::Kind::Refine {
            "stale"
        } else {
            "rate"
        }
    }

    fn queue_evidence(&self, kind: qp::Kind, target: u64) -> qp::Queue {
        let Some(service) = self.service else {
            return qp::Queue::Unknown;
        };
        if service.queue_full() {
            return self.qp.full_queue(
                service.prior_parity(),
                |input, actual| service.covers_growth(input, actual, target),
                |n| service.can_repeat(n),
            );
        }
        // 空报告可能只在催更早的参考。只有上一帧独自在途才把超支归给它。
        if !service.queue_sampled() {
            return if service.pending() == peerdesk_core::media::PendingReference::Previous {
                qp::Queue::Unreported
            } else {
                qp::Queue::Unknown
            };
        }
        if kind == qp::Kind::Refine && service.partial_sample() {
            qp::Queue::Recovering
        } else {
            qp::Queue::Below
        }
    }

    fn can_renew(&self, kind: qp::Kind) -> bool {
        self.renew_reference
            && kind == qp::Kind::Change
            && !self.rate_stale
            && self.burst_limit.is_none()
            && self.big_frame_us > 0
    }

    fn choose_quality(
        &mut self,
        kind: qp::Kind,
        qp_budget: qp::Budget,
        pixels: u64,
        area: Option<Area>,
    ) -> qp::Choice {
        // 变了的抽样点（QP 表里它们不算静止的部分，见 qp::QpMap）
        let moved = area.is_some().then(|| self.area.changed());
        let choice = match self.coarse_qp.take() {
            Some(q) => qp::Choice {
                source: "override",
                candidate: q,
                qp: self.qp.capped(kind, q),
                step: None,
            },
            None => self
                .qp
                .choose(kind, qp_budget, pixels, area.map(|a| a.by_detail), moved),
        };
        if self.can_renew(kind) {
            return self.qp.renew_reference(choice, qp_budget, pixels, moved);
        }
        if kind == qp::Kind::Refine
            && !self.rate_stale
            && self.service.is_some_and(|s| s.calibration_allowed())
        {
            return self.refine_cost.corrected(
                choice,
                self.qp.refine_allowance(qp_budget.target, qp_budget.queue),
            );
        }
        choice
    }

    fn admit_software(&mut self, plan: &Plan) -> Option<refine::Quote> {
        let qp = plan.choice.qp;
        // 补清晰补不动了（降一步的量链路一次装不下，见 qp::REFINE_STEP_KEY_TIMES）：这个码率下就算补完，
        // 不再编（否则画面不动也一直按同一个 QP 编空帧）。画面再变时重新开始补。
        if plan.kind == qp::Kind::Refine && self.qp.top().is_some_and(|now| qp >= now) {
            self.refine_left = 0;
            self.detail = Detail::Idle;
            encode_log::record(
                self.frame_id,
                self.frame_at,
                format_args!("outcome=no_improvement {plan}"),
            );
            return None;
        }
        let quote = refine::Quote(self.refine_estimate(plan.choice, plan.budget.target));
        if quote.0.is_some_and(|q| self.defer_refine(q)) {
            self.deferred = true;
            encode_log::record(
                self.frame_id,
                self.frame_at,
                format_args!("outcome=defer_refine {plan}{quote}"),
            );
            return None;
        }
        Some(quote)
    }

    fn run_software(&mut self, picture: &Picture<'_>, plan: &Plan) -> Result<Output, Error> {
        let (asked, prime) = plan.opening_qp(self.soft.info().traits.first_frame_qp);
        let first = self
            .submit_soft(
                picture.source,
                picture.budget,
                asked,
                plan.kind == qp::Kind::Key,
            )
            .inspect_err(|_| {
                encode_log::record(
                    self.frame_id,
                    self.frame_at,
                    format_args!("outcome=first_error {plan} asked={asked} prime={prime}"),
                )
            })?;

        let mut output = Output {
            qp: asked,
            asked,
            prime,
            first_bytes: u64::try_from(first.data.len()).unwrap_or(u64::MAX),
            first_key: first.key,
            initial: first.timing,
            data: first.data,
            key: first.key,
            whole: picture
                .area
                .is_none_or(|a| a.by_points >= qp::LARGE_CHANGE_PERMILLE),
            retry: Retry::Ineligible,
        };
        if plan.kind == qp::Kind::Change && output.whole && self.big_frame_us != 0 {
            self.retry_scene_change(picture, plan, &mut output)?;
        }
        Ok(output)
    }

    /// 后端已经更新参考，只能改用关键帧重编。不能突破这幅画面的质量上限。
    fn retry_scene_change(
        &mut self,
        picture: &Picture<'_>,
        plan: &Plan,
        output: &mut Output,
    ) -> Result<(), Error> {
        let bytes = output.first_bytes;
        let asked = output.asked;
        let Some(q) = self.qp.overshoot_qp(bytes, asked, plan.budget.key_allowed) else {
            output.retry = Retry::NotNeeded;
            return Ok(());
        };
        if !self.qp.allows(q) {
            output.retry = Retry::Blocked(q);
            return Ok(());
        }
        let again = self
            .submit_soft(picture.source, picture.budget, q, true)
            .inspect_err(|_| {
                encode_log::record(
                    self.frame_id,
                    self.frame_at,
                    format_args!(
                        "outcome=retry_error {plan} asked={asked} first_bytes={bytes} retry_qp={q}"
                    ),
                )
            })?;
        output.retry = Retry::Encoded(again.timing.compute_us);
        output.key = again.key;
        output.data = again.data;
        output.qp = q;
        self.key_reason = "整屏变化编出来远超大帧时限，按实际大小重编成关键帧";
        Ok(())
    }

    fn commit_quality(
        &mut self,
        picture: &Picture<'_>,
        plan: &Plan,
        output: &Output,
        kind: qp::Kind,
        actual: u64,
    ) {
        let area = picture.area;
        // 这一帧编了画面的哪些地方（更新 QP 表）：关键帧整幅，变化帧按抽样点，补清晰的帧画面没变；没抽样时不知道
        let coded = match (kind, area) {
            (qp::Kind::Key, _) => qp::Coded::Whole(self.area.detail()),
            (qp::Kind::Change, Some(_)) => {
                qp::Coded::Changed(self.area.changed(), self.area.detail())
            }
            (qp::Kind::Refine, _) => qp::Coded::Unchanged,
            (qp::Kind::Change, None) => qp::Coded::Unknown,
        };
        if let Some(samples) = self.detail.commit_samples(kind, actual) {
            self.qp.commit_rows(samples, actual, output.qp, plan.budget);
        } else {
            self.qp.commit_frame(
                kind,
                actual,
                output.qp,
                picture.pixels(),
                coded,
                plan.budget,
            );
        }
    }

    fn commit_software(
        &mut self,
        picture: &Picture<'_>,
        plan: &Plan,
        output: &Output,
        quote: &refine::Quote,
    ) -> EncodedFrame {
        let kind = if output.key { qp::Kind::Key } else { plan.kind };
        if kind != qp::Kind::Refine {
            self.timing.qp_cap = self.qp.active_cap();
        }
        let actual = u64::try_from(output.data.len()).unwrap_or(u64::MAX);
        self.refine_cost
            .observe(kind, plan.choice, plan.budget.target, actual, picture.area);
        self.commit_quality(picture, plan, output, kind, actual);
        output.record(self, plan, quote, picture.area);
        self.force_key = false;
        if output.key {
            let reason = std::mem::take(&mut self.key_reason);
            self.note_key(reason, plan.fresh, picture.size);
        }
        self.refine_left = Self::refinement_steps(self.detail.done(kind) || self.qp.converged());
        self.timing.qp = Some(output.qp);
        self.finish(&output.data, output.key, picture.size, Some(output.qp))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::{
        media::{MediaSender, SenderConfig},
        time::Time,
        video::Codec,
    };

    #[test]
    fn missing_feedback_cannot_approve_a_reference_upgrade() {
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_fec(peerdesk_core::transport::Fec::Rs);
        tx.set_reports(true);
        let mut enc = H264Encoder::new(30);
        enc.service = Some(tx.start_frame(Time::ZERO, 50_000).service.unwrap());
        assert_eq!(
            enc.queue_evidence(qp::Kind::Change, 50_000),
            qp::Queue::Unknown
        );
        enc.service = Some(crate::tests::sampled_service(1701));
        assert_eq!(
            enc.queue_evidence(qp::Kind::Change, 50_000),
            qp::Queue::Below
        );
    }
}
