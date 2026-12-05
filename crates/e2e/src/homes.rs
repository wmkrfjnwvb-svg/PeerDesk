//! 分段路径的固定场景（`docs/research/Q-redesign/a2-plan.md` 第 8 节“分段路径”）：两个用有线宽带、家里用 Wi-Fi 的家庭，
//! 加“B 家有人看视频”“A 家有人上传”两种家里的干扰。
//!
//! 参数都是**占位**，按 `industry-network-types.md` 取一个有代表性的点；A3 按网络类型抽样之后由抽样替换：
//! - 局域网（Wi-Fi）：50 Mbps、单程 1.5 ms、不乱序的 3 ms 抖动（Wi-Fi 在链路层按序重传）、0.5% 独立丢包；
//! - 家庭出口（美国有线）：下行 100 Mbps、上行 10 Mbps（M-Lab 多数用户 P75 是 50–100 下、4–12 上，第 1 节）；
//!   单程 5 ms（FCC 第 13 期 cable 空闲 RTT 技术平均 19 ms，路由器到最近的测试服务器，第 3 节）；丢尾，
//!   上行队列 200 ms、下行 100 ms（FCC cable 满载比空闲多出的排队：上行 +65 到 +230 ms，下行 47–379 ms 的满载 RTT，第 3、4 节）；
//! - 公网：单程 20 ms（两个家庭在美国两地）。
//!
//! 交叉流量的往返只有它挂的那一段自己的传播延迟（`Segmented::add_cross` 的限制），比真实的下载、上传往返短；
//! A3 给交叉流加单独的往返之前，它们比真实的更“凶”。

use peerdesk_core::path::segments::{Segment, SegmentedConfig};
use peerdesk_core::path::{
    Aqm, BottleneckConfig, Capacity, CrossSpec, Delay, Dir, DirConfig, Loss, Noise, PathConfig,
    QueueLimit, Receiver, TcpConfig, TickGate,
};
use peerdesk_core::sim::{Busy, Doze, Spikes};
use peerdesk_core::time::Time;

use crate::encode_time::EncodeTime;
use crate::{Action, NetworkPlan, Phase, Scenario, SegmentCross, SegmentedPlan};

/// Wi-Fi 局域网一个方向。
#[must_use]
pub fn wifi() -> DirConfig {
    DirConfig {
        bottleneck: BottleneckConfig {
            capacity: Capacity::Constant {
                rate_bps: 50_000_000,
            },
            limit: QueueLimit::delay(50_000),
            aqm: Aqm::TailDrop,
        },
        loss: Loss::Independent { ppm: 5_000 },
        delay: Delay::Fixed(1_500),
        noise: Noise {
            jitter_us: 3_000,
            fifo_jitter: true,
            ..Noise::default()
        },
        ..DirConfig::default()
    }
}

/// 有线宽带出口一个方向：`rate_bps` 的丢尾瓶颈，排队上限 `queue_us`，单程 5 ms。
#[must_use]
pub fn cable(rate_bps: u64, queue_us: u64) -> DirConfig {
    DirConfig {
        bottleneck: BottleneckConfig {
            capacity: Capacity::Constant { rate_bps },
            limit: QueueLimit::delay(queue_us),
            aqm: Aqm::TailDrop,
        },
        delay: Delay::Fixed(5_000),
        ..DirConfig::default()
    }
}

/// 有线上行（10 Mbps，200 ms 丢尾）。
#[must_use]
pub fn cable_up() -> DirConfig {
    cable(10_000_000, 200_000)
}

/// 有线下行（100 Mbps，100 ms 丢尾）。
#[must_use]
pub fn cable_down() -> DirConfig {
    cable(100_000_000, 100_000)
}

/// 两个家庭：A、B 都是 Wi-Fi 加有线宽带，中间公网单程 20 ms。
/// A 出口段的正向是 A 的上行，B 出口段的正向是 B 的下行（画面从 A 走向 B）。
#[must_use]
pub fn two_homes() -> SegmentedConfig {
    SegmentedConfig {
        segments: [
            PathConfig::symmetric(wifi()),
            PathConfig {
                forward: cable_up(),
                reverse: cable_down(),
            },
            PathConfig::symmetric(DirConfig {
                delay: Delay::Fixed(20_000),
                ..DirConfig::default()
            }),
            PathConfig {
                forward: cable_down(),
                reverse: cable_up(),
            },
            PathConfig::symmetric(wifi()),
        ],
    }
}

/// 两个家庭，家里没有别的流量。
#[must_use]
pub fn quiet() -> SegmentedPlan {
    SegmentedPlan {
        start: two_homes(),
        ..SegmentedPlan::default()
    }
}

/// B 家有人看视频：从 `start` 起，B 出口下行上一阵一阵的 TCP 下载（每一阵 1 条连接取 2–3 MB，空闲时长指数分布、
/// 均值 4 秒，大约是自适应码率的视频按块取流的样子）。码率和节奏是占位，A3 按真实视频网站取。
pub fn b_watching_video(plan: &mut SegmentedPlan, start: Time) {
    plan.cross.push(SegmentCross::new(
        Segment::BEgress,
        Dir::Forward,
        CrossSpec::Bursts {
            cfg: TcpConfig::default(),
            connections: 1,
            min_bytes: 2_000_000,
            max_bytes: 3_000_000,
            mean_off_us: 4_000_000,
            start_on: true,
            start,
        },
    ));
}

/// A 家有人上传：从 `start` 起，A 出口上行挂一条发不完的 TCP。`aqm` 为真时 A 的上行开 CoDel（对照：
/// Comcast 开上行 AQM 后满载延迟 15–30 ms，没开平均约 250 ms，`industry-network-types.md` 第 4 节；他们用的是 PIE，这里是 CoDel）。
pub fn a_uploading(plan: &mut SegmentedPlan, start: Time, aqm: bool) {
    if aqm {
        plan.start
            .segment_mut(Segment::AEgress)
            .forward
            .bottleneck
            .aqm = Aqm::codel();
    }
    plan.cross.push(SegmentCross::new(
        Segment::AEgress,
        Dir::Forward,
        CrossSpec::Tcp {
            cfg: TcpConfig::default(),
            start,
            bytes: None,
        },
    ));
}

/// 2026-11-30 用户实测“局域网 Win 控 Win”的复刻（量尺，不是门槛）：两台 Windows 在同一个 Wi-Fi 局域网里，
/// 被控端 1920×1080、Quick Sync 硬编、经典估计器 classic-v1、画像 stable。数据来自被控端日志 05:15:23–05:16:49 那一次会话
/// （`scripts/log-to-trace.py` 抽出的每秒数据，共 87 秒）；日志不进仓库，下面的数是从它量出来的。
///
/// - 链路容量 25 Mbps：起步探测 05:15:23 “链路容量至少 26530 kbps”；交叉流量期间包串测得 10–42 Mbps（噪声大），
///   取日志给的 18–26 Mbps 区间的上沿附近；
/// - 单程 6 ms：会话里 RTT 最小 13 ms、安静时中位 16 ms（反向另算，两个方向各 6 ms，余下是抖动和排队）；
/// - 安静时的排队读数：中位 6 ms、p90 14 ms（日志 05:15:25–05:15:41 的 19 秒），和 `e2e.rs` 的 `real_log_rhythm`
///   用同一组 Wi-Fi 噪声（3 ms 不乱序抖动、省电唤醒 50/25 ms、尖峰、接收端偶尔忙）标定；
/// - 没有随机丢包：整段日志每秒的丢包都是 0‰；
/// - 交叉流量：05:15:44 起（会话第 21 秒）RTT 从 15 ms 涨到 41–72 ms（中位 54 ms，比安静时多 38 ms），排队读数中位 28、
///   p90 44、最大 65 ms，延迟趋势 −1.8 到 +2.6 ms（平的），05:16:38（第 75 秒）RTT 回到 25 ms 以下，共 54 秒。
///   用一条发不完的 TCP（别人在下载）挂在局域网段正向（画面方向）、排队上限 50 ms 的丢尾瓶颈上：TCP 锯齿的下半在
///   BDP 之上，排队常驻 20–50 ms、趋势是平的，和日志同形。交叉流的往返只有这一段自己的 12 ms（比真实下载短），
///   所以它在满队列时比真实的更“凶”，丢尾偶尔也会丢我们的包（日志里一个都没有，见测量报告）。
pub const LAN_REPLICA_CROSS_START_US: u64 = 21_000_000;
/// 见 [`LAN_REPLICA_CROSS_START_US`]：交叉流量撤掉的时刻（会话第 75 秒）。
pub const LAN_REPLICA_CROSS_END_US: u64 = 75_000_000;
/// 日志里的局域网链路容量（比特每秒），见 [`LAN_REPLICA_CROSS_START_US`]。
pub const LAN_REPLICA_RATE_BPS: u64 = 25_000_000;

/// 2026-11-30 复刻的局域网 Wi-Fi 一个方向，见 [`LAN_REPLICA_CROSS_START_US`]。
#[must_use]
pub fn lan_replica_wifi() -> DirConfig {
    DirConfig {
        bottleneck: BottleneckConfig {
            capacity: Capacity::Constant {
                rate_bps: LAN_REPLICA_RATE_BPS,
            },
            limit: QueueLimit::delay(50_000),
            aqm: Aqm::TailDrop,
        },
        delay: Delay::Fixed(6_000),
        noise: Noise {
            jitter_us: 3_000,
            fifo_jitter: true,
            spikes: Some(Spikes {
                every_us: 700_000,
                length_us: 30_000,
                max_us: 28_000,
            }),
            doze: Some(Doze {
                idle_us: 50_000,
                wake_us: 25_000,
            }),
            ..Noise::default()
        },
        receiver: Receiver {
            busy: Some(Busy {
                every_us: 500_000,
                length_us: 20_000,
            }),
            ..Receiver::default()
        },
        ..DirConfig::default()
    }
}

/// 2026-11-30 局域网 Win 控 Win 的网络：只有 A 的局域网一段有东西（Wi-Fi），其余四段什么都不加；
/// `cross_bytes` 是交叉的那条 TCP 要发的字节数，`None` 是不加交叉流量（对照）。
/// 交叉流量没有“撤掉”的接口，所以用有限的字节数：54 秒实际送达约 164 MB（满速 25 Mbps 是 169 MB，扣掉头部和我们自己的流量，测量校准）。
#[must_use]
pub fn lan_replica(cross_bytes: Option<u64>) -> SegmentedPlan {
    let mut plan = SegmentedPlan::default();
    plan.start.segment_mut(Segment::ALan).forward = lan_replica_wifi();
    plan.start.segment_mut(Segment::ALan).reverse = lan_replica_wifi();
    if let Some(bytes) = cross_bytes {
        plan.cross.push(SegmentCross::new(
            Segment::ALan,
            Dir::Forward,
            CrossSpec::Tcp {
                cfg: TcpConfig::default(),
                start: Time(LAN_REPLICA_CROSS_START_US),
                bytes: Some(bytes),
            },
        ));
    }
    plan
}

/// 2026-12-05 复刻里闸门放行的速率，也就是这条路的真实容量（比特每秒）。
pub const REPLICA_1205_RATE_BPS: u64 = TickGate::MEASURED_1205.rate_bps;

/// 2026-12-05 用户实测（Windows 被控端 → Mac 控制端，公网打洞直连，6 分钟）的网络：
/// - A 的出口正向（画面走的方向）有一个按拍放行的闸门（[`TickGate::MEASURED_1205`]：前 3 个包马上走，其余的等下一个
///   10 ms 整拍，一桶 25 KB，之后 20 Mbps），参数、标定和“它在哪一层”的排查见 `peerdesk_core::path` 的 `gate.rs`。别的层都不加：
///   实测里链路容量就是闸门放行的速率，没有另外的瓶颈；
/// - 公网一段单程 29 ms（实测最小往返 57.8 ms）；
/// - B 的局域网是 Wi-Fi：到路由器 2.6–2.9 ms（体检日志），这里单程 1 ms 加 0–0.8 ms 不乱序的抖动
///   （实测里整拍放出来的包到达时刻离格子的四分位距是 0.8 ms），再加整帧一起晚到的延迟变化（[`REPLICA_1205_SPIKES`]）。
///
/// 拍子的相位由 `seed` 定（0–10 ms），不同种子下帧和拍子的相对位置不同。
#[must_use]
pub fn gated_1205(seed: u64) -> SegmentedPlan {
    let gate = TickGate {
        phase_us: seed.wrapping_mul(2_654_435_761) % TickGate::MEASURED_1205.tick_us,
        ..TickGate::MEASURED_1205
    };
    let mut plan = SegmentedPlan::default();
    plan.start.segment_mut(Segment::AEgress).forward = DirConfig {
        gate: Some(gate),
        ..DirConfig::default()
    };
    *plan.start.segment_mut(Segment::Public) = PathConfig::symmetric(DirConfig {
        delay: Delay::Fixed(29_000),
        ..DirConfig::default()
    });
    *plan.start.segment_mut(Segment::BLan) = PathConfig::symmetric(DirConfig {
        delay: Delay::Fixed(1_000),
        noise: Noise {
            jitter_us: 800,
            fifo_jitter: true,
            spikes: Some(REPLICA_1205_SPIKES),
            ..Noise::default()
        },
        ..DirConfig::default()
    });
    plan
}

/// 2026-12-05 复刻里整帧一起晚到的延迟变化：平均每 45 ms 来一段 15 ms，这一段里发的包一起晚 4.5–9 ms。
///
/// 依据是码率控制量路径抖动用的那个量：相邻两帧第一个包的单程延迟之差（绝对值）。实测 p50/p75/p90 = 1.9 / 4.3 / 9.0 ms
/// （p95 18.8 ms），而 3 个包以内的帧到达时几乎不散开：延迟在变，但同一帧的包一起变，所以不能用逐包的抖动。
/// - 不加它：仿真里这个量只有零点几毫秒，“被抖动拉长”的保护几乎不起作用（实测 15% 的帧被它挡掉，仿真 4%），
///   小帧当容量样本的比例是实测的两倍多，估计低于 0.7 倍链路的时间 39%（实测 11%）；
/// - 加得太多（每 30 ms 一段、晚 5–10 ms，相邻帧之差 5.6 / 8.0 / 9.6 ms）：保护挡掉 36% 的帧，估计偏低的时间只有 2.5%。
///
/// 所以这个量要按实测标定，不能凭感觉给。长尾（19 ms 以上的 5%）没有复刻。
pub const REPLICA_1205_SPIKES: Spikes = Spikes {
    every_us: 45_000,
    length_us: 15_000,
    max_us: 9_000,
};

/// 2026-12-05 实测的编码耗时中位（微秒）：不含关键帧的 4936 帧，p10/50/90 = 14.4 / 20.0 / 31.5 ms。
/// 形状用 QSV 真机表（[`crate::encode_time::QSV_SHAPE_PERMILLE`]，p10/p90 是中位的 0.82/1.27 倍，比这次实测的 0.72/1.57 窄一些）。
///
/// 为什么复刻一定要它：帧钟 33.333 ms 和 10 ms 的拍子锁相，帧出发时刻相对拍子只有 3 个相位，
/// 小帧的跨度就只有 3 个值（实测是 0–10 ms 均匀）。真机上编码耗时逐帧不同，相位是散开的。
pub const REPLICA_1205_ENCODE_US: u32 = 20_000;

/// 2026-12-05 复刻的操作：浏览网页那样的节奏，一轮 20 秒（30 帧每秒）。
///
/// 实测 6 分钟 4943 帧（平均每秒 13.6 帧），按大小：2 KB 以下 18%、2–5 KB 20%、5–10 KB 21%、10–20 KB 15%、
/// 20–50 KB 16%、50–100 KB 6%、100 KB 以上 3%。5–50 KB 的帧是滚动、拖动窗口出来的，小帧是鼠标和打字，
/// 最大的是切页面。
#[must_use]
pub fn replica_1205_workload(rounds: u32) -> Vec<Phase> {
    let p = |action, frames| Phase { action, frames };
    let round = [
        p(Action::Dragging, 50),
        p(Action::Scrolling, 40),
        p(Action::Idle, 30),
        p(Action::Switching, 1),
        p(Action::Idle, 29),
        p(Action::Video, 20),
        p(Action::Idle, 30),
        p(Action::Pointer, 30),
        p(Action::Dragging, 40),
        p(Action::Switching, 1),
        p(Action::Idle, 29),
        p(Action::Scrolling, 30),
        p(Action::Idle, 30),
        p(Action::Typing, 30),
        p(Action::Video, 20),
        p(Action::Idle, 30),
        p(Action::Dragging, 40),
        p(Action::Switching, 1),
        p(Action::Idle, 29),
        p(Action::Pointer, 30),
        p(Action::Idle, 60),
    ];
    (0..rounds).flat_map(|_| round).collect()
}

/// 2026-12-05 复刻的整个场景：2240×1400（实测的尺寸）、产品的估计器和办公画像、码率上限 30 Mbps（实测的上限），
/// 编码耗时按实测（[`REPLICA_1205_ENCODE_US`]），网络是 [`gated_1205`]。先只做测量（`tests/gate_replica.rs`），不进门槛。
#[must_use]
pub fn replica_1205(seed: u64, rounds: u32) -> Scenario {
    let mut s = Scenario::fixed("replica-1205", replica_1205_workload(rounds));
    s.width = 2240;
    s.height = 1400;
    s.seed = seed;
    s.encode_time = EncodeTime::QsvWindows {
        median_us: REPLICA_1205_ENCODE_US,
    };
    s.network = NetworkPlan::Segmented(Box::new(gated_1205(seed)));
    s
}

/// [`replica_1205`] 的对照：同样的操作、延迟和抖动，闸门换成一个同样速率（20 Mbps）的普通瓶颈。
/// 两者的差就是“按拍放行”带来的。
#[must_use]
pub fn replica_1205_without_gate(seed: u64, rounds: u32) -> Scenario {
    let mut s = replica_1205(seed, rounds);
    s.name = "replica-1205-plain".to_owned();
    let mut plan = gated_1205(seed);
    let egress = &mut plan.start.segment_mut(Segment::AEgress).forward;
    egress.gate = None;
    egress.bottleneck.capacity = Capacity::Constant {
        rate_bps: REPLICA_1205_RATE_BPS,
    };
    s.network = NetworkPlan::Segmented(Box::new(plan));
    s
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::{run, Action, CodecKind, NetworkPlan, Phase, Scenario};

    #[test]
    fn the_1205_replica_has_the_gate_only_on_the_way_out_of_a() {
        let NetworkPlan::Segmented(plan) = replica_1205(7, 1).network else {
            panic!("复刻用分段路径");
        };
        for segment in Segment::ALL {
            let path = plan.start.segment(segment);
            assert_eq!(
                path.forward.gate.is_some(),
                segment == Segment::AEgress,
                "{segment:?}"
            );
            assert!(path.reverse.gate.is_none(), "{segment:?}");
        }
        let gate = plan.start.segment(Segment::AEgress).forward.gate.unwrap();
        assert!(gate.phase_us < gate.tick_us);
        assert_eq!(gate.rate_bps, REPLICA_1205_RATE_BPS);
        // 一轮 20 秒（30 帧每秒）
        let frames: u32 = replica_1205_workload(2).iter().map(|p| p.frames).sum();
        assert_eq!(frames, 1200);

        let plain = replica_1205_without_gate(7, 1);
        let NetworkPlan::Segmented(plan) = plain.network else {
            panic!("对照也用分段路径");
        };
        let egress = &plan.start.segment(Segment::AEgress).forward;
        assert!(egress.gate.is_none());
        assert_eq!(
            egress.bottleneck.capacity,
            Capacity::Constant {
                rate_bps: REPLICA_1205_RATE_BPS
            }
        );
    }

    #[test]
    fn the_builders_put_traffic_where_the_names_say() {
        let mut plan = quiet();
        assert!(plan.cross.is_empty());
        b_watching_video(&mut plan, Time(1));
        a_uploading(&mut plan, Time(2), true);
        assert_eq!(plan.cross[0].segment, Segment::BEgress);
        assert_eq!(plan.cross[1].segment, Segment::AEgress);
        assert!(plan.cross.iter().all(|c| c.dir == Dir::Forward));
        assert_eq!(
            plan.start.segment(Segment::AEgress).forward.bottleneck.aqm,
            Aqm::codel()
        );
        let mut tail = quiet();
        a_uploading(&mut tail, Time(2), false);
        assert_eq!(
            tail.start.segment(Segment::AEgress).forward.bottleneck.aqm,
            Aqm::TailDrop
        );
        let homes = two_homes();
        assert_eq!(homes.segment(Segment::AEgress).forward, cable_up());
        assert_eq!(homes.segment(Segment::BEgress).forward, cable_down());
        assert_eq!(homes.segment(Segment::BEgress).reverse, cable_up());
    }

    #[test]
    fn the_lan_replica_puts_wifi_and_the_download_where_the_log_says() {
        let plan = lan_replica(Some(160_000_000));
        let wifi = lan_replica_wifi();
        let lan = plan.start.segment(Segment::ALan);
        assert_eq!((&lan.forward, &lan.reverse), (&wifi, &wifi));
        assert_eq!(
            wifi.bottleneck.capacity,
            Capacity::Constant {
                rate_bps: LAN_REPLICA_RATE_BPS
            }
        );
        // 其余四段什么都不加
        for s in [
            Segment::AEgress,
            Segment::Public,
            Segment::BEgress,
            Segment::BLan,
        ] {
            assert_eq!(plan.start.segment(s), &PathConfig::default());
        }
        assert_eq!(plan.cross.len(), 1);
        assert_eq!(plan.cross[0].segment, Segment::ALan);
        assert_eq!(plan.cross[0].dir, Dir::Forward);
        assert!(matches!(
            plan.cross[0].spec,
            CrossSpec::Tcp { start, bytes: Some(160_000_000), .. } if start == Time(LAN_REPLICA_CROSS_START_US)
        ));
        assert!(lan_replica(None).cross.is_empty());
    }

    fn session(plan: SegmentedPlan) -> crate::Outcome {
        let p = |action, frames| Phase { action, frames };
        let mut s = Scenario::fixed(
            "homes",
            vec![
                p(Action::Typing, 45),
                p(Action::Scrolling, 45),
                p(Action::Idle, 30),
            ],
        );
        s.codec = CodecKind::Tile;
        s.network = NetworkPlan::Segmented(Box::new(plan));
        run(&s).unwrap()
    }

    /// 方向：B 家看视频时 B 出口（第 3 段）排队比安静时高，A 出口不受影响；A 家上传时 A 出口（第 1 段）排队比安静时高得多，
    /// 开了 CoDel 低得多，B 出口不受影响。安静时我们自己的画面也会在 10 Mbps 的上行排一点队（大画面时几十毫秒），
    /// 所以都和安静的同一个种子比，不用绝对数。
    #[test]
    fn home_traffic_queues_in_its_own_segment() {
        let base = session(quiet());
        assert_eq!(base.segments.len(), 5);
        assert!(base.route_changes.is_empty() && base.cross.is_empty());
        let q = |o: &crate::Outcome, i: usize| o.segments[i].mean_queue_ms;
        let max = |o: &crate::Outcome, i: usize| o.segments[i].max_queue_ms;
        // 安静时公网、两端局域网、B 出口（100 Mbps）几乎不排队
        for i in [0, 2, 3, 4] {
            assert!(max(&base, i) < 10.0, "{i}：{:?}", base.segments);
        }

        let mut video = quiet();
        b_watching_video(&mut video, Time(500_000));
        let v = session(video);
        assert!(max(&v, 3) > max(&base, 3) + 30.0, "{:?}", v.segments);
        assert!(v.cross[0].delivered_bytes > 0);

        let mut up = quiet();
        a_uploading(&mut up, Time(500_000), false);
        let u = session(up);
        let mut up_aqm = quiet();
        a_uploading(&mut up_aqm, Time(500_000), true);
        let c = session(up_aqm);
        assert!(
            q(&u, 1) > q(&base, 1) + 20.0,
            "{:?} 对 {:?}",
            u.segments[1],
            base.segments[1]
        );
        assert!(
            q(&c, 1) < q(&u, 1) / 2.0,
            "CoDel {:?} 丢尾 {:?}",
            c.segments[1],
            u.segments[1]
        );
        assert!(max(&u, 3) < 10.0, "{:?}", u.segments);
    }
}
