//! Long-running work, off the window's thread.

use crate::catalog::{Catalog, Changes, Hash};
use crate::disk::Buf;
use crate::fingerprint;
use crate::scan::{self, join, Progress};
use crate::volumes::Volume;
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Scan,
    Fingerprint,
}

#[derive(Clone, Debug)]
pub enum Outcome {
    Scanned {
        files: u64,
        size: u64,
        changes: Changes,
        problems: usize,
        first: bool,
    },
    Fingerprinted {
        files: u64,
        problems: usize,
    },
    Stopped,
    Failed(String),
}

pub struct Job {
    pub kind: Kind,
    pub drive: i64,
    pub drive_name: String,
    pub mount: PathBuf,
    pub started: Instant,
    pub progress: Arc<Progress>,
    /// Bytes to read, when known.
    pub total: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
    pub outcome: Arc<Mutex<Option<Outcome>>>,
}

impl Job {
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn stopping(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Starts a job. `wake` is called when it ends.
pub fn start(
    kind: Kind,
    catalog: PathBuf,
    drive: i64,
    drive_name: String,
    vol: Volume,
    wake: impl Fn() + Send + 'static,
) -> Job {
    let job = Job {
        kind,
        drive,
        drive_name,
        mount: vol.mount.clone(),
        started: Instant::now(),
        progress: Arc::default(),
        total: Arc::default(),
        cancel: Arc::default(),
        outcome: Arc::default(),
    };
    let (p, t, c, o) = (
        job.progress.clone(),
        job.total.clone(),
        job.cancel.clone(),
        job.outcome.clone(),
    );
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(move || {
            let r = match kind {
                Kind::Scan => run_scan(&catalog, drive, &vol, &p, &c),
                Kind::Fingerprint => run_fingerprint(&catalog, drive, &vol.mount, &p, &t, &c),
            };
            *o.lock().unwrap() = Some(match r {
                Ok(r) => r,
                Err(_) if c.load(Ordering::Relaxed) => Outcome::Stopped,
                Err(e) => Outcome::Failed(format!("{e:#}")),
            });
            wake();
        })
        .expect("can't start a thread");
    job
}

pub fn run_scan(
    catalog: &Path,
    drive: i64,
    vol: &Volume,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Outcome> {
    let s = scan::scan(&vol.mount, progress, cancel)?;
    *progress.now.lock().unwrap() = "Saving the index".into();
    let mut cat = Catalog::open(catalog)?;
    let first = cat
        .drives()?
        .iter()
        .find(|d| d.id == drive)
        .map(|d| !d.is_scanned())
        .unwrap_or(true);
    let changes = cat.save_scan(drive, vol, &s)?;
    Ok(Outcome::Scanned {
        files: s.total_files,
        size: s.total_size,
        changes,
        problems: s.problems.len(),
        first,
    })
}

/// Reads every file that has no fingerprint yet. Safe to stop: finished files are kept.
pub fn run_fingerprint(
    catalog: &Path,
    drive: i64,
    root: &Path,
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Outcome> {
    let mut cat = Catalog::open(catalog)?;
    let todo = cat.without_fingerprint(drive)?;
    total.store(todo.iter().map(|t| t.size).sum(), Ordering::Relaxed);
    let mut buf = Buf::new(4 << 20);
    let mut ready: Vec<(i64, Hash)> = Vec::new();
    let mut problems: Vec<(String, String)> = Vec::new();
    let mut saved = Instant::now();
    let mut done = 0u64;
    let mut stopped = false;
    let mut failed = None;
    for t in &todo {
        let shown = join(&t.folder, &t.name);
        *progress.now.lock().unwrap() = shown.clone();
        let before = progress.bytes.load(Ordering::Relaxed);
        let item = fingerprint::Item {
            kind: t.kind,
            shown: &t.name,
            size: t.size,
            files: t.files,
            seq: t.seq.as_ref(),
        };
        let r = fingerprint::item(&root.join(&t.folder), &item, &mut buf, cancel, &mut |n| {
            progress.bytes.fetch_add(n, Ordering::Relaxed);
        });
        match r {
            Ok(h) => {
                ready.push((t.id, h));
                done += t.files;
                progress.files.fetch_add(t.files, Ordering::Relaxed);
            }
            Err(_) if cancel.load(Ordering::Relaxed) => {
                stopped = true;
                break;
            }
            Err(e) => {
                if std::fs::read_dir(root).is_err() {
                    failed = Some("The drive was unplugged. Finished files were kept.");
                    break;
                }
                problems.push((shown, format!("{e:#}")));
                progress.bytes.store(before + t.size, Ordering::Relaxed);
            }
        }
        if ready.len() >= 500 || (saved.elapsed() > Duration::from_secs(5) && !ready.is_empty()) {
            cat.save_fingerprints(&ready)?;
            ready.clear();
            saved = Instant::now();
        }
    }
    cat.save_fingerprints(&ready)?;
    cat.refresh_folder_hashes(drive)?;
    if let Some(m) = failed {
        bail!(m);
    }
    if stopped {
        return Ok(Outcome::Stopped);
    }
    cat.set_fingerprint_problems(drive, &problems)?;
    Ok(Outcome::Fingerprinted {
        files: done,
        problems: problems.len(),
    })
}
