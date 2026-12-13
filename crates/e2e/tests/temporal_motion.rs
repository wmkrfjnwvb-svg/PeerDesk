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
