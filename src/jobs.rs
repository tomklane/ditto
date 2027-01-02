//! Long-running work, off the window's thread.

use crate::backup::{Lane, Report};
use crate::catalog::{Catalog, Changes, Hash, Todo, UNREAD};
use crate::delete::{Cleared, Erased, Verdict};
use crate::disk::{read_label, Awake, Buf};
use crate::fingerprint;
use crate::pair::{Against, Compared};
use crate::reorg::{Moved, Plan};
use crate::resolve::{Exported, Footage, Library, Relinked};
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
    /// Reading back copies that were written earlier.
    Verify,
    Compare,
    /// Comparing a working folder with its backups, and copying what they're missing.
    Finish,
    Delete,
    Mhl,
    Backup,
    Review,
    Hold,
    /// Listing a folder before its copy is sorted.
    Look,
    /// Sorting a folder where it is.
    Sort,
    PutBack,
    Erase,
    Reorganize,
    Undo,
    ListResolve,
    ExportResolve,
    Relink,
    /// Looking at a disk before it's formatted.
    LookDisk,
    Format,
    Eject,
    /// Anything to do with the online index.
    Online,
    /// Checking a drive itself.
    Health,
    Repair,
    /// Moving folders on a whole drive, or back.
    Tidy,
}

impl Kind {
    /// Changes files on a drive, so only one of these runs at a time.
    pub fn changes_files(self) -> bool {
        matches!(
            self,
            Kind::Sort
                | Kind::Delete
                | Kind::Finish
                | Kind::Backup
                | Kind::Hold
                | Kind::PutBack
                | Kind::Erase
                | Kind::Reorganize
                | Kind::Undo
                | Kind::Format
                | Kind::Tidy
                | Kind::Repair
        )
    }

    pub fn doing(self) -> &'static str {
        match self {
            Kind::Scan => "Indexing",
            Kind::Fingerprint => "Fingerprinting",
            Kind::Check | Kind::Verify => "Verifying",
            Kind::Compare | Kind::Finish => "Comparing",
            Kind::Delete => "Deleting from",
            Kind::Mhl => "Checking the MHL of",
            Kind::Backup => "Backing up",
            Kind::Review | Kind::Look => "Looking at",
            Kind::Hold => "Moving to Ready to delete:",
            Kind::PutBack => "Putting back",
            Kind::Erase => "Erasing",
            Kind::Sort => "Sorting",
            Kind::Reorganize => "Reorganizing",
            Kind::Undo => "Undoing",
            Kind::ListResolve => "Asking Resolve for",
            Kind::ExportResolve => "Exporting",
            Kind::Relink => "Relinking",
            Kind::LookDisk => "Looking at",
            Kind::Format => "Formatting",
            Kind::Eject => "Ejecting",
            Kind::Online => "Updating",
            Kind::Health => "Checking the health of",
            Kind::Repair => "Repairing",
            Kind::Tidy => "Tidying",
        }
    }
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
    BackedUp(Report),
    Reviewed(Vec<Verdict>),
    Held(Vec<Verdict>),
    Compared(Compared),
    /// (how it stands, something was copied first)
    Against(Against, bool),
    Cleared(Cleared),
    Footage((String, String), Footage),
    MhlChecked(PathBuf, crate::mhl::Checked),
    /// A suggested layout: (source, its own small index, drive in it, plan, sort it in place).
    Looked(PathBuf, PathBuf, i64, Plan, bool),
    /// Sorted where it was, and now here.
    Sorted(PathBuf),
    Unsorted(PathBuf),
    PutBack(PathBuf),
    Erased(Erased),
    Moved(Moved),
    Listed(Library),
    Exported(Exported),
    Relinked(Relinked),
    DiskLooked(Box<crate::format::Disk>, crate::format::Found),
    Formatted(i64, Volume),
    Ejected,
    Health(Box<crate::health::Health>),
    Repaired(Box<crate::fix::Repaired>),
    /// (moves, put back)
    Tidied(u64, bool),
    Online(Box<crate::online::Ended>),
    Stopped,
    Failed(String),
}

pub struct Job {
    pub kind: Kind,
    pub drive: i64,
    pub drive_name: String,
    /// Drives and folders it's using.
    pub mounts: Vec<PathBuf>,
    /// Progress of each drive in a backup.
    pub lanes: Vec<Arc<Lane>>,
    pub started: Instant,
    pub progress: Arc<Progress>,
    /// Bytes to read, when known.
    pub total: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
    /// When it was told to stop.
    pub stopped: Mutex<Option<Instant>>,
    pub outcome: Arc<Mutex<Option<Outcome>>>,
}

impl Job {
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.stopped
            .lock()
            .unwrap()
            .get_or_insert_with(Instant::now);
    }
    /// It only reads and copies, so DITTO can be closed without waiting for it: finished copies
    /// stay, and a half-made one has a temporary name.
    pub fn can_leave(&self) -> bool {
        matches!(
            self.kind,
            Kind::Backup | Kind::Scan | Kind::Check | Kind::Verify | Kind::Fingerprint
        )
    }
    /// How many seconds it has been stopping for.
    pub fn stopping_for(&self) -> u64 {
        let at = *self.stopped.lock().unwrap();
        at.map_or(0, |t| t.elapsed().as_secs())
    }
    pub fn stopping(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    /// Bytes done and to do.
    pub fn bytes(&self) -> (u64, u64) {
        if self.lanes.is_empty() {
            return (
                self.progress.bytes.load(Ordering::Relaxed),
                self.total.load(Ordering::Relaxed),
            );
        }
        self.lanes.iter().fold((0, 0), |a, l| {
            (
                a.0 + l.bytes.load(Ordering::Relaxed),
                a.1 + l.total.load(Ordering::Relaxed),
            )
        })
    }
}

/// What a running job gets to work with.
pub struct Work {
    pub progress: Arc<Progress>,
    pub total: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
    pub lanes: Vec<Arc<Lane>>,
}

/// Starts any job on its own thread. `wake` is called when it ends.
pub fn start(
    kind: Kind,
    name: String,
    drive: i64,
    mounts: Vec<PathBuf>,
    lanes: Vec<Arc<Lane>>,
    wake: impl Fn() + Send + 'static,
    work: impl FnOnce(&Work) -> Result<Outcome> + Send + 'static,
) -> Job {
    let job = Job {
        kind,
        drive,
        drive_name: name,
        mounts,
        lanes: lanes.clone(),
        started: Instant::now(),
        progress: Arc::default(),
        total: Arc::default(),
        cancel: Arc::default(),
        stopped: Mutex::default(),
        outcome: Arc::default(),
    };
    let w = Work {
        progress: job.progress.clone(),
        total: job.total.clone(),
        cancel: job.cancel.clone(),
        lanes,
    };
    let o = job.outcome.clone();
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&w)));
            *o.lock().unwrap() = Some(match r {
                Ok(Ok(r)) => r,
                Ok(Err(_)) if w.cancel.load(Ordering::Relaxed) => Outcome::Stopped,
                Ok(Err(e)) => Outcome::Failed(format!("{e:#}")),
                Err(_) => Outcome::Failed("DITTO ran into a bug and stopped this job".into()),
            });
            wake();
        })
        .expect("can't start a thread");
    job
}

/// Indexes, fingerprints or checks one drive.
pub fn start_drive(
    kind: Kind,
    catalog: PathBuf,
    drive: i64,
    drive_name: String,
    vol: Volume,
    wake: impl Fn() + Send + 'static,
) -> Job {
    let mounts = vec![vol.mount.clone()];
    start(
        kind,
        drive_name,
        drive,
        mounts,
        vec![],
        wake,
        move |w| match kind {
            Kind::Scan => run_scan(&catalog, drive, &vol, &w.progress, &w.cancel),
            Kind::Check => run_check(&catalog, drive, &vol, &w.progress, &w.total, &w.cancel),
            Kind::Verify => run_verify(&catalog, drive, &vol, &w.progress, &w.total, &w.cancel),
            _ => run_fingerprint(&catalog, drive, &vol, &w.progress, &w.total, &w.cancel),
        },
    )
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

/// Reads back copies that were written earlier without that step.
pub fn run_verify(
    catalog: &Path,
    drive: i64,
    vol: &Volume,
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Outcome> {
    let cat = Catalog::open(catalog)?;
    let named = cat.drives()?.into_iter().any(|d| {
        d.id == drive
            && !d.label_id.is_empty()
            && read_label(&vol.mount).is_some_and(|l| l.id == d.label_id)
    });
    if !named {
        bail!("This disk doesn't carry its DITTO label, so DITTO can't tell which one it is");
    }
    let todo = cat.unread(drive)?;
    drop(cat);
    read_all(catalog, drive, vol, todo, "check", progress, total, cancel)
}

/// Reads only these files, by their paths on the drive.
pub fn run_some(
    catalog: &Path,
    drive: i64,
    vol: &Volume,
    paths: &[String],
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Outcome> {
    let want: std::collections::HashSet<&str> = paths.iter().map(String::as_str).collect();
    let todo: Vec<Todo> = Catalog::open(catalog)?
        .not_checked_since(drive, i64::MAX)?
        .into_iter()
        .filter(|t| want.contains(join(&t.folder, &t.name).as_str()))
        .collect();
    read_all(catalog, drive, vol, todo, "check", progress, total, cancel)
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
                if t.hash == Some(h) && labelled {
                    cat.mark_read(drive, &shown, t.seq.as_ref(), now())?;
                }
                if t.hash.is_some_and(|k| k != h) {
                    damaged += 1;
                    cat.forget_read(drive, &shown, t.seq.as_ref())?;
                    problems.retain(|(p, _)| *p != shown);
                    problems.push((
                        shown,
                        if t.checked == UNREAD {
                            "This copy doesn't match the original. Back it up again to replace it"
                        } else {
                            "Its contents changed since the last check, but its date didn't. The \
                             copy on this drive may be damaged"
                        }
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
