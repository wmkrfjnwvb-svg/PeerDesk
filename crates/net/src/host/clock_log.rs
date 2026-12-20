//! 仅记录办公运动模式。会话线程尝试入队，建文件、格式化和刷盘全在独立线程。
//! 只有两张表都刷盘且主循环显式收尾才写 .end.csv。无结束行的日志不能验收。
use super::{EncodeDone, Outgoing};
use peerdesk_core::media::admission::{Demand, Opportunity};
use peerdesk_core::media::timeline::{Limits, Sample, Shadow};
use peerdesk_core::time::Time;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use tokio::sync::oneshot;

pub(super) struct ClockLog {
    shadow: Shadow,
    generation: Option<u64>,
    running: Option<Job>,
    tx: SyncSender<Row>,
    lost: u64,
    end: oneshot::Sender<End>,
    finished: oneshot::Receiver<io::Result<()>>,
}

struct End {
    pending: Option<u64>,
    lost: u64,
}

// 任务创建和成功入队是两件事。区间跨拍时，无法确定入队属于哪一拍。
pub(super) struct Enqueue {
    pub job_started: Time,
    pub before: Time,
    pub after: Time,
}

struct Job {
    task: u64,
    enqueue: Enqueue,
    route_changed: bool,
    source_changed: bool,
}

pub(super) struct Completion {
    returned: Time,
    frame: u32,
    result: &'static str,
    hardware: bool,
    dropped: bool,
}

impl Completion {
    pub fn new(returned: Time, done: &EncodeDone) -> Self {
        Self {
            returned,
            frame: done.job.frame_id,
            result: match &done.result {
                Err(_) => "error",
                Ok((None, _)) => "empty",
                Ok((Some(_), _)) => "encoded",
            },
            hardware: done.timing.hardware,
            dropped: done.timing.dropped,
        }
    }
}

enum Row {
    Opportunity(Sample),
    Done(Job, Completion, bool),
}

fn session_path(mut prefix: OsString) -> OsString {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let at = crate::framelog::unix_us();
    prefix.push(format!(".{at}.{pid}.{seq}.csv"));
    prefix
}

impl ClockLog {
    pub fn from_env(motion: bool) -> Option<Self> {
        if !motion {
            return None;
        }
        let prefix = std::env::var_os("PEERDESK_CLOCK_LOG").filter(|p| !p.is_empty())?;
        Self::open(session_path(prefix))
    }

    fn open(path: OsString) -> Option<Self> {
        let (tx, rx) = sync_channel(512);
        let (end, summary) = oneshot::channel();
        let (notify, finished) = oneshot::channel();
        let _writer = std::thread::Builder::new()
            .name("peerdesk-clock".into())
            .spawn(move || {
                log::info!("PEERDESK_CLOCK_LOG path={path:?}");
                let result = write_rows(&path, rx, summary)
                    .map_err(|e| io::Error::new(e.kind(), format!("{path:?}: {e}")));
                let _ = notify.send(result);
            })
            .inspect_err(|e| log::warn!("PEERDESK_CLOCK_LOG: {e}"))
            .ok()?;
        Some(Self {
            shadow: Shadow::default(),
            generation: None,
            running: None,
            tx,
            lost: 0,
            end,
            finished,
        })
    }

    pub fn change_route(&mut self) {
        self.shadow.change_route();
        if let Some(job) = &mut self.running {
            job.route_changed = true;
        }
    }

    pub fn source(&mut self, generation: u64) {
        if self
            .generation
            .replace(generation)
            .is_some_and(|old| old != generation)
        {
            self.shadow.reset_source();
            if let Some(job) = &mut self.running {
                job.source_changed = true;
            }
        }
    }

    fn record(&mut self, row: Row) {
        if self.tx.try_send(row).is_err() {
            self.lost = self.lost.saturating_add(1);
        }
    }

    pub fn observe(
        &mut self,
        now: Time,
        changed_at: Option<Time>,
        demand: Demand,
        slot: Opportunity,
        limits: Limits,
        enqueue: Option<Enqueue>,
    ) {
        let started = enqueue.as_ref().map(|interval| interval.job_started);
        let sample = self
            .shadow
            .observe(now, changed_at, demand, slot, limits, started);
        if let (Some(task), Some(enqueue)) = (sample.task, enqueue) {
            self.running = Some(Job {
                task,
                enqueue,
                route_changed: false,
                source_changed: false,
            });
        }
        self.record(Row::Opportunity(sample));
    }

    // task 只关联单槽工作线程的提交与返回，不证明硬编输出来自本次输入。
    // published 只表示媒体层交出了分片，不能据此推断已经上网或显示。
    pub fn finish(
        &mut self,
        completion: Completion,
        result: &Result<Vec<Outgoing>, peerdesk_core::Error>,
    ) {
        if let Some(job) = self.running.take() {
            let published = result.as_ref().is_ok_and(|packets| !packets.is_empty());
            self.record(Row::Done(job, completion, published));
        }
    }

    pub fn close(self) -> oneshot::Receiver<io::Result<()>> {
        // 单独的结束通道不占采集队列，排满时也能报告缺行。
        let _ = self.end.send(End {
            pending: self.running.map(|job| job.task),
            lost: self.lost,
        });
        drop(self.tx);
        self.finished
    }
}

fn write_rows(
    path: &OsStr,
    rx: Receiver<Row>,
    mut summary: oneshot::Receiver<End>,
) -> io::Result<()> {
    let mut side = path.to_os_string();
    side.push(".done.csv");
    let mut marker = path.to_os_string();
    marker.push(".end.csv");
    if Path::new(&side).try_exists()? || Path::new(&marker).try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let mut main = BufWriter::new(File::create_new(path)?);
    let mut done = BufWriter::new(File::create_new(side)?);
    writeln!(main, "{}", Sample::HEADER)?;
    writeln!(done, "task,job_started_us,enqueue_before_us,enqueue_after_us,returned_us,candidate_frame,result,route_changed,source_changed,published,hardware,dropped,callback_identity")?;
    let (mut samples, mut completions) = (0_u64, 0_u64);
    for row in rx {
        match row {
            Row::Opportunity(sample) => {
                writeln!(main, "{sample}")?;
                samples += 1;
            }
            Row::Done(job, output, published) => {
                writeln!(
                    done,
                    "{},{},{},{},{},{},{},{},{},{},{},{},{}",
                    job.task,
                    job.enqueue.job_started.0,
                    job.enqueue.before.0,
                    job.enqueue.after.0,
                    output.returned.0,
                    output.frame,
                    output.result,
                    u8::from(job.route_changed),
                    u8::from(job.source_changed),
                    u8::from(published),
                    u8::from(output.hardware),
                    u8::from(output.dropped),
                    if output.hardware { "unknown" } else { "na" }
                )?;
                completions += 1;
            }
        }
    }
    main.flush()?;
    done.flush()?;
    let end = summary
        .try_recv()
        .map_err(|_| io::ErrorKind::UnexpectedEof)?;
    if end.lost != 0 {
        log::warn!("PEERDESK_CLOCK_LOG omitted={}", end.lost);
    }
    let mut file = BufWriter::new(File::create_new(marker)?);
    writeln!(file, "complete,samples,completions,pending_task,omitted")?;
    let pending = end.pending.map(|task| task.to_string()).unwrap_or_default();
    writeln!(file, "1,{samples},{completions},{pending},{}", end.lost)?;
    file.flush()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn job(task: u64) -> Job {
        Job {
            task,
            enqueue: Enqueue {
                job_started: Time(33000),
                before: Time(33333),
                after: Time(33335),
            },
            route_changed: false,
            source_changed: false,
        }
    }

    fn empty() -> Completion {
        Completion {
            returned: Time(34000),
            frame: 1,
            result: "empty",
            hardware: true,
            dropped: true,
        }
    }

    #[test]
    fn boundaries_and_overflow_survive_shutdown() {
        let (tx, _rx) = sync_channel(0);
        let (end, mut summary) = oneshot::channel();
        let mut log = ClockLog {
            shadow: Shadow::default(),
            generation: None,
            running: None,
            tx,
            lost: 0,
            end,
            finished: oneshot::channel().1,
        };
        log.source(5);
        log.running = Some(job(7));
        log.finish(empty(), &Ok(Vec::new()));
        assert!(log.running.is_none());
        log.running = Some(job(8));
        log.source(5);
        assert!(!log.running.as_ref().unwrap().source_changed);
        log.source(6);
        log.change_route();
        let running = log.running.as_ref().unwrap();
        assert!(running.source_changed && running.route_changed);
        drop(log.close());
        let end = summary.try_recv().unwrap();
        assert_eq!(end.pending, Some(8));
        assert_eq!(end.lost, 1);
    }

    #[test]
    fn sessions_get_distinct_paths_and_propagate_writer_errors() {
        let prefix = std::env::temp_dir()
            .join("peerdesk-clock-session")
            .into_os_string();
        let path = session_path(prefix.clone());
        assert_ne!(path, session_path(prefix));
        let first = ClockLog::open(path.clone()).unwrap();
        first.close().blocking_recv().unwrap().unwrap();
        let again = ClockLog::open(path.clone()).unwrap();
        let error = again.close().blocking_recv().unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        for suffix in ["", ".done.csv", ".end.csv"] {
            let mut file = path.clone();
            file.push(suffix);
            std::fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn writes_siblings_without_overwriting_and_marks_only_closed_logs() {
        let dir = std::env::temp_dir().join(format!("peerdesk-clock-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("test.csv").into_os_string();
        let (tx, rx) = sync_channel(1);
        assert!(tx.try_send(Row::Done(job(7), empty(), false)).is_ok());
        drop(tx);
        let (end, summary) = oneshot::channel();
        assert!(end
            .send(End {
                pending: Some(8),
                lost: 2
            })
            .is_ok());
        write_rows(&path, rx, summary).unwrap();
        let retry = || {
            let (tx, rx) = sync_channel(1);
            let (end, summary) = oneshot::channel();
            drop(tx);
            drop(end);
            write_rows(&path, rx, summary)
        };
        assert_eq!(retry().unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().trim_end(),
            Sample::HEADER
        );
        let done = std::fs::read_to_string(dir.join("test.csv.done.csv")).unwrap();
        assert!(done.ends_with("7,33000,33333,33335,34000,1,empty,0,0,0,1,1,unknown\n"));
        let marker = dir.join("test.csv.end.csv");
        assert!(std::fs::read_to_string(&marker)
            .unwrap()
            .ends_with("1,0,1,8,2\n"));
        std::fs::remove_file(dir.join("test.csv.done.csv")).unwrap();
        std::fs::remove_file(&marker).unwrap();
        assert_eq!(retry().unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(retry().unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert!(!marker.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
