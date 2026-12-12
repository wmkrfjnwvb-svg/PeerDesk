//! 仅归因已协商阶段反馈的第一幅画面。发送端计时与接收端区间分开呈报。
//! 不跨机器相减、不推断物理显示时刻，也不把编码器产量当成网络容量。

use peerdesk_core::{
    stage_feedback::{DecodeResult, Observation, Record},
    Time,
};

/// 以微秒为单位。编码任务耗时包含在编码往返中，接收端各段包含在发送到返回中。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstFrameTiming {
    pub handshake_rtt_us: u64,
    pub media_to_capture_us: u64,
    pub capture_to_job_us: u64,
    pub job_to_ready_us: u64,
    pub encoder_worker_us: u64,
    pub ready_to_submit_us: u64,
    pub submit_to_report_us: u64,
    pub media_to_report_us: u64,
    pub encoded_bytes: usize,
    pub result: DecodeResult,
    pub assembly_us: Option<u32>,
    pub decoder_queue_us: Option<u32>,
    pub decoder_worker_us: Option<u32>,
    pub report_age_us: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Local {
    pub captured: Time,
    pub started: Time,
    pub ready: Time,
    pub worker_us: u64,
    pub bytes: usize,
}

pub(super) struct FirstFrame {
    media: Time,
    handshake_rtt_us: u64,
    local: Option<Local>,
    report: Option<FirstFrameTiming>,
}

impl FirstFrame {
    pub(super) const fn new(media: Time, handshake_rtt_us: u64) -> Self {
        Self {
            media,
            handshake_rtt_us,
            local: None,
            report: None,
        }
    }

    pub(super) fn encoded(&mut self, local: Local) {
        self.local.get_or_insert(local);
    }

    pub(super) fn accepted(
        &mut self,
        latest: &peerdesk_core::stage_feedback::Latest,
        media: &peerdesk_core::media::MediaSender,
    ) {
        if self.report.is_some() {
            return;
        }
        let Some(report) = latest.get().filter(|v| v.record.identity().frame == 1) else {
            return;
        };
        if let Some(sent) = media.stage_submitted_at(report.record.identity()) {
            self.observe(report, sent);
        }
    }

    fn observe(&mut self, observation: Observation, submitted: Time) {
        let Record::ReceiveDone {
            identity,
            result,
            assembly,
            queue,
            service,
        } = observation.record
        else {
            return;
        };
        let Some(local) = self.local else {
            return;
        };
        if identity.frame != 1
            || self.report.is_some()
            || submitted < local.ready
            || submitted > observation.received_at
        {
            return;
        }
        self.report = Some(FirstFrameTiming {
            handshake_rtt_us: self.handshake_rtt_us,
            media_to_capture_us: local.captured.since(self.media),
            capture_to_job_us: local.started.since(local.captured),
            job_to_ready_us: local.ready.since(local.started),
            encoder_worker_us: local.worker_us,
            ready_to_submit_us: submitted.since(local.ready),
            submit_to_report_us: observation.received_at.since(submitted),
            media_to_report_us: observation.received_at.since(self.media),
            encoded_bytes: local.bytes,
            result,
            assembly_us: assembly.get(),
            decoder_queue_us: queue.get(),
            decoder_worker_us: service.get(),
            report_age_us: observation.report_age.get(),
        });
    }

    pub(super) const fn report(&self) -> Option<FirstFrameTiming> {
        self.report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::{
        stage_feedback::{DurationUs, Identity},
        video::{Codec, FrameHeader},
    };
    fn observed(frame: u32, result: DecodeResult) -> Observation {
        let identity = Identity {
            frame,
            reference: 0,
            header: FrameHeader {
                codec: Codec::H264,
                key: true,
                width: 1440,
                height: 900,
            },
        };
        Observation {
            record: Record::receive_done(identity, result, Some(180_000), None, Some(9_000)),
            report_age: DurationUs::measured(7_000),
            received_at: Time(600_000),
        }
    }

    const LOCAL: Local = Local {
        captured: Time(110_000),
        started: Time(115_000),
        ready: Time(275_000),
        worker_us: 150_000,
        bytes: 227_442,
    };

    #[test]
    fn a_slow_first_job_does_not_charge_encoding_or_decoding_twice() -> Result<(), &'static str> {
        let mut start = FirstFrame::new(Time(100_000), 180_000);
        start.encoded(LOCAL);
        start.observe(observed(1, DecodeResult::Picture), Time(280_000));
        let t = start.report().ok_or("缺少首图阶段报告")?;
        assert_eq!(t.media_to_capture_us, 10_000);
        assert_eq!(t.capture_to_job_us, 5_000);
        assert_eq!(t.job_to_ready_us, 160_000);
        assert_eq!(t.encoder_worker_us, 150_000);
        assert_eq!(t.ready_to_submit_us, 5_000);
        assert_eq!(t.submit_to_report_us, 320_000);
        assert_eq!(t.media_to_report_us, 500_000);
        assert_eq!(
            t.media_to_report_us,
            t.media_to_capture_us
                + t.capture_to_job_us
                + t.job_to_ready_us
                + t.ready_to_submit_us
                + t.submit_to_report_us
        );
        assert_eq!(t.assembly_us, Some(180_000));
        assert_eq!(t.decoder_queue_us, None);
        assert_eq!(t.decoder_worker_us, Some(9_000));
        assert_eq!(t.report_age_us, Some(7_000));
        assert_eq!(t.encoded_bytes, 227_442);
        assert_eq!(t.handshake_rtt_us, 180_000);
        Ok(())
    }

    #[test]
    fn missing_feedback_cannot_be_filled_by_another_picture_or_a_late_success() {
        let mut start = FirstFrame::new(Time(100_000), 0);
        let ok = observed(1, DecodeResult::Picture);
        start.observe(ok, Time(290_000));
        start.encoded(LOCAL);
        start.observe(observed(2, DecodeResult::Picture), Time(290_000));
        start.observe(ok, Time(200_000));
        start.observe(ok, Time(600_001));
        assert_eq!(start.report(), None);
        start.observe(observed(1, DecodeResult::Failed), Time(285_000));
        start.observe(ok, Time(290_000));
        assert_eq!(start.report().map(|r| r.result), Some(DecodeResult::Failed));
    }
}
