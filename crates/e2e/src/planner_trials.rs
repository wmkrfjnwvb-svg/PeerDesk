//! 仿真进程一次选定试验组合。产品和核心不读取环境变量。
use peerdesk_core::media::planner::{Policy, Reserve};

pub(super) fn policy() -> Result<Policy, crate::Error> {
    let Ok(mode) = std::env::var("PEERDESK_SIM_PLANNER") else {
        return Ok(Policy::default());
    };
    let mut policy = Policy::default();
    for part in mode.split(',') {
        match part {
            #[cfg(all(feature = "h264-plan-repair", feature = "h264-scroll-strip"))]
            "scroll" => policy.scroll = true,
            #[cfg(feature = "h264-plan-repair")]
            "anticipate" => policy.anticipate = true,
            #[cfg(feature = "h264-plan-repair")]
            "next" => policy.next_refinement = true,
            #[cfg(all(feature = "h264-plan-repair", feature = "h264-scroll-strip"))]
            "bridge" => policy.bridge = true,
            #[cfg(feature = "h264-scroll-strip")]
            "probe-detail" => policy.probe_detail = true,
            #[cfg(all(feature = "h264-plan-clock", feature = "h264-recovery-preview"))]
            "probe-copy" => policy.probe_copy = true,
            #[cfg(feature = "h264-recovery-preview")]
            "key-preview" => policy.key_preview = true,
            "spacing" => policy.spacing = true,
            "burst-tail" => policy.burst_tail = true,
            "defer-probe" => policy.defer_probe = true,
            "clock" => policy.clock = true,
            "progress" => policy.reserve = Reserve::Progress,
            "reserve" => policy.reserve = Reserve::Confirmed,
            "forecast" => policy.reserve = Reserve::Forecast,
            "tail" => policy.tail = true,
            #[cfg(feature = "h264-plan-repair")]
            "small-tail" => {
                policy.repair = true;
                policy.small_tail = true;
            }
            "repair" => policy.repair = true,
            "paired" => policy.paired_only = true,
            "detail" => policy.tiles.detail = true,
            "exposed" => policy.tiles.exposed = true,
            "budget" => policy.tiles.refine_budget = 3400,
            "off" => {}
            _ => {
                return Err(crate::Error::Inconsistent(
                    "unknown PEERDESK_SIM_PLANNER option",
                ))
            }
        }
    }
    Ok(policy)
}
