//! 开编准入是一次只读判断。应用、编码器和网络压力必须可以同时解释。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admission {
    pub key_pending: bool,
    pub recent_bytes: u64,
    pub rate_window_bytes: u64,
    pub frame_floor_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Reference,
    InFlight,
    Pacer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Start,
    Encoding,
    Unchanged,
    Cadence,
    Network(Block),
}

#[derive(Debug, Clone, Copy)]
pub struct Opportunity {
    pub wanted: bool,
    pub due: bool,
    pub encoding: bool,
    pub pacer_busy: bool,
    pub admission: Admission,
}

impl Opportunity {
    #[must_use]
    pub fn transport(self) -> Option<Block> {
        None
    }

    #[must_use]
    pub fn decision(self) -> Decision {
        Decision::Start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> Opportunity {
        Opportunity {
            wanted: true,
            due: true,
            encoding: false,
            pacer_busy: false,
            admission: Admission {
                key_pending: false,
                recent_bytes: 2000,
                rate_window_bytes: 1000,
                frame_floor_bytes: 2000,
            },
        }
    }

    #[test]
    fn encoding_hides_no_reference_or_queue_pressure() {
        let mut input = ready();
        input.encoding = true;
        input.admission.key_pending = true;
        input.pacer_busy = true;
        assert_eq!(input.decision(), Decision::Encoding);
        assert_eq!(input.transport(), Some(Block::Reference));
        assert!(input.pacer_busy);
        input.encoding = false;
        assert_eq!(input.decision(), Decision::Network(Block::Reference));
        input.admission.key_pending = false;
        assert_eq!(input.decision(), Decision::Network(Block::Pacer));
    }

    #[test]
    fn both_limits_use_a_strict_comparison_and_keep_the_larger_window() {
        let mut input = ready();
        assert_eq!(input.decision(), Decision::Start);
        input.admission.recent_bytes += 1;
        assert_eq!(input.transport(), Some(Block::InFlight));
        input.admission.rate_window_bytes = 2001;
        assert_eq!(input.decision(), Decision::Start);
        input.admission.recent_bytes = 2002;
        input.pacer_busy = true;
        assert_eq!(input.decision(), Decision::Network(Block::InFlight));
    }

    #[test]
    fn a_blocked_transport_does_not_explain_an_absent_frame() {
        let mut input = ready();
        input.pacer_busy = true;
        input.wanted = false;
        input.due = false;
        assert_eq!(input.decision(), Decision::Unchanged);
        input.wanted = true;
        assert_eq!(input.decision(), Decision::Cadence);
        assert_eq!(input.transport(), Some(Block::Pacer));
    }
}
