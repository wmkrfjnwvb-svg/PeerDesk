//! 中继的设置、弹框、工具条和左下角的逻辑。

#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::AtomicUsize;

use peerdesk_net::reason::Failure;
use peerdesk_net::rendezvous::{Lookup, Rtts, Server, RELAY_ASK_WAIT};
use peerdesk_net::NetError;

use super::*;
use crate::gui::i18n::{EN, ZH};

fn own_server() -> Server {
    Server {
        addr: "198.51.100.7:5000".parse().unwrap(),
        pin: None,
    }
}

fn device(server: Server, policy: PathPolicy) -> Target {
    Target::Device {
        server,
        device: Lookup::Code(123_456_789),
        policy,
        account: "pdk1-token".into(),
    }
}

fn addr() -> Target {
    Target::Addr {
        addr: "127.0.0.1:4433".parse().unwrap(),
        pin: None,
    }
}

fn never_asked() -> AskRelay {
    AskRelay(Arc::new(|_| panic!("不该问")))
}

fn question(plan: PunchPlan, relay_rtt_us: Option<u64>) -> RelayQuestion {
    RelayQuestion {
        device: [7; 32],
        direct_error: "打洞超时".into(),
        plan,
        relay_rtt_us,
        relay_note: String::new(),
    }
}

/// 设置接到网络层：不用中继只走直连；每次询问在打不通时问；自动用中继直接用。直接连地址的会话原样。
#[test]
fn the_setting_decides_the_path_policy_and_the_consent() {
    for policy in [
        PathPolicy::Auto,
        PathPolicy::RelayFirst,
        PathPolicy::RelayOnly,
    ] {
        let (target, consent) = plan(
            RelayPolicy::Never,
            device(OFFICIAL_SERVER, policy),
            never_asked(),
        );
        assert_eq!(target, device(OFFICIAL_SERVER, PathPolicy::DirectOnly));
        assert!(matches!(consent, RelayConsent::Allow), "{consent:?}");
    }
    let (target, consent) = plan(
        RelayPolicy::Ask,
        device(OFFICIAL_SERVER, PathPolicy::Auto),
        never_asked(),
    );
    assert_eq!(target, device(OFFICIAL_SERVER, PathPolicy::Auto));
    assert!(matches!(consent, RelayConsent::Ask(_)), "{consent:?}");
    let (target, consent) = plan(
        RelayPolicy::Auto,
        device(OFFICIAL_SERVER, PathPolicy::Auto),
        never_asked(),
    );
    assert_eq!(target, device(OFFICIAL_SERVER, PathPolicy::Auto));
    assert!(matches!(consent, RelayConsent::Allow), "{consent:?}");
    for setting in RelayPolicy::ALL {
        let (target, consent) = plan(setting, addr(), never_asked());
        assert_eq!(target, addr());
        assert!(matches!(consent, RelayConsent::Allow), "{consent:?}");
    }
}

/// 官方服务器显示预览版额度；自建服务器、直接连地址不提计费；直接连地址没有别的路径可换。
#[test]
fn the_server_kind_decides_the_quota_line() {
    assert_eq!(
        ServerKind::of(&device(OFFICIAL_SERVER, PathPolicy::Auto)),
        ServerKind::Official
    );
    assert_eq!(
        ServerKind::of(&device(own_server(), PathPolicy::Auto)),
        ServerKind::SelfHosted
    );
    assert_eq!(ServerKind::of(&addr()), ServerKind::None);
    assert!(ServerKind::Official.can_switch() && ServerKind::SelfHosted.can_switch());
    assert!(!ServerKind::None.can_switch());
    assert_eq!(ServerKind::Official.quota(&ZH), Some("预览版中继不计费"));
    assert_eq!(
        ServerKind::Official.quota(&EN),
        Some("Relay is free during the preview")
    );
    assert_eq!(ServerKind::SelfHosted.quota(&ZH), None);
    assert_eq!(ServerKind::None.quota(&EN), None);
    assert_eq!(sidebar_line(false, &ZH), "预览版 · 中继不计费");
    assert_eq!(sidebar_line(true, &ZH), "自建服务器");
    assert_eq!(sidebar_line(true, &EN), "Self-hosted server");
}

/// 弹框的问题：网络层通过回调放进来并叫醒界面；用户回答后清掉，回答送回网络层；网络层不等了
/// （60 秒到了）时清掉，记下没人回答。
#[test]
fn the_ask_slot_carries_the_question_and_the_answer() {
    let slot = Arc::new(AskSlot::default());
    let woken = Arc::new(AtomicUsize::new(0));
    let w = Arc::clone(&woken);
    let asker = slot.asker(Arc::new(move || {
        w.fetch_add(1, Ordering::Relaxed);
    }));
    assert_eq!(slot.pending(Instant::now()), None);
    assert!(!slot.answer(RelayAnswer::Use), "没在问时回答无效");

    let mut reply = (asker.0)(question(PunchPlan::Skip, Some(22_000)));
    assert_eq!(woken.load(Ordering::Relaxed), 1);
    let asked = slot.pending(Instant::now()).unwrap();
    assert_eq!(asked.question, question(PunchPlan::Skip, Some(22_000)));
    assert!(asked.left <= RELAY_ASK_WAIT && asked.left > RELAY_ASK_WAIT - Duration::from_secs(5));
    // 时间到了还剩 0（不会算成负数）
    let late = slot
        .pending(Instant::now() + RELAY_ASK_WAIT + Duration::from_secs(1))
        .unwrap();
    assert_eq!(late.left, Duration::ZERO);
    assert!(slot.answer(RelayAnswer::Use));
    assert_eq!(reply.try_recv(), Ok(RelayAnswer::Use));
    assert_eq!(slot.pending(Instant::now()), None);
    assert!(!slot.expired(), "回答了不算没人回答");

    // 第二次问：没人回答，网络层到时丢掉等回答的通道
    let reply = (asker.0)(question(PunchPlan::Plain, None));
    assert!(slot.pending(Instant::now()).is_some());
    drop(reply);
    assert!(slot.expired());
    assert_eq!(slot.pending(Instant::now()), None);
    assert!(!slot.answer(RelayAnswer::Decline));
    // 再问一次：重新计
    let mut reply = (asker.0)(question(PunchPlan::Plain, None));
    assert!(!slot.expired());
    assert!(slot.answer(RelayAnswer::Decline));
    assert_eq!(reply.try_recv(), Ok(RelayAnswer::Decline));
    assert_eq!(woken.load(Ordering::Relaxed), 3);
}

/// 弹框的文字：标题带设备名；原因按两端的网络说；改用中继那句带中继往返，官方服务器提额度，
/// 自建服务器不提；倒计时按整秒向上取。
#[test]
fn the_dialog_says_why_and_what_the_relay_costs() {
    let asked = |plan, rtt, left| Asked {
        question: question(plan, rtt),
        left,
    };
    let d = dialog(
        &asked(PunchPlan::Skip, Some(21_600), Duration::from_millis(46_200)),
        "Mac mini",
        ServerKind::Official,
        &ZH,
    );
    assert_eq!(
        d,
        Dialog {
            title: "无法直连「Mac mini」".into(),
            reason: ZH.relay_why_both_hard,
            details: "打洞超时".into(),
            relay: "改用中继：画面经服务器转发，延迟约 22 ms，会用中继额度。".into(),
            quota: Some("预览版中继不计费"),
            countdown: "47 秒内不选就按取消处理".into(),
        }
    );
    let reasons = [
        (PunchPlan::Skip, ZH.relay_why_both_hard),
        (PunchPlan::Sockets, ZH.relay_why_mine_hard),
        (PunchPlan::Spray, ZH.relay_why_peer_hard),
        (PunchPlan::Plain, ZH.relay_why_plain),
    ];
    for (plan, reason) in reasons {
        let d = dialog(
            &asked(plan, None, Duration::ZERO),
            "x",
            ServerKind::Official,
            &ZH,
        );
        assert_eq!(d.reason, reason);
        assert_eq!(d.relay, ZH.relay_line_no_rtt);
        assert_eq!(d.countdown, "0 秒内不选就按取消处理");
    }
    let own = dialog(
        &asked(PunchPlan::Plain, Some(9_000), Duration::from_secs(3)),
        "Studio",
        ServerKind::SelfHosted,
        &EN,
    );
    assert_eq!(own.title, "Can't connect directly to “Studio”");
    assert_eq!(
        own.relay,
        "With the relay, the screen goes through your server with about 9 ms of delay."
    );
    assert_eq!(own.quota, None);
    assert_eq!(own.countdown, "Cancels in 3 s if you don't choose");
    let own = dialog(
        &asked(PunchPlan::Plain, None, Duration::from_secs(3)),
        "Studio",
        ServerKind::SelfHosted,
        &EN,
    );
    assert_eq!(own.relay, EN.relay_line_own_no_rtt);
}

/// 60 秒没人点按取消处理：结束原因前面说明；自己点了取消、别的原因不加。
#[test]
fn a_dialog_nobody_answered_is_explained() {
    let declined = || {
        Status::failed(
            Failure::of_error(&NetError::RelayDeclined("60 秒没有回答".into())),
            &ZH,
        )
    };
    let mut status = declined();
    let before = status.text.clone();
    explain_timeout(&mut status, true, &ZH);
    assert_eq!(
        status.text,
        format!("60 秒内没有选择，按取消处理。{before}")
    );
    let mut status = declined();
    explain_timeout(&mut status, false, &ZH);
    assert_eq!(status.text, before);
    let mut other = Status::failed(Failure::of_error(&NetError::Timeout("打不通")), &EN);
    let text = other.text.clone();
    explain_timeout(&mut other, true, &EN);
    assert_eq!(other.text, text);
    let mut en = Status::failed(Failure::of_error(&NetError::RelayDeclined("x".into())), &EN);
    let cause = en.text.clone();
    explain_timeout(&mut en, true, &EN);
    assert_eq!(
        en.text,
        format!("No choice was made within 60 seconds, so the connection was cancelled. {cause}")
    );
    let mut info = Status::info("x");
    explain_timeout(&mut info, true, &ZH);
    assert_eq!(info.text, "x");
}

fn counts(route: Option<Route>, direct_us: Option<u64>, relay_us: Option<u64>) -> Counts {
    Counts {
        video_bytes: 1,
        relay_bytes: 120 << 20,
        rtt: Some(Duration::from_micros(58_400)),
        route,
        rtts: Rtts {
            direct_us,
            relay_us,
        },
    }
}

/// 连接徽标、本次中继流量。
#[test]
fn the_badge_and_the_relayed_bytes() {
    assert_eq!(
        badge(Route::Direct, Some(Duration::from_micros(58_400)), &ZH),
        "P2P · 58 ms"
    );
    assert_eq!(
        badge(Route::Relay, Some(Duration::from_micros(21_500)), &EN),
        "Relay · 22 ms"
    );
    assert_eq!(badge(Route::Relay, None, &ZH), "中继");
    let on_relay = counts(Some(Route::Relay), None, Some(22_000));
    assert_eq!(
        relay_used(&on_relay, &ZH),
        Some(format!("本次中继 {}", size_text(120 << 20)))
    );
    assert_eq!(
        relay_used(&on_relay, &EN),
        Some("Relayed 120.0 MB".to_owned())
    );
    assert_eq!(
        relay_used(&counts(Some(Route::Direct), None, None), &ZH),
        None
    );
    assert_eq!(relay_used(&counts(None, None, None), &ZH), None);
}

/// 能换到哪条路径：直接连地址的不能换；“不用中继”时不给改用中继，已经在中继上的照常能改回直连。
#[test]
fn switching_respects_the_setting() {
    let official = ServerKind::Official;
    for setting in [RelayPolicy::Ask, RelayPolicy::Auto] {
        assert_eq!(
            switch_to(Route::Direct, official, setting),
            Some(Route::Relay)
        );
    }
    assert_eq!(
        switch_to(Route::Direct, ServerKind::SelfHosted, RelayPolicy::Never),
        None
    );
    assert_eq!(
        switch_to(Route::Relay, official, RelayPolicy::Never),
        Some(Route::Direct)
    );
    assert_eq!(
        switch_to(Route::Relay, ServerKind::None, RelayPolicy::Auto),
        None
    );
}

/// 建议：中继比直连快 15 ms 以上时“改用中继”；走中继、直连也通时“改回直连”；直接连地址、
/// 正在换路径、量不到时不给。
#[test]
fn suggestions_follow_the_measured_round_trips() {
    let official = ServerKind::Official;
    let faster = counts(Some(Route::Direct), Some(58_000), Some(22_000));
    let g = Suggestion::of(&faster, official, false).unwrap();
    assert_eq!(
        g,
        Suggestion::UseRelay {
            direct_ms: 58,
            relay_ms: 22
        }
    );
    assert_eq!(g.to(), Route::Relay);
    assert_eq!(g.chip(&ZH), "中继更快");
    assert_eq!(
        g.headline(&ZH),
        "中继更快：直连 58 ms，中继 22 ms（连接时实测）"
    );
    assert_eq!(Suggestion::of(&faster, ServerKind::None, false), None);
    assert_eq!(Suggestion::of(&faster, official, true), None);
    // 只快 8 ms：不值得建议
    let close = counts(Some(Route::Direct), Some(30_000), Some(22_000));
    assert_eq!(Suggestion::of(&close, official, false), None);
    let unknown = counts(Some(Route::Direct), Some(30_000), None);
    assert_eq!(Suggestion::of(&unknown, official, false), None);

    let back = counts(Some(Route::Relay), Some(9_000), Some(22_000));
    let g = Suggestion::of(&back, ServerKind::SelfHosted, false).unwrap();
    assert_eq!(g, Suggestion::BackToDirect { direct_ms: 9 });
    assert_eq!(g.to(), Route::Direct);
    assert_eq!(g.chip(&EN), "Direct works");
    assert_eq!(
        g.headline(&EN),
        "Direct also works: 9 ms (measured when connecting), without going through the server"
    );
    let stuck = counts(Some(Route::Relay), None, Some(22_000));
    assert_eq!(Suggestion::of(&stuck, official, false), None);
    assert_eq!(
        Suggestion::of(&counts(None, Some(1), Some(1)), official, false),
        None
    );
}

/// 换路径的按钮和说明：改用官方服务器的中继提额度，其余只说画面会停一下。
#[test]
fn switch_buttons_say_what_happens() {
    assert_eq!(switch_label(Route::Relay, &ZH), "改用中继");
    assert_eq!(switch_label(Route::Direct, &ZH), "改用 P2P");
    assert_eq!(
        switch_note(Route::Relay, ServerKind::Official, &ZH),
        "用中继额度，切换时画面停约 1 秒"
    );
    for kind in [ServerKind::SelfHosted, ServerKind::None] {
        assert_eq!(switch_note(Route::Relay, kind, &ZH), ZH.switch_note);
    }
    for kind in [
        ServerKind::Official,
        ServerKind::SelfHosted,
        ServerKind::None,
    ] {
        assert_eq!(switch_note(Route::Direct, kind, &EN), EN.switch_note);
    }
}

/// 换路径的进度：发出要求 → 新路径连上就结束；换不成时提示原因 10 秒；45 秒没有结论就不再等。
#[test]
fn the_mover_has_an_exit_from_every_state() {
    let t0 = Instant::now();
    let mut mover = Mover::default();
    assert_eq!(mover.moving(t0), None);
    assert_eq!(mover.progress(t0, &ZH), None);
    assert_eq!(mover.failure(t0, &ZH), None);

    mover.start(Route::Relay, t0);
    assert_eq!(mover.moving(t0), Some(Route::Relay));
    assert_eq!(mover.progress(t0, &ZH), Some("正在改用中继…"));
    // 别的路径的会话连上（例如断线重连回到原来的路径）不算换成
    mover.connected(Route::Direct);
    assert_eq!(mover.moving(t0), Some(Route::Relay));
    mover.connected(Route::Relay);
    assert_eq!(mover.moving(t0), None);

    // 改回直连没换成：提示原因，留在中继上
    mover.start(Route::Direct, t0);
    assert_eq!(mover.progress(t0, &EN), Some("Switching back to direct…"));
    mover.failed(
        Route::Direct,
        Reason::NoRoute,
        "直连超时".into(),
        t0 + Duration::from_secs(5),
    );
    assert_eq!(mover.moving(t0), None);
    let (line, why) = mover.failure(t0 + Duration::from_secs(6), &ZH).unwrap();
    assert_eq!(
        line,
        format!(
            "P2P 暂不可用，继续使用中继。{}",
            reason_text(Reason::NoRoute, ZH.lang).cause
        )
    );
    assert_eq!(why, "直连超时");
    assert_eq!(mover.failure(t0 + Duration::from_secs(15), &ZH), None);
    mover.failed(Route::Relay, Reason::ServerUnreachable, "x".into(), t0);
    let (line, _) = mover.failure(t0, &EN).unwrap();
    assert!(
        line.starts_with("Couldn't switch to the relay, so the direct connection stays on. "),
        "{line}"
    );
    // 再发要求：旧的提示清掉；超过时限没有结论就不再显示“正在切换”
    mover.start(Route::Relay, t0);
    assert_eq!(mover.failure(t0, &EN), None);
    assert_eq!(mover.moving(t0 + MOVE_LIMIT), None);
}

/// 工具条放不下的项不截断：完整的放不下先只留图标，还放不下挪进悬停提示；按重要程度依次放，
/// 后面更窄的还能放。
#[test]
fn extras_that_do_not_fit_shrink_or_move_into_the_tooltip() {
    let width = |full, compact| Width { full, compact };
    let items = [
        (Extra::Suggest, width(60.0, Some(20.0))),
        (Extra::Used, width(50.0, None)),
        (Extra::Quota, width(20.0, None)),
    ];
    assert_eq!(
        fit(100.0, &items, 8.0),
        (
            vec![(Extra::Suggest, Shown::Full), (Extra::Quota, Shown::Full)],
            vec![Extra::Used]
        )
    );
    assert_eq!(
        fit(500.0, &items, 8.0),
        (
            vec![
                (Extra::Suggest, Shown::Full),
                (Extra::Used, Shown::Full),
                (Extra::Quota, Shown::Full)
            ],
            vec![]
        )
    );
    // 完整的建议放不下，只留图标；剩下的地方还放得下额度
    assert_eq!(
        fit(60.0, &items, 8.0),
        (
            vec![
                (Extra::Suggest, Shown::Compact),
                (Extra::Quota, Shown::Full)
            ],
            vec![Extra::Used]
        )
    );
    assert_eq!(
        fit(-10.0, &items, 8.0),
        (vec![], vec![Extra::Suggest, Extra::Used, Extra::Quota])
    );
}
