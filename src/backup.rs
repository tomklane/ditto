//! Copies projects to backup drives.
//!
//! Each original is read once and written to every chosen drive at the same time. A copy is
//! written under a temporary name, flushed, read back from the disk itself, and only gets its real
//! name when it matches the original. Nothing on a backup drive is ever written over: if a file
//! there is different, it moves to `_older_versions` first.

use crate::catalog::{same_time, Catalog, Drive, Hash, Role, UNREAD};
use crate::disk::{self, Buf, OWN_DIR, PART};
use crate::fingerprint;
use crate::reorg::Sorted;
use crate::safety::{self, ReadFile};
use crate::scan::{self, Progress};
use crate::util::{now, plural, size};
use crate::volumes::Volume;
use anyhow::{bail, Context, Result};
use crossbeam_channel::{bounded, unbounded, Receiver, RecvTimeoutError, Sender};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use xxhash_rust::xxh3::Xxh3;

pub const OLDER: &str = "_older_versions";
const CHUNK: usize = 8 << 20;
/// Kept free on every drive for its label, lists and index.
const SPARE: u64 = 500_000_000;

/// A backup drive to copy to.
#[derive(Clone, Debug)]
pub struct Target {
    pub drive: i64,
    pub vol: Volume,
}

/// How far along one drive is.
#[derive(Default)]
pub struct Lane {
    pub name: String,
    /// Counts each byte twice: once written, once checked.
    pub bytes: AtomicU64,
    pub total: AtomicU64,
    pub note: Mutex<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Done {
    pub name: String,
    pub drive: i64,
    /// Copied in this run.
    pub copied: u64,
    pub copied_size: u64,
    /// Already there and checked before.
    pub already: u64,
    /// Different files that were moved to `_older_versions`.
    pub replaced: u64,
    /// Why this drive stopped early.
    pub stopped: Option<String>,
    pub problems: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub name: String,
    pub files: u64,
    pub size: u64,
    /// Originals that couldn't be copied anywhere.
    pub held: Vec<(String, String)>,
    pub drives: Vec<Done>,
    pub cancelled: bool,
    /// The copies were read back and compared. Without it they still have to be verified.
    pub verified: bool,
}

impl Report {
    /// Every file is on this drive.
    pub fn complete(&self, d: &Done) -> bool {
        !self.cancelled
            && self.held.is_empty()
            && d.stopped.is_none()
            && d.problems.is_empty()
            && d.copied + d.already == self.files
    }
}

/// Lets tests damage a file, fill a disk or pull a plug at an exact moment.
pub type Fault = dyn Fn(Stage, &Path) -> io::Result<()> + Send + Sync;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    Write,
    Written,
}

#[derive(Clone, Debug)]
pub struct Original {
    pub path: PathBuf,
    /// Path on the backup drive.
    pub rel: String,
    pub size: u64,
    pub mtime: i64,
    modified: SystemTime,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub files: Vec<Original>,
    pub folders: Vec<String>,
    /// Can't be copied: (path, why).
    pub held: Vec<(String, String)>,
    pub size: u64,
}

// ----- what to copy ---------------------------------------------------------------------------

fn secs(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Why a name can't be stored on a Windows or exFAT drive.
pub fn unsafe_name(n: &str) -> Option<String> {
    if let Some(c) = n
        .chars()
        .find(|c| "<>:\"|?*\\/".contains(*c) || (*c as u32) < 32)
    {
        return Some(if (c as u32) < 32 {
            "Its name has a hidden control character".into()
        } else {
            format!("Its name contains {c}")
        });
    }
    if n.ends_with(' ') || n.ends_with('.') {
        return Some("Its name ends with a space or a full stop".into());
    }
    let stem = n.split('.').next().unwrap_or("").to_uppercase();
    let numbered = |p: &str| {
        stem.strip_prefix(p)
            .is_some_and(|r| r.len() == 1 && r.as_bytes()[0].is_ascii_digit())
    };
    if ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || numbered("COM") || numbered("LPT") {
        return Some("Windows reserves this name".into());
    }
    None
}

fn windows_names(v: &Volume) -> bool {
    let f = v.fs.to_lowercase();
    cfg!(windows) || f.contains("fat") || f.contains("ntfs") || f.contains("msdos")
}

/// Lists everything in the chosen files and folders. Shortcuts are reported, never followed.
pub fn plan(
    sources: &[PathBuf],
    placed: &[(PathBuf, String)],
    sorted: &HashMap<PathBuf, Sorted>,
    strict_names: bool,
    cancel: &AtomicBool,
) -> Result<Plan> {
    let mut p = Plan::default();
    for s in sources {
        let (files, folders) = (p.files.len(), p.folders.len());
        match s.file_name() {
            Some(n) => add(&mut p, s, &n.to_string_lossy(), strict_names, cancel, true)?,
            None => {
                // A whole drive: each thing at the top of it.
                let mut top: Vec<PathBuf> = fs::read_dir(s)
                    .with_context(|| format!("Can't read {}", s.display()))?
                    .map(|e| e.map(|e| e.path()))
                    .collect::<io::Result<_>>()?;
                top.sort();
                for t in top {
                    let n = t
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if n == OWN_DIR || n == disk::HOLD_DIR || scan::is_system_dir(&n) {
                        continue;
                    }
                    add(&mut p, &t, &n, strict_names, cancel, true)?;
                }
            }
        }
        if let Some(x) = sorted.get(s) {
            // Only folders that are really empty; the others come with their files.
            let mut full: HashSet<String> = HashSet::new();
            for f in p.files[files..]
                .iter()
                .map(|f| &f.rel)
                .chain(&p.folders[folders..])
            {
                if let Some((up, _)) = f.rsplit_once('/') {
                    full.insert(up.to_string());
                }
            }
            let empty: Vec<String> = p
                .folders
                .drain(folders..)
                .filter(|f| !full.contains(f))
                .map(|f| x.place(&f))
                .collect();
            p.folders.extend(empty);
            for f in &mut p.files[files..] {
                f.rel = x.place(&f.rel);
            }
        }
    }
    for (s, rel) in placed {
        add(&mut p, s, rel, strict_names, cancel, true)?;
    }
    // Names that differ only in capitals land on the same file on most drives.
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut clash: HashSet<usize> = HashSet::new();
    for (i, f) in p.files.iter().enumerate() {
        if let Some(j) = seen.insert(safety::path_key(&f.rel).to_lowercase(), i) {
            clash.insert(i);
            clash.insert(j);
        }
    }
    let mut i = 0;
    let held = &mut p.held;
    p.files.retain(|f| {
        let bad = clash.contains(&i);
        if bad {
            held.push((
                f.rel.clone(),
                "Another original has the same name and place, apart from capitals".into(),
            ));
        }
        i += 1;
        !bad
    });
    p.size = p.files.iter().map(|f| f.size).sum();
    Ok(p)
}

fn add(
    p: &mut Plan,
    path: &Path,
    rel: &str,
    strict: bool,
    cancel: &AtomicBool,
    top: bool,
) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("Stopped");
    }
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if path.file_name().is_some_and(|n| n.to_str().is_none()) {
        p.held
            .push((rel.into(), "Its name can't be read as text".into()));
        return Ok(());
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if top => return Err(e).with_context(|| format!("Can't read {}", path.display())),
        Err(e) => {
            p.held.push((rel.into(), e.to_string()));
            return Ok(());
        }
    };
    if strict {
        if let Some(why) = unsafe_name(name) {
            p.held.push((
                rel.into(),
                format!("{why}. Windows and exFAT drives can't store it"),
            ));
            return Ok(());
        }
    }
    if meta.file_type().is_symlink() {
        p.held.push((
            rel.into(),
            "A shortcut to somewhere else. What it points to isn't copied".into(),
        ));
    } else if meta.is_dir() {
        if name == disk::HOLD_DIR {
            return Ok(());
        }
        let list = disk::list(path).and_then(|r| {
            r.into_iter()
                .map(|e| e.map(|e| e.path()))
                .collect::<io::Result<Vec<_>>>()
        });
        let mut list = match list {
            Ok(l) => l,
            Err(e) if top => {
                return Err(e).with_context(|| format!("Can't read {}", path.display()))
            }
            Err(e) => {
                p.held.push((rel.into(), format!("Can't be opened: {e}")));
                return Ok(());
            }
        };
        p.folders.push(rel.into());
        list.sort();
        for c in list {
            let n = c
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            add(p, &c, &format!("{rel}/{n}"), strict, cancel, false)?;
        }
    } else if !scan::is_junk(name) && !name.ends_with(PART) {
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        p.files.push(Original {
            path: path.into(),
            rel: rel.into(),
            size: meta.len(),
            mtime: secs(modified),
            modified,
        });
    }
    Ok(())
}

// ----- one drive ------------------------------------------------------------------------------

enum Cmd {
    Begin(usize),
    Data(Arc<Vec<u8>>),
    /// The original's checksum, or why this file was given up.
    End(Result<Hash, String>),
    /// Answered once everything before it is finished.
    Mark(Sender<()>),
}

struct Copied {
    file: usize,
    /// The checksum, or what went wrong.
    result: Result<Hash, String>,
    /// Where a different file with this name went.
    older: Option<String>,
    /// Worth reading the original again for another try.
    retry: bool,
}

struct Writer {
    root: PathBuf,
    label: String,
    files: Arc<Vec<Original>>,
    lane: Arc<Lane>,
    out: Sender<Copied>,
    stamp: String,
    cancel: Arc<AtomicBool>,
    fault: Option<Arc<Fault>>,
    verify: bool,
}

impl Writer {
    fn part(&self, f: &Original) -> PathBuf {
        let p = self.root.join(&f.rel);
        let name = f.rel.rsplit('/').next().unwrap_or(&f.rel);
        p.with_file_name(if name.len() > 230 {
            // Too long to add anything to.
            format!(
                "{:032x}{PART}",
                xxhash_rust::xxh3::xxh3_128(name.as_bytes())
            )
        } else {
            format!("{name}{PART}")
        })
    }

    /// Runs until the last file, or until the drive can't be used. Says why in that case.
    fn run(self, rx: Receiver<Cmd>) -> Option<String> {
        let mut buf = Buf::new(CHUNK);
        let mut failures = 0;
        while let Ok(c) = rx.recv() {
            let i = match c {
                Cmd::Begin(i) => i,
                Cmd::Mark(tx) => {
                    let _ = tx.send(());
                    continue;
                }
                _ => continue,
            };
            let f = &self.files[i];
            *self.lane.note.lock().unwrap() = format!("Copying {}", f.rel);
            let before = self.lane.bytes.load(Ordering::Relaxed);
            let r = self.one(f, &rx, &mut buf);
            let part = self.part(f);
            if r.is_err() {
                // Only ever our own temporary file.
                let _ = fs::remove_file(&part);
            }
            self.lane.bytes.store(
                before
                    + match (r.is_ok(), self.verify) {
                        (true, true) => f.size * 2,
                        (true, false) => f.size,
                        _ => 0,
                    },
                Ordering::Relaxed,
            );
            match r {
                Ok((hash, older)) => {
                    failures = 0;
                    let _ = self.out.send(Copied {
                        file: i,
                        result: Ok(hash),
                        older,
                        retry: false,
                    });
                }
                Err(_) if self.cancel.load(Ordering::Relaxed) => return None,
                Err(e) => {
                    if !self.is_here() {
                        return Some("It was unplugged or stopped responding".into());
                    }
                    if full(&e) {
                        return Some("It's full".into());
                    }
                    failures += 1;
                    let _ = self.out.send(Copied {
                        file: i,
                        result: Err(format!("{e:#}")),
                        older: None,
                        retry: e.is::<Mismatch>(),
                    });
                    if failures >= 20 {
                        return Some("Too many files in a row failed".into());
                    }
                }
            }
        }
        None
    }

    fn one(
        &self,
        f: &Original,
        rx: &Receiver<Cmd>,
        buf: &mut Buf,
    ) -> Result<(Hash, Option<String>)> {
        let target = self.root.join(&f.rel);
        let part = self.part(f);
        let mut err: Option<anyhow::Error> = None;
        let mut file = match self.start(f, &target, &part) {
            Ok(x) => Some(x),
            Err(e) => {
                err = Some(e);
                None
            }
        };
        // Everything for this file has to be taken off the queue, even after an error.
        let want = loop {
            match rx.recv() {
                Ok(Cmd::Data(d)) => {
                    if self.cancel.load(Ordering::Relaxed) {
                        // It's thrown away, so there's no use in writing the rest.
                        err.get_or_insert_with(|| anyhow::anyhow!("Stopped"));
                    }
                    if let (Some(x), None) = (&mut file, &err) {
                        if let Err(e) = self.hit(Stage::Write, &part).and_then(|_| x.write(&d)) {
                            err = Some(e.into());
                        }
                        self.lane.bytes.fetch_add(d.len() as u64, Ordering::Relaxed);
                    }
                }
                Ok(Cmd::End(r)) => break r,
                Ok(Cmd::Begin(_) | Cmd::Mark(_)) | Err(_) => bail!("Stopped"),
            }
        };
        if let Some(e) = err {
            return Err(e);
        }
        let want = want.map_err(anyhow::Error::msg)?;
        let file = file.context("Not open")?;
        file.finish(|file| {
            file.set_modified(f.modified)
                .or_else(|_| {
                    file.set_modified(
                        UNIX_EPOCH + std::time::Duration::from_secs(f.mtime.max(0) as u64),
                    )
                })
                .context("Couldn't set the file's date")
        })?;
        self.hit(Stage::Written, &part)?;
        let got = if self.verify {
            *self.lane.note.lock().unwrap() = format!("Verifying {}", f.rel);
            fingerprint::file(&part, None, buf, &self.cancel, &mut |n| {
                self.lane.bytes.fetch_add(n, Ordering::Relaxed);
            })?
        } else {
            want
        };
        if got != want {
            return Err(Mismatch.into());
        }
        let mut older = None;
        if fs::symlink_metadata(&target).is_ok() {
            let to = older_path(&f.rel, &self.stamp);
            let p = self.root.join(&to);
            fs::create_dir_all(p.parent().context("No folder")?)?;
            disk::move_new(&target, &p)?;
            older = Some(to);
        }
        disk::move_new(&part, &target)?;
        Ok((got, older))
    }

    /// Still the right disk. Asked before every file, so a drive that was unplugged or swapped can
    /// never lead to files being written somewhere else.
    fn is_here(&self) -> bool {
        disk::read_label(&self.root).is_some_and(|l| l.id == self.label)
    }

    fn start(&self, f: &Original, target: &Path, part: &Path) -> Result<disk::Out> {
        if !self.is_here() {
            bail!("The drive is gone");
        }
        let dir = target.parent().context("No folder")?;
        fs::create_dir_all(dir).with_context(|| format!("Can't create {}", dir.display()))?;
        if fs::symlink_metadata(target).is_ok_and(|m| m.is_dir()) {
            bail!("A folder with this name is already there");
        }
        // Left over from a copy that was cut off.
        if part.exists() {
            fs::remove_file(part)?;
        }
        Ok(disk::Out::create(part, f.size)?)
    }

    fn hit(&self, s: Stage, p: &Path) -> io::Result<()> {
        self.fault.as_ref().map_or(Ok(()), |f| f(s, p))
    }
}

#[derive(Debug)]
struct Mismatch;
impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "The copy didn't match the original, so it was thrown away"
        )
    }
}
impl std::error::Error for Mismatch {}

fn full(e: &anyhow::Error) -> bool {
    e.chain()
        .filter_map(|c| c.downcast_ref::<io::Error>())
        .any(|e| {
            e.kind() == io::ErrorKind::StorageFull
                || matches!(
                    (cfg!(windows), e.raw_os_error()),
                    (true, Some(39 | 112)) | (false, Some(28))
                )
        })
}

fn older_path(rel: &str, stamp: &str) -> String {
    match rel.split_once('/') {
        Some((project, rest)) => format!("{project}/{OLDER}/{stamp}/{rest}"),
        None => format!("{OLDER}/{stamp}/{rel}"),
    }
}

// ----- the whole backup -----------------------------------------------------------------------

pub struct Backup<'a> {
    pub catalog: &'a Path,
    pub name: String,
    pub sources: Vec<PathBuf>,
    /// Single files and folders with the exact place each one goes, next to `sources`.
    pub placed: Vec<(PathBuf, String)>,
    /// Read every copy back. Without it, that has to be done later before the copies count.
    pub verify: bool,
    /// Sources to copy in a new layout. The originals stay as they are.
    pub sorted: HashMap<PathBuf, Sorted>,
    pub targets: Vec<Target>,
    /// Indexed drives that are plugged in, to recognise where the originals are.
    pub mounted: Vec<(i64, Volume)>,
    pub lanes: Vec<Arc<Lane>>,
    pub progress: &'a Progress,
    pub cancel: Arc<AtomicBool>,
    pub fault: Option<Arc<Fault>>,
}

/// Checks that these drives may take a backup together. Returns their catalog records.
pub fn check_targets(cat: &Catalog, targets: &[Target]) -> Result<Vec<Drive>> {
    if targets.is_empty() {
        bail!("Choose at least one backup drive");
    }
    let all = cat.drives()?;
    let mut out: Vec<Drive> = Vec::new();
    for t in targets {
        let mut d = all
            .iter()
            .find(|d| d.id == t.drive)
            .context("That drive isn't in the index")?
            .clone();
        if d.role != Role::Backup {
            bail!("{} isn't set up as a backup drive", d.name);
        }
        let on_disk = disk::read_label(&t.vol.mount);
        if d.label_id.is_empty() || on_disk.map(|l| l.id) != Some(d.label_id.clone()) {
            bail!("The disk plugged in isn't labelled {}", d.name);
        }
        if t.vol.disk.is_empty() {
            bail!("{} isn't a drive DITTO can identify", d.name);
        }
        d.disk = t.vol.disk.clone();
        if !t.vol.id.is_empty() && !d.ids.contains(&t.vol.id) {
            d.ids.push(t.vol.id.clone());
        }
        if let Some(o) = out.iter().find(|o| o.same_disk(&d)) {
            bail!(
                "{} and {} are on the same physical disk. Choose two different disks.",
                o.name,
                d.name
            );
        }
        out.push(d);
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// There, checked, and the same as the original.
    Good,
    Copy,
}

pub fn run(b: Backup) -> Result<Report> {
    let _awake = disk::Awake::new();
    let mut cat = Catalog::open(b.catalog)?;
    let drives = check_targets(&cat, &b.targets)?;
    for t in &b.targets {
        for s in b.sources.iter().chain(b.placed.iter().map(|p| &p.0)) {
            if s.starts_with(&t.vol.mount) {
                bail!(
                    "{} is already on {}. Choose another drive to copy it to.",
                    s.display(),
                    drives.iter().find(|d| d.id == t.drive).unwrap().name
                );
            }
        }
    }
    *b.progress.now.lock().unwrap() = "Listing the originals".into();
    let strict = b.targets.iter().any(|t| windows_names(&t.vol));
    let mut plan = plan(&b.sources, &b.placed, &b.sorted, strict, &b.cancel)?;
    let mut report = Report {
        name: b.name.clone(),
        files: (plan.files.len() + plan.held.len()) as u64,
        size: plan.size,
        held: std::mem::take(&mut plan.held),
        drives: drives
            .iter()
            .map(|d| Done {
                name: d.name.clone(),
                drive: d.id,
                ..Default::default()
            })
            .collect(),
        cancelled: false,
        verified: b.verify,
    };
    let files = Arc::new(plan.files);
    let folders = plan.folders;
    let mut buf = Buf::new(CHUNK);
    let origin: Vec<(i64, String)> = files
        .iter()
        .map(|f| {
            safety::locate(&b.mounted, &f.path).unwrap_or_else(|| (0, f.path.display().to_string()))
        })
        .collect();

    // What each drive already has. A file only counts as there when it was read back and checked.
    let mut hashes: Vec<Option<Hash>> = Vec::with_capacity(files.len());
    for (f, (d, p)) in files.iter().zip(&origin) {
        hashes.push(
            cat.read_file(*d, p)?
                .filter(|r| r.size == f.size && r.mtime == f.mtime)
                .map(|r| r.hash),
        );
    }
    let mut state: Vec<Vec<State>> = Vec::new();
    for (ti, t) in b.targets.iter().enumerate() {
        let mut v = Vec::with_capacity(files.len());
        for (i, f) in files.iter().enumerate() {
            if b.cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                return Ok(report);
            }
            let path = t.vol.mount.join(&f.rel);
            let there = fs::symlink_metadata(&path)
                .ok()
                .filter(|m| m.is_file() && m.len() == f.size);
            let Some(m) = there else {
                v.push(State::Copy);
                continue;
            };
            if f.path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("._"))
            {
                // Finder's own notes about a file. macOS keeps rewriting them.
                v.push(State::Good);
                continue;
            }
            let there = m.modified().map(secs).unwrap_or(0);
            let known = cat
                .read_file(t.drive, &f.rel)?
                .filter(|r| r.size == f.size && same_time(r.mtime, there));
            if !b.verify
                && known
                    .as_ref()
                    .map_or(same_time(f.mtime, there), |r| r.checked == UNREAD)
            {
                // The same size and date. Whether it's really the same is for the verify to say.
                v.push(State::Good);
                continue;
            }
            let known = known.filter(|r| r.checked > 0);
            let on_disk = match known {
                Some(r) => Ok(r.hash),
                None => {
                    // There from before. Read it to find out whether it's the same.
                    *b.progress.now.lock().unwrap() =
                        format!("Checking what's on {}: {}", report.drives[ti].name, f.rel);
                    fingerprint::file(&path, None, &mut buf, &b.cancel, &mut |_| {})
                }
            };
            let original = match hashes[i] {
                Some(h) => Ok(h),
                None => fingerprint::file(&f.path, Some(f.size), &mut buf, &b.cancel, &mut |_| {}),
            };
            let same = match (on_disk, original) {
                (Ok(a), Ok(o)) => {
                    hashes[i] = Some(o);
                    save_original(&mut cat, &origin[i], f, o)?;
                    if a == o {
                        cat.save_read_files(t.drive, &[read(f, a, now())])?;
                    }
                    a == o
                }
                _ => false,
            };
            v.push(if same { State::Good } else { State::Copy });
        }
        report.drives[ti].already = v.iter().filter(|s| **s == State::Good).count() as u64;
        let need: u64 = files
            .iter()
            .zip(&v)
            .filter(|(_, s)| **s == State::Copy)
            .map(|(f, _)| f.size)
            .sum();
        if t.vol.total > 0 {
            let free = crate::volumes::free(&t.vol.mount).unwrap_or(t.vol.free);
            if need > 0 && need + SPARE.min(t.vol.total / 100) > free {
                let d = cat.drives()?.into_iter().find(|d| d.id == t.drive);
                let why = d
                    .and_then(|d| crate::health::hidden(&t.vol, free, d.files, d.size))
                    .map(|h| format!(". {}", h.why()))
                    .unwrap_or_default();
                report.drives[ti].stopped = Some(format!(
                    "Not enough room: {} is needed and {} is free{why}",
                    size(need),
                    size(free)
                ));
            }
        }
        b.lanes[ti]
            .total
            .store(need * if b.verify { 2 } else { 1 }, Ordering::Relaxed);
        state.push(v);
    }

    let stamp = chrono::Local::now().format("%Y-%m-%d_%H%M%S").to_string();
    let top = b
        .sources
        .first()
        .or(b.placed.first().map(|p| &p.0))
        .context("Choose something to back up")?;
    let mut live: Vec<bool> = report.drives.iter().map(|d| d.stopped.is_none()).collect();
    let (out_tx, out_rx): (Vec<_>, Vec<_>) =
        b.targets.iter().map(|_| unbounded::<Copied>()).unzip();
    let mut out_tx: Vec<Option<Sender<Copied>>> = out_tx.into_iter().map(Some).collect();
    let mut source_problems: Vec<(String, String)> = Vec::new();

    std::thread::scope(|sc| -> Result<()> {
        let mut to: Vec<Option<Sender<Cmd>>> = Vec::new();
        let mut threads = Vec::new();
        for (ti, t) in b.targets.iter().enumerate() {
            if !live[ti] {
                to.push(None);
                threads.push(None);
                continue;
            }
            let (tx, rx) = bounded(4);
            let w = Writer {
                root: t.vol.mount.clone(),
                label: drives[ti].label_id.clone(),
                files: files.clone(),
                lane: b.lanes[ti].clone(),
                out: out_tx[ti].take().unwrap(),
                stamp: stamp.clone(),
                cancel: b.cancel.clone(),
                fault: b.fault.clone(),
                verify: b.verify,
            };
            for f in &folders {
                let _ = fs::create_dir_all(t.vol.mount.join(f));
            }
            to.push(Some(tx));
            threads.push(Some(sc.spawn(move || w.run(rx))));
        }
        let mut again: Vec<(usize, usize)> = Vec::new();
        let mut saved = Instant::now();
        let first: Vec<(usize, Vec<usize>)> = (0..files.len())
            .map(|i| {
                (
                    i,
                    (0..b.targets.len())
                        .filter(|t| state[*t][i] == State::Copy)
                        .collect(),
                )
            })
            .collect();
        for round in 0..2 {
            let work = if round == 0 {
                first.clone()
            } else {
                // One more try for copies that didn't match.
                for (tx, h) in to.iter().zip(&threads) {
                    let (Some(tx), Some(h)) = (tx, h) else {
                        continue;
                    };
                    let (mark, done) = bounded(1);
                    if tx.send(Cmd::Mark(mark)).is_err() {
                        continue;
                    }
                    // A drive that stopped meanwhile never answers, and the question stays in its
                    // queue, so waiting for the answer alone could take forever.
                    while let Err(RecvTimeoutError::Timeout) =
                        done.recv_timeout(Duration::from_millis(50))
                    {
                        if h.is_finished() {
                            break;
                        }
                    }
                }
                collect(&b, &files, &out_rx, &mut cat, &mut report, &mut again)?;
                let mut m: HashMap<usize, Vec<usize>> = HashMap::new();
                for (t, i) in again.drain(..) {
                    m.entry(i).or_default().push(t);
                }
                let mut v: Vec<_> = m.into_iter().collect();
                v.sort();
                v
            };
            for (i, want) in work {
                if b.cancel.load(Ordering::Relaxed) {
                    break;
                }
                let on: Vec<usize> = want
                    .into_iter()
                    .filter(|t| live[*t] && to[*t].is_some())
                    .collect();
                if on.is_empty() {
                    continue;
                }
                let f = &files[i];
                *b.progress.now.lock().unwrap() = f.rel.clone();
                let send = |c: &dyn Fn() -> Cmd| {
                    for t in &on {
                        if let Some(tx) = &to[*t] {
                            // Fails only when that drive has stopped.
                            let _ = tx.send(c());
                        }
                    }
                };
                send(&|| Cmd::Begin(i));
                let r = read_original(f, b.progress, &b.cancel, |d| send(&|| Cmd::Data(d.clone())));
                match r {
                    Ok(h) if hashes[i].is_some_and(|k| k != h) => {
                        send(&|| Cmd::End(Err("The original changed".into())));
                        source_problems.push((
                            f.rel.clone(),
                            "Its contents changed but its date didn't, so the original may be \
                             damaged. It wasn't copied. If you changed it on purpose, save it \
                             again so it gets a new date"
                                .into(),
                        ));
                    }
                    Ok(h) => {
                        send(&|| Cmd::End(Ok(h)));
                        save_original(&mut cat, &origin[i], f, h)?;
                    }
                    Err(e) => {
                        send(&|| Cmd::End(Err("The original couldn't be read".into())));
                        if b.cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        if fs::symlink_metadata(top).is_err() {
                            bail!("The drive with the originals was unplugged. Finished copies are kept; start the backup again to carry on.");
                        }
                        source_problems.push((f.rel.clone(), format!("{e:#}")));
                    }
                }
                for (t, l) in live.iter_mut().enumerate() {
                    if threads[t].as_ref().is_some_and(|h| h.is_finished()) {
                        *l = false;
                    }
                }
                if saved.elapsed().as_millis() > 500 {
                    collect(&b, &files, &out_rx, &mut cat, &mut report, &mut again)?;
                    saved = Instant::now();
                }
            }
            if round == 1 {
                break;
            }
        }
        drop(to);
        for (ti, t) in threads.into_iter().enumerate() {
            if let Some(t) = t {
                if let Some(why) = t.join().expect("a writer crashed") {
                    report.drives[ti].stopped = Some(why);
                }
            }
        }
        collect(&b, &files, &out_rx, &mut cat, &mut report, &mut again)?;
        for (t, i) in again {
            // This disk gave back something else than what was written to it, twice.
            let id = b.targets[t].drive;
            let mut v = cat.problems_of(id, "check")?;
            v.push((files[i].rel.clone(), Mismatch.to_string()));
            cat.set_problems(id, "check", &v)?;
            report.drives[t].problems.push((
                files[i].rel.clone(),
                format!(
                    "{Mismatch}. It failed twice, so don't trust this disk until it's been tested"
                ),
            ));
        }
        Ok(())
    })?;
    report.cancelled = b.cancel.load(Ordering::Relaxed);
    // A file the original side couldn't supply is one problem, not one per drive.
    let bad: HashSet<&String> = source_problems.iter().map(|(p, _)| p).collect();
    for d in &mut report.drives {
        d.problems.retain(|(p, _)| !bad.contains(p));
    }
    report.held.extend(source_problems);

    for (ti, t) in b.targets.iter().enumerate() {
        if disk::read_label(&t.vol.mount).map(|l| l.id) != Some(drives[ti].label_id.clone()) {
            continue;
        }
        *b.lanes[ti].note.lock().unwrap() = "Updating the index".into();
        let r = write_records(&mut cat, t, &b.name, &files, &stamp)
            .and_then(|_| match report.drives[ti].copied {
                0 => Ok(()),
                _ => crate::mhl::after_backup(&cat, t, &files, &stamp),
            })
            .and_then(|_| rescan(&mut cat, t.drive, &t.vol))
            .and_then(|_| write_contents(&cat, t));
        if let Err(e) = r {
            report.drives[ti]
                .problems
                .push(("The index".into(), format!("{e:#}")));
        }
        *b.lanes[ti].note.lock().unwrap() = "Done".into();
    }
    // The originals were read too, so the index can show how many copies each one has.
    let from: HashSet<i64> = origin.iter().map(|(d, _)| *d).filter(|d| *d != 0).collect();
    for d in from {
        cat.apply_read_files(d)?;
        cat.refresh_folder_hashes(d)?;
    }
    record(&cat, &b, &report)?;
    Ok(report)
}

fn read(f: &Original, hash: Hash, checked: i64) -> ReadFile {
    ReadFile {
        path: f.rel.clone(),
        size: f.size,
        mtime: f.mtime,
        hash,
        checked,
    }
}

fn save_original(cat: &mut Catalog, at: &(i64, String), f: &Original, hash: Hash) -> Result<()> {
    // Keep an earlier check of this same file; reading it for a copy doesn't replace one.
    let before = cat
        .read_file(at.0, &at.1)?
        .filter(|r| r.hash == hash && r.size == f.size && r.mtime == f.mtime);
    if before.is_none() {
        cat.save_read_files(
            at.0,
            &[ReadFile {
                path: at.1.clone(),
                ..read(f, hash, 0)
            }],
        )?;
    }
    Ok(())
}

/// Reads an original from start to end, passing on each piece. Fails if it changes meanwhile.
fn read_original(
    f: &Original,
    progress: &Progress,
    cancel: &AtomicBool,
    mut each: impl FnMut(&Arc<Vec<u8>>),
) -> Result<Hash> {
    let mut x = fs::File::open(&f.path)?;
    let mut h = Xxh3::new();
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("Stopped");
        }
        let mut b = vec![0u8; CHUNK.min((f.size - total.min(f.size)) as usize + 1)];
        let mut n = 0;
        while n < b.len() {
            match x.read(&mut b[n..])? {
                0 => break,
                k => n += k,
            }
        }
        if n == 0 {
            break;
        }
        b.truncate(n);
        h.update(&b);
        total += n as u64;
        progress.bytes.fetch_add(n as u64, Ordering::Relaxed);
        each(&Arc::new(b));
        if total > f.size {
            break;
        }
    }
    let m = fs::metadata(&f.path)?;
    if total != f.size || m.len() != f.size || m.modified().map(secs).unwrap_or(0) != f.mtime {
        bail!("It changed while it was being copied. Back it up again when nothing is using it");
    }
    progress.files.fetch_add(1, Ordering::Relaxed);
    Ok(h.digest128().to_be_bytes())
}

/// Takes in finished files.
fn collect(
    b: &Backup,
    files: &[Original],
    rx: &[Receiver<Copied>],
    cat: &mut Catalog,
    report: &mut Report,
    again: &mut Vec<(usize, usize)>,
) -> Result<()> {
    for (ti, rx) in rx.iter().enumerate() {
        let mut rows = Vec::new();
        while let Ok(c) = rx.try_recv() {
            let f = &files[c.file];
            if let Some(o) = &c.older {
                report.drives[ti].replaced += 1;
                if let Some(r) = cat.read_file(b.targets[ti].drive, &f.rel)? {
                    rows.push(ReadFile {
                        path: o.clone(),
                        ..r
                    });
                }
            }
            match c.result {
                Ok(h) => {
                    report.drives[ti].copied += 1;
                    report.drives[ti].copied_size += f.size;
                    rows.push(read(f, h, if b.verify { now() } else { UNREAD }));
                }
                Err(_) if c.retry && !again.contains(&(ti, c.file)) => again.push((ti, c.file)),
                Err(e) => report.drives[ti].problems.push((f.rel.clone(), e)),
            }
        }
        cat.save_read_files(b.targets[ti].drive, &rows)?;
    }
    Ok(())
}

/// Leaves a checksum list on the drive, so it can be checked without DITTO.
fn write_records(
    cat: &mut Catalog,
    t: &Target,
    name: &str,
    files: &[Original],
    stamp: &str,
) -> Result<()> {
    let mut list = String::new();
    for f in files {
        if let Some(r) = cat.read_file(t.drive, &f.rel)?.filter(|r| r.checked != 0) {
            list += &format!("{}  {}\n", disk::hex(&r.hash), f.rel);
        }
    }
    if list.is_empty() {
        return Ok(());
    }
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-_".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    disk::write_small(
        &t.vol
            .mount
            .join(OWN_DIR)
            .join("checksums")
            .join(format!("{stamp}_{safe}.xxh128")),
        list.as_bytes(),
    )
}

/// Leaves a plain list of everything on the drive, readable on any computer without DITTO.
fn write_contents(cat: &Catalog, t: &Target) -> Result<()> {
    let mut s = String::from("Path\tBytes\tFiles\tModified\tXXH128\r\n");
    for (e, p) in cat.paths(t.drive)? {
        if e.kind != scan::DIR {
            s += &format!(
                "{p}\t{}\t{}\t{}\t{}\r\n",
                e.size,
                e.files,
                crate::util::date_time(e.mtime),
                e.hash.map(|h| disk::hex(&h)).unwrap_or_default()
            );
        }
    }
    disk::write_small(
        &t.vol.mount.join(OWN_DIR).join("contents.txt"),
        s.as_bytes(),
    )
}

/// Reads the drive's folders again, so the index shows what's really there.
pub fn rescan(cat: &mut Catalog, drive: i64, vol: &Volume) -> Result<()> {
    let s = scan::scan(&vol.mount, &Progress::default(), &AtomicBool::new(false))?;
    let mut vol = vol.clone();
    if let Some(f) = crate::volumes::free(&vol.mount) {
        vol.free = f;
    }
    cat.save_scan(drive, &vol, &s)?;
    Ok(())
}

fn record(cat: &Catalog, b: &Backup, r: &Report) -> Result<()> {
    let done: Vec<&str> = r
        .drives
        .iter()
        .filter(|d| d.copied + d.already > 0)
        .map(|d| d.name.as_str())
        .collect();
    let problems = r.held.len()
        + r.drives
            .iter()
            .map(|d| d.problems.len() + d.stopped.is_some() as usize)
            .sum::<usize>()
        + r.cancelled as usize;
    cat.add_run(&Run {
        at: now(),
        name: r.name.clone(),
        source: b
            .sources
            .iter()
            .map(|s| s.display().to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        drives: done.join(", "),
        files: r.files,
        size: r.size,
        problems: problems as u64,
    })?;
    cat.log(
        "Backed up",
        &format!(
            "{} to {}: {}, {}, {}",
            r.name,
            done.join(", "),
            plural(r.files, "file", "files"),
            size(r.size),
            plural(problems as u64, "problem", "problems")
        ),
    )
}

/// One finished backup, for the history.
#[derive(Clone, Debug)]
pub struct Run {
    pub at: i64,
    pub name: String,
    pub source: String,
    pub drives: String,
    pub files: u64,
    pub size: u64,
    pub problems: u64,
}

impl Catalog {
    pub fn add_run(&self, r: &Run) -> Result<()> {
        self.db.execute(
            "INSERT INTO runs(at,name,source,drives,files,size,problems) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            rusqlite::params![r.at, r.name, r.source, r.drives, r.files as i64, r.size as i64, r.problems as i64],
        )?;
        Ok(())
    }

    pub fn runs(&self, limit: usize) -> Result<Vec<Run>> {
        let mut st = self.db.prepare(
            "SELECT at,name,source,drives,files,size,problems FROM runs ORDER BY id DESC LIMIT ?1",
        )?;
        let v = st
            .query_map([limit as i64], |r| {
                Ok(Run {
                    at: r.get(0)?,
                    name: r.get(1)?,
                    source: r.get(2)?,
                    drives: r.get(3)?,
                    files: r.get::<_, i64>(4)? as u64,
                    size: r.get::<_, i64>(5)? as u64,
                    problems: r.get::<_, i64>(6)? as u64,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_windows_cannot_store() {
        for n in [
            "Scene 4: take 2.mov",
            "a?.mov",
            "end ",
            "end.",
            "con.txt",
            "COM1",
            "a\\b",
            "a\u{1}",
        ] {
            assert!(unsafe_name(n).is_some(), "{n:?}");
        }
        for n in [
            "Clip 01 (final).mov",
            "console.txt",
            "COM10",
            ".hidden",
            "caf\u{e9} #2.mov",
        ] {
            assert!(unsafe_name(n).is_none(), "{n:?}");
        }
    }

    #[test]
    fn older_versions_stay_in_their_project() {
        assert_eq!(older_path("p/a/b.mov", "S"), "p/_older_versions/S/a/b.mov");
        assert_eq!(older_path("b.mov", "S"), "_older_versions/S/b.mov");
    }
}
