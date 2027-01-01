//! Compares by name, size and date, without reading what's in the files.
//!
//! It finds what is missing or incomplete, in seconds. It can't see damage, so nothing here ever
//! marks a file as verified.

use crate::backup::{self, Backup, Report, Target};
use crate::catalog::{same_time, Catalog, Entry, Hash, Role};

use crate::health::{self, Hidden};
use crate::reorg::Sorted;
use crate::safety::{self, files_of, path_key};
use crate::scan::{self, join, Progress, Seq, DIR, FILE, LINK, SEQUENCE};
use crate::volumes::{self, Volume};
use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// A file or frame sequence on one side.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: String,
    pub kind: u8,
    pub size: u64,
    pub mtime: i64,
    pub files: u64,
    pub seq: Option<Seq>,
    pub hash: Option<Hash>,
    /// Read in full and right, on a labelled disk.
    pub checked: i64,
}

impl Item {
    fn from(e: Entry, path: String) -> Item {
        Item {
            path,
            kind: e.kind,
            size: e.size,
            mtime: e.mtime,
            files: e.files,
            seq: e.seq,
            hash: e.hash,
            checked: e.checked,
        }
    }
    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
    /// Could these be the same, going by the outside? Hashes that are known to differ say no.
    fn like(&self, o: &Item) -> Result<(), &'static str> {
        if self.kind != o.kind || self.size != o.size || self.files != o.files {
            return Err("Not the same size");
        }
        if let (Some(a), Some(b)) = (self.hash, o.hash) {
            if a != b {
                return Err("The contents aren't the same");
            }
            return Ok(());
        }
        if !same_time(self.mtime, o.mtime) {
            return Err("Not the same date");
        }
        Ok(())
    }
}

pub fn items_of(cat: &Catalog, drive: i64) -> Result<Vec<Item>> {
    Ok(cat
        .paths(drive)?
        .into_iter()
        .filter(|(e, _)| e.kind == FILE || e.kind == SEQUENCE)
        .map(|(e, p)| Item::from(e, p))
        .collect())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Match {
    /// (left, right)
    pub same: Vec<(usize, usize)>,
    /// On the left only.
    pub missing: Vec<usize>,
    /// In the same place, but not the same: (left, right, why).
    pub differ: Vec<(usize, usize, &'static str)>,
    /// On the right only.
    pub extra: Vec<usize>,
}

/// Finds each item's counterpart: in the same place first, then anywhere by name, size and date,
/// because one side may have been sorted into other folders.
pub fn matchup(left: &[Item], right: &[Item]) -> Match {
    let mut m = Match::default();
    let at: HashMap<String, usize> = right
        .iter()
        .enumerate()
        .map(|(i, x)| (path_key(&x.path).to_lowercase(), i))
        .collect();
    let mut used: HashSet<usize> = HashSet::new();
    let mut rest: Vec<usize> = Vec::new();
    for (i, x) in left.iter().enumerate() {
        match at.get(&path_key(&x.path).to_lowercase()) {
            Some(j) if x.like(&right[*j]).is_ok() => {
                used.insert(*j);
                m.same.push((i, *j));
            }
            _ => rest.push(i),
        }
    }
    let mut named: HashMap<(String, u64), Vec<usize>> = HashMap::new();
    for (j, y) in right.iter().enumerate().filter(|(j, _)| !used.contains(j)) {
        named
            .entry((path_key(y.name()).to_lowercase(), y.size))
            .or_default()
            .push(j);
    }
    for i in rest {
        let x = &left[i];
        let key = (path_key(x.name()).to_lowercase(), x.size);
        let found = named.get_mut(&key).and_then(|v| {
            let k = v.iter().position(|j| x.like(&right[*j]).is_ok())?;
            Some(v.remove(k))
        });
        if let Some(j) = found {
            used.insert(j);
            m.same.push((i, j));
        } else if let Some(j) = at
            .get(&path_key(&x.path).to_lowercase())
            .filter(|j| !used.contains(j))
        {
            used.insert(*j);
            m.differ
                .push((i, *j, x.like(&right[*j]).err().unwrap_or("Not the same")));
        } else {
            m.missing.push(i);
        }
    }
    m.extra = (0..right.len()).filter(|j| !used.contains(j)).collect();
    m
}

// ----- two archive drives ---------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compared {
    pub a: i64,
    pub b: i64,
    /// Files on both.
    pub files: u64,
    pub size: u64,
    /// Of those, verified on both drives with the same hash.
    pub verified: u64,
    /// The oldest of those checks.
    pub verified_at: i64,
    pub only_a: Vec<Item>,
    pub only_b: Vec<Item>,
    /// (on A, on B, why)
    pub differ: Vec<(Item, Item, String)>,
    /// Room on A and on B that no file accounts for.
    pub hidden: [Option<Hidden>; 2],
    /// Free on A and on B.
    pub free: [u64; 2],
    /// Pieces that a repair left on A and on B: how many, how big. They're nobody's files, so
    /// they don't make the drives different.
    pub pieces: [(u64, u64); 2],
}

impl Compared {
    pub fn identical(&self) -> bool {
        self.only_a.is_empty() && self.only_b.is_empty() && self.differ.is_empty()
    }
}

/// Lists both drives again and compares them.
pub fn compare(
    catalog: &Path,
    a: &(i64, Volume),
    b: &(i64, Volume),
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Compared> {
    let mut cat = Catalog::open(catalog)?;
    for (d, v) in [a, b] {
        let s = scan::scan(&v.mount, progress, cancel)?;
        if let Some((p, why)) = s.problems.first() {
            bail!(
                "{} can't be read on one of the drives: {why}",
                if p.is_empty() { "Something" } else { p }
            );
        }
        cat.save_scan(*d, v, &s)?;
    }
    let mut pieces = [(0, 0); 2];
    let mut list = |i: usize, d: i64| -> Result<Vec<Item>> {
        let mut v = items_of(&cat, d)?;
        v.retain(|x| {
            let piece = health::is_piece(&x.path);
            if piece {
                pieces[i].0 += x.files;
                pieces[i].1 += x.size;
            }
            !piece
        });
        Ok(v)
    };
    let (left, right) = (list(0, a.0)?, list(1, b.0)?);
    let m = matchup(&left, &right);
    let drives = cat.drives()?;
    let free = [a, b].map(|x| volumes::free(&x.1.mount).unwrap_or(x.1.free));
    let hidden = [(a, free[0]), (b, free[1])].map(|(x, free)| {
        let d = drives.iter().find(|d| d.id == x.0)?;
        health::hidden(&x.1, free, d.files, d.size)
    });
    let mut out = Compared {
        hidden,
        free,
        pieces,
        a: a.0,
        b: b.0,
        verified_at: i64::MAX,
        ..Default::default()
    };
    for (i, j) in &m.same {
        let (x, y) = (&left[*i], &right[*j]);
        out.files += x.files;
        out.size += x.size;
        if x.checked > 0 && y.checked > 0 && x.hash.is_some() && x.hash == y.hash {
            out.verified += x.files;
            out.verified_at = out.verified_at.min(x.checked).min(y.checked);
        }
    }
    if out.verified == 0 {
        out.verified_at = 0;
    }
    out.only_a = m.missing.iter().map(|i| left[*i].clone()).collect();
    out.only_b = m.extra.iter().map(|j| right[*j].clone()).collect();
    out.differ = m
        .differ
        .iter()
        .map(|(i, j, w)| (left[*i].clone(), right[*j].clone(), w.to_string()))
        .collect();
    Ok(out)
}

/// What to copy so the other drive has these items too: (file, its place there).
pub fn to_copy(
    from: &Path,
    items: &[Item],
    place: impl Fn(&str) -> String,
) -> Vec<(PathBuf, String)> {
    let mut v = Vec::new();
    for i in items {
        let to = place(&i.path);
        if i.kind != SEQUENCE {
            v.push((from.join(&i.path), to));
            continue;
        }
        let up = to.rsplit_once('/').map(|x| x.0).unwrap_or("").to_string();
        for f in files_of(from, &i.path, i.kind, i.seq.as_ref()) {
            let n = f
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            v.push((f, join(&up, &n)));
        }
    }
    v
}

// ----- a working folder against its backups ---------------------------------------------------

/// How a working folder stands on one backup drive.
#[derive(Clone, Debug)]
pub struct Side {
    pub drive: i64,
    pub name: String,
    pub missing: Vec<Item>,
    /// There, but not the same: (path, why).
    pub differ: Vec<(String, String)>,
    /// Folder in the working project → folder on this drive.
    dirs: HashMap<String, String>,
}

impl Side {
    pub fn complete(&self) -> bool {
        self.missing.is_empty() && self.differ.is_empty()
    }

    /// Where a missing file belongs: beside the files from the same folder.
    fn place(&self, project: &str, path: &str) -> String {
        let (mut at, mut tail) = match path.rsplit_once('/') {
            Some((d, n)) => (d.to_string(), n.to_string()),
            None => (String::new(), path.to_string()),
        };
        loop {
            if let Some(d) = self.dirs.get(&at) {
                return join(d, &tail);
            }
            match at.rsplit_once('/') {
                Some((up, n)) => {
                    tail = format!("{n}/{tail}");
                    at = up.to_string();
                }
                None if !at.is_empty() => {
                    tail = format!("{at}/{tail}");
                    at.clear();
                }
                None => return join(project, &tail),
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Against {
    pub folder: PathBuf,
    pub items: Vec<Item>,
    pub sides: Vec<Side>,
    pub files: u64,
    pub size: u64,
    /// What stops a compare from saying anything: shortcuts, unreadable files.
    pub stuck: Vec<(String, String)>,
}

impl Against {
    /// Everything is on both drives, going by name, size and date.
    pub fn complete(&self) -> bool {
        self.stuck.is_empty() && self.sides.len() >= 2 && self.sides.iter().all(Side::complete)
    }
}

/// Is this a drive whose copies can be used for a compare?
fn usable(cat: &Catalog, t: &Target) -> Result<String> {
    let d = backup::check_targets(cat, std::slice::from_ref(t))?.remove(0);
    if d.role != Role::Backup {
        bail!("{} isn't set up as a backup drive", d.name);
    }
    if cat.is_sick(d.id)? {
        bail!("{} has shown errors, so it can't be used for this", d.name);
    }
    Ok(d.name)
}

/// Compares a working folder with two backup drives that are both plugged in.
pub fn against(
    catalog: &Path,
    folder: &Path,
    targets: &[Target],
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Against> {
    let mut cat = Catalog::open(catalog)?;
    if targets.len() < 2 {
        bail!("Plug in both backup drives first");
    }
    // Also makes sure they're two different disks.
    backup::check_targets(&cat, targets)?;
    let s = scan::scan(folder, progress, cancel)?;
    let on = safety::locate(mounted, folder);
    let mut out = Against {
        folder: folder.into(),
        items: vec![],
        sides: vec![],
        files: 0,
        size: 0,
        stuck: s.problems.clone(),
    };
    let mut paths: Vec<String> = Vec::with_capacity(s.nodes.len());
    for n in &s.nodes {
        let p = match n.parent {
            Some(i) => join(&paths[i], &n.name),
            None => n.name.clone(),
        };
        paths.push(p.clone());
        if n.kind == LINK {
            out.stuck
                .push((p, "A shortcut, which has no backup".into()));
        } else if n.kind != DIR {
            // A hash DITTO already has for the original can still say that a copy is wrong.
            let (d, at) = match &on {
                Some((d, rel)) => (*d, join(rel, &p)),
                None => (0, folder.join(&p).display().to_string()),
            };
            let hash = cat
                .read_file(d, &at)?
                .filter(|r| n.kind == FILE && r.size == n.size && r.mtime == n.mtime)
                .map(|r| r.hash);
            out.files += n.files;
            out.size += n.size;
            out.items.push(Item {
                path: p,
                kind: n.kind,
                size: n.size,
                mtime: n.mtime,
                files: n.files,
                seq: n.seq.clone(),
                hash,
                checked: 0,
            });
        }
    }
    let project = folder
        .file_name()
        .context("Choose a folder, not a whole drive")?
        .to_string_lossy()
        .into_owned();
    for t in targets {
        let name = usable(&cat, t)?;
        backup::rescan(&mut cat, t.drive, &t.vol)?;
        let right = items_of(&cat, t.drive)?;
        // The folder's own place on the drive first, so equal names elsewhere don't get in the way.
        let left: Vec<Item> = out
            .items
            .iter()
            .map(|i| Item {
                path: join(&project, &i.path),
                ..i.clone()
            })
            .collect();
        let m = matchup(&left, &right);
        let mut votes: HashMap<String, HashMap<String, usize>> = HashMap::new();
        for (i, j) in &m.same {
            let up = |p: &str| p.rsplit_once('/').map(|x| x.0).unwrap_or("").to_string();
            *votes
                .entry(up(&out.items[*i].path))
                .or_default()
                .entry(up(&right[*j].path))
                .or_default() += 1;
        }
        out.sides.push(Side {
            drive: t.drive,
            name,
            missing: m.missing.iter().map(|i| out.items[*i].clone()).collect(),
            differ: m
                .differ
                .iter()
                .map(|(i, _, w)| (out.items[*i].path.clone(), w.to_string()))
                .collect(),
            dirs: homes(votes, &m, &right),
        });
    }
    Ok(out)
}

/// Which folder on the drive each working folder ended up in. Only clear cases count; anything
/// else goes in the downloads folder of the copy, to be sorted by a person.
fn homes(
    votes: HashMap<String, HashMap<String, usize>>,
    m: &Match,
    right: &[Item],
) -> HashMap<String, String> {
    let mut tops: HashMap<&str, usize> = HashMap::new();
    for (_, j) in &m.same {
        if let Some((top, _)) = right[*j].path.split_once('/') {
            *tops.entry(top).or_default() += 1;
        }
    }
    let Some(top) = tops.into_iter().max_by_key(|t| t.1).map(|t| t.0) else {
        return HashMap::new();
    };
    let mut out: HashMap<String, String> = votes
        .into_iter()
        .filter(|(d, v)| !d.is_empty() && v.len() == 1)
        .filter_map(|(d, v)| Some((d, v.into_keys().next()?)))
        .collect();
    // The same layout on both sides, or sorted into other folders?
    let clear = !out.is_empty();
    let same = out.iter().all(|(d, to)| *to == join(top, d))
        && m.same.iter().all(|(_, j)| {
            let p = &right[*j].path;
            p.matches('/').count() != 1 || p.starts_with(&format!("{top}/"))
        });
    let loose = m
        .same
        .iter()
        .any(|(_, j)| right[*j].path.matches('/').count() == 1);
    // A standard folder that's new has its own place, whatever the rest looks like.
    for f in crate::reorg::FOLDERS {
        out.entry(f.to_string()).or_insert_with(|| join(top, f));
    }
    out.insert(
        String::new(),
        if same && (loose || clear) {
            top.to_string()
        } else {
            join(top, crate::reorg::DOWNLOADS)
        },
    );
    out
}

/// Was this folder backed up before in another layout? Then new files go in with the old ones,
/// instead of a second copy of everything under the old folder names. Goes by the index alone.
pub fn same_place(
    cat: &Catalog,
    folder: &Path,
    targets: &[i64],
    cancel: &AtomicBool,
) -> Result<Option<Sorted>> {
    let Some(project) = folder.file_name().filter(|_| folder.is_dir()) else {
        return Ok(None);
    };
    let project = project.to_string_lossy().into_owned();
    let s = scan::scan(folder, &Progress::default(), cancel)?;
    let mut paths: Vec<String> = Vec::with_capacity(s.nodes.len());
    let mut left = Vec::new();
    for n in &s.nodes {
        let p = match n.parent {
            Some(i) => join(&paths[i], &n.name),
            None => join(&project, &n.name),
        };
        paths.push(p.clone());
        if n.kind == FILE || n.kind == SEQUENCE {
            left.push(Item {
                path: p,
                kind: n.kind,
                size: n.size,
                mtime: n.mtime,
                files: n.files,
                seq: n.seq.clone(),
                hash: None,
                checked: 0,
            });
        }
    }
    let inside = |p: &str| p[project.len() + 1..].to_string();
    let up = |p: &str| p.rsplit_once('/').map(|x| x.0).unwrap_or("").to_string();
    let mut found: Option<(String, HashMap<String, String>)> = None;
    for d in targets {
        let right = items_of(cat, *d)?;
        let m = matchup(&left, &right);
        let mut tops: HashMap<&str, usize> = HashMap::new();
        for (_, j) in &m.same {
            *tops
                .entry(right[*j].path.split('/').next().unwrap_or(""))
                .or_default() += 1;
        }
        // Most of it has to be there, in one project folder with another name.
        let Some((top, n)) = tops.into_iter().max_by_key(|t| t.1) else {
            return Ok(None);
        };
        if n * 2 < left.len() || path_key(top).to_lowercase() == path_key(&project).to_lowercase() {
            return Ok(None);
        }
        let same: Vec<(usize, usize)> = m
            .same
            .iter()
            .filter(|(_, j)| right[*j].path.starts_with(&format!("{top}/")))
            .copied()
            .collect();
        let m = Match { same, ..m };
        let mut votes: HashMap<String, HashMap<String, usize>> = HashMap::new();
        for (i, j) in &m.same {
            *votes
                .entry(up(&inside(&left[*i].path)))
                .or_default()
                .entry(up(&right[*j].path))
                .or_default() += 1;
        }
        let dirs = homes(votes, &m, &right);
        let mut map: HashMap<String, String> = dirs
            .into_iter()
            .map(|(d, to)| {
                (
                    if d.is_empty() {
                        project.clone()
                    } else {
                        join(&project, &d)
                    },
                    to,
                )
            })
            .collect();
        for (i, j) in &m.same {
            let (x, y) = (&left[*i], &right[*j]);
            match &x.seq {
                None => {
                    map.insert(x.path.clone(), y.path.clone());
                }
                Some(q) => {
                    for n in q.first..=q.last {
                        if let Some(f) = q.frame_name(x.name(), n) {
                            map.insert(join(&up(&x.path), &f), join(&up(&y.path), &f));
                        }
                    }
                }
            }
        }
        match &found {
            None => found = Some((top.to_string(), map)),
            // The drives have to agree, because every file goes to one place on both.
            Some((_, f)) if *f == map => {}
            Some(_) => return Ok(None),
        }
    }
    Ok(found.map(|(top, map)| Sorted::known(&top, map)))
}

/// Copies whatever a compare found missing, and the newer version of what differs, to the drives
/// that need it. The version that was there is kept in `_older_versions`.
pub fn finish<'a>(
    a: &Against,
    targets: &[Target],
    mut make: impl FnMut(Vec<(PathBuf, String)>, Target) -> Backup<'a>,
) -> Result<Vec<Report>> {
    let project = a
        .folder
        .file_name()
        .context("Choose a folder, not a whole drive")?
        .to_string_lossy()
        .into_owned();
    let mut out = Vec::new();
    for (s, t) in a.sides.iter().zip(targets) {
        if s.complete() {
            continue;
        }
        let mut need = s.missing.clone();
        need.extend(
            a.items
                .iter()
                .filter(|i| s.differ.iter().any(|(p, _)| *p == i.path))
                .cloned(),
        );
        let list = to_copy(&a.folder, &need, |p| s.place(&project, p));
        out.push(backup::run(make(list, t.clone()))?);
    }
    Ok(out)
}
