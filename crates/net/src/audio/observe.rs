//! Explicit, session-local loopback test probe. No global registration or file output.
use super::{start_tone, AudioCapture, AudioPlayback, Recorder};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::mpsc;
use tokio::time::Instant;

mod history;
use history::History;
pub(super) use history::{Action, Event};

/// Pair the synthetic tone source and the in-memory recorder on one monotonic clock.
#[derive(Clone)]
pub struct Probe {
    recorder: Arc<Recorder>,
    start: Instant,
    history: Arc<Mutex<History>>,
}

impl Probe {
    #[must_use]
    pub fn new(recorder: Arc<Recorder>) -> Self {
        Self {
            recorder,
            start: Instant::now(),
            history: Arc::new(Mutex::new(History::default())),
        }
    }

    pub(super) fn record(&self, event: Event) {
        let mut log = self.history.lock().unwrap_or_else(PoisonError::into_inner);
        log.push(
            u64::try_from(self.start.elapsed().as_micros()).unwrap_or(u64::MAX),
            event,
        );
    }
}

pub(super) fn late(due: Instant) -> u64 {
    u64::try_from(Instant::now().saturating_duration_since(due).as_micros()).unwrap_or(u64::MAX)
}

impl AudioCapture for Probe {
    fn start(&self) -> Result<mpsc::Receiver<Vec<i16>>, String> {
        Ok(start_tone(Some(self.clone())))
    }

    fn probe(&self) -> Option<&Self> {
        Some(self)
    }
}

impl AudioPlayback for Probe {
    fn play(&self, pcm: &[i16]) {
        self.recorder.play(pcm);
    }

    fn probe(&self) -> Option<&Self> {
        Some(self)
    }
}

impl fmt::Debug for Probe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Probe")
    }
}

impl fmt::Display for Probe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.history
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{PlaybackHandle, Receiver};

    #[tokio::test]
    async fn source_and_deadline_are_local_to_the_observed_session() -> Result<(), String> {
        let sink = Arc::new(Recorder::default());
        let probe = Arc::new(Probe::new(sink.clone()));
        let other = Probe::new(Arc::new(Recorder::default()));
        let mut source = probe.start()?;
        assert!(source.recv().await.is_some());
        drop(source);
        let mut receiver =
            Receiver::new(PlaybackHandle(probe.clone())).map_err(|e| format!("{e:?}"))?;
        receiver.note_tick(Instant::now());
        receiver.on_datagram(0, &[]);
        receiver.tick();
        assert_eq!(sink.frames().len(), 1);
        let report = probe.to_string();
        for needle in ["src=0[", "tick=0[", "play=0["] {
            assert!(!report.contains(needle), "{report}");
            assert!(other.to_string().contains(needle));
        }
        assert!(report.contains("bad_packet=1"));
        assert!(report.contains("wait=1+0"));
        assert_eq!(format!("{probe:?}"), "Probe");
        Ok(())
    }
}
