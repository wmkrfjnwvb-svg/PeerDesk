//! Observe the initial media path after QUIC setup. Direct media datagrams
//! are opaque to Fabric. An outage here affects ICE and DTLS, not just STUN.
//! Keep observing after a positive sample to expose late direct successes.
use super::{Codec, Connection, Desktop, Result, Scenario, SECOND};
use peerdesk_net::rtc::StartupProbe;
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    time::Duration,
};

pub(super) struct Observer {
    pub(super) viewer_ready: bool,
    log: File,
    probe: StartupProbe,
    candidates: [u32; 2],
    valid: u32,
    first: Option<u64>,
}

impl Observer {
    pub(super) fn accepted(&mut self, us: u64, host: bool) -> Result<()> {
        // Count the viewer's candidate on successful receipt at the host.
        // This is later than the production QUIC write-completion signal.
        self.candidates[usize::from(!host)] += 1;
        self.probe.accepted_candidate(host);
        writeln!(self.log, "{us}\tcandidate\t{host}\t-\t-\t-\t-")?;
        Ok(())
    }

    pub(super) fn report(&mut self, us: u64, at: u64, rtt: Duration, data: &str) -> Result<()> {
        if self.viewer_ready {
            return Ok(());
        }
        assert!(at <= us);
        let (valid, silent) = self.probe.sample(Duration::from_micros(us), rtt, data);
        self.valid += u32::from(valid);
        if silent {
            assert!(valid && self.candidates.iter().all(|&n| n > 0));
            self.first.get_or_insert(us);
        }
        writeln!(
            self.log,
            "{us}\tstats\tfalse\t{}\t{valid}\t{silent}\t{at}",
            rtt.as_micros()
        )?;
        Ok(())
    }
}

const LIMIT: u64 = 10 * SECOND;
fn run(out: &Path, name: &str, block: [u64; 2]) -> Result<()> {
    fs::create_dir(out)?;
    let s = Scenario::fixed("office-join", Vec::new());
    let (mut desktop, encoder) = Desktop::new(s.fps, s.max_bps, s.policy);
    let mut c = Connection::open(&s, out, false, false, Codec::Send(Box::new(encoder)))?;
    let start = c.signaling_start;
    c.fabric
        .block_direct_media_before(block.map(|us| start + us));
    let mut log = File::create(out.join("predicate.tsv"))?;
    writeln!(
        log,
        "elapsed_us\tevent\tfrom_host\tquic_rtt_us\tvalid\tsilent\tcallback_us"
    )?;
    c.handshake = Some(Observer {
        viewer_ready: false,
        log,
        probe: StartupProbe::viewer_with_fallback().expect("no direct startup for viewer"),
        candidates: [0; 2],
        valid: 0,
        first: None,
    });
    let mut connected = None;
    for us in (0..LIMIT).step_by(1_000) {
        c.advance(start + us, &mut desktop, |_, _| {})?;
        if us % SECOND == 0 && !c.handshake.as_ref().unwrap().viewer_ready {
            c.peers[1].stats();
        }
        assert!(c.control.connected());
        if c.connected == [true; 2] {
            connected.get_or_insert(us);
            if c.fabric.idle() {
                break;
            }
        }
    }
    c.log.flush()?;
    c.fabric.write(File::create(out.join("paths.tsv"))?)?;
    c.fabric
        .write_datagrams(File::create(out.join("datagrams.tsv"))?)?;
    let counts = c.fabric.handshake_counts();
    let obs = c.handshake.take().unwrap();
    println!("case={name} quic_bound_us={start} accepted={:?} valid={} predicate_us={:?} connected_us={connected:?} dropped_delivered={counts:?}", obs.candidates, obs.valid, obs.first);
    assert!(obs.candidates.iter().all(|&n| n > 0));
    for (until, (dropped, delivered)) in block.into_iter().zip(counts) {
        assert_eq!(dropped > 0, until > 0);
        assert_eq!(delivered > 0, until < LIMIT);
    }
    if block.contains(&LIMIT) {
        assert_eq!(connected, None);
        assert!(obs.valid >= 5);
        if block == [LIMIT; 2] {
            assert!(obs
                .first
                .is_some_and(|us| (4 * SECOND..LIMIT).contains(&us)));
        }
    } else {
        assert_eq!(c.connected, [true; 2]);
        assert!(connected.is_some_and(|at| at >= block[0].max(block[1])));
        if block[0].max(block[1]) <= 2 * SECOND {
            assert_eq!(obs.first, None);
        }
    }
    Ok(())
}

#[test]
fn quic_stays_bound_while_the_direct_media_path_is_blocked() -> Result<()> {
    let _clock = super::NATIVE_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let retained = std::env::var_os("PEERDESK_HANDSHAKE_TRACE");
    let root = retained.as_ref().map_or_else(
        || std::env::temp_dir().join(format!("peerdesk-join-{}", std::process::id())),
        std::path::PathBuf::from,
    );
    if retained.is_none() {
        fs::create_dir(&root)?;
    }
    for (name, block) in [
        ("normal", [0; 2]),
        ("early", [2 * SECOND; 2]),
        ("before", [4_800_000; 2]),
        ("after", [5_200_000; 2]),
        ("late", [8 * SECOND; 2]),
        ("forward", [LIMIT, 0]),
        ("reverse", [0, LIMIT]),
        ("blocked", [LIMIT; 2]),
    ] {
        run(&root.join(name), name, block)?;
    }
    if retained.is_none() {
        fs::remove_dir_all(root)?;
    }
    Ok(())
}
