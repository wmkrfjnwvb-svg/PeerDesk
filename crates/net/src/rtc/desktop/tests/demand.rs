use super::*;

const NATIVE: (u16, u16) = (2240, 1400);
const HALF: (u16, u16) = (1120, 700);

#[test]
fn demand_only_when_the_network_limits_readability_and_motion_fits() {
    let mut a = Adaptation::new(60, ContentPolicy::OFFICE);
    a.scale = scale::START_PERMILLE;
    let can = |a: &Adaptation, bps| a.needs_text(NATIVE, None, bps, HALF);
    assert!(can(&a, Some(1_160_000)));
    assert!(!can(&a, None));
    // A further probe competes with the motion budget on a collapsing link.
    assert!(!can(&a, Some(480_000)));
    assert!(can(&a, Some(850_000)));
    assert!(!can(&a, Some(1_850_000)));
    assert!(!a.needs_text(NATIVE, None, Some(1_160_000), NATIVE));
    assert!(!a.needs_text(NATIVE, Some(HALF), Some(1_160_000), HALF));
    a.fps = 20;
    assert!(!can(&a, Some(1_160_000)));
    a.fps = 30;
    assert!(can(&a, Some(850_000)));
    a.ceiling = 30;
    assert!(!can(&a, Some(1_160_000)));
    let (mut d, _) = Desktop::new(60, 2_000_000, ContentPolicy::OFFICE);
    d.adaptation.scale = scale::START_PERMILLE;
    assert!(!can(&d.adaptation, Some(1_160_000)));
}

#[test]
fn eligibility_needs_a_real_half_picture_and_expires_on_idle_or_restart() {
    let (mut d, _) = Desktop::new(60, 20_000_000, ContentPolicy::OFFICE);
    let frame = Frame::rgb(Screen::new(NATIVE.0, NATIVE.1, 0x00af_33ff));
    let push = |d: &mut Desktop, tick, seq, generation| {
        d.offer(
            Time(tick),
            frame.clone(),
            Some(seq),
            generation,
            Some(NATIVE),
            None,
            0,
        )
        .unwrap()
    };
    let start = push(&mut d, 0, 1, 1);
    acknowledge(&d, &start);
    d.adaptation.scale = scale::START_PERMILLE;
    feedback(&d.feedback).rate = Some(1_160_000);
    let reduced = push(&mut d, 20_000, 2, 1);
    assert_eq!(reduced.size(), HALF);
    assert!(!reduced.text_demand);
    acknowledge(&d, &reduced);
    feedback(&d.feedback).half = Some((1, NATIVE));
    assert!(!push(&mut d, 40_000, 3, 1).text_demand);
    feedback(&d.feedback).half = Some((1, HALF));
    let moving = push(&mut d, 60_000, 4, 1);
    assert!(moving.text_demand);
    assert!(!push(&mut d, 80_000, 4, 1).text_demand);
    acknowledge(&d, &moving);
    assert!(!push(&mut d, 290_000, 4, 1).text_demand);
    assert!(!push(&mut d, 310_000, 5, 2).text_demand);
}

#[test]
fn actual_half_idr_unlocks_the_next_change_even_before_sixty_hz_recovers() {
    let (mut d, mut e) = Desktop::new(60, 20_000_000, ContentPolicy::OFFICE);
    e.h264 = e
        .h264
        .with_hardware(|_, _, _, _| Err("软编测试".to_owned()));
    let frame = Frame::rgb(Screen::new(NATIVE.0, NATIVE.1, 0x00af_33ff));
    let send = |d: &mut Desktop, time, seq| {
        d.offer(
            Time(time),
            frame.clone(),
            Some(seq),
            1,
            Some(NATIVE),
            None,
            0,
        )
        .unwrap()
    };
    let first = send(&mut d, 0, 1);
    acknowledge(&d, &first);
    d.adaptation.scale = scale::START_PERMILLE;
    d.adaptation.fps = 30;
    // Replay the low allocation seen at the first half-size hardware IDR.
    let half = send(&mut d, 1_565_730, 2);
    assert!(!half.text_demand);
    let packet = e
        .encode(&half, 20, 1_565_730, true, 859_167, 60., 1_031_241)
        .unwrap()
        .unwrap();
    assert!(packet.key);
    assert_eq!((packet.width, packet.height), HALF);
    assert_eq!(feedback(&d.feedback).half, None);
    // Two more captures were offered before the journal first observed
    // acceptance at 1.785 s. Neither can grant permission based on a request.
    assert!(!send(&mut d, 1_752_126, 3).text_demand);
    assert!(!send(&mut d, 1_769_106, 4).text_demand);
    e.accepted(20);
    assert_eq!(feedback(&d.feedback).half, Some((1, HALF)));
    d.adaptation.fps = 30;
    assert!(send(&mut d, 1_818_248, 5).text_demand);
    assert!(!send(&mut d, 5_630_000, 6).text_demand);
    assert!(!send(&mut d, 6_140_000, 7).text_demand);
    assert!(!send(&mut d, 6_900_000, 8).text_demand);
    assert!(send(&mut d, 6_940_000, 9).text_demand);
}
