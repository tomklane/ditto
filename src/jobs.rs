//! Long-running work, off the window's thread.

use crate::catalog::{Catalog, Changes, Hash, Todo};
use crate::disk::{read_label, Awake, Buf};
use crate::fingerprint;
use crate::scan::{self, join, Progress};
use crate::util::now;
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
    Check,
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
    Checked {
        files: u64,
        /// Contents that no longer match their fingerprint.
        damaged: u64,
        problems: usize,
        /// The disk has a label, so these copies now count towards a delete.
        counts: bool,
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
                Kind::Fingerprint => run_fingerprint(&catalog, drive, &vol, &p, &t, &c),
                Kind::Check => run_check(&catalog, drive, &vol, &p, &t, &c),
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
    vol: &Volume,
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Outcome> {
    let todo = Catalog::open(catalog)?.without_fingerprint(drive)?;
    read_all(
        catalog,
        drive,
        vol,
        todo,
        "fingerprint",
        progress,
        total,
        cancel,
    )
}

/// Reads every file again and compares it with its fingerprint. Carries on where a stopped check
/// left off; once everything is done, the next one starts from the beginning.
pub fn run_check(
    catalog: &Path,
    drive: i64,
    vol: &Volume,
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Outcome> {
    let mut cat = Catalog::open(catalog)?;
    let from = cat
        .drives()?
        .iter()
        .find(|d| d.id == drive)
        .map(|d| d.check_from)
        .unwrap_or(0);
    let mut todo = cat.not_checked_since(drive, from)?;
    if from == 0 || todo.is_empty() {
        cat.set_check_from(drive, now())?;
        cat.set_problems(drive, "check", &[])?;
        todo = cat.not_checked_since(drive, i64::MAX)?;
    }
    drop(cat);
    read_all(catalog, drive, vol, todo, "check", progress, total, cancel)
}

#[allow(clippy::too_many_arguments)]
fn read_all(
    catalog: &Path,
    drive: i64,
    vol: &Volume,
    todo: Vec<Todo>,
    kind: &str,
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Outcome> {
    let _awake = Awake::new();
    let mut cat = Catalog::open(catalog)?;
    // Only a labelled disk proves which copy was read, so only then does a read count as a check.
    let labelled = cat.drives()?.iter().any(|d| {
        d.id == drive
            && !d.label_id.is_empty()
            && read_label(&vol.mount).is_some_and(|l| l.id == d.label_id)
    });
    let root = &vol.mount;
    total.store(todo.iter().map(|t| t.size).sum(), Ordering::Relaxed);
    let mut buf = Buf::new(4 << 20);
    let mut ready: Vec<(i64, Hash)> = Vec::new();
    let mut problems: Vec<(String, String)> = if kind == "check" {
        cat.problems_of(drive, "check")?
    } else {
        vec![]
    };
    let mut saved = Instant::now();
    let mut done = 0u64;
    let mut damaged = 0;
    let mut stopped = false;
    let mut failed = None;
    let stamp = |labelled: bool| if labelled { now() } else { 0 };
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
                if t.hash.is_some_and(|k| k != h) {
                    damaged += 1;
                    cat.forget_read(drive, &shown, t.seq.as_ref())?;
                    problems.retain(|(p, _)| *p != shown);
                    problems.push((
                        shown,
                        "Its contents changed since the last check, but its date didn't. The copy \
                         on this drive may be damaged"
                            .into(),
                    ));
                }
                // The new fingerprint is saved as it is: a damaged file then no longer matches the
                // good copies, so it can't be counted as one of them.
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
                cat.clear_check(t.id)?;
                cat.forget_read(drive, &shown, t.seq.as_ref())?;
                problems.push((shown, format!("{e:#}")));
                progress.bytes.store(before + t.size, Ordering::Relaxed);
            }
        }
        if ready.len() >= 500 || (saved.elapsed() > Duration::from_secs(5) && !ready.is_empty()) {
            cat.save_fingerprints(&ready, stamp(labelled))?;
            ready.clear();
            saved = Instant::now();
        }
    }
    cat.save_fingerprints(&ready, stamp(labelled))?;
    cat.refresh_folder_hashes(drive)?;
    if kind == "check" || (failed.is_none() && !stopped) {
        cat.set_problems(drive, kind, &problems)?;
    }
    if let Some(m) = failed {
        bail!(m);
    }
    if stopped {
        return Ok(Outcome::Stopped);
    }
    if kind == "check" {
        return Ok(Outcome::Checked {
            files: done,
            damaged,
            problems: problems.len(),
            counts: labelled,
        });
    }
    Ok(Outcome::Fingerprinted {
        files: done,
        problems: problems.len(),
    })
}
