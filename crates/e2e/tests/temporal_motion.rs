//! 只以采集到的像素提出矩形平移，和桌面生成器的动作真值分开。
use peerdesk_core::temporal::motion::Visible;
use peerdesk_e2e::{Action, RealisticDesktop};

#[test]
fn motion_proof_matches_every_reused_pixel_of_a_real_capture() {
    for action in [Action::Dragging, Action::Scrolling] {
        let mut desk = RealisticDesktop::new(1440, 900, 1).unwrap();
        for _ in 0..285 {
            desk.step(Action::Idle).unwrap();
        }
        // 00309 的源版本为 1→2→9→13→16。检测器看不到这些数字。
        for changes in [1, 7, 4, 3] {
            let old = desk.screen().clone();
            for _ in 0..changes {
                desk.step(action).unwrap();
            }
            let new = desk.screen();
            let proof = Visible::detect(&old, new);
            eprintln!("{action:?} {changes} {proof:?}");
            let verified = proof.expect("相邻发布的两次采集应有可验证的移动区域");
            let p = verified.motion;
            let mut same = 0;
            let mut shifted = 0;
            let mut fresh = 0;
            for y in 0..new.height() {
                for x in 0..new.width() {
                    let target = new.row(x, y, 1);
                    let cols = i32::from(p.x)..i32::from(p.x + p.width);
                    let rows = i32::from(p.y)..i32::from(p.y + p.height);
                    let (a, b) = (i32::from(x) - p.dx, i32::from(y) - p.dy);
                    if !cols.contains(&i32::from(x)) || !rows.contains(&i32::from(y)) {
                        assert_eq!(target, old.row(x, y, 1));
                        same += 1;
                    } else if cols.contains(&a)
                        && rows.contains(&b)
                        && !verified.exclude.is_some_and(|r| {
                            (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)
                        })
                    {
                        assert_eq!(
                            target,
                            old.row(u16::try_from(a).unwrap(), u16::try_from(b).unwrap(), 1)
                        );
                        shifted += 1;
                    } else {
                        fresh += 1;
                    }
                }
            }
            eprintln!("same={same} shifted={shifted} fresh={fresh}");
            assert!(shifted > fresh && fresh > 0);
        }
    }
}

#[test]
fn adjacent_motion_does_not_turn_a_missing_reference_into_a_decode_error() {
    use peerdesk_e2e::{world::World, Phase};
    use std::path::Path;

    // 03598 在首次 36 dB 后一拍切窗，沿用原 300 次采集和所有链路、丢包与编码输入。
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/mmsys-startup/observations/replay-4fc78650/drops/789fd8dc365c15de.world");
    let mut world = World::load(&path).unwrap();
    world.scenario.phases = vec![
        Phase {
            action: Action::Idle,
            frames: 170,
        },
        Phase {
            action: Action::Switching,
            frames: 30,
        },
        Phase {
            action: Action::Idle,
            frames: 100,
        },
    ];
    println!(
        "清晰起步开：{:?}",
        world.run().map(|o| (o.skipped, o.bad, o.recoveries))
    );
    // 这条轨迹的丢包落点按原来的起步录的，换了起步就碰不上“缺参考帧”
    world.scenario.sharp_start = false;
    // 这里要的是参考帧缺失。催确认打开后这一场不再缺（最长等待 743 → 523 毫秒），照原来的设置复现
    world.scenario.ack_probe = false;
    let ordinary = world.run().unwrap();
    world.scenario.temporal = true;
    let candidate = world.run().unwrap();
    assert!(ordinary.skipped > 0 && ordinary.bad == 0 && ordinary.first_picture_ms.is_some());
    assert_eq!(
        (candidate.bad, candidate.skipped),
        (ordinary.bad, ordinary.skipped)
    );
    assert_eq!(candidate.recoveries, ordinary.recoveries);
    assert_eq!(candidate.frames, ordinary.frames);
    assert_eq!(candidate.keyframes, ordinary.keyframes);
}
