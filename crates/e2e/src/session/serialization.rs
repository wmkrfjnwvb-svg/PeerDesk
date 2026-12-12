//! 仅供显式选择的布局 1 单会话作反事实诊断。历史世界标识和原有发送端保持不变。
use super::{drive, Finished, Shared, Spec};
use crate::NetworkPlan;
use peerdesk_core::{
    sim::{Link, Net},
    Error, Time,
};

const BAD: Error = Error::InvalidArgument("容量积分需要从零开始的有限时长、限速单链路");

/// 动态参数在原布局开始源帧时才生效。同一源帧重叠多次修改，最后一项生效。
fn schedule(links: &[(u64, Link)], interval: u64, end: Time) -> Result<Vec<(Time, u64)>, Error> {
    if !matches!(links.first(), Some((0, _))) || interval == 0 || end == Time::ZERO {
        return Err(BAD);
    }
    let mut changes = Vec::new();
    let mut before = 0;
    for &(at, link) in links {
        if at < before {
            return Err(BAD);
        }
        before = at;
        if at >= end.micros() {
            continue;
        }
        let t = Time(at.div_ceil(interval).checked_mul(interval).ok_or(BAD)?);
        if t >= end {
            continue;
        }
        if link.spikes.is_some() || link.doze.is_some() || link.busy.is_some() {
            return Err(Error::InvalidArgument(
                "分段容量对照不支持带随机状态的延迟模型",
            ));
        }
        let rate = if link.up {
            link.rate_bps.filter(|&b| b != 0).ok_or(BAD)?
        } else {
            0
        };
        if let Some((last, previous)) = changes.last_mut() {
            if *last == t {
                *previous = rate;
                continue;
            }
        }
        changes.push((t, rate));
    }
    Ok(changes)
}

pub(crate) fn with_service(spec: Spec<'_>) -> Result<Vec<Finished>, Error> {
    let s = spec.s;
    let NetworkPlan::Layout1(links) = &s.network else {
        return Err(BAD);
    };
    if spec.start != Time::ZERO || spec.extra != 0 || spec.reverse {
        return Err(BAD);
    }
    let frame = 1_000_000_u64.checked_div(u64::from(s.fps)).ok_or(BAD)?;
    let frames = s
        .phases
        .iter()
        .try_fold(0_u64, |n, p| n.checked_add(u64::from(p.frames)))
        .ok_or(BAD)?;
    let end = Time(frame.checked_mul(frames).ok_or(BAD)?);
    let changes = schedule(links, frame, end)?;
    let net = Net::with_trace(s.seed, 0, 1, &changes, end)?;
    let results = drive(Shared::new(net, vec![0]), links.clone(), &[spec], false)?;
    if results.iter().any(|r| r.outcome.net.unroutable > 0) {
        return Err(Error::Inconsistent("容量积分的观测期或端点不完整"));
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(bps: u64) -> Link {
        Link {
            rate_bps: Some(bps),
            ..Link::lan()
        }
    }

    #[test]
    fn last_change_in_a_source_frame_wins_and_the_end_is_exclusive() -> Result<(), Error> {
        let steps = [
            (0, link(2000)),
            (6_000_000, link(250340)),
            (6_001_000, link(250341)),
            (9_999_899, link(20)),
        ];
        assert_eq!(
            schedule(&steps, 33333, Time(9_999_900))?,
            [(Time::ZERO, 2000), (Time(6_033_273), 250341)]
        );
        assert!(schedule(&[(1, link(2000))], 33333, Time(9_999_900)).is_err());
        assert!(schedule(&[(0, Link::lan())], 33333, Time(9_999_900)).is_err());
        let with_spikes = Link {
            spikes: Some(peerdesk_core::sim::Spikes {
                every_us: 10,
                length_us: 2,
                max_us: 2,
            }),
            ..link(2000)
        };
        assert!(schedule(&[(0, with_spikes)], 1, Time(8)).is_err());
        let down = Link {
            up: false,
            ..Link::ideal()
        };
        assert_eq!(
            schedule(&[(0, down), (4, link(1))], 2, Time(8))?,
            [(Time(0), 0), (Time(4), 1)]
        );
        assert!(schedule(&[(0, link(2)), (5, link(3)), (3, link(4))], 1, Time(8)).is_err());
        Ok(())
    }

    #[test]
    fn precomputed_service_changes_a_packet_already_transmitting_both_ways() -> Result<(), Error> {
        let mut integrated = Net::with_trace(
            12,
            0,
            1,
            &[(Time::ZERO, 2_000), (Time(6_000_000), 250_340)],
            Time(10_000_000),
        )?;
        let mut original = Net::new(12);
        let wire = Link {
            delay_us: 0,
            jitter_us: 0,
            ..link(2_000)
        };
        for net in [&mut original, &mut integrated] {
            net.set_link(0, 1, wire);
            net.advance_to(Time(5_000_000));
            net.send(0, 1, 1194, ());
            net.send(1, 0, 1194, ());
        }
        assert_eq!(original.peek_time(), Some(Time(9_776_000)));
        assert_eq!(integrated.peek_time(), Some(Time(6_030_167)));
        assert_eq!(integrated.in_flight(), 2);
        assert_eq!(integrated.backlog_us(0, 1), integrated.backlog_us(1, 0));
        Ok(())
    }

    #[test]
    fn loss_precedes_service_and_unfinished_is_distinct_from_a_queue_drop() -> Result<(), Error> {
        let mut net = Net::with_trace(21, 0, 1, &[(Time::ZERO, 2000)], Time(1_000_000))?;
        let wire = Link {
            max_queue_us: 200_000,
            ..link(2_000)
        };
        net.set_link(
            0,
            1,
            Link {
                loss_permille: 1000,
                ..wire
            },
        );
        net.send(0, 1, 1194, ());
        assert_eq!(net.backlog_us(0, 1), 0);
        net.set_link(0, 1, wire);
        net.send(0, 1, 1194, ());
        net.send(0, 1, 1194, ());
        assert_eq!(net.in_flight(), 1);
        assert_eq!(net.stats().lost, 1);
        assert_eq!(net.stats().queue_dropped, 1);
        assert!(net.peek_time().is_none());
        Ok(())
    }
}
