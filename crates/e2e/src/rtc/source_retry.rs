//! A source submission experiment, separate from the scored action suite.
//! One native clock at a time. Every arm uses the real encoder and decoder.
use super::{marker, Codec, Connection, Decoded, Desktop, Result, Scenario};
use peerdesk_core::{frame::Frame, record::FrameClass, screen::Screen, Time};
use std::{fs, path::Path};

fn mark(scene: u32) -> marker::Mark {
    marker::Mark {
        scene,
        applied: if scene == 1 { 0 } else { scene },
    }
}

fn picture(scene: u32) -> Frame {
    let mut rgb = Screen::new(640, 360, 0x202020);
    // Keep a textured reference outside the two changing rectangles.
    for i in 0..12 {
        rgb.fill(224, 40 + i * 24, 304, 5, 0x909090);
    }
    if scene >= 2 {
        rgb.fill(64, 96, 32, 32, 0xe0e0e0);
    }
    if scene >= 3 {
        rgb.fill(128, 96, 32, 32, 0xe0e0e0);
    }
    marker::paint(&mut rgb, 1, mark(scene));
    Frame::rgb(rgb)
}

struct Trial {
    connection: Connection,
    desktop: Desktop,
    base: u64,
    now: u64,
    received: Vec<(u64, Decoded)>,
}

impl Trial {
    fn advance(&mut self, until: u64) -> Result<()> {
        while self.now < until {
            self.now = (self.now + 1000).min(until);
            let at = self.base + self.now;
            let received = &mut self.received;
            self.connection
                .advance(at, &mut self.desktop, |t, d| received.push((t, d)))?;
            assert_eq!(self.connection.connected, [true; 2]);
        }
        Ok(())
    }

    fn offer(&mut self, scene: u32) -> peerdesk_rtc::Sample {
        self.desktop
            .offer(
                Time(self.now),
                picture(scene),
                Some(u64::from(scene)),
                1,
                None,
                None,
                scene - 1,
            )
            .expect("source due")
    }

    fn check(&mut self, scene: u32, class: FrameClass, changed_at: u64) -> Result<()> {
        let record = self
            .desktop
            .take_records()
            .into_iter()
            .find(|r| r.source == u64::from(scene))
            .expect("no accepted picture");
        assert_eq!(record.frame.class, class);
        let (t, decoded) = self
            .received
            .iter()
            .find(|(_, d)| d.frame_id != 0 && d.frame_id == record.frame.frame_id)
            .expect("no decoded output for the accepted frame");
        assert_eq!(decoded.source, Some(record.source));
        let rgb = decoded.picture.to_screen()?;
        assert_eq!((rgb.width(), rgb.height()), (640, 360));
        let pixel = |x, y| rgb.row(x, y, 1)[0].to_le_bytes()[0];
        assert_eq!(marker::read(1, pixel), Some(mark(scene)));
        for (x, bright) in [(80, scene >= 2), (144, scene >= 3), (192, false)] {
            let luma = pixel(x, 112);
            assert!(if bright { luma > 180 } else { luma < 80 });
        }
        assert_eq!(self.connection.decode_errors, 0);
        println!(
            "scene={scene} class={class:?} bytes={} frame={} changed_to_sink_us={} pixels=ok",
            record.frame.sent_bytes().unwrap(),
            decoded.frame_id,
            t - self.base - changed_at
        );
        Ok(())
    }
}

fn run(out: &Path, offset: u64, old_policy: bool) -> Result<()> {
    fs::create_dir(out)?;
    let mut s = Scenario::fixed("desktop-retry", Vec::new());
    s.start_bps = 6_000_000;
    s.policy.start_bps = s.start_bps;
    let (mut desktop, encoder) = Desktop::new(s.fps, s.max_bps, s.policy.clone());
    let mut connection = Connection::open(&s, out, false, false, Codec::Send(Box::new(encoder)))?;
    let base = connection.establish(&s, &mut desktop)?;
    assert_eq!(base % 1000, 0);
    let mut trial = Trial {
        connection,
        desktop,
        base,
        now: 0,
        received: Vec::new(),
    };
    let first = trial.offer(1);
    assert!(trial.connection.peers[0].submit(first));
    trial.advance(1_000_000)?;
    trial.check(1, FrameClass::Key, 0)?;
    let poll = trial.offer(1);
    assert!(!poll.changed && poll.refresh_id.is_none());
    assert!(trial.connection.peers[0].submit(poll));
    let changed_at = 1_000_000 + offset;
    trial.advance(changed_at)?;
    let change = trial.offer(2);
    assert!(change.changed && change.refresh_id.is_none());
    let submitted = trial.connection.peers[0].submit(change);
    println!("offset_us={offset} old_policy={old_policy} submitted={submitted}");
    assert_eq!(submitted, offset == 1041);
    if !submitted {
        if old_policy {
            trial.desktop.refresh();
        } else {
            trial.desktop.not_submitted();
        }
        trial.advance(trial.desktop.next_due().0)?;
        let retry = trial.offer(2);
        assert_eq!(retry.refresh_id.is_some(), old_policy);
        assert_eq!(retry.source, 2);
        assert_eq!(retry.captured_at, Time(changed_at));
        assert_eq!(retry.inputs, 1);
        assert!(trial.connection.peers[0].submit(retry));
    }
    trial.advance(1_150_000)?;
    trial.check(
        2,
        if old_policy {
            FrameClass::Key
        } else {
            FrameClass::Content
        },
        changed_at,
    )?;
    let next = trial.offer(3);
    assert!(next.changed && next.refresh_id.is_none());
    assert!(trial.connection.peers[0].submit(next));
    trial.advance(1_300_000)?;
    trial.check(3, FrameClass::Content, 1_150_000)
}

#[test]
fn same_millisecond_rejection_preserves_reference_and_updated_pixels() -> Result<()> {
    let retained = std::env::var_os("PEERDESK_RETRY_TRACE");
    let root = retained.as_ref().map_or_else(
        || std::env::temp_dir().join(format!("peerdesk-rtc-retry-{}", std::process::id())),
        std::path::PathBuf::from,
    );
    if retained.is_none() {
        fs::create_dir(&root)?;
    }
    run(&root.join("refresh"), 41, true)?;
    run(&root.join("retry"), 41, false)?;
    run(&root.join("next-ms"), 1041, false)?;
    if retained.is_none() {
        fs::remove_dir_all(root)?;
    }
    Ok(())
}
