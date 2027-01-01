//! Deleting, in two steps that only a person can start.
//!
//! 1. [`review`] says for every chosen file whether it's safe, and [`hold`] moves safe items to a
//!    "ready to delete" folder on the same drive. Nothing is lost, and [`put_back`] undoes it.
//! 2. [`erase`] empties that folder. It first reads every original and a backup copy of it from
//!    start to end. If anything at all is wrong, nothing is erased.
//!
//! There is no timer, no automatic clean-up, and no way to skip the checks.

use crate::backup::Target;
use crate::catalog::{same_time, Catalog, Hash, Role, UNREAD};
use crate::disk::{self, Awake, Buf, HOLD_DIR, OWN_DIR};
use crate::fingerprint::{self, Frames};
use crate::pair::{self, Against};
use crate::safety::{self, path_key, within, Judge, ReadFile};
use crate::scan::{self, join, Node, Progress, Seq, FILE, LINK, SEQUENCE};
use crate::util::{now, plural, size};
use crate::volumes::Volume;
use anyhow::{bail, Context, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

/// A file or frame sequence inside a chosen item. The path is relative to the item, and empty
/// when the item is itself a file.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Part {
    pub path: String,
    pub kind: u8,
    pub size: u64,
    pub mtime: i64,
    pub files: u64,
    pub seq: Option<String>,
    pub hash: String,
}

#[derive(Clone, Debug, Default)]
pub struct Verdict {
    pub path: PathBuf,
    pub is_dir: bool,
    /// Where it is in the index: (drive, path). Drive 0 when it isn't on an indexed drive.
    pub drive: i64,
    pub rel: String,
    pub size: u64,
    pub files: u64,
    /// What stops it: (path inside the item, why).
    pub locked: Vec<(String, String)>,
    pub parts: Vec<Part>,
    /// Drives that keep a verified copy.
    pub kept_on: Vec<String>,
    /// The biggest pieces inside a locked folder that are safe by themselves.
    pub safe_inside: Vec<PathBuf>,
}

impl Verdict {
    pub fn safe(&self) -> bool {
        self.locked.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Manifest {
    id: String,
    at: i64,
    original: String,
    name: String,
    parts: Vec<Part>,
}

#[derive(Clone, Debug)]
pub struct Held {
    pub id: String,
    pub at: i64,
    pub drive: i64,
    base: PathBuf,
    /// Where it came from: a path on the drive, or a full path when `drive` is 0.
    pub original: String,
    pub name: String,
    pub size: u64,
    pub files: u64,
}

impl Held {
    /// The folder holding it, or `None` while its drive isn't plugged in.
    pub fn folder(&self, mounted: &[(i64, Volume)]) -> Option<PathBuf> {
        self.base_dir(mounted)
            .map(|b| b.join(HOLD_DIR).join(&self.id))
            .filter(|p| p.is_dir())
    }

    fn base_dir(&self, mounted: &[(i64, Volume)]) -> Option<PathBuf> {
        if self.drive == 0 {
            return Some(self.base.clone());
        }
        mounted
            .iter()
            .find(|(d, _)| *d == self.drive)
            .map(|(_, v)| v.mount.clone())
    }
}

pub(crate) fn mtime_of(m: &fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ----- looking at what's really there ---------------------------------------------------------

#[derive(Default)]
struct Listing {
    /// Files and sequences, relative to the item.
    nodes: Vec<(Node, String)>,
    /// The system's own leftovers, which hold nothing of yours.
    junk: Vec<PathBuf>,
    locked: Vec<(String, String)>,
}

/// Finder's notes about another file start with this mark.
fn is_apple_double(p: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 4];
    fs::File::open(p)
        .and_then(|mut f| f.read_exact(&mut b))
        .is_ok_and(|_| b == [0, 5, 0x16, 7])
}

/// Lists an item so that nothing in it can go unnoticed: whatever the index leaves out has to be
/// recognised as junk, or it locks the item.
fn list(item: &Path, cancel: &AtomicBool) -> Result<Listing> {
    let mut out = Listing::default();
    let meta =
        fs::symlink_metadata(item).with_context(|| format!("Can't read {}", item.display()))?;
    if meta.file_type().is_symlink() {
        out.locked.push((
            String::new(),
            "It's a shortcut. DITTO doesn't delete those".into(),
        ));
        return Ok(out);
    }
    if !meta.is_dir() {
        out.nodes.push((
            Node {
                parent: None,
                name: String::new(),
                kind: FILE,
                size: meta.len(),
                mtime: mtime_of(&meta),
                files: 1,
                seq: None,
                incomplete: false,
                sig: None,
            },
            String::new(),
        ));
        return Ok(out);
    }
    let s = scan::scan(item, &Progress::default(), cancel)?;
    for (p, why) in s.problems {
        out.locked.push((p, format!("Can't be read: {why}")));
    }
    let mut paths: Vec<String> = Vec::with_capacity(s.nodes.len());
    let mut seen = 0u64;
    for n in s.nodes {
        let p = match n.parent {
            Some(i) => join(&paths[i], &n.name),
            None => n.name.clone(),
        };
        paths.push(p.clone());
        match n.kind {
            FILE | SEQUENCE => {
                seen += n.files;
                out.nodes.push((n, p));
            }
            LINK => out
                .locked
                .push((p, "A shortcut, which has no backup".into())),
            _ => {}
        }
    }
    let mut files = 0u64;
    let mut ours: HashMap<PathBuf, bool> = HashMap::new();
    for e in walkdir::WalkDir::new(item).follow_links(false) {
        if cancel.load(Ordering::Relaxed) {
            bail!("Stopped");
        }
        let e = match e {
            Ok(e) => e,
            Err(e) => {
                out.locked
                    .push((String::new(), format!("Can't be read: {e}")));
                continue;
            }
        };
        let name = e.file_name().to_string_lossy();
        let rel = safety::relative(e.path().strip_prefix(item).unwrap_or(e.path()));
        if e.file_type().is_dir() {
            if e.depth() > 0 && (name == HOLD_DIR || name == OWN_DIR) {
                out.locked
                    .push((rel, "This folder belongs to DITTO".into()));
            }
        } else if e.file_type().is_file() {
            let dir = e.path().parent().unwrap_or(item).to_path_buf();
            let list = *ours
                .entry(dir)
                .or_insert_with_key(|d| d != item && crate::mhl::is_ours(d));
            if list || scan::is_junk(&name) || (name.starts_with("._") && is_apple_double(e.path()))
            {
                out.junk.push(e.path().to_path_buf());
            } else if scan::is_system_file(&name) {
                out.locked
                    .push((rel, "A hidden file that isn't in the backups".into()));
            } else {
                files += 1;
            }
        }
    }
    if files != seen && out.locked.is_empty() {
        out.locked.push((
            String::new(),
            "Its contents changed while DITTO was looking. Try again".into(),
        ));
    }
    Ok(out)
}

/// The fingerprint DITTO already has for a file or sequence, if it hasn't changed since.
pub(crate) fn known_hash(
    cat: &Catalog,
    tree: &HashMap<String, crate::catalog::Entry>,
    drive: i64,
    at: &str,
    n: &Node,
) -> Result<Option<Hash>> {
    if let Some(e) = tree.get(&path_key(at)) {
        if e.kind == n.kind && e.size == n.size && e.files == n.files && same_time(e.mtime, n.mtime)
        {
            if let Some(h) = e.hash.filter(|_| e.checked != UNREAD) {
                return Ok(Some(h));
            }
        }
    }
    match (&n.seq, n.kind) {
        (Some(seq), SEQUENCE) => {
            let folder = &at[..at.len() - n.name.len()];
            let mut h = Frames::default();
            let (mut frames, mut bytes) = (0, 0);
            for i in seq.first..=seq.last {
                let Some(name) = seq.frame_name(&n.name, i) else {
                    return Ok(None);
                };
                if let Some(r) = cat.read_file(drive, &format!("{folder}{name}"))? {
                    h.add(i, &r.hash);
                    frames += 1;
                    bytes += r.size;
                }
            }
            Ok((frames == n.files && bytes == n.size).then(|| h.finish()))
        }
        _ => Ok(cat
            .read_file(drive, at)?
            .filter(|r| r.size == n.size && r.mtime == n.mtime && r.checked != UNREAD)
            .map(|r| r.hash)),
    }
}

fn read_node(
    item: &Path,
    path: &str,
    n: &Node,
    buf: &mut Buf,
    cancel: &AtomicBool,
    on: &mut dyn FnMut(u64),
) -> Result<Hash> {
    if n.kind != SEQUENCE {
        return fingerprint::file(&inside(item, path), Some(n.size), buf, cancel, on);
    }
    let folder = match path.rsplit_once('/') {
        Some((f, _)) => item.join(f),
        None => item.to_path_buf(),
    };
    fingerprint::item(
        &folder,
        &fingerprint::Item {
            kind: n.kind,
            shown: &n.name,
            size: n.size,
            files: n.files,
            seq: n.seq.as_ref(),
        },
        buf,
        cancel,
        on,
    )
}

fn inside(item: &Path, path: &str) -> PathBuf {
    if path.is_empty() {
        item.to_path_buf()
    } else {
        item.join(path)
    }
}

// ----- step 0: is it safe? --------------------------------------------------------------------

/// Looks at every chosen file and folder. Files DITTO hasn't read before are read now.
pub fn review(
    catalog: &Path,
    items: &[PathBuf],
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Vec<Verdict>> {
    look(catalog, items, mounted, false, None, progress, cancel)
}

/// The same, for clearing a working drive while the backups may be on a shelf. It goes by what
/// was verified before, and leaves out every drive that has shown errors since.
pub fn archived(
    catalog: &Path,
    items: &[PathBuf],
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Vec<Verdict>> {
    look(catalog, items, mounted, true, None, progress, cancel)
}

/// Deletes duplicates from backup or working drives. `going` is everything that was chosen to
/// go, on every drive: none of it counts as a copy. Nothing inside a Resolve archive ever goes.
pub(crate) fn spares(
    catalog: &Path,
    items: &[PathBuf],
    going: Vec<(i64, String)>,
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Cleared> {
    let _awake = Awake::new();
    let verdicts = look(catalog, items, mounted, true, Some(going), progress, cancel)?;
    let mut cat = Catalog::open(catalog)?;
    let mut out = Cleared::default();
    let mut drives: HashSet<i64> = HashSet::new();
    let mut done = Ok(());
    for v in &verdicts {
        out.kept.extend(v.locked.iter().map(|(p, w)| {
            let p = if p.is_empty() {
                v.rel.clone()
            } else {
                join(&v.rel, p)
            };
            (p, w.clone())
        }));
        if v.locked.iter().any(|(p, _)| p.is_empty()) {
            continue;
        }
        drives.insert(v.drive);
        // The drive is listed once, at the end.
        done = take(
            catalog,
            &mut cat,
            v,
            &[],
            "Deleted a duplicate",
            progress,
            cancel,
            &mut out,
        );
        if done.is_err() {
            break;
        }
    }
    // Stopped or not, the index says what's there now.
    for (d, vol) in mounted.iter().filter(|(d, _)| drives.contains(d)) {
        crate::backup::rescan(&mut cat, *d, vol)?;
    }
    done?;
    Ok(out)
}

fn look(
    catalog: &Path,
    items: &[PathBuf],
    mounted: &[(i64, Volume)],
    by_record: bool,
    spare: Option<Vec<(i64, String)>>,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Vec<Verdict>> {
    let _awake = Awake::new();
    let mut cat = Catalog::open(catalog)?;
    let mut items: Vec<PathBuf> = items.to_vec();
    items.sort();
    items.dedup();
    // Something inside another chosen folder is already covered by it.
    let all = items.clone();
    items.retain(|i| !all.iter().any(|o| o != i && i.starts_with(o)));

    let mut places: Vec<(i64, String)> = Vec::new();
    for i in &items {
        places.push(
            match (safety::locate(mounted, i), safety::labelled_above(&cat, i)?) {
                // The label file has the last word on which drive this is.
                (Some((d, rel)), Some(l)) if d == l => (d, rel),
                (Some(p), None) => p,
                (None, None) => (0, i.display().to_string()),
                // On a labelled drive, but not where DITTO knows that drive to be plugged in.
                (_, Some(_)) => (-1, i.display().to_string()),
            },
        );
    }
    let mut going: Vec<(i64, String)> = places.iter().filter(|(d, _)| *d > 0).cloned().collect();
    let duplicates = spare.is_some();
    going.extend(spare.unwrap_or_default());
    let mut buf = Buf::new(4 << 20);
    let mut out = Vec::new();
    for (item, (drive, rel)) in items.iter().zip(&places) {
        *progress.now.lock().unwrap() = item.display().to_string();
        let mut v = Verdict {
            path: item.clone(),
            is_dir: item.is_dir(),
            drive: *drive,
            rel: rel.clone(),
            ..Default::default()
        };
        if *drive == -1 {
            v.drive = 0;
            v.locked.push((
                String::new(),
                "This is on one of your backup drives, reached by an unusual path. Choose it on \
                 the drive itself"
                    .into(),
            ));
            out.push(v);
            continue;
        }
        if duplicates {
            let inside = rel
                .split('/')
                .any(|p| p.to_lowercase().ends_with(crate::arrange::ARCHIVE));
            if inside || *drive <= 0 {
                v.locked.push((
                    String::new(),
                    "This is part of a Resolve archive, which has to stay whole".into(),
                ));
                out.push(v);
                continue;
            }
        } else if by_record {
            if let Some(why) = not_working(&cat, *drive)? {
                v.locked.push((String::new(), why));
                out.push(v);
                continue;
            }
        }
        if let Some(why) = protected(item, rel, *drive, catalog, mounted) {
            v.locked.push((String::new(), why));
            out.push(v);
            continue;
        }
        let l = match list(item, cancel) {
            Ok(l) => l,
            Err(e) if cancel.load(Ordering::Relaxed) => return Err(e),
            Err(e) => {
                v.locked.push((String::new(), format!("{e:#}")));
                out.push(v);
                continue;
            }
        };
        v.locked = l.locked;
        let tree: HashMap<String, _> = if *drive == 0 {
            HashMap::new()
        } else {
            cat.tree(*drive, rel)?
                .into_iter()
                .map(|(e, p)| (path_key(&p), e))
                .collect()
        };
        // The fingerprint of every file, reading those that DITTO doesn't know yet.
        let mut nodes: Vec<(Node, String, Hash)> = Vec::new();
        for (n, p) in l.nodes {
            if cancel.load(Ordering::Relaxed) {
                bail!("Stopped");
            }
            v.size += n.size;
            v.files += n.files;
            let at = if *drive == 0 {
                inside(item, &p).display().to_string()
            } else if p.is_empty() {
                rel.clone()
            } else {
                join(rel, &p)
            };
            let h = match known_hash(&cat, &tree, *drive, &at, &n)? {
                Some(h) => h,
                None => {
                    *progress.now.lock().unwrap() = at.clone();
                    match read_node(item, &p, &n, &mut buf, cancel, &mut |b| {
                        progress.bytes.fetch_add(b, Ordering::Relaxed);
                    }) {
                        Ok(h) => {
                            if n.kind == FILE {
                                cat.save_read_files(
                                    *drive,
                                    &[ReadFile {
                                        path: at,
                                        size: n.size,
                                        mtime: n.mtime,
                                        hash: h,
                                        checked: 0,
                                    }],
                                )?;
                            }
                            h
                        }
                        Err(e) if cancel.load(Ordering::Relaxed) => return Err(e),
                        Err(e) => {
                            v.locked.push((p, format!("Can't be read: {e:#}")));
                            continue;
                        }
                    }
                }
            };
            nodes.push((n, p, h));
        }
        let mut judge = Judge::new(&cat, going.clone())?.look(mounted, &items);
        if by_record {
            judge = judge.by_record()?;
        }
        let mut kept: HashSet<String> = HashSet::new();
        for (n, p, h) in nodes {
            if duplicates && crate::arrange::in_archive(&p) {
                v.locked.push((
                    p,
                    "Part of a Resolve archive, which has to stay whole".into(),
                ));
                continue;
            }
            match judge.copies(n.kind, n.size, &h)? {
                Err(why) => v.locked.push((p, why)),
                Ok(copies) => {
                    // What's on a plugged-in drive was just seen to be there.
                    if !by_record && !copies.iter().any(|c| judge.volume(c.drive).is_some()) {
                        let mut names: Vec<_> =
                            copies.iter().map(|c| c.drive_name.clone()).collect();
                        names.dedup();
                        v.locked.push((
                            p,
                            format!(
                                "Plug in {} so DITTO can confirm the copy",
                                names.join(" or ")
                            ),
                        ));
                        continue;
                    }
                    kept.extend(copies.iter().map(|c| c.drive_name.clone()));
                    v.parts.push(Part {
                        path: p,
                        kind: n.kind,
                        size: n.size,
                        mtime: n.mtime,
                        files: n.files,
                        seq: n.seq.as_ref().map(Seq::encode),
                        hash: disk::hex(&h),
                    });
                }
            }
        }
        v.kept_on = kept.into_iter().collect();
        v.kept_on.sort_by_cached_key(|s| crate::catalog::natural(s));
        v.locked.sort();
        if !v.safe() && v.is_dir {
            v.safe_inside = safe_inside(item, &v);
        }
        out.push(v);
    }
    Ok(out)
}

/// Only working drives are cleared in one step.
fn not_working(cat: &Catalog, drive: i64) -> Result<Option<String>> {
    Ok(cat
        .drives()?
        .into_iter()
        .find(|d| d.id == drive && d.role == Role::Backup)
        .map(|d| {
            format!(
                "{} is a backup drive. If you work from it, change that in the drive's details",
                d.name
            )
        }))
}

/// Things that can't be chosen at all.
fn protected(
    item: &Path,
    rel: &str,
    drive: i64,
    catalog: &Path,
    mounted: &[(i64, Volume)],
) -> Option<String> {
    if item.file_name().is_none()
        || (drive != 0 && rel.is_empty())
        || mounted.iter().any(|(_, v)| v.mount.starts_with(item))
    {
        return Some("A whole drive can't be deleted".into());
    }
    if catalog.starts_with(item) {
        return Some("This folder holds DITTO's own index".into());
    }
    if item.components().any(|c| {
        let c = c.as_os_str();
        c == HOLD_DIR || c == OWN_DIR
    }) {
        return Some("This belongs to DITTO".into());
    }
    None
}

/// The largest folders and files inside a locked folder with nothing locked in them.
fn safe_inside(item: &Path, v: &Verdict) -> Vec<PathBuf> {
    if v.locked.iter().any(|(p, _)| p.is_empty()) {
        return vec![];
    }
    let mut out: Vec<String> = Vec::new();
    for p in &v.parts {
        // Climb while the whole folder above is still free of locked things.
        let mut at = p.path.clone();
        if v.locked.iter().any(|(l, _)| within(l, &at)) {
            continue;
        }
        while let Some((up, _)) = at.rsplit_once('/') {
            if v.locked.iter().any(|(l, _)| within(l, up)) {
                break;
            }
            at = up.to_string();
        }
        if at == p.path && p.kind == SEQUENCE {
            // Frames are chosen by folder; a sequence beside a locked file stays.
            continue;
        }
        if out.last() != Some(&at) && !out.contains(&at) {
            out.push(at);
        }
    }
    out.into_iter().map(|p| item.join(p)).collect()
}

// ----- step 1: ready to delete ----------------------------------------------------------------

/// Moves safe items to the "ready to delete" folder on their own drive. Everything is reviewed
/// again first, so nothing can have changed since it was shown.
pub fn hold(
    catalog: &Path,
    items: &[PathBuf],
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Vec<Verdict>> {
    let v = review(catalog, items, mounted, progress, cancel)?;
    let mut cat = Catalog::open(catalog)?;
    if let Some(bad) = v.iter().find(|v| !v.safe()) {
        bail!(
            "Nothing was moved. {}: {}",
            bad.path.display(),
            bad.locked[0].1
        );
    }
    let mut touched: HashSet<i64> = HashSet::new();
    let mut r = Ok(());
    for v in &v {
        r = hold_one(&mut cat, v, mounted);
        if r.is_err() {
            break;
        }
        if v.drive != 0 {
            touched.insert(v.drive);
        }
    }
    // Even after an error, so the index shows what's really there.
    for (d, vol) in mounted {
        if touched.contains(d) || (r.is_err() && v.iter().any(|v| v.drive == *d)) {
            crate::backup::rescan(&mut cat, *d, vol)?;
        }
    }
    r.map(|_| v)
}

fn hold_one(cat: &mut Catalog, v: &Verdict, mounted: &[(i64, Volume)]) -> Result<()> {
    let base = match mounted.iter().find(|(d, _)| *d == v.drive) {
        Some((_, vol)) => vol.mount.clone(),
        None => v.path.parent().context("No folder")?.to_path_buf(),
    };
    let id = disk::new_id();
    let dir = base.join(HOLD_DIR).join(&id);
    let name = v
        .path
        .file_name()
        .context("No name")?
        .to_string_lossy()
        .into_owned();
    fs::create_dir_all(&dir).with_context(|| format!("Can't create {}", dir.display()))?;
    let m = Manifest {
        id: id.clone(),
        at: now(),
        original: v.rel.clone(),
        name: name.clone(),
        parts: v.parts.clone(),
    };
    let r = (|| -> Result<()> {
        disk::write_small(&dir.join("manifest.json"), &serde_json::to_vec(&m)?)?;
        cat.db.execute(
            "INSERT INTO holds VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                id,
                m.at,
                v.drive,
                base.display().to_string(),
                v.rel,
                name,
                v.size as i64,
                v.files as i64
            ],
        )?;
        // Out of the index before it moves, so it stops counting as a copy of anything else.
        if v.drive != 0 {
            cat.forget_path(v.drive, &v.rel)?;
        }
        disk::move_new(&v.path, &dir.join(&name))
    })();
    if let Err(e) = r {
        cat.db.execute("DELETE FROM holds WHERE id=?1", [&id])?;
        let _ = fs::remove_file(dir.join("manifest.json"));
        let _ = fs::remove_dir(&dir);
        let _ = fs::remove_dir(base.join(HOLD_DIR));
        return Err(e.context("Nothing was moved. Something may still be using it"));
    }
    cat.log(
        "Ready to delete",
        &format!(
            "{} ({}, {})",
            v.path.display(),
            plural(v.files, "file", "files"),
            size(v.size)
        ),
    )
}

impl Catalog {
    pub fn holds(&self) -> Result<Vec<Held>> {
        let mut st = self.db.prepare(
            "SELECT id,at,drive,base,original,name,size,files FROM holds ORDER BY at DESC",
        )?;
        let v = st
            .query_map([], |r| {
                Ok(Held {
                    id: r.get(0)?,
                    at: r.get(1)?,
                    drive: r.get(2)?,
                    base: PathBuf::from(r.get::<_, String>(3)?),
                    original: r.get(4)?,
                    name: r.get(5)?,
                    size: r.get::<_, i64>(6)? as u64,
                    files: r.get::<_, i64>(7)? as u64,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }
}

/// Moves an item back to where it came from.
pub fn put_back(catalog: &Path, id: &str, mounted: &[(i64, Volume)]) -> Result<PathBuf> {
    let mut cat = Catalog::open(catalog)?;
    let h = cat
        .holds()?
        .into_iter()
        .find(|h| h.id == id)
        .context("That's no longer waiting")?;
    let dir = h
        .folder(mounted)
        .context("Plug in the drive it's on first")?;
    let to = if h.drive == 0 {
        PathBuf::from(&h.original)
    } else {
        h.base_dir(mounted).unwrap().join(&h.original)
    };
    fs::create_dir_all(to.parent().context("No folder")?)?;
    disk::move_new(&dir.join(&h.name), &to)?;
    close(&cat, &h, &dir)?;
    cat.log("Put back", &to.display().to_string())?;
    if let Some((d, v)) = mounted.iter().find(|(d, _)| *d == h.drive) {
        crate::backup::rescan(&mut cat, *d, v)?;
    }
    Ok(to)
}

fn close(cat: &Catalog, h: &Held, dir: &Path) -> Result<()> {
    cat.db.execute("DELETE FROM holds WHERE id=?1", [&h.id])?;
    let _ = fs::remove_file(dir.join("manifest.json"));
    // These only ever remove empty folders.
    let _ = fs::remove_dir(dir);
    if let Some(p) = dir.parent() {
        let _ = fs::remove_dir(p);
    }
    Ok(())
}

// ----- step 2: erase --------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Erased {
    pub items: u64,
    pub files: u64,
    pub size: u64,
    /// Files that passed every check but couldn't be removed.
    pub problems: Vec<(String, String)>,
}

/// Erases items for good. Every original and one plugged-in backup copy of it are read from start
/// to end first. If one thing is wrong, nothing at all is erased.
pub fn erase(
    catalog: &Path,
    ids: &[String],
    mounted: &[(i64, Volume)],
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Erased> {
    let _awake = Awake::new();
    let mut cat = Catalog::open(catalog)?;
    struct Job {
        held: Held,
        dir: PathBuf,
        manifest: Manifest,
        junk: Vec<PathBuf>,
    }
    let mut jobs: Vec<Job> = Vec::new();
    for h in cat.holds()?.into_iter().filter(|h| ids.contains(&h.id)) {
        let dir = h
            .folder(mounted)
            .with_context(|| format!("Plug in the drive that holds {} first", h.name))?;
        let manifest: Manifest = serde_json::from_slice(
            &fs::read(dir.join("manifest.json")).context("Its list of files is missing")?,
        )?;
        let item = dir.join(&h.name);
        let l = list(&item, cancel)?;
        if let Some((p, why)) = l.locked.first() {
            bail!("Nothing was erased. {}: {why}", join(&h.name, p));
        }
        let expected: HashMap<&str, &Part> = manifest
            .parts
            .iter()
            .map(|p| (p.path.as_str(), p))
            .collect();
        for (n, p) in &l.nodes {
            // Files can be missing after a clean-up that was cut off, but never new or different.
            if !expected
                .get(p.as_str())
                .is_some_and(|e| e.kind == n.kind && e.size == n.size && e.files == n.files)
            {
                bail!(
                    "Nothing was erased. {} was added or changed after it was approved. Put {} back, then look at it again.",
                    join(&h.name, p),
                    h.name
                );
            }
        }
        let here: HashSet<&str> = l.nodes.iter().map(|(_, p)| p.as_str()).collect();
        let mut manifest = manifest.clone();
        manifest.parts.retain(|p| here.contains(p.path.as_str()));
        jobs.push(Job {
            junk: l.junk,
            held: h,
            dir,
            manifest,
        });
    }
    if jobs.is_empty() {
        bail!("There is nothing to erase");
    }
    let bytes: u64 = jobs
        .iter()
        .flat_map(|j| &j.manifest.parts)
        .map(|p| p.size)
        .sum();
    total.store(bytes * 2, Ordering::Relaxed);

    // First everything is checked. Nothing is touched until all of it has passed.
    let mut buf = Buf::new(4 << 20);
    let mut confirmed: HashSet<(String, u64)> = HashSet::new();
    let mut checks: Vec<(i64, Hash)> = Vec::new();
    {
        let waiting: Vec<PathBuf> = jobs.iter().map(|j| j.dir.clone()).collect();
        let judge = Judge::new(&cat, vec![])?.look(mounted, &waiting);
        let mut on = |b: u64| {
            progress.bytes.fetch_add(b, Ordering::Relaxed);
        };
        for j in &jobs {
            let item = j.dir.join(&j.held.name);
            for p in &j.manifest.parts {
                let shown = join(&j.held.name, &p.path);
                let hash: Hash = disk::unhex(&p.hash)
                    .and_then(|h| h.try_into().ok())
                    .context("Its list of files is damaged")?;
                let copies = match judge.copies(p.kind, p.size, &hash)? {
                    Ok(c) => c,
                    Err(why) => bail!("Nothing was erased. {shown}: {why}"),
                };
                *progress.now.lock().unwrap() = format!("Checking {shown}");
                let node = Node {
                    parent: None,
                    name: p.path.rsplit('/').next().unwrap_or("").into(),
                    kind: p.kind,
                    size: p.size,
                    mtime: p.mtime,
                    files: p.files,
                    seq: p.seq.as_deref().and_then(Seq::decode),
                    incomplete: false,
                    sig: None,
                };
                let now_is = read_node(&item, &p.path, &node, &mut buf, cancel, &mut on)
                    .with_context(|| format!("Nothing was erased. {shown}"))?;
                if now_is != hash {
                    bail!("Nothing was erased. {shown} isn't what it was when it was approved. Put it back and look at it again.");
                }
                if !confirmed.insert((p.hash.clone(), p.size)) {
                    on(p.size);
                    continue;
                }
                let Some((c, v)) = copies
                    .iter()
                    .find_map(|c| Some((c, judge.volume(c.drive)?)))
                else {
                    let mut names: Vec<_> = copies.iter().map(|c| c.drive_name.clone()).collect();
                    names.dedup();
                    bail!(
                        "Nothing was erased. Plug in {} so DITTO can read the copy of {shown}",
                        names.join(" or ")
                    );
                };
                *progress.now.lock().unwrap() = format!("Checking {} on {}", c.path, c.drive_name);
                let node = Node {
                    name: c.entry.name.clone(),
                    seq: c.entry.seq.clone(),
                    ..node
                };
                let got = read_node(&v.mount, &c.path, &node, &mut buf, cancel, &mut on);
                match got {
                    Ok(h) if h == hash => checks.push((c.entry.id, h)),
                    Err(e) if cancel.load(Ordering::Relaxed) => return Err(e),
                    _ => bail!(
                        "Nothing was erased. The copy of {shown} on {} no longer matches. Check that drive before you delete anything.",
                        c.drive_name
                    ),
                }
            }
        }
        // Asked once more, now that reading is done: the checks took time.
        for p in jobs.iter().flat_map(|j| &j.manifest.parts) {
            let hash: Hash = disk::unhex(&p.hash).unwrap().try_into().unwrap();
            if let Err(why) = judge.copies(p.kind, p.size, &hash)? {
                bail!("Nothing was erased. {}: {why}", p.path);
            }
        }
    }
    cat.save_fingerprints(&checks, now())?;
    if cancel.load(Ordering::Relaxed) {
        bail!("Stopped");
    }

    // Everything passed. From here on files go, one at a time, and only those on the list.
    let mut out = Erased::default();
    for j in &jobs {
        let item = j.dir.join(&j.held.name);
        *progress.now.lock().unwrap() = format!("Erasing {}", j.held.name);
        let record = catalog
            .parent()
            .context("No catalog folder")?
            .join("deleted")
            .join(format!("{}.json", j.held.id));
        disk::write_small(&record, &serde_json::to_vec_pretty(&j.manifest)?)?;
        let before = out.problems.len();
        for p in &j.manifest.parts {
            let seq = p.seq.as_deref().and_then(Seq::decode);
            let files = safety::files_of(&item, &p.path, p.kind, seq.as_ref());
            let sum: u64 = files
                .iter()
                .filter_map(|f| fs::symlink_metadata(f).ok())
                .map(|m| m.len())
                .sum();
            let newest = files
                .iter()
                .filter_map(|f| fs::symlink_metadata(f).ok())
                .map(|m| mtime_of(&m))
                .max()
                .unwrap_or(0);
            if sum != p.size || files.len() as u64 != p.files || !same_time(newest, p.mtime) {
                out.problems.push((
                    join(&j.held.name, &p.path),
                    "It changed at the last moment, so it was kept".into(),
                ));
                continue;
            }
            for f in files {
                match remove(&f) {
                    Ok(()) => out.files += 1,
                    Err(e) => out.problems.push((f.display().to_string(), e.to_string())),
                }
            }
            out.size += p.size;
        }
        if out.problems.len() == before {
            for f in &j.junk {
                let _ = remove(f);
            }
            remove_empty(&item);
            if fs::symlink_metadata(&item).is_err() {
                close(&cat, &j.held, &j.dir)?;
                out.items += 1;
            } else {
                out.problems.push((
                    item.display().to_string(),
                    "Something in this folder wasn't on the list, so it was kept".into(),
                ));
            }
        }
        cat.log(
            "Erased",
            &format!(
                "{} ({}, {})",
                j.held.original,
                plural(j.held.files, "file", "files"),
                size(j.held.size)
            ),
        )?;
    }
    Ok(out)
}

// ----- in one step ----------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cleared {
    pub files: u64,
    pub size: u64,
    /// What stayed, and why: (path, why).
    pub kept: Vec<(String, String)>,
}

/// Deletes what's archived from working folders, and leaves everything else. Nothing has to be
/// plugged in but the working drive. Each file is looked up again right before it goes.
///
/// `reread` reads every file first and compares it with its hash; if one is wrong, nothing goes.
#[allow(clippy::too_many_arguments)]
pub fn clear(
    catalog: &Path,
    items: &[PathBuf],
    mounted: &[(i64, Volume)],
    reread: bool,
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Cleared> {
    let _awake = Awake::new();
    let verdicts = archived(catalog, items, mounted, progress, cancel)?;
    if reread {
        total.store(
            progress.bytes.load(Ordering::Relaxed)
                + verdicts
                    .iter()
                    .flat_map(|v| &v.parts)
                    .map(|p| p.size)
                    .sum::<u64>(),
            Ordering::Relaxed,
        );
        let mut buf = Buf::new(4 << 20);
        for v in &verdicts {
            for p in &v.parts {
                let shown = join(&v.path.display().to_string(), &p.path);
                *progress.now.lock().unwrap() = format!("Reading {shown}");
                let got = read_node(&v.path, &p.path, &node_of(p), &mut buf, cancel, &mut |b| {
                    progress.bytes.fetch_add(b, Ordering::Relaxed);
                })
                .with_context(|| format!("Nothing was deleted. {shown}"))?;
                if disk::hex(&got) != p.hash {
                    bail!("Nothing was deleted. {shown} isn't the same as its backups. Back it up again first");
                }
            }
        }
    }
    let mut cat = Catalog::open(catalog)?;
    let mut out = Cleared::default();
    for v in &verdicts {
        let name = |p: &str| {
            let top = v.path.file_name().unwrap_or_default().to_string_lossy();
            if p.is_empty() {
                top.into_owned()
            } else {
                join(&top, p)
            }
        };
        out.kept
            .extend(v.locked.iter().map(|(p, w)| (name(p), w.clone())));
        if v.locked.iter().any(|(p, _)| p.is_empty()) {
            continue;
        }
        take(
            catalog, &mut cat, v, mounted, "Deleted", progress, cancel, &mut out,
        )?;
    }
    Ok(out)
}

/// Deletes a working folder after a compare by name, size and date found all of it on two backup
/// drives. The compare is done again here, so it's never older than this delete.
#[allow(clippy::too_many_arguments)]
pub fn clear_compared(
    catalog: &Path,
    folder: &Path,
    targets: &[Target],
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Cleared> {
    let _awake = Awake::new();
    let a = compare(catalog, folder, targets, mounted, progress, cancel)?;
    if let Some((p, why)) = a.stuck.first() {
        bail!("Nothing was deleted. {p}: {why}");
    }
    for s in &a.sides {
        let first = s
            .missing
            .first()
            .map(|i| (i.path.clone(), "missing".to_string()))
            .or(s.differ.first().cloned());
        if let Some((p, why)) = first {
            bail!("Nothing was deleted. On {}, {p}: {why}", s.name);
        }
    }
    if !a.complete() {
        bail!("Nothing was deleted. The compare has to find everything on two drives");
    }
    let mut cat = Catalog::open(catalog)?;
    let (drive, rel) =
        safety::locate(mounted, folder).unwrap_or_else(|| (0, folder.display().to_string()));
    let v = Verdict {
        path: folder.into(),
        is_dir: true,
        drive,
        rel,
        size: a.size,
        files: a.files,
        parts: a
            .items
            .iter()
            .map(|i| Part {
                path: i.path.clone(),
                kind: i.kind,
                size: i.size,
                mtime: i.mtime,
                files: i.files,
                seq: i.seq.as_ref().map(Seq::encode),
                hash: i.hash.map(|h| disk::hex(&h)).unwrap_or_default(),
            })
            .collect(),
        kept_on: a.sides.iter().map(|s| s.name.clone()).collect(),
        ..Default::default()
    };
    let mut out = Cleared::default();
    take(
        catalog,
        &mut cat,
        &v,
        mounted,
        "Deleted after a compare",
        progress,
        cancel,
        &mut out,
    )?;
    Ok(out)
}

/// A compare for a folder that somebody wants to delete.
pub fn compare(
    catalog: &Path,
    folder: &Path,
    targets: &[Target],
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Against> {
    let cat = Catalog::open(catalog)?;
    if !folder.is_dir() {
        bail!("Choose a folder");
    }
    let at = safety::locate(mounted, folder);
    let named = safety::labelled_above(&cat, folder)?;
    if let Some(d) = named.or(at.as_ref().map(|a| a.0)) {
        if let Some(why) = not_working(&cat, d)? {
            bail!("{why}");
        }
    }
    let real = fs::canonicalize(folder)?;
    for t in targets {
        if fs::canonicalize(&t.vol.mount)
            .is_ok_and(|m| real.starts_with(&m) || m.starts_with(&real))
        {
            bail!("That folder is on one of the backup drives");
        }
    }
    let (drive, rel) = at.unwrap_or_else(|| (0, folder.display().to_string()));
    if let Some(why) = protected(folder, &rel, drive, catalog, mounted) {
        bail!("{why}");
    }
    let mut a = pair::against(catalog, folder, targets, mounted, progress, cancel)?;
    // Anything the index leaves out, such as a hidden file, has no backup.
    for l in list(folder, cancel)?.locked {
        if !a.stuck.contains(&l) {
            a.stuck.push(l);
        }
    }
    Ok(a)
}

fn node_of(p: &Part) -> Node {
    Node {
        parent: None,
        name: p.path.rsplit('/').next().unwrap_or("").into(),
        kind: p.kind,
        size: p.size,
        mtime: p.mtime,
        files: p.files,
        seq: p.seq.as_deref().and_then(Seq::decode),
        incomplete: false,
        sig: None,
    }
}

/// Removes the listed parts of one item, one file at a time.
#[allow(clippy::too_many_arguments)]
fn take(
    catalog: &Path,
    cat: &mut Catalog,
    v: &Verdict,
    mounted: &[(i64, Volume)],
    what: &str,
    progress: &Progress,
    cancel: &AtomicBool,
    out: &mut Cleared,
) -> Result<()> {
    if v.parts.is_empty() {
        return Ok(());
    }
    let junk = list(&v.path, cancel)?.junk;
    let id = disk::new_id();
    let name = v.path.file_name().unwrap_or_default().to_string_lossy();
    // Written down before anything goes.
    disk::write_small(
        &catalog
            .parent()
            .context("No catalog folder")?
            .join("deleted")
            .join(format!("{id}.json")),
        &serde_json::to_vec_pretty(&Manifest {
            id: id.clone(),
            at: now(),
            original: v.path.display().to_string(),
            name: name.to_string(),
            parts: v.parts.clone(),
        })?,
    )?;
    if v.drive > 0 {
        let gone: HashSet<String> = v
            .parts
            .iter()
            .map(|p| {
                path_key(&if p.path.is_empty() {
                    v.rel.clone()
                } else {
                    join(&v.rel, &p.path)
                })
            })
            .collect();
        cat.forget_files(v.drive, &v.rel, &gone)?;
    }
    let (mut files_gone, mut size_gone) = (0, 0);
    for p in &v.parts {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let shown = if p.path.is_empty() {
            name.to_string()
        } else {
            join(&name, &p.path)
        };
        *progress.now.lock().unwrap() = format!("Deleting {shown}");
        let seq = p.seq.as_deref().and_then(Seq::decode);
        let files = if p.path.is_empty() {
            vec![v.path.clone()]
        } else {
            safety::files_of(&v.path, &p.path, p.kind, seq.as_ref())
        };
        let meta: Vec<_> = files
            .iter()
            .filter_map(|f| fs::symlink_metadata(f).ok())
            .collect();
        let sum: u64 = meta.iter().map(|m| m.len()).sum();
        let newest = meta.iter().map(mtime_of).max().unwrap_or(0);
        if meta.len() != files.len()
            || files.len() as u64 != p.files
            || sum != p.size
            || !same_time(newest, p.mtime)
        {
            out.kept
                .push((shown, "It changed at the last moment".into()));
            continue;
        }
        let mut all = true;
        for f in files {
            match remove(&f) {
                Ok(()) => files_gone += 1,
                Err(e) => {
                    all = false;
                    out.kept
                        .push((f.display().to_string(), format!("Can't be deleted: {e}")));
                }
            }
        }
        if all {
            size_gone += p.size;
        }
    }
    if v.is_dir {
        sweep(&v.path, &junk.into_iter().collect());
    }
    out.files += files_gone;
    out.size += size_gone;
    cat.log(
        what,
        &format!(
            "{} ({}, {})",
            v.path.display(),
            plural(files_gone, "file", "files"),
            size(size_gone)
        ),
    )?;
    if let Some((d, vol)) = mounted.iter().find(|(d, _)| *d == v.drive) {
        crate::backup::rescan(cat, *d, vol)?;
    }
    if cancel.load(Ordering::Relaxed) {
        bail!("Stopped");
    }
    Ok(())
}

/// Removes folders that are empty now, along with the system's leftovers in them. Finder's notes
/// about a file go when that file is gone.
fn sweep(top: &Path, junk: &HashSet<PathBuf>) {
    for j in junk {
        let about = j
            .file_name()
            .and_then(|n| n.to_str()?.strip_prefix("._"))
            .map(|n| j.with_file_name(n));
        if about.is_some_and(|a| fs::symlink_metadata(a).is_err()) {
            let _ = remove(j);
        }
    }
    let dirs: Vec<PathBuf> = walkdir::WalkDir::new(top)
        .contents_first(true)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_dir())
        .map(|e| e.into_path())
        .collect();
    for d in dirs {
        let Ok(r) = fs::read_dir(&d) else { continue };
        let left: Vec<PathBuf> = r.flatten().map(|e| e.path()).collect();
        if left.iter().all(|p| junk.contains(p)) {
            for p in &left {
                let _ = remove(p);
            }
            let _ = fs::remove_dir(d);
        }
    }
}

fn remove(p: &Path) -> std::io::Result<()> {
    match fs::remove_file(p) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && cfg!(windows) => {
            // Files marked read-only have to be unmarked first on Windows.
            let mut perm = fs::metadata(p)?.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            fs::set_permissions(p, perm)?;
            fs::remove_file(p)
        }
        r => r,
    }
}

/// Removes folders from the bottom up. A folder with anything left in it stays.
fn remove_empty(top: &Path) {
    let dirs: Vec<PathBuf> = walkdir::WalkDir::new(top)
        .contents_first(true)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_dir())
        .map(|e| e.into_path())
        .collect();
    for d in dirs {
        let _ = fs::remove_dir(d);
    }
}
