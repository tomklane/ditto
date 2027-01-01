//! Where everything stands: on a working drive, archived, or not backed up at all.
//!
//! This goes by the same rules as a delete. Only a copy on a labelled backup drive that was read
//! in full within a year, on a drive without errors, counts as a backup.

use crate::catalog::{Catalog, Entry, Hash, Place, Project, Role, UNREAD};

use crate::safety::MAX_AGE;
use crate::scan::{DIR, FILE, SEQUENCE};
use crate::util::now;
use anyhow::Result;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Status {
    /// Two verified backups, and still on a working drive.
    Both,
    /// Some of it has two verified backups.
    Partly,
    /// Two verified backups, and nowhere else.
    Archive,
    One,
    /// Copied, but not read back yet.
    Waiting,
    /// There are files nobody has read yet that could be copies.
    Unread,
    Nothing,
    /// Known by name only, from an imported list.
    Listed,
    Empty,
}

impl Status {
    /// In the order they're shown as filters.
    pub const ALL: [Status; 8] = [
        Status::Both,
        Status::Partly,
        Status::Archive,
        Status::One,
        Status::Waiting,
        Status::Unread,
        Status::Nothing,
        Status::Listed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Status::Both => "Working + archived",
            Status::Partly => "Partly archived",
            Status::Archive => "Archive only",
            Status::One => "1 copy only",
            Status::Waiting => "Waiting to be verified",
            Status::Unread => "Not verified",
            Status::Nothing => "Not backed up",
            Status::Listed => "Not scanned yet",
            Status::Empty => "Empty",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Status::Both => "Two verified backups. It can be deleted from the working drive.",
            Status::Partly => {
                "Some of it has two verified backups. Deleting only removes that part."
            }
            Status::Archive => "Two verified backups, and no longer on a working drive.",
            Status::One => "Only one verified backup. Make a second one soon.",
            Status::Waiting => {
                "Copied, but not read back yet. Verify the backup drives before you delete this."
            }
            Status::Unread => {
                "Not all of it has been read and matched yet, so DITTO can't tell whether it's \
                 backed up. Verify the drives, or back it up again. That only copies what's missing."
            }
            Status::Nothing => "No backup yet.",
            Status::Listed => {
                "Only known from the list you imported. Plug in its drive and index it to see more."
            }
            Status::Empty => "There are no files in it.",
        }
    }
}

/// How many files there are of each sort.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tally {
    pub safe: u64,
    pub safe_size: u64,
    pub one: u64,
    pub waiting: u64,
    pub unread: u64,
    pub none: u64,
    /// On a drive that isn't a backup.
    pub work: bool,
    /// Every drive that has any of it, as bits in the order of [`Standing::drives`].
    pub on: u128,
}

impl Tally {
    fn add(&mut self, o: &Tally) {
        self.safe += o.safe;
        self.safe_size += o.safe_size;
        self.one += o.one;
        self.waiting += o.waiting;
        self.unread += o.unread;
        self.none += o.none;
        self.work |= o.work;
        self.on |= o.on;
    }

    pub fn status(&self) -> Status {
        let n = self.safe + self.one + self.waiting + self.unread + self.none;
        match () {
            _ if n == 0 => Status::Empty,
            _ if self.safe == n && self.work => Status::Both,
            _ if self.safe == n => Status::Archive,
            _ if self.one == n => Status::One,
            _ if self.none == n => Status::Nothing,
            _ if self.unread == n => Status::Unread,
            _ if self.safe > 0 => Status::Partly,
            _ if self.waiting > 0 && self.none == 0 => Status::Waiting,
            _ if self.none == 0 && self.unread > 0 => Status::Unread,
            _ if self.none == 0 => Status::One,
            _ => Status::Nothing,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Standing {
    pub tally: HashMap<i64, Tally>,
    /// (id, name)
    pub drives: Vec<(i64, String)>,
}

impl Standing {
    pub fn get(&self, entry: i64) -> Tally {
        self.tally.get(&entry).copied().unwrap_or_default()
    }

    pub fn bit(&self, drive: i64) -> u128 {
        match self.drives.iter().position(|d| d.0 == drive) {
            Some(i) if i < 128 => 1 << i,
            _ => 0,
        }
    }

    pub fn names(&self, on: u128) -> Vec<&str> {
        self.drives
            .iter()
            .enumerate()
            .filter(|(i, _)| *i < 128 && on & (1 << i) != 0)
            .map(|(_, d)| d.1.as_str())
            .collect()
    }
}

/// "Backup19 A" and "Backup19 B" → "Backup19 A + B"
pub fn short(names: &[&str]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut done: HashSet<&str> = HashSet::new();
    for n in names {
        if !done.insert(n) {
            continue;
        }
        let other = crate::util::other_of_pair(n);
        let pair = names.iter().find(|x| {
            !done.contains(*x) && other.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(x))
        });
        match pair {
            Some(p) => {
                done.insert(p);
                out.push(format!("{n} + {}", p.rsplit(' ').next().unwrap_or(p)));
            }
            None => out.push(n.to_string()),
        }
    }
    out.join(", ")
}

/// A drive on the imported list may well hold a copy, even though nobody has scanned it yet.
pub fn project_status(p: &Project, s: Status) -> Status {
    let maybe = p
        .places
        .iter()
        .any(|x| x.entry.is_none() && x.role == Role::Backup);
    if s == Status::Nothing && maybe {
        Status::Unread
    } else {
        s
    }
}

/// The copy of a project that stands for all of them: the working one if there is one, and the
/// biggest if not. An empty folder never hides one with something in it.
pub fn main_place(p: &Project) -> Option<(&Place, &Entry)> {
    p.places
        .iter()
        .filter_map(|x| Some((x, x.entry.as_ref()?)))
        .max_by_key(|(x, e)| (e.files > 0, x.role != Role::Backup, e.size))
}

/// How a project stands.
pub fn of_project(p: &Project, st: &Standing) -> Status {
    main_place(p).map_or(Status::Listed, |(_, e)| {
        project_status(p, st.get(e.id).status())
    })
}

/// The same thing in several places, each with its path. The first one stands for all of them.
pub type Spots = Vec<(Entry, String)>;

/// What's in these folders together. They share a name, but each can hold things the others
/// don't. Files with the same name that aren't the same file get a row each.
pub fn inside(cat: &Catalog, folders: &Spots, working: &HashSet<i64>) -> Result<Vec<Spots>> {
    let mut rows: Vec<Spots> = Vec::new();
    let mut at: HashMap<(String, u8, u64), Vec<usize>> = HashMap::new();
    for (f, path) in folders {
        for e in cat.children(f.drive, Some(f.id))? {
            let size = if e.kind == DIR { 0 } else { e.size };
            let same = at.entry((e.name.to_lowercase(), e.kind, size)).or_default();
            let row = same.iter().copied().find(|r| {
                e.kind == DIR
                    || rows[*r]
                        .iter()
                        .all(|(o, _)| o.hash.is_none() || e.hash.is_none() || o.hash == e.hash)
            });
            let spot = (e.clone(), crate::scan::join(path, &e.name));
            match row {
                Some(r) => rows[r].push(spot),
                None => {
                    same.push(rows.len());
                    rows.push(vec![spot]);
                }
            }
        }
    }
    for r in &mut rows {
        r.sort_by_key(|(e, _)| {
            std::cmp::Reverse((e.files > 0, working.contains(&e.drive), e.size))
        });
    }
    rows.sort_by_cached_key(|r| (r[0].0.kind != DIR, crate::catalog::natural(&r[0].0.name)));
    Ok(rows)
}

/// How every file and folder in the index stands.
pub fn all(cat: &Catalog) -> Result<Standing> {
    at(cat, now())
}

pub fn at(cat: &Catalog, now: i64) -> Result<Standing> {
    let mut names = Standing::default();
    let drives: HashMap<i64, _> = cat.drives()?.into_iter().map(|d| (d.id, d)).collect();
    names.drives = drives.values().map(|d| (d.id, d.name.clone())).collect();
    // Working drives first: that's where things can be done with them.
    names.drives.sort_by_cached_key(|d| {
        (
            drives[&d.0].role == Role::Backup,
            crate::catalog::natural(&d.1),
        )
    });
    let mut trusted: HashSet<i64> = HashSet::new();
    for d in drives.values() {
        if d.role == Role::Backup
            && !d.label_id.is_empty()
            && !d.disk.is_empty()
            && cat.problems_of(d.id, "check")?.is_empty()
        {
            trusted.insert(d.id);
        }
    }
    type Key = (u8, u64, Hash);
    #[derive(Default)]
    struct Group {
        good: Vec<i64>,
        waiting: bool,
        work: bool,
        on: u128,
    }
    let mut groups: HashMap<Key, Group> = HashMap::new();
    // Sizes of files on backup drives that nobody has read: any of them could be a copy.
    let mut maybe: HashSet<(u8, u64)> = HashSet::new();
    // And sizes of the ones that were read, for working files that weren't.
    let mut read: HashSet<(u8, u64)> = HashSet::new();
    let mut entries: Vec<Entry> = Vec::new();
    for d in drives.values() {
        for (e, _) in cat.paths(d.id)? {
            if e.kind == FILE || e.kind == SEQUENCE {
                match e.hash {
                    Some(h) => {
                        let g = groups.entry((e.kind, e.size, h)).or_default();
                        g.on |= names.bit(d.id);
                        if d.role == Role::Backup {
                            read.insert((e.kind, e.size));
                        }
                        if d.role != Role::Backup {
                            g.work = true;
                        } else if e.checked == UNREAD {
                            g.waiting = true;
                        } else if trusted.contains(&d.id)
                            && e.checked > 0
                            && now - e.checked <= MAX_AGE
                            && !g.good.contains(&d.id)
                        {
                            g.good.push(d.id);
                        }
                    }
                    None if d.role == Role::Backup => {
                        maybe.insert((e.kind, e.size));
                    }
                    None => {}
                }
            }
            entries.push(e);
        }
    }
    let mut out: HashMap<i64, Tally> = HashMap::with_capacity(entries.len());
    // Children always have higher ids than their folder.
    entries.sort_by_key(|e| std::cmp::Reverse(e.id));
    for e in &entries {
        if e.kind == FILE || e.kind == SEQUENCE {
            let mut t = Tally {
                work: drives[&e.drive].role != Role::Backup,
                ..Default::default()
            };
            let g = e.hash.and_then(|h| groups.get(&(e.kind, e.size, h)));
            let two = g.is_some_and(|g| {
                g.good
                    .iter()
                    .any(|a| g.good.iter().any(|b| !drives[a].same_disk(&drives[b])))
            });
            match g {
                _ if two => {
                    t.safe = e.files;
                    t.safe_size = e.size;
                }
                Some(g) if g.waiting => t.waiting = e.files,
                Some(g) if !g.good.is_empty() => t.one = e.files,
                _ if maybe.contains(&(e.kind, e.size)) => t.unread = e.files,
                None if e.hash.is_none() && read.contains(&(e.kind, e.size)) => t.unread = e.files,
                // On a backup drive itself, but never read there.
                _ if drives[&e.drive].role == Role::Backup => t.unread = e.files,
                _ => t.none = e.files,
            }
            t.work |= g.is_some_and(|g| g.work);
            t.on = names.bit(e.drive) | g.map_or(0, |g| g.on);
            out.insert(e.id, t);
        }
        let mine = *out.entry(e.id).or_default();
        if let Some(p) = e.parent {
            out.entry(p).or_default().add(&mine);
        }
    }
    names.tally = out;
    Ok(names)
}
