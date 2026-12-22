//! What one folder check shares between its stages: bounded threads, the cancel flag, progress and
//! the target-independent results that a later check of the same source reuses.

use super::filesystem::{self, Signature, Tree};
use super::logs::Facts;
use super::scan::GenericScan;
use super::sql::SqlEdit;
use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

// Bytes of whole files held at once, across every thread.
const MEMORY: u64 = 256 * 1024 * 1024;

#[derive(Debug)]
struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the check was cancelled")
    }
}

impl std::error::Error for Cancelled {}

#[derive(Clone, Copy)]
pub(super) enum Stage {
    Files,
    Chats,
    Apps,
    Changes,
}

// Name and share of the whole check.
const STAGES: [(&str, f64); 4] = [
    ("files", 25.0),
    ("chats", 50.0),
    ("apps", 20.0),
    ("changes", 5.0),
];

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct CheckProgress {
    pub check: u32,
    pub stage: &'static str,
    pub done: usize,
    pub total: usize,
    pub percent: u8,
}

type Sink = Box<dyn Fn(CheckProgress) + Send>;

#[derive(Default)]
struct Meter {
    fraction: [f64; 4],
    counts: [(usize, usize); 4],
    percent: u8,
    sent: Option<Instant>,
    sink: Option<Sink>,
}

/// What one database holds for a target and its groups, valid while its signature is the same.
pub(super) struct Planned {
    pub target: PathBuf,
    pub groups: BTreeMap<String, PathBuf>,
    pub found: (SqlEdit, usize, Vec<String>),
}

#[derive(Default)]
pub(super) struct Cache {
    pub tree: Option<Arc<(Tree, Vec<String>)>>,
    // Per transcript: what was read at that signature; `None` when it never mentions the source.
    pub logs: HashMap<PathBuf, (Signature, Option<Arc<Facts>>)>,
    pub generic: Option<Arc<GenericScan>>,
    pub databases: HashMap<PathBuf, Arc<Planned>>,
}

pub(crate) struct Job {
    cancel: AtomicBool,
    check: AtomicU32,
    meter: Mutex<Meter>,
    memory: (Mutex<u64>, Condvar),
    pub(super) cache: Mutex<Cache>,
    times: Mutex<BTreeMap<&'static str, Duration>>,
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct Hold<'a> {
    job: &'a Job,
    bytes: u64,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        *lock(&self.job.memory.0) += self.bytes;
        self.job.memory.1.notify_all();
    }
}

impl Job {
    pub(crate) fn new() -> Self {
        Self {
            cancel: AtomicBool::new(false),
            check: AtomicU32::new(0),
            meter: Mutex::default(),
            memory: (Mutex::new(MEMORY), Condvar::new()),
            cache: Mutex::default(),
            times: Mutex::default(),
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub(super) fn check(&self) -> Result<()> {
        if self.cancelled() {
            return Err(Cancelled.into());
        }
        Ok(())
    }

    /// Half the logical processors, so the PC stays usable.
    pub(super) fn threads(&self) -> usize {
        thread::available_parallelism()
            .map_or(2, |count| count.get() / 2)
            .clamp(2, 8)
    }

    /// Runs `work` over `items` on up to `threads` threads; the results keep the order of the items.
    pub(super) fn map<T: Sync, R: Send>(
        &self,
        threads: usize,
        items: &[T],
        work: impl Fn(&T) -> R + Sync,
    ) -> Result<Vec<R>> {
        let next = AtomicUsize::new(0);
        let worker = || {
            let mut done = Vec::new();
            while !self.cancelled() {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(index) else { break };
                done.push((index, work(item)));
            }
            done
        };
        let threads = threads.min(items.len());
        let mut results = if threads <= 1 {
            worker()
        } else {
            thread::scope(|scope| {
                let handles: Vec<_> = (0..threads).map(|_| scope.spawn(&worker)).collect();
                handles
                    .into_iter()
                    .flat_map(|handle| {
                        handle
                            .join()
                            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                    })
                    .collect()
            })
        };
        self.check()?;
        results.sort_unstable_by_key(|(index, _)| *index);
        Ok(results.into_iter().map(|(_, result)| result).collect())
    }

    /// Waits until a file of `bytes` may be held in memory.
    pub(super) fn hold(&self, bytes: u64) -> Hold<'_> {
        let bytes = bytes.min(MEMORY);
        let mut free = lock(&self.memory.0);
        while *free < bytes {
            free = self
                .memory
                .1
                .wait(free)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *free -= bytes;
        Hold { job: self, bytes }
    }

    pub(crate) fn on_progress(&self, sink: impl Fn(CheckProgress) + Send + 'static) {
        lock(&self.meter).sink = Some(Box::new(sink));
    }

    /// The check id that progress events carry from now on.
    pub(crate) fn set_check(&self, check: u32) {
        self.check.store(check, Ordering::Relaxed);
    }

    /// Starts the percent over, for a check that does not join a running one.
    pub(crate) fn restart(&self) {
        let mut meter = lock(&self.meter);
        meter.fraction = [0.0; 4];
        meter.counts = [(0, 0); 4];
        meter.percent = 0;
        meter.sent = None;
    }

    pub(super) fn step(&self, stage: Stage, fraction: f64, done: usize, total: usize) {
        let mut meter = lock(&self.meter);
        let index = stage as usize;
        meter.fraction[index] = meter.fraction[index].max(fraction.clamp(0.0, 1.0));
        meter.counts[index] = (done, total);
        self.send(&mut meter, false);
    }

    pub(crate) fn finish(&self) {
        let mut meter = lock(&self.meter);
        meter.fraction = [1.0; 4];
        self.send(&mut meter, true);
    }

    // Sent under the lock, so events never arrive out of order.
    fn send(&self, meter: &mut Meter, last: bool) {
        let sum: f64 = STAGES
            .iter()
            .zip(meter.fraction)
            .map(|((_, share), fraction)| share * fraction)
            .sum();
        let percent = if last { 100 } else { (sum as u8).min(99) };
        meter.percent = meter.percent.max(percent);
        if self.cancelled()
            || !last
                && meter
                    .sent
                    .is_some_and(|sent| sent.elapsed() < Duration::from_millis(100))
        {
            return;
        }
        let Some(sink) = &meter.sink else { return };
        let index = meter
            .fraction
            .iter()
            .position(|fraction| *fraction < 1.0)
            .unwrap_or(STAGES.len() - 1);
        let (done, total) = meter.counts[index];
        sink(CheckProgress {
            check: self.check.load(Ordering::Relaxed),
            stage: STAGES[index].0,
            done,
            total,
            percent: meter.percent,
        });
        meter.sent = Some(Instant::now());
    }

    /// The source tree with what could not be read, walked once per job.
    pub(super) fn source_tree(&self, source: &Path) -> Result<Arc<(Tree, Vec<String>)>> {
        let cached = lock(&self.cache).tree.clone();
        let found = match cached {
            Some(found) => found,
            None => {
                let found = self.timed("tree", || {
                    let mut blockers = Vec::new();
                    let threads = (self.threads() / 2).max(2);
                    let entries =
                        filesystem::tree_with(self, threads, source, Some(&mut blockers))?;
                    anyhow::Ok(Arc::new((entries, blockers)))
                })?;
                lock(&self.cache).tree = Some(found.clone());
                found
            }
        };
        self.step(Stage::Files, 1.0, found.0.len(), found.0.len());
        Ok(found)
    }

    pub(super) fn timed<T>(&self, name: &'static str, work: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = work();
        *lock(&self.times).entry(name).or_default() += start.elapsed();
        result
    }

    /// Time spent per stage since the last call.
    #[cfg(test)]
    pub(crate) fn take_times(&self) -> BTreeMap<&'static str, Duration> {
        std::mem::take(&mut *lock(&self.times))
    }
}
