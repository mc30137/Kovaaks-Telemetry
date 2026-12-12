//! 成绩扫描收尾、采样线程非阻塞投递与退出等待。
use super::{reconcile_log, OfficialPerfSummary, PerfWatcher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

pub(super) struct Collector {
    stop: Arc<AtomicBool>,
    worker: thread::JoinHandle<()>,
    root: PathBuf,
}

impl Collector {
    pub fn spawn(root: PathBuf, run: impl FnOnce(Arc<AtomicBool>) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let request = stop.clone();
        let worker = thread::Builder::new()
            .name("kovaaks-collector-500hz".into())
            .spawn(move || run(request))
            .expect("无法启动采集线程");
        Self { stop, worker, root }
    }

    pub fn finish(self) {
        self.stop.store(true, Ordering::Release);
        self.worker.thread().unpark();
        let start = Instant::now();
        while !self.worker.is_finished() {
            if start.elapsed() >= Duration::from_secs(10) {
                reconcile_log(&self.root, "退出收尾超过 10 秒，仍有扫描或导出工作未完成");
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        if self.worker.join().is_err() {
            reconcile_log(&self.root, "采集线程异常退出，末局可能未保存");
        }
    }
}

/// 通道满时只保留一个已配对的帧窗，其余成绩仍在原队列等待配对。
pub(super) fn offer<T>(tx: &SyncSender<T>, pending: &mut Option<T>) -> Result<bool, ()> {
    let Some(job) = pending.take() else {
        return Ok(true);
    };
    match tx.try_send(job) {
        Ok(()) => Ok(true),
        Err(TrySendError::Full(job)) => {
            *pending = Some(job);
            Ok(false)
        }
        Err(TrySendError::Disconnected(_)) => Err(()),
    }
}

pub(super) enum Scan {
    Poll(Option<PathBuf>),
    Finish,
}

type Round = (String, OfficialPerfSummary);

/// 收尾标记与成绩共用一条有序通道，收到标记才允许释放上一进程的帧窗。
pub(super) fn scanner(
    mut dir: Option<PathBuf>,
) -> (SyncSender<Scan>, mpsc::Receiver<Option<Round>>) {
    let mut watcher = PerfWatcher::from_game_dir(dir.as_deref());
    let (requests, rx) = mpsc::sync_channel(1);
    let (tx, rounds) = mpsc::channel();
    thread::spawn(move || {
        while let Ok(scan) = rx.recv() {
            let finishing = matches!(scan, Scan::Finish);
            if let Scan::Poll(next) = scan {
                if dir != next {
                    dir = next;
                    watcher = PerfWatcher::from_game_dir(dir.as_deref());
                }
            }
            let start = Instant::now();
            loop {
                for round in watcher.poll_new_rounds() {
                    if tx.send(Some(round)).is_err() {
                        return;
                    }
                }
                if !finishing {
                    break;
                }
                // 允许退出后迟到的文件进入扫描，CSV 兜底沿用监控器的三秒宽限。
                if start.elapsed() >= Duration::from_secs(4)
                    || (start.elapsed() >= Duration::from_millis(350)
                        && !watcher.has_pending_results())
                {
                    if tx.send(None).is_err() {
                        return;
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    });
    (requests, rounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_queue_keeps_job_until_worker_is_ready() {
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(1).unwrap();
        let mut pending = Some(2);
        assert_eq!(offer(&tx, &mut pending), Ok(false));
        assert_eq!(pending, Some(2));
        assert_eq!(rx.recv().unwrap(), 1);
        assert_eq!(offer(&tx, &mut pending), Ok(true));
        assert_eq!(pending, None);
        assert_eq!(rx.recv().unwrap(), 2);
        drop(rx);
        assert!(offer(&tx, &mut Some(3)).is_err());
    }

    #[test]
    fn final_scan_delivers_csv_before_end_marker() {
        let dir = kovaaks_telemetry::temp_util::StagingTempDir::with_prefix("final-csv-").unwrap();
        let stats = dir.path().join("stats");
        std::fs::create_dir(&stats).unwrap();
        let (tx, rx) = scanner(Some(dir.path().to_owned()));
        std::fs::write(
            stats.join("A Stats.csv"),
            "Scenario,demo\nScore,0\nHit Count,0\nMiss Count,0\nKills,0\n",
        )
        .unwrap();
        tx.send(Scan::Finish).unwrap();
        let (id, summary) = rx.recv_timeout(Duration::from_secs(6)).unwrap().unwrap();
        assert_eq!(id, "A");
        assert_eq!(summary.scenario_name, "demo");
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap().is_none());
    }

    #[test]
    fn finish_waits_for_worker_cleanup() {
        let (tx, rx) = mpsc::channel();
        let collector = Collector::spawn(PathBuf::new(), move |stop| {
            while !stop.load(Ordering::Acquire) {
                thread::park();
            }
            tx.send(42).unwrap();
        });
        collector.finish();
        assert_eq!(rx.try_recv(), Ok(42));
    }
}
