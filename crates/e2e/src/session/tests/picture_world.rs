use super::*;
use crate::world;
use peerdesk_core::policy::presentation::Resolution;

fn source() -> Scenario {
    let mut s = Scenario::fixed(
        "picture-policy",
        vec![Phase {
            action: Action::Video,
            frames: 24,
        }],
    );
    s.width = 320;
    s.height = 240;
    s.fps = 240;
    s.policy = ContentPolicy::GAME;
    s.start_probe = false;
    s
}

fn parse(keys: &str) -> Result<Scenario, world::WorldError> {
    let original = world::to_text(&source())?;
    world::from_text(&format!("{original}{keys}"))
}

fn sender(s: &Scenario) -> Pair<'_> {
    let spec = Spec {
        motion: None,
        s,
        start: Time::ZERO,
        reverse: false,
        extra: 0,
    };
    Pair::new(&spec, 0, false).unwrap()
}

#[test]
fn picture_world_requires_one_clock_authority() {
    let scene = parse("target_fps 144\n").unwrap();
    assert!(motion::replay(&scene, 60, motion::Mode::Uniform).is_err());
}

#[test]
fn picture_world_rejects_ambiguous_requests() {
    for bad in [
        "target_fps 0",
        "decode_fps 0",
        "display_hz 0",
        "target_fps 61\ntarget_fps 60",
        "resolution 0x240",
        "resolution 320x",
        "resolution 320x240x60",
        "view 80x0",
        "quality_policy typo",
        "resolution 65536x240",
        "display_hz -1",
    ] {
        assert!(parse(&format!("{bad}\n")).is_err(), "{bad}");
    }
    let mut scene = parse("target_fps 144\n").unwrap();
    scene.codec = CodecKind::H264L05;
    assert!(world::to_text(&scene).is_err());
    scene.codec = CodecKind::Tile;
    assert!(run(&scene).is_err());
    scene.codec = CodecKind::H264;
    for rate in [0, 65536] {
        scene.fps = rate;
        assert!(scene.picture_plan().is_err());
    }
}

#[test]
fn picture_world_limits_are_independent() {
    let plain = source();
    assert_eq!(plain.picture_plan(), Ok(None));
    let explicit = parse("resolution adaptive\n").unwrap();
    assert_eq!(
        world::to_text(&plain).unwrap(),
        world::to_text(&explicit).unwrap()
    );
    for (settings, expected) in [
        ("target_fps 144", 144),
        ("target_fps 360", 240),
        ("display_hz 60", 60),
        ("decode_fps 30", 30),
        ("quality_policy office", 240),
        ("target_fps 165\ndisplay_hz 120\ndecode_fps 144", 120),
    ] {
        let mut s = parse(&format!("{settings}\n")).unwrap();
        s.start_bps = 2_000_000;
        let plan = s.picture_plan().unwrap().unwrap();
        assert_eq!(plan.inputs().1.capture.unwrap().get(), 240);
        assert_eq!(plan.output().0.policy.scene, ContentPolicy::GAME.scene);
        assert_eq!(
            plan.output().0.start_bps,
            if settings.starts_with("quality") {
                1_000_000
            } else {
                2_000_000
            }
        );
        for us in [None, Some(2_000)] {
            if let Some(median_us) = us {
                s.encode_time = encode_time::EncodeTime::Openh264Office { median_us };
            }
            let pair = sender(&s);
            assert_eq!(pair.tx.fps(), expected);
            assert_eq!(pair.interval, 4166);
        }
    }
}

#[test]
fn picture_world_checks_actual_encoded_size() {
    for (request, dimensions) in [
        ("native", ("320", "240")),
        ("fit_view", ("160", "120")),
        ("240x180", ("240", "180")),
    ] {
        let mut s = parse(&format!("resolution {request}\nview 160x120\n")).unwrap();
        assert_eq!(
            world::from_text(&world::to_text(&s).unwrap())
                .unwrap()
                .picture,
            s.picture
        );
        // 起步容量未确认，先使用半分辨率。三种请求在同一网络约束下比较。
        s.width = 640;
        s.height = 480;
        s.phases[0].frames = 8;
        s.encode_time = encode_time::EncodeTime::Openh264Office { median_us: 2_000 };
        s.trace = true;
        s.trace_departures = true;
        let result = run(&s).unwrap();
        assert_eq!(result.bad, 0);
        let mut buf = Vec::new();
        result.frame_path.unwrap().write(&mut buf).unwrap();
        let csv = String::from_utf8(buf).unwrap();
        let first: Vec<_> = csv.lines().nth(1).unwrap().split(',').collect();
        assert_eq!(first[10], "500");
        assert_eq!((first[5], first[6]), dimensions, "{request} {first:?}");
        assert_ne!(first[1], first[2]);
    }
}

#[test]
fn picture_world_preserves_the_source_clock_and_plans_the_output_once() {
    let source = source();
    let original = world::to_text(&source).unwrap();
    let requested = format!("{original}target_fps 144\ndecode_fps 120\ndisplay_hz 165\nquality_policy design\nresolution fit_view\nview 160x120\n");
    let scene = world::from_text(&requested).unwrap();
    let canonical = world::to_text(&scene).unwrap();
    for key in [
        "target_fps 144",
        "decode_fps 120",
        "display_hz 165",
        "quality_policy design",
        "resolution fit_view",
        "view 160x120",
    ] {
        assert!(canonical.lines().any(|line| line == key), "{key}");
    }
    assert_ne!(
        world::session_key(&source).unwrap(),
        world::session_key(&scene).unwrap()
    );
    assert_eq!(scene.fps, 240);
    let mut pair = sender(&scene);
    assert_eq!(pair.interval, 4_166);
    assert_eq!(pair.tx.fps(), 120);
    let job = pair.tx.start_frame(Time::ZERO, 2_000);
    assert_eq!(job.view, Some((160, 120)));
    assert_eq!(job.control.resolution, Resolution::FitView);
}

#[test]
fn picture_world_plan_records_requested_and_available_separately() {
    let scene =
        parse("target_fps 360\ndisplay_hz 165\nresolution fit_view\nview 160x120\n").unwrap();
    let mut bytes = Vec::new();
    picture::write_plan(&mut bytes, &scene, scene.picture_plan().unwrap().unwrap()).unwrap();
    let csv = String::from_utf8(bytes).unwrap();
    assert_eq!(
        csv.lines().nth(1),
        Some("320,240,240,360,NA,165,165,160,120,1000000,30000000,51")
    );
}
