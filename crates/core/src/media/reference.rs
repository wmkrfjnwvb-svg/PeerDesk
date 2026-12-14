//! 参考链只消费已经结算的证据和成功发布的关键帧号。
//! 保留原有保守恢复策略。未知与明确作废可以暂时有相同动作，原因必须可区分。
use super::{Outcome, Settlement};

#[derive(Debug, Default)]
pub(super) struct Reference {
    anchor: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Intent {
    Keep,
    Superseded,
    RecoverAbandoned,
    RecoverUnverified,
}

impl Reference {
    pub fn publish_key(&mut self, id: u32) {
        self.anchor = id;
    }

    pub fn anchor(&self) -> u32 {
        self.anchor
    }

    pub fn assess(&self, event: Settlement) -> Intent {
        match event.result {
            Outcome::Delivered => Intent::Keep,
            _ if event.id < self.anchor => Intent::Superseded,
            Outcome::Abandoned => Intent::RecoverAbandoned,
            Outcome::Unconfirmed | Outcome::OutsideWindow => Intent::RecoverUnverified,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receipt_gap_and_a_receiver_skip_have_different_causes() {
        let mut reference = Reference::default();
        reference.publish_key(383);
        for (result, expected) in [
            (Outcome::Delivered, Intent::Keep),
            (Outcome::Abandoned, Intent::RecoverAbandoned),
            (Outcome::OutsideWindow, Intent::RecoverUnverified),
            (Outcome::Unconfirmed, Intent::RecoverUnverified),
        ] {
            assert_eq!(reference.assess(Settlement { id: 384, result }), expected);
        }
        reference.publish_key(386);
        for result in [
            Outcome::Abandoned,
            Outcome::Unconfirmed,
            Outcome::OutsideWindow,
        ] {
            assert_eq!(
                reference.assess(Settlement { id: 384, result }),
                Intent::Superseded
            );
        }
        assert_eq!(
            reference.assess(Settlement {
                id: 386,
                result: Outcome::Unconfirmed
            }),
            Intent::RecoverUnverified
        );
    }
}
