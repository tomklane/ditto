//! One plan for the whole archive: what every folder is, what it should be called and where it
//! goes, and what is there more than once. Made from the index alone, so nothing has to be
//! plugged in, and made again whenever the index changes. What a person decided is kept apart
//! from it and always wins.
//!
//! A place is a backup set, such as the A and B drive of set 3, or one working drive. Places are
//! compared with each other; the drives of a set should simply be the same.

use crate::catalog::{same_time, Catalog, Drive, Entry, Hash, Role};
use crate::disk::{self, Awake, OWN_DIR};
use crate::reorg::{self, clean_name, FOLDERS};
use crate::safety::{path_key, within};
use crate::scan::{self, join, Progress, DIR, FILE, SEQUENCE};
use crate::util;
use crate::volumes::Volume;
use anyhow::{bail, Context, Result};
use rusqlite::params;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Everything personal goes in here, and Resolve's own folders and LUTs in the other one.
pub const PERSONAL: &str = "_personal";
pub const RESOLVE: &str = "_resolve";
/// Smaller files are too often the same by accident to say anything.
const SMALL: u64 = 100_000;
/// A folder counts as a duplicate when nearly all of it is somewhere else too.
const NEARLY: f64 = 0.97;

// ----- what a person decided --------------------------------------------------------------------

/// (place, path there, what) → value
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choices(HashMap<(String, String, String), String>);

pub const NAME: &str = "name";
pub const CLIENT: &str = "client";
pub const DATE: &str = "date";
pub const KIND: &str = "kind";
/// "keep": leave the inside of a project as it is.
pub const INSIDE: &str = "inside";
/// For a duplicate: "go", "keep" or "swap".
pub const SPARE: &str = "spare";

impl Choices {
    pub fn get(&self, place: &str, path: &str, what: &str) -> Option<&str> {
        self.0
            .get(&(place.into(), path_key(path).to_lowercase(), what.into()))
            .map(String::as_str)
    }
}

impl Catalog {
    pub fn choices(&self) -> Result<Choices> {
        let mut st = self
            .db
            .prepare("SELECT place,path,what,value FROM choices")?;
        let m = st
            .query_map([], |r| {
                Ok(((r.get(0)?, r.get(1)?, r.get(2)?), r.get::<_, String>(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Choices(m))
    }

    /// An empty value takes the choice back.
    pub fn choose(&self, place: &str, path: &str, what: &str, value: &str) -> Result<()> {
        let path = path_key(path).to_lowercase();
        if value.is_empty() {
            self.db.execute(
                "DELETE FROM choices WHERE place=?1 AND path=?2 AND what=?3",
                params![place, path, what],
            )?;
        } else {
            self.db.execute(
                "INSERT OR REPLACE INTO choices VALUES(?1,?2,?3,?4)",
                params![place, path, what, value],
            )?;
        }
        Ok(())
    }

    /// Things moved, and what was decided about them goes along. Until every drive of the set
    /// has moved, the old paths keep their choices too.
    fn move_choices(
        &mut self,
        place: &str,
        moves: &[Move],
        to: impl Fn(&[Move], &str) -> String,
        all_moved: bool,
    ) -> Result<()> {
        // Choices are kept without capitals.
        let moves: Vec<Move> = moves
            .iter()
            .map(|m| Move {
                from: low(&m.from),
                to: low(&m.to),
                frames: None,
            })
            .collect();
        let all = self.choices()?;
        let tx = self.db.transaction()?;
        for ((p, path, what), value) in &all.0 {
            let new = low(&to(&moves, path));
            if p == place && new != *path {
                if all_moved {
                    tx.execute(
                        "DELETE FROM choices WHERE place=?1 AND path=?2 AND what=?3",
                        params![place, path, what],
                    )?;
                }
                tx.execute(
                    "INSERT OR REPLACE INTO choices VALUES(?1,?2,?3,?4)",
                    params![place, new, what, value],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

// ----- places -----------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Place {
    /// The same whatever its drives are called: "backup3".
    pub key: String,
    pub name: String,
    pub backup: bool,
    /// The drives that were scanned.
    pub drives: Vec<Drive>,
    /// The one the plan is made from: the one that holds the most. When something was deleted
    /// from one drive, the other still shows what's left to do.
    pub lead: usize,
    pub size: u64,
    pub files: u64,
}

fn places(cat: &Catalog) -> Result<Vec<Place>> {
    let all = cat.drives()?.into_iter().filter(Drive::is_scanned);
    let (backup, work): (Vec<Drive>, Vec<Drive>) = all.partition(|d| d.role == Role::Backup);
    // A folder that was added by itself, on a drive that's in the index too, is there only once.
    let mut twice: HashSet<i64> = HashSet::new();
    for d in backup.iter().chain(&work) {
        for o in backup.iter().chain(&work).filter(|o| o.id != d.id) {
            if same_folder(cat, d, o)? {
                twice.insert(d.id);
            }
        }
    }
    let (backup, work) = (
        backup.into_iter().filter(|d| !twice.contains(&d.id)),
        work.into_iter().filter(|d| !twice.contains(&d.id)),
    );
    let mut out = Vec::new();
    let mut add = |name: String, drives: Vec<Drive>, backup| {
        let key = util::set_of(&drives[0].name)
            .filter(|_| backup)
            .map_or_else(|| drives[0].name.to_lowercase(), |s| s.0);
        let lead = (0..drives.len())
            .max_by_key(|i| (drives[*i].files, std::cmp::Reverse(*i)))
            .unwrap_or(0);
        out.push(Place {
            key,
            name,
            backup,
            size: drives[lead].size,
            files: drives[lead].files,
            drives,
            lead,
        });
    };
    for (set, v) in util::sets(backup.map(|d| (d.name.clone(), d)).collect()) {
        let v: Vec<Drive> = v.into_iter().map(|x| x.1).collect();
        add(set.unwrap_or_else(|| v[0].name.clone()), v, true);
    }
    for d in work {
        add(d.name.clone(), vec![d], false);
    }
    Ok(out)
}

/// Is `d`, a folder that was added by itself, just a part of the drive `o`? Goes by where it is,
/// and by what's directly in it, with the dates that folders don't keep when they're copied.
pub fn same_folder(cat: &Catalog, d: &Drive, o: &Drive) -> Result<bool> {
    let Some(at) = d.ids.iter().find_map(|i| i.strip_prefix("folder:")) else {
        return Ok(false);
    };
    if o.ids.iter().any(|i| i.starts_with("folder:")) || !o.is_scanned() {
        return Ok(false);
    }
    let at = at.replace('\\', "/");
    let mut parts: Vec<&str> = at.split('/').filter(|p| !p.is_empty()).collect();
    // "D:/Work" is Work on that drive, and "/Volumes/Name/Work" is too.
    if at.starts_with("/Volumes/") {
        parts.drain(..parts.len().min(2));
    } else if parts.first().is_some_and(|p| p.ends_with(':')) {
        parts.remove(0);
    }
    if parts.is_empty() {
        return Ok(false);
    }
    let mut up = None;
    for p in &parts {
        let next = cat
            .children(o.id, up)?
            .into_iter()
            .find(|e| e.kind == DIR && low(&e.name) == low(p));
        match next {
            Some(e) => up = Some(e.id),
            None => return Ok(false),
        }
    }
    let there: HashSet<(String, i64)> = cat
        .children(o.id, up)?
        .into_iter()
        .map(|e| (low(&e.name), e.mtime))
        .collect();
    let here = cat.children(d.id, None)?;
    let same = here
        .iter()
        .filter(|e| there.contains(&(low(&e.name), e.mtime)))
        .count();
    Ok(same > 0 && same * 10 >= here.len() * 6)
}

// ----- what a folder is -------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Project,
    /// A project archive made by Resolve. It only restores when its inside stays as it is.
    Archive,
    /// Music, pictures and the like, by category.
    Personal(String),
    /// Resolve's own folders, and LUTs.
    Resolve,
    /// Not touched: a loose file, or something a person wants left alone.
    Stay,
}

impl Kind {
    pub fn key(&self) -> String {
        match self {
            Kind::Project => "project".into(),
            Kind::Archive => "archive".into(),
            Kind::Personal(c) => format!("personal:{c}"),
            Kind::Resolve => "resolve".into(),
            Kind::Stay => "stay".into(),
        }
    }
    fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "project" => Kind::Project,
            "archive" => Kind::Archive,
            "resolve" => Kind::Resolve,
            "stay" => Kind::Stay,
            _ => Kind::Personal(s.strip_prefix("personal:")?.into()),
        })
    }
}

pub const CATEGORIES: [&str; 5] = ["music", "pictures", "movies", "documents", "other"];

/// A folder that is one thing: a project, a Resolve archive, somebody's pictures.
#[derive(Clone, Debug)]
pub struct Thing {
    pub place: usize,
    /// Where it is now, from the top of the drive.
    pub path: String,
    pub kind: Kind,
    /// "2019-01", or only a year, or nothing.
    pub date: String,
    pub client: String,
    pub name: String,
    pub size: u64,
    pub files: u64,
    /// Where it should go. The same as `path` when it's fine where it is.
    pub to: String,
    /// What it comes down to, in order, each from where things are by then.
    pub moves: Vec<Move>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub from: String,
    pub to: String,
    /// The names of all frames, when it's a loose sequence.
    pub frames: Option<Vec<String>>,
}

fn word(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// A date at the start or end of a name, and the name without it. "canoe_20170216" → 2017-02.
pub fn date_in(name: &str) -> (String, String) {
    let b: Vec<char> = name.chars().collect();
    let digit = |i: usize| b.get(i).is_some_and(char::is_ascii_digit);
    let num = |i: usize, n: usize| -> Option<u32> {
        (i..i + n)
            .all(digit)
            .then(|| b[i..i + n].iter().collect::<String>().parse().ok())?
    };
    let sep = |i: usize| b.get(i).is_some_and(|c| "-_. ".contains(*c));
    let mut found: Option<(usize, usize, String)> = None;
    let mut i = 0;
    while i < b.len() {
        if i > 0 && digit(i - 1) {
            i += 1;
            continue;
        }
        let year = num(i, 4).filter(|y| (1985..=2100).contains(y));
        if let Some(y) = year {
            let month = |m: Option<u32>| m.filter(|m| (1..=12).contains(m));
            let day = |d: Option<u32>| d.is_some_and(|d| (1..=31).contains(&d));
            let hit = if month(num(i + 4, 2)).is_some() && day(num(i + 6, 2)) && !digit(i + 8) {
                Some((i + 8, format!("{y}-{:02}", num(i + 4, 2).unwrap())))
            } else if sep(i + 4) && month(num(i + 5, 2)).is_some() && !digit(i + 7) {
                let end = if sep(i + 7) && day(num(i + 8, 2)) && !digit(i + 10) {
                    i + 10
                } else {
                    i + 7
                };
                Some((end, format!("{y}-{:02}", num(i + 5, 2).unwrap())))
            } else if !digit(i + 4) && (i == 0 || i + 4 == b.len() || (sep(i - 1) && sep(i + 4))) {
                Some((i + 4, y.to_string()))
            } else {
                None
            };
            if let Some((end, d)) = hit {
                // The most exact one counts.
                if found.as_ref().is_none_or(|f| d.len() > f.2.len()) {
                    found = Some((i, end, d));
                }
            }
        }
        i += 1;
    }
    match found {
        Some((a, z, d)) => {
            let rest: String = b[..a].iter().chain(['_'].iter()).chain(&b[z..]).collect();
            (d, rest)
        }
        None => (String::new(), name.into()),
    }
}

/// A folder with this ending is a project archive made by Resolve.
pub const ARCHIVE: &str = ".dra";

/// "2017-02_canoe" → ("2017-02", "canoe")
fn filed(name: &str) -> Option<(&str, &str)> {
    let (d, n) = name.split_once('_')?;
    let form: String = d
        .chars()
        .map(|c| if c.is_ascii_digit() { '0' } else { c })
        .collect();
    (["0000", "0000-00", "0000-00-00"].contains(&form.as_str())
        && !n.is_empty()
        && clean_name(name) == name)
        .then_some((d, n))
}

fn is_dra(name: &str) -> bool {
    name.to_lowercase().ends_with(ARCHIVE)
}

/// Is this inside a Resolve archive, or one itself?
pub fn in_archive(path: &str) -> bool {
    path.split('/').any(is_dra)
}

fn category(name: &str) -> Option<&'static str> {
    let w = word(&date_in(name).1);
    let w = w.trim_end_matches(|c: char| c.is_ascii_digit());
    Some(match w {
        "music" | "itunes" | "itunesmusic" => "music",
        "pictures" | "photos" | "photo" | "iphone" | "iphonephotos" | "iphonepictures"
        | "cameraroll" | "lightroom" | "picturesfromiphone" => "pictures",
        "movies" | "films" | "featurefilms" | "tvshows" | "tv" => "movies",
        "documents" | "mydocuments" | "documentbackup" | "documentsbackup" => "documents",
        "savedgames" | "games" | "downloads" | "desktop" | "personal" => "other",
        _ => return None,
    })
}

fn resolve_own(name: &str) -> bool {
    let w = word(name);
    let w = w.trim_end_matches(|c: char| c.is_ascii_digit());
    [
        "davinciresolveprojectmedia",
        "resolveprojectmedia",
        "resolveprojectbackups",
        "resolvebackup",
        "resolvebackups",
        "resolveprojects",
        "resolvedatabase",
        "davinciresolvemedia",
        "luts",
        "lut",
        "powergrades",
    ]
    .contains(&w)
}

/// A folder that only holds projects, and the client its name gives away.
fn holds_projects(name: &str) -> Option<String> {
    let w = word(name);
    let plain = [
        "archive",
        "archives",
        "archived",
        "forarchive",
        "toarchive",
        "projects",
        "clients",
    ];
    if plain.contains(&w.as_str()) {
        return Some(String::new());
    }
    if resolve_own(name)
        || !w
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .ends_with("projects")
    {
        return None;
    }
    const PLAIN: &[&str] = &[
        "final",
        "finished",
        "old",
        "my",
        "color",
        "colour",
        "all",
        "completed",
        "other",
        "film",
        "films",
        "video",
        "misc",
        "the",
        "projects",
        "prores",
        "done",
        "past",
    ];
    let clean = clean_name(name);
    let left: Vec<&str> = clean
        .split(['_', '-'])
        .filter(|t| !PLAIN.contains(t) && !t.chars().all(|c| c.is_ascii_digit()))
        .collect();
    Some(left.join("_"))
}

/// Everything in one place.
struct Tree {
    entries: Vec<Entry>,
    paths: Vec<String>,
    /// From the folder's position, or the last one for the top.
    kids: HashMap<Option<usize>, Vec<usize>>,
}

impl Tree {
    fn load(cat: &Catalog, drive: i64) -> Result<Tree> {
        let all = cat.paths(drive)?;
        let mut at: HashMap<i64, usize> = HashMap::with_capacity(all.len());
        let mut kids: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
        let (mut entries, mut paths) = (Vec::new(), Vec::new());
        for (i, (e, p)) in all.into_iter().enumerate() {
            at.insert(e.id, i);
            let up = e.parent.and_then(|p| at.get(&p).copied());
            kids.entry(up).or_default().push(i);
            entries.push(e);
            paths.push(p);
        }
        Ok(Tree {
            entries,
            paths,
            kids,
        })
    }
    fn kids(&self, i: Option<usize>) -> &[usize] {
        self.kids.get(&i).map_or(&[], Vec::as_slice)
    }
    fn files_in(&self, top: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut todo = vec![top];
        while let Some(i) = todo.pop() {
            if self.entries[i].kind == DIR {
                todo.extend(self.kids(Some(i)));
            } else if matches!(self.entries[i].kind, FILE | SEQUENCE) {
                out.push(i);
            }
        }
        out
    }
    /// The month most of it is from: half of its files are older.
    fn month(&self, top: usize) -> String {
        let mut t: Vec<i64> = self
            .files_in(top)
            .into_iter()
            .map(|i| self.entries[i].mtime)
            .filter(|t| *t > 500_000_000)
            .collect();
        t.sort_unstable();
        t.get(t.len() / 2)
            .map(|t| util::date(*t)[..7].to_string())
            .unwrap_or_default()
    }
}

/// The top folders of a place, with folders that only hold projects opened up.
fn things(place: usize, p: &Place, t: &Tree, ch: &Choices) -> Vec<(Thing, usize)> {
    let mut out: Vec<(Thing, usize)> = Vec::new();
    let mut todo: Vec<(usize, usize, String)> = t
        .kids(None)
        .iter()
        .rev()
        .map(|i| (*i, 0, String::new()))
        .collect();
    while let Some((i, depth, client)) = todo.pop() {
        let (e, path) = (&t.entries[i], &t.paths[i]);
        if !matches!(e.kind, DIR | FILE | SEQUENCE) {
            continue;
        }
        let asked = ch.get(&p.key, path, KIND);
        let mut open = |client: String| {
            todo.extend(
                t.kids(Some(i))
                    .iter()
                    .rev()
                    .map(|k| (*k, depth + 1, client.clone())),
            );
        };
        let own = depth == 0 && (e.name == PERSONAL || e.name == RESOLVE);
        let kind = match asked {
            Some("holds") => {
                open(client);
                continue;
            }
            Some(k) => Kind::parse(k).unwrap_or(Kind::Stay),
            None if e.kind != DIR || crate::health::is_piece(path) => Kind::Stay,
            None if own => {
                open(String::new());
                continue;
            }
            None if path.starts_with(&format!("{PERSONAL}/")) => Kind::Personal(
                CATEGORIES
                    .iter()
                    .find(|c| **c == e.name)
                    .unwrap_or(&"other")
                    .to_string(),
            ),
            None if path.starts_with(&format!("{RESOLVE}/")) => Kind::Resolve,
            None if is_dra(&e.name) => Kind::Archive,
            None if resolve_own(&e.name) => Kind::Resolve,
            None => {
                if let Some(c) = category(&e.name).filter(|_| depth == 0) {
                    Kind::Personal(c.into())
                } else {
                    // A folder of folders, and not one where the files themselves are the point.
                    let inner: Vec<&Entry> = t
                        .kids(Some(i))
                        .iter()
                        .map(|k| &t.entries[*k])
                        .filter(|k| k.kind == DIR && k.files > 0)
                        .collect();
                    let half = inner.iter().map(|k| k.size).sum::<u64>() * 2 >= e.size;
                    match holds_projects(&e.name) {
                        Some(c)
                            if ((inner.len() >= 2 && half) || inner.is_empty()) && depth < 3 =>
                        {
                            open(if c.is_empty() { client } else { c });
                            continue;
                        }
                        _ => Kind::Project,
                    }
                }
            }
        };
        let plain = if kind == Kind::Archive {
            e.name[..e.name.len() - 4].to_string()
        } else {
            e.name.clone()
        };
        let (mut date, rest) = date_in(&plain);
        if date.len() < 7 && matches!(kind, Kind::Project | Kind::Archive) {
            // A year in the name, and the month from its files if they agree on the year.
            let m = t.month(i);
            if date.is_empty() || m.starts_with(&date) {
                date = m;
            }
        }
        let mut name = clean_name(&rest);
        // A name like the ones DITTO gives is fine as it is.
        let filed = (depth == 0).then(|| filed(&e.name)).flatten();
        if let Some((d, n)) = filed {
            date = d.into();
            name = n.into();
        }
        let get = |w: &str, or: String| ch.get(&p.key, path, w).map_or(or, String::from);
        let client = clean_name(&get(CLIENT, client));
        if name.is_empty() {
            // Only a date. With a client, the whole date says which one it is.
            name = clean_name(&plain);
            if !client.is_empty() && name.len() == 10 {
                date = std::mem::take(&mut name);
            }
        }
        out.push((
            Thing {
                place,
                path: path.clone(),
                date: get(DATE, date).trim().into(),
                client,
                name: clean_name(&get(NAME, name)),
                size: e.size,
                files: e.files,
                to: path.clone(),
                moves: vec![],
                kind,
            },
            i,
        ));
    }
    out
}

impl Thing {
    /// "2019-01_client_project"
    pub fn full_name(&self) -> String {
        let mut v: Vec<&str> = vec![&self.date];
        let own = word(&self.name).starts_with(&word(&self.client));
        if !self.client.is_empty() && !own {
            v.push(&self.client);
        }
        v.push(&self.name);
        v.retain(|s| !s.is_empty());
        v.join("_")
    }
}

/// Decides where everything in one place goes.
fn lay_out(p: &Place, t: &Tree, v: &mut [(Thing, usize)], ch: &Choices) {
    if !p.backup || ch.get(&p.key, "", KIND) == Some("stay") {
        // A working drive is where somebody works. It's only compared.
        return;
    }
    let mut taken: HashSet<String> = t.kids(None).iter().map(|i| low(&t.paths[*i])).collect();
    let mut tops: HashMap<String, String> = HashMap::new();
    let mut cats: BTreeMap<&str, usize> = BTreeMap::new();
    for (x, _) in v.iter() {
        if let Kind::Personal(c) = &x.kind {
            *cats
                .entry(CATEGORIES.iter().find(|k| *k == c).unwrap_or(&"other"))
                .or_default() += 1;
        }
    }
    let many: HashSet<String> = cats
        .iter()
        .filter(|(_, n)| **n > 1)
        .map(|(c, _)| c.to_string())
        .collect();
    // Projects first, so a Resolve archive finds the project it belongs to.
    for (x, i) in v.iter_mut().filter(|(x, _)| x.kind == Kind::Project) {
        let want = x.full_name();
        let to = free_name(&want, &taken, &x.path);
        taken.insert(low(&to));
        tops.entry(format!("{}/{}", x.client, x.name))
            .or_insert(to.clone());
        x.to = to;
        if x.to != x.path {
            x.moves.push(Move {
                from: x.path.clone(),
                to: x.to.clone(),
                frames: None,
            });
        }
        if ch.get(&p.key, &x.path, INSIDE) != Some("keep") {
            x.moves.extend(inside(t, *i, &x.to));
        }
    }
    for (x, i) in v.iter_mut() {
        let name = t.entries[*i].name.clone();
        let to = match &x.kind {
            Kind::Project | Kind::Stay => continue,
            Kind::Archive => {
                let key = format!("{}/{}", x.client, x.name);
                let top = tops.entry(key).or_insert_with(|| {
                    let n = free_name(&x.full_name(), &taken, "");
                    taken.insert(low(&n));
                    n
                });
                format!("{top}/05_resolve/{name}")
            }
            Kind::Resolve if x.path.starts_with(&format!("{RESOLVE}/")) => continue,
            Kind::Resolve => format!("{RESOLVE}/{name}"),
            Kind::Personal(_) if x.path.starts_with(&format!("{PERSONAL}/")) => continue,
            Kind::Personal(c) if c == "other" || many.contains(c) => {
                format!("{PERSONAL}/{c}/{name}")
            }
            Kind::Personal(c) => format!("{PERSONAL}/{c}"),
        };
        x.to = to;
        if x.to != x.path {
            x.moves.push(Move {
                from: x.path.clone(),
                to: x.to.clone(),
                frames: None,
            });
        }
    }
}

fn low(p: &str) -> String {
    path_key(p).to_lowercase()
}

fn free_name(want: &str, taken: &HashSet<String>, own: &str) -> String {
    if low(want) == low(own) {
        return own.to_string();
    }
    if !taken.contains(&low(want)) {
        return want.to_string();
    }
    (2..)
        .map(|n| format!("{want}_{n}"))
        .find(|w| !taken.contains(&low(w)) || low(w) == low(own))
        .unwrap()
}

/// Sorts the parts of a project into the standard folders. What DITTO doesn't recognise stays
/// beside them, and so does anything that would end up on top of something else.
fn inside(t: &Tree, top: usize, project: &str) -> Vec<Move> {
    let kids = t.kids(Some(top));
    let mut goes: Vec<(usize, &str)> = Vec::new();
    for k in kids {
        let e = &t.entries[*k];
        if e.name == crate::mhl::FOLDER || FOLDERS.contains(&e.name.as_str()) || is_dra(&e.name) {
            continue;
        }
        if let Some(f) = reorg::belongs(&e.name, e.kind == DIR) {
            goes.push((*k, f));
        }
    }
    let have: HashSet<String> = kids.iter().map(|k| low(&t.entries[*k].name)).collect();
    let mut out: Vec<Move> = Vec::new();
    let mut inner: Vec<Move> = Vec::new();
    for f in FOLDERS {
        let v: Vec<usize> = goes.iter().filter(|g| g.1 == *f).map(|g| g.0).collect();
        // Something also goes in a folder below this one, such as 11_exports/final.
        let below = goes
            .iter()
            .any(|g| g.1.strip_prefix(f).is_some_and(|r| r.starts_with('/')));
        let there = have.contains(&low(f));
        if let ([one], false, false) = (&v[..], below, there) {
            if t.entries[*one].kind == DIR && !f.contains('/') {
                // "Footage" turns into 01_cam_orig itself.
                out.push(Move {
                    from: join(project, &t.entries[*one].name),
                    to: join(project, f),
                    frames: None,
                });
                continue;
            }
        }
        // What's in the standard folder already.
        let held: HashSet<String> = kids
            .iter()
            .filter(|k| there && low(&t.entries[**k].name) == low(f))
            .flat_map(|k| t.kids(Some(*k)))
            .map(|k| low(&t.entries[*k].name))
            .collect();
        for k in v {
            let e = &t.entries[k];
            if held.contains(&low(&e.name)) {
                continue;
            }
            let frames = (e.kind == SEQUENCE)
                .then_some(e.seq.as_ref())
                .flatten()
                .map(|q| {
                    (q.first..=q.last)
                        .filter_map(|n| q.frame_name(&e.name, n))
                        .collect()
                });
            inner.push(Move {
                from: join(project, &e.name),
                to: format!("{project}/{f}/{}", e.name),
                frames,
            });
        }
    }
    out.extend(inner);
    out
}

/// Where a path is after all of these.
pub fn trail(moves: &[Move], path: &str) -> String {
    let mut p = path.to_string();
    for m in moves {
        if within(&p, &m.from) {
            p = format!("{}{}", m.to, &p[m.from.len()..]);
        }
    }
    p
}

// ----- duplicates -------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Why {
    /// On a working drive, and two good backup copies exist. That's how it should be, and it can
    /// go when the space is needed.
    Archived,
    /// On a backup drive, and two good backup copies exist without it. A real duplicate.
    Backups,
    /// Somewhere else too, but without this one there wouldn't be two good backup copies.
    Needed,
    /// Twice on working drives, and on no backup set. These may be all the copies there are.
    Working,
}

impl Why {
    /// Can it ever go?
    pub fn extra(self) -> bool {
        matches!(self, Why::Archived | Why::Backups)
    }
}

/// A folder, or some files in one, that is somewhere else too.
#[derive(Clone, Debug)]
pub struct Spare {
    pub why: Why,
    pub place: usize,
    pub folder: String,
    /// Nearly all of the folder. If not, only some of its files.
    pub whole: bool,
    /// From the top of the drive, when it isn't the whole folder.
    pub files: Vec<String>,
    pub count: u64,
    pub size: u64,
    /// Of the folder, including what isn't anywhere else.
    pub total: u64,
    /// Same contents for sure, because both were read.
    pub proven: u64,
    /// At least the same name, size and date.
    pub dated: u64,
    /// Where the ones to keep are: (place, folder, bytes), most first.
    pub with: Vec<(usize, String, u64)>,
    /// "go", "keep", or nothing yet.
    pub choice: String,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub places: Vec<Place>,
    pub things: Vec<Thing>,
    pub spares: Vec<Spare>,
    /// Repeated inside one project, which may need every one of them. Left alone.
    pub inside_projects: u64,
    /// Repeated inside Resolve archives, which can't be changed.
    pub inside_archives: u64,
    /// Every file that can go, and the one that stays.
    pub pairs: Vec<Pair>,
}

#[derive(Clone, Debug)]
pub struct Pair {
    /// In `spares`.
    pub spare: usize,
    pub path: String,
    pub size: u64,
    pub keep: usize,
    pub keep_path: String,
}

struct Rec {
    place: usize,
    /// In `things`, if it's in one.
    thing: Option<usize>,
    i: usize,
}

struct Union(Vec<u32>);
impl Union {
    fn top(&mut self, mut a: u32) -> u32 {
        while self.0[a as usize] != a {
            self.0[a as usize] = self.0[self.0[a as usize] as usize];
            a = self.0[a as usize];
        }
        a
    }
    fn join(&mut self, a: u32, b: u32) {
        let (a, b) = (self.top(a), self.top(b));
        self.0[b as usize] = a;
    }
}

/// Makes the whole plan from what the index knows now.
pub fn plan(cat: &Catalog) -> Result<Plan> {
    let ch = cat.choices()?;
    let places = places(cat)?;
    let trees: Vec<Tree> = places
        .iter()
        .map(|p| Tree::load(cat, p.drives[p.lead].id))
        .collect::<Result<_>>()?;
    let mut out = Plan::default();
    let mut recs: Vec<Rec> = Vec::new();
    for (pi, (p, t)) in places.iter().zip(&trees).enumerate() {
        let mut v = things(pi, p, t, &ch);
        lay_out(p, t, &mut v, &ch);
        let mut of: Vec<Option<usize>> = vec![None; t.entries.len()];
        for (x, i) in v {
            let n = out.things.len();
            for f in t.files_in(i) {
                of[f] = Some(n);
            }
            out.things.push(x);
        }
        for (i, e) in t.entries.iter().enumerate() {
            if matches!(e.kind, FILE | SEQUENCE) && e.size >= SMALL && !e.incomplete {
                recs.push(Rec {
                    place: pi,
                    thing: of[i],
                    i,
                });
            }
        }
    }
    let good = good(cat, &places)?;
    duplicates(&places, &trees, &recs, &ch, &good, &mut out);
    out.places = places;
    Ok(out)
}

/// The backup drives of a place that aren't in trouble, and what's on them when they don't all
/// have the same.
type Good = Vec<(i64, Option<HashSet<(String, u64)>>)>;

fn good(cat: &Catalog, places: &[Place]) -> Result<Vec<Good>> {
    places
        .iter()
        .map(|p| {
            let mut v = Vec::new();
            let same = |d: &Drive| (d.files, d.size) == (p.files, p.size);
            for d in p.drives.iter().filter(|_| p.backup) {
                if !cat.is_sick(d.id)? {
                    let list = match same(d) {
                        true => None,
                        // By name, because one drive may be tidied and the other not yet.
                        false => Some(
                            listing(cat, d.id)?
                                .into_iter()
                                .map(|(p, s)| (p.rsplit('/').next().unwrap_or(&p).to_string(), s))
                                .collect(),
                        ),
                    };
                    v.push((d.id, list));
                }
            }
            Ok(v)
        })
        .collect()
}

fn duplicates(
    places: &[Place],
    trees: &[Tree],
    recs: &[Rec],
    ch: &Choices,
    good: &[Good],
    out: &mut Plan,
) {
    let e = |r: &Rec| &trees[r.place].entries[r.i];
    let path = |r: &Rec| trees[r.place].paths[r.i].as_str();
    // Which files are the same: the same hash, or the same name and size as long as no hash
    // says otherwise.
    let mut u = Union((0..recs.len() as u32).collect());
    let mut by_hash: HashMap<(Hash, u64), u32> = HashMap::new();
    let mut by_name: HashMap<(String, u64), Vec<u32>> = HashMap::new();
    for (n, r) in recs.iter().enumerate() {
        let x = e(r);
        if let Some(h) = x.hash {
            let first = *by_hash.entry((h, x.size)).or_insert(n as u32);
            u.join(first, n as u32);
        }
        by_name
            .entry((low(&x.name), x.size))
            .or_default()
            .push(n as u32);
    }
    for v in by_name.values().filter(|v| v.len() > 1) {
        let hashes: HashSet<Hash> = v
            .iter()
            .filter_map(|n| e(&recs[*n as usize]).hash)
            .collect();
        if hashes.len() <= 1 {
            for n in &v[1..] {
                u.join(v[0], *n);
            }
        }
    }
    let mut groups: HashMap<u32, Vec<u32>> = HashMap::new();
    for n in 0..recs.len() as u32 {
        let top = u.top(n);
        groups.entry(top).or_default().push(n);
    }

    // Folders somebody would rather keep than the one DITTO picked.
    let better = |r: &Rec| {
        let p = path(r);
        let mut at = p;
        while let Some((up, _)) = at.rsplit_once('/') {
            if ch.get(&places[r.place].key, up, SPARE) == Some("swap") {
                return true;
            }
            at = up;
        }
        false
    };
    let things = &out.things;
    // The good backup drives that have it.
    let on = |r: &Rec| -> Vec<i64> {
        good[r.place]
            .iter()
            .filter(|(_, list)| {
                list.as_ref()
                    .is_none_or(|l| l.contains(&(low(&e(r).name), e(r).size)))
            })
            .map(|(d, _)| *d)
            .collect()
    };
    let score = |r: &Rec| {
        let t = r.thing.map(|t| &things[t]);
        let p = path(r);
        (
            (
                better(r),
                on(r).len().min(2),
                in_archive(p),
                places[r.place].backup,
                t.map_or(0, |t| t.size),
                places[r.place].drives[places[r.place].lead].free,
            ),
            std::cmp::Reverse((
                r.thing,
                word(p).contains("copy"),
                p.matches('/').count(),
                p.len(),
                p.to_string(),
            )),
        )
    };
    // The one to keep, for every file that can go.
    let mut keeper: HashMap<u32, (u32, Why)> = HashMap::new();
    for v in groups.values_mut().filter(|v| v.len() > 1) {
        v.sort_by_cached_key(|n| std::cmp::Reverse(score(&recs[*n as usize])));
        let best = v[0];
        // Good backup copies among the ones before, which stay.
        let mut kept: HashSet<i64> = on(&recs[best as usize]).into_iter().collect();
        for n in &v[1..] {
            let here = on(&recs[*n as usize]);
            let why = match places[recs[*n as usize].place].backup {
                true if kept.len() >= 2 => Why::Backups,
                false if kept.len() >= 2 => Why::Archived,
                false if kept.is_empty() => Why::Working,
                _ => Why::Needed,
            };
            if !why.extra() {
                kept.extend(here);
            }
            let (r, k) = (&recs[*n as usize], &recs[best as usize]);
            if in_archive(path(r)) {
                out.inside_archives += e(r).size;
                continue;
            }
            let same = r.thing == k.thing && r.place == k.place;
            let personal = r
                .thing
                .is_some_and(|t| matches!(things[t].kind, Kind::Personal(_)));
            // A Resolve archive keeps all it has, so the same footage beside it is one too many.
            if same && !personal && !in_archive(path(k)) {
                out.inside_projects += e(r).size;
                continue;
            }
            keeper.insert(*n, (best, why));
        }
    }

    // Put together in folders, as high up as nearly everything in them can go.
    // What can go is never put together with what has to stay.
    for ((pi, t), kind) in trees
        .iter()
        .enumerate()
        .flat_map(|x| [Why::Archived, Why::Backups, Why::Needed, Why::Working].map(|w| (x, w)))
    {
        // Per folder: bytes that can go.
        let mut gone: HashMap<usize, u64> = HashMap::new();
        let mut mine: HashMap<usize, Vec<u32>> = HashMap::new();
        for (n, (_, w)) in &keeper {
            let r = &recs[*n as usize];
            if r.place == pi && *w == kind {
                mine.insert(r.i, vec![*n]);
            }
        }
        if mine.is_empty() {
            continue;
        }
        let parent: HashMap<usize, usize> = t
            .kids
            .iter()
            .filter_map(|(p, v)| Some((*p.as_ref()?, v)))
            .flat_map(|(p, v)| v.iter().map(move |k| (*k, p)))
            .collect();
        for i in mine.keys() {
            let mut at = *i;
            while let Some(p) = parent.get(&at) {
                *gone.entry(*p).or_default() += t.entries[*i].size;
                at = *p;
            }
        }
        let mut todo: Vec<usize> = t.kids(None).to_vec();
        let mut loose: HashMap<Option<usize>, Vec<u32>> = HashMap::new();
        let mut add = |top: Option<usize>, whole: bool, files: Vec<u32>| {
            let mut s = Spare {
                why: kind,
                place: pi,
                folder: top.map_or(String::new(), |i| t.paths[i].clone()),
                whole,
                files: vec![],
                count: 0,
                size: 0,
                total: top.map_or(0, |i| t.entries[i].size),
                proven: 0,
                dated: 0,
                with: vec![],
                choice: String::new(),
            };
            let n = out.spares.len();
            let mut with: HashMap<(usize, Option<usize>), (Vec<&str>, u64)> = HashMap::new();

            for f in &files {
                let (r, k) = (&recs[*f as usize], &recs[keeper[f].0 as usize]);
                let (a, b) = (e(r), e(k));
                s.count += a.files;
                s.size += a.size;
                if a.hash.is_some() && a.hash == b.hash {
                    s.proven += a.size;
                }
                if (a.hash.is_some() && a.hash == b.hash) || same_time(a.mtime, b.mtime) {
                    s.dated += a.size;
                }

                out.pairs.push(Pair {
                    spare: n,
                    path: path(r).into(),
                    size: a.size,
                    keep: k.place,
                    keep_path: path(k).into(),
                });
                let w = with.entry((k.place, k.thing)).or_default();
                w.0.push(path(k));
                w.1 += a.size;
                if !whole {
                    s.files.push(path(r).to_string());
                }
            }

            s.with = with
                .into_iter()
                .map(|((p, _), (v, n))| (p, common(&v), n))
                .collect();
            s.with
                .sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));
            s.files.sort();
            s.choice = ch
                .get(&places[pi].key, &s.folder, SPARE)
                .filter(|c| *c != "swap")
                .unwrap_or_default()
                .into();
            out.spares.push(s);
        };
        while let Some(i) = todo.pop() {
            let x = &t.entries[i];
            if x.kind != DIR {
                if let Some(n) = mine.remove(&i) {
                    loose.entry(parent.get(&i).copied()).or_default().extend(n);
                }
                continue;
            }
            let g = gone.get(&i).copied().unwrap_or(0);
            if g == 0 {
                continue;
            }
            if g as f64 >= x.size as f64 * NEARLY {
                let v: Vec<u32> = t
                    .files_in(i)
                    .into_iter()
                    .filter_map(|f| mine.remove(&f))
                    .flatten()
                    .collect();
                add(Some(i), true, v);
            } else {
                todo.extend(t.kids(Some(i)));
            }
        }
        for (top, v) in loose {
            add(top, false, v);
        }
    }
    // Biggest first.
    let mut order: Vec<usize> = (0..out.spares.len()).collect();
    order.sort_by(|a, b| {
        let (a, b) = (&out.spares[*a], &out.spares[*b]);
        b.size.cmp(&a.size).then_with(|| a.folder.cmp(&b.folder))
    });
    let mut at = vec![0; order.len()];
    for (new, old) in order.iter().enumerate() {
        at[*old] = new;
    }
    for p in &mut out.pairs {
        p.spare = at[p.spare];
    }
    let mut all: Vec<Option<Spare>> = std::mem::take(&mut out.spares)
        .into_iter()
        .map(Some)
        .collect();
    out.spares = order.iter().filter_map(|i| all[*i].take()).collect();
}

/// The deepest folder that all of these are in. For one file, the folder it's in.
fn common(v: &[&str]) -> String {
    let up = |p: &str| {
        p.rsplit_once('/')
            .map_or(String::new(), |x| x.0.to_string())
    };
    let mut c = up(v[0]);
    for p in &v[1..] {
        while !within(p, &c) {
            c = up(&c);
        }
    }
    c
}

// ----- carrying it out --------------------------------------------------------------------------

/// What one drive still needs.
#[derive(Clone, Debug, Default)]
pub struct Left {
    pub drive: i64,
    pub place: usize,
    /// Things to move, or why they can't be moved yet.
    pub moves: usize,
    pub wait: Option<String>,
    /// Its set was moved on this drive, and can be put back.
    pub undo: bool,
    /// To read, before the chosen duplicates can go.
    pub read: Vec<String>,
    pub read_size: u64,
    /// Chosen duplicates on this drive, and how much of that is ready to go.
    pub spare: u64,
    pub ready: u64,
    /// Chosen, but not the same after all.
    pub differ: u64,
}

/// How far a set's last move got: its name, and the moves on every drive that has them.
type Last = Option<(String, HashMap<i64, Vec<(String, String)>>)>;

fn last(cat: &Catalog, place: &str) -> Result<Last> {
    let like = format!("arrange:{place}:");
    let mut st = cat.db.prepare(
        "SELECT reorg,drive,old,new FROM moves
         WHERE undone=0 AND substr(reorg,1,length(?1))=?1 ORDER BY id",
    )?;
    let rows: Vec<(String, i64, String, String)> = st
        .query_map([&like], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let Some(id) = rows.last().map(|r| r.0.clone()) else {
        return Ok(None);
    };
    let mut by: HashMap<i64, Vec<(String, String)>> = HashMap::new();
    for (_, d, a, b) in rows.into_iter().filter(|r| r.0 == id) {
        by.entry(d).or_default().push((a, b));
    }
    Ok(Some((id, by)))
}

fn listing(cat: &Catalog, drive: i64) -> Result<HashSet<(String, u64)>> {
    Ok(cat
        .paths(drive)?
        .into_iter()
        .filter(|(e, _)| matches!(e.kind, FILE | SEQUENCE))
        .map(|(e, p)| (low(&p), e.size))
        .collect())
}

fn plain(list: &[(String, String)]) -> Vec<Move> {
    list.iter()
        .map(|(a, b)| Move {
            from: a.clone(),
            to: b.clone(),
            frames: None,
        })
        .collect()
}

/// What to move on this drive now.
#[derive(Debug)]
enum Next {
    Nothing,
    Wait(String),
    /// (id, moves)
    Go(String, Vec<Move>),
}

fn next(cat: &Catalog, plan: &Plan, place: usize, drive: i64) -> Result<Next> {
    let p = &plan.places[place];
    if !p.backup {
        return Ok(Next::Nothing);
    }
    let name = |d: i64| {
        p.drives
            .iter()
            .find(|x| x.id == d)
            .map_or("the other drive", |x| x.name.as_str())
    };
    if let Some((id, by)) = last(cat, &p.key)? {
        let left: Vec<&Drive> = p
            .drives
            .iter()
            .filter(|d| !by.contains_key(&d.id))
            .collect();
        if !left.is_empty() {
            let Some((done, list)) = by.iter().next() else {
                return Ok(Next::Nothing);
            };
            if by.contains_key(&drive) {
                return Ok(Next::Wait(format!(
                    "Done. Now do the same on {}",
                    left[0].name
                )));
            }
            // The same moves, as long as it holds the same files.
            let list = plain(list);
            let mine: HashSet<(String, u64)> = cat
                .paths(drive)?
                .into_iter()
                .filter(|(e, _)| matches!(e.kind, FILE | SEQUENCE))
                .map(|(e, p)| (low(&trail(&list, &p)), e.size))
                .collect();
            let differ = mine.symmetric_difference(&listing(cat, *done)?).count();
            if differ > 0 {
                return Ok(Next::Wait(format!(
                    "{} and {} don't hold the same files any more ({} differ)",
                    name(drive),
                    name(*done),
                    util::count(differ as u64)
                )));
            }
            return Ok(Next::Go(id, list));
        }
    }
    // Projects first: what belongs to one goes in it afterwards.
    let mut all: Vec<&Thing> = plan.things.iter().filter(|t| t.place == place).collect();
    all.sort_by_key(|t| t.kind != Kind::Project);
    let list: Vec<Move> = all.iter().flat_map(|t| t.moves.clone()).collect();
    if list.is_empty() {
        return Ok(Next::Nothing);
    }
    if p.drives.len() < 2 {
        return Ok(Next::Wait(
            "Only one drive of this set is in the index. Index the other one first".into(),
        ));
    }
    let first = listing(cat, p.drives[0].id)?;
    for d in &p.drives[1..] {
        let n = first.symmetric_difference(&listing(cat, d.id)?).count();
        if n > 0 {
            return Ok(Next::Wait(format!(
                "{} and {} aren't the same yet ({} differ). Compare them on the Backup page first",
                p.drives[0].name,
                d.name,
                util::plural(n as u64, "file", "files")
            )));
        }
    }
    Ok(Next::Go(
        format!("arrange:{}:{}", p.key, crate::disk::new_id()),
        list,
    ))
}

/// Where every drive stands.
pub fn left(cat: &Catalog, plan: &Plan) -> Result<Vec<Left>> {
    let now = util::now();
    // Only what's about a chosen duplicate has to be looked up.
    let chosen: Vec<&Pair> = plan
        .pairs
        .iter()
        .filter(|p| {
            let s = &plan.spares[p.spare];
            s.choice == "go" && s.why.extra()
        })
        .collect();
    let mut want: HashMap<i64, HashSet<String>> = HashMap::new();
    for p in &chosen {
        for d in &plan.places[plan.spares[p.spare].place].drives {
            want.entry(d.id).or_default().insert(low(&p.path));
        }
        for d in &plan.places[p.keep].drives {
            want.entry(d.id).or_default().insert(low(&p.keep_path));
        }
    }
    let mut have: HashMap<i64, HashMap<String, (Option<Hash>, i64, u64, String)>> = HashMap::new();
    for (d, w) in &want {
        let v = cat
            .paths(*d)?
            .into_iter()
            .filter(|(e, p)| e.kind != DIR && w.contains(&low(p)))
            .map(|(e, p)| (low(&p), (e.hash, e.checked, e.size, p)))
            .collect();
        have.insert(*d, v);
    }
    let fresh = |c: i64| c > 0 && now - c <= crate::safety::MAX_AGE;
    let mut out: Vec<Left> = Vec::new();
    for (pi, p) in plan.places.iter().enumerate() {
        let moved = if p.backup { last(cat, &p.key)? } else { None };
        for d in &p.drives {
            let mut l = Left {
                drive: d.id,
                place: pi,
                undo: moved.as_ref().is_some_and(|m| m.1.contains_key(&d.id)),
                ..Default::default()
            };
            match next(cat, plan, pi, d.id)? {
                Next::Nothing => {}
                Next::Wait(w) => l.wait = Some(w),
                Next::Go(_, v) => l.moves = v.len(),
            }
            out.push(l);
        }
    }
    let at: HashMap<i64, usize> = out.iter().enumerate().map(|(i, l)| (l.drive, i)).collect();
    let mut seen: HashSet<(i64, String)> = HashSet::new();
    let mut read = |out: &mut Vec<Left>, d: i64, x: &(Option<Hash>, i64, u64, String)| {
        if seen.insert((d, low(&x.3))) {
            let l = &mut out[at[&d]];
            l.read.push(x.3.clone());
            l.read_size += x.2;
        }
    };
    for p in &chosen {
        let keeps: Vec<(i64, &(Option<Hash>, i64, u64, String))> = plan.places[p.keep]
            .drives
            .iter()
            .filter_map(|d| Some((d.id, have.get(&d.id)?.get(&low(&p.keep_path))?)))
            .collect();
        for (d, k) in &keeps {
            if k.0.is_none() || !fresh(k.1) {
                read(&mut out, *d, k);
            }
        }
        for d in &plan.places[plan.spares[p.spare].place].drives {
            let Some(x) = have.get(&d.id).and_then(|h| h.get(&low(&p.path))) else {
                continue;
            };
            out[at[&d.id]].spare += x.2;
            let Some(h) = x.0 else {
                read(&mut out, d.id, x);
                continue;
            };
            let good = keeps
                .iter()
                .filter(|(_, k)| k.0 == Some(h) && fresh(k.1))
                .count();
            if good >= 2 {
                out[at[&d.id]].ready += x.2;
            } else if keeps.iter().any(|(_, k)| k.0.is_some_and(|k| k != h)) {
                out[at[&d.id]].differ += x.2;
            }
        }
    }
    Ok(out)
}

/// Moves everything on one drive to where the plan wants it. Only renames, on the same disk, and
/// every one is written down first, so all of it can be put back.
pub fn apply(
    catalog: &Path,
    place: &str,
    drive: i64,
    vol: &Volume,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<u64> {
    let _awake = Awake::new();
    let mut cat = Catalog::open(catalog)?;
    let d = reorg::drive_of(&cat, drive)?;
    reorg::right_disk(&d, vol)?;
    if cat.is_sick(drive)? {
        bail!(
            "Nothing was moved. {} has shown errors. Check its health first",
            d.name
        );
    }
    *progress.now.lock().unwrap() = "Comparing the drive with its index".into();
    same_as_index(&cat, drive, vol, progress, cancel)?;
    let plan = plan(&cat)?;
    let pi = plan
        .places
        .iter()
        .position(|p| p.key == place && p.drives.iter().any(|d| d.id == drive))
        .context("This drive isn't in the plan any more")?;
    let (id, list) = match next(&cat, &plan, pi, drive)? {
        Next::Nothing => bail!("Everything on {} is already where it belongs", d.name),
        Next::Wait(w) => bail!("Nothing was moved. {w}"),
        Next::Go(id, v) => (id, v),
    };
    check(&cat, drive, &list)?;
    let (pairs, frames) = with_frames(&cat, drive, &list)?;
    let journal: String = pairs.iter().map(|(a, b)| format!("{a}\t{b}\n")).collect();
    let name = id.rsplit(':').next().unwrap_or("moves");
    disk::write_small(
        &vol.mount
            .join(OWN_DIR)
            .join("moves")
            .join(format!("{name}.txt")),
        journal.as_bytes(),
    )?;
    let before = known(&cat, drive)?;
    let r = reorg::move_all(&mut cat, &id, drive, vol, &pairs, &frames, progress);
    if r.is_ok() {
        reorg::tidy(vol, "", &pairs);
    }
    if r.is_err() {
        // It put everything back, or as much as it could.
        crate::backup::rescan(&mut cat, drive, vol)?;
        r?;
    }
    *progress.now.lock().unwrap() = "Checking that everything arrived".into();
    lists(&cat, drive, vol, &list, &frames)?;
    let to = |p: &str| trail(&list, p);
    follow(&mut cat, drive, vol, &before, &to)?;
    let moved = last(&cat, place)?.map_or(0, |l| l.1.len());
    let done = moved >= plan.places[pi].drives.len();
    cat.move_choices(place, &list, trail, done)?;
    cat.log(
        "Tidied",
        &format!(
            "{}: {}",
            d.name,
            util::plural(list.len() as u64, "move", "moves")
        ),
    )?;
    Ok(list.len() as u64)
}

/// Puts everything back where it was before the last [`apply`] on this drive.
pub fn undo(
    catalog: &Path,
    place: &str,
    drive: i64,
    vol: &Volume,
    progress: &Progress,
) -> Result<u64> {
    let _awake = Awake::new();
    let mut cat = Catalog::open(catalog)?;
    let d = reorg::drive_of(&cat, drive)?;
    reorg::right_disk(&d, vol)?;
    let (id, by) = last(&cat, place)?.context("There's nothing to put back")?;
    let list = by
        .get(&drive)
        .with_context(|| format!("There's nothing to put back on {}", d.name))?
        .clone();
    let moves = plain(&list);
    // A sequence is looked up where it is now.
    let frames = reorg::frames_of(&cat, drive, &list, true)?;
    for m in list.iter().rev() {
        let f = frames.get(&m.0);
        if f.is_none() && reorg::there(vol, &m.1, None) && reorg::there(vol, &m.0, None) {
            let covered = list.iter().any(|(_, n)| *n != m.1 && within(&m.0, n));
            if !covered && low(&m.0) != low(&m.1) {
                bail!("Nothing was moved. There is something new at {}", m.0);
            }
        }
    }
    let before = known(&cat, drive)?;
    let mut n = 0;
    let mut res = Ok(());
    for (old, new) in list.iter().rev() {
        *progress.now.lock().unwrap() = format!("Moving {new}");
        let f = frames.get(old);
        if reorg::there(vol, new, f) {
            res = reorg::shift(vol, new, old, f);
            if res.is_err() {
                break;
            }
            n += 1;
        }
        cat.db.execute(
            "UPDATE moves SET undone=1 WHERE reorg=?1 AND drive=?2 AND old=?3 AND new=?4",
            params![id, drive, old, new],
        )?;
    }
    reorg::remove_empty_new(vol, &list);
    if let Err(e) = res {
        crate::backup::rescan(&mut cat, drive, vol)?;
        return Err(e.context("One move failed. The rest can still be put back"));
    }
    follow(&mut cat, drive, vol, &before, &|p: &str| back(&moves, p))?;
    let left = last(&cat, place)?.filter(|l| l.0 == id);
    cat.move_choices(place, &moves, back, left.is_none())?;
    cat.log("Put back", &format!("{}: {n} moves", d.name))?;
    Ok(n)
}

/// Where a path was before these moves.
pub fn back(moves: &[Move], path: &str) -> String {
    let mut p = path.to_string();
    for m in moves.iter().rev() {
        if within(&p, &m.to) {
            p = format!("{}{}", m.from, &p[m.to.len()..]);
        }
    }
    p
}

/// The moves as pairs, with the frames of every loose sequence among them.
fn with_frames(
    cat: &Catalog,
    drive: i64,
    list: &[Move],
) -> Result<(Vec<(String, String)>, reorg::Frames)> {
    let mut frames = reorg::Frames::new();
    for (i, m) in list.iter().enumerate() {
        if !m.from.contains(']') {
            continue;
        }
        if let Some(e) = cat.entry_at(drive, &back(&list[..i], &m.from))? {
            if let Some(q) = e.seq.as_ref().filter(|_| e.kind == SEQUENCE) {
                let v = (q.first..=q.last)
                    .filter_map(|n| q.frame_name(&e.name, n))
                    .collect();
                frames.insert(m.from.clone(), v);
            }
        }
    }
    let pairs = list
        .iter()
        .map(|m| (m.from.clone(), m.to.clone()))
        .collect();
    Ok((pairs, frames))
}

/// Follows every file through the moves before any of them is made: no name changes, and no two
/// files in one place.
fn check(cat: &Catalog, drive: i64, list: &[Move]) -> Result<()> {
    let mut seen: HashMap<String, String> = HashMap::new();
    for (e, p) in cat.paths(drive)? {
        if e.kind == DIR {
            continue;
        }
        let mut new = p.clone();
        for m in list {
            if within(&new, &m.from) {
                new = format!("{}{}", m.to, &new[m.from.len()..]);
            } else if within(&new, &m.to) {
                bail!("Nothing was moved. There's something at {} already", m.to);
            }
        }
        if new.rsplit('/').next() != p.rsplit('/').next() {
            bail!("Nothing was moved. {p} would change its name");
        }
        for part in new.split('/') {
            if let Some(why) = crate::backup::unsafe_name(part).filter(|_| new != p) {
                // A name it has already is fine; a new one has to work everywhere.
                if !p.split('/').any(|q| q == part) {
                    bail!("Nothing was moved. {why}");
                }
            }
        }
        if let Some(other) = seen.insert(low(&new), p.clone()) {
            bail!("Nothing was moved. {p} and {other} would end up in the same place, {new}");
        }
    }
    Ok(())
}

fn same_as_index(
    cat: &Catalog,
    drive: i64,
    vol: &Volume,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<()> {
    let s = scan::scan(&vol.mount, progress, cancel)?;
    if let Some((p, why)) = s.problems.first() {
        bail!("Nothing was moved. {p} can't be read: {why}");
    }
    let mut paths: Vec<String> = Vec::with_capacity(s.nodes.len());
    let mut here: HashMap<String, (u8, u64, u64, i64)> = HashMap::new();
    for n in &s.nodes {
        let p = match n.parent {
            Some(i) => join(&paths[i], &n.name),
            None => n.name.clone(),
        };
        here.insert(path_key(&p), (n.kind, n.size, n.files, n.mtime));
        paths.push(p);
    }
    let all = cat.paths(drive)?;
    let same = all.len() == here.len()
        && all.iter().all(|(e, p)| {
            here.get(&path_key(p)).is_some_and(|n| {
                n.0 == e.kind
                    && (e.kind == DIR
                        || (n.1 == e.size && n.2 == e.files && same_time(n.3, e.mtime)))
            })
        });
    if !same {
        bail!("Nothing was moved. This drive changed since it was scanned. Scan it again first");
    }
    Ok(())
}

type Known = Vec<(String, u64, i64, Option<Hash>, i64)>;

fn known(cat: &Catalog, drive: i64) -> Result<Known> {
    Ok(cat
        .paths(drive)?
        .into_iter()
        .filter(|(e, _)| matches!(e.kind, FILE | SEQUENCE))
        .map(|(e, p)| (p, e.size, e.mtime, e.hash, e.checked))
        .collect())
}

/// Lists the drive again after moving. A file that was only renamed is still the one that was
/// read, so what's known about it goes along.
fn follow(
    cat: &mut Catalog,
    drive: i64,
    vol: &Volume,
    before: &Known,
    to: &dyn Fn(&str) -> String,
) -> Result<()> {
    let want: HashMap<String, &(String, u64, i64, Option<Hash>, i64)> =
        before.iter().map(|k| (path_key(&to(&k.0)), k)).collect();
    let read: Vec<String> = {
        let mut st = cat
            .db
            .prepare("SELECT path FROM read_files WHERE drive=?1")?;
        let v = st
            .query_map([drive], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        v
    };
    let tx = cat.db.transaction()?;
    for p in read {
        let new = path_key(&to(&p));
        if new != p {
            tx.execute(
                "UPDATE OR REPLACE read_files SET path=?3 WHERE drive=?1 AND path=?2",
                params![drive, p, new],
            )?;
        }
    }
    tx.commit()?;
    crate::backup::rescan(cat, drive, vol)?;
    let now: Vec<(Entry, String)> = cat
        .paths(drive)?
        .into_iter()
        .filter(|(e, _)| matches!(e.kind, FILE | SEQUENCE))
        .collect();
    // DITTO's own lists were just rewritten.
    let own = |p: &str| p.split('/').any(|x| x == crate::mhl::FOLDER);
    let total = before.iter().filter(|k| !own(&k.0)).count();
    let mut found = 0;
    let tx = cat.db.transaction()?;
    for (e, p) in &now {
        let Some(k) = want.get(&path_key(p)) else {
            continue;
        };
        if k.1 == e.size && same_time(k.2, e.mtime) {
            found += !own(p) as usize;
            if let Some(h) = k.3 {
                tx.execute(
                    "UPDATE entries SET hash=?2, checked=?3 WHERE id=?1",
                    params![e.id, &h[..], k.4],
                )?;
            }
        }
    }
    tx.commit()?;
    cat.refresh_folder_hashes(drive)?;
    if found != total {
        bail!(
            "The moves are done, but {} of {} files aren't where they should be. Nothing was \
             deleted. Scan the drive again, or press Put back",
            util::count((total - found.min(total)) as u64),
            util::count(total as u64)
        );
    }
    Ok(())
}

/// DITTO's own hash lists follow the projects they're about.
fn lists(
    cat: &Catalog,
    drive: i64,
    vol: &Volume,
    list: &[Move],
    frames: &reorg::Frames,
) -> Result<()> {
    for e in cat.entries_named(drive, crate::mhl::FOLDER)? {
        let was = cat.folder_of(e.id)?;
        let new = trail(list, &was);
        if was == new && !list.iter().any(|m| within(&m.from, &was)) {
            continue;
        }
        let mut map = vec![(was.clone(), new.clone())];
        for (i, m) in list.iter().enumerate() {
            let old = back(&list[..i], &m.from);
            if !within(&old, &was) {
                continue;
            }
            let to = trail(&list[i..], &m.from);
            match frames.get(&m.from) {
                None => map.push((old, to)),
                Some(v) => {
                    let up = |p: &str, n: &str| join(p.rsplit_once('/').map_or("", |x| x.0), n);
                    map.extend(v.iter().map(|n| (up(&old, n), up(&to, n))));
                }
            }
        }
        crate::mhl::after_move(&vol.mount, &was, &new, &reorg::Sorted::known(&new, map))?;
    }
    Ok(())
}

/// Deletes the chosen duplicates on one drive. A file only goes when its contents are on two
/// other backup drives, both read in full, among what stays.
pub fn clear(
    catalog: &Path,
    drive: i64,
    mounted: &[(i64, Volume)],
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<crate::delete::Cleared> {
    let cat = Catalog::open(catalog)?;
    let plan = plan(&cat)?;
    let chosen = |s: &Spare| s.choice == "go" && s.why.extra();
    let (_, vol) = mounted
        .iter()
        .find(|(d, _)| *d == drive)
        .context("Plug the drive in first")?;
    reorg::right_disk(&reorg::drive_of(&cat, drive)?, vol)?;
    // Nothing that is going, on any drive, counts as a copy of anything else.
    let mut going: Vec<(i64, String)> = Vec::new();
    for s in plan.spares.iter().filter(|s| chosen(s)) {
        for d in &plan.places[s.place].drives {
            if s.whole {
                going.push((d.id, path_key(&s.folder)));
            } else {
                going.extend(s.files.iter().map(|f| (d.id, path_key(f))));
            }
        }
    }
    let mine: Vec<PathBuf> = plan
        .spares
        .iter()
        .filter(|s| chosen(s) && plan.places[s.place].drives.iter().any(|d| d.id == drive))
        .flat_map(|s| {
            if s.whole {
                vec![s.folder.clone()]
            } else {
                s.files.clone()
            }
        })
        .map(|p| vol.mount.join(p))
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .collect();
    drop(cat);
    if mine.is_empty() {
        bail!("There's nothing chosen on this drive");
    }
    crate::delete::spares(catalog, &mine, going, mounted, progress, cancel)
}

// ----- before a backup --------------------------------------------------------------------------

/// How much of a folder is on backup drives already.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Already {
    pub files: u64,
    pub size: u64,
    /// (set, files, bytes), most first.
    pub on: Vec<(String, u64, u64)>,
    /// Found on any of them.
    pub found: u64,
    pub found_size: u64,
    /// What isn't on any: (file, where it goes in a backup).
    pub rest: Vec<(PathBuf, String)>,
}

/// Looks a folder's files up in the index, by name, size and date, wherever they are and whatever
/// their folders are called.
pub fn already(catalog: &Path, source: &Path, cancel: &AtomicBool) -> Result<Already> {
    let cat = Catalog::open(catalog)?;
    let name = source
        .file_name()
        .context("Choose a folder or a file")?
        .to_string_lossy()
        .into_owned();
    let mut mine: Vec<(String, u64, i64, u64, Vec<String>)> = Vec::new();
    if source.is_dir() {
        let s = scan::scan(source, &Progress::default(), cancel)?;
        let mut paths: Vec<String> = Vec::with_capacity(s.nodes.len());
        for n in &s.nodes {
            let p = match n.parent {
                Some(i) => join(&paths[i], &n.name),
                None => n.name.clone(),
            };
            if matches!(n.kind, FILE | SEQUENCE) {
                let parts = match n.seq.as_ref().filter(|_| n.kind == SEQUENCE) {
                    Some(q) => (q.first..=q.last)
                        .filter_map(|k| q.frame_name(&n.name, k))
                        .map(|f| join(p.rsplit_once('/').map_or("", |x| x.0), &f))
                        .collect(),
                    None => vec![p.clone()],
                };
                mine.push((p.clone(), n.size, n.mtime, n.files, parts));
            }
            paths.push(p);
        }
    } else {
        let m = std::fs::metadata(source)?;
        mine.push((
            String::new(),
            m.len(),
            crate::delete::mtime_of(&m),
            1,
            vec![String::new()],
        ));
    }
    let own = |p: &str| {
        let n = p.rsplit('/').next().unwrap_or(p);
        low(if n.is_empty() { &name } else { n })
    };
    let want: HashSet<(String, u64)> = mine.iter().map(|m| (own(&m.0), m.1)).collect();
    let mut out = Already::default();
    let mut hit = vec![false; mine.len()];
    for p in places(&cat)?.into_iter().filter(|p| p.backup) {
        let mut have: HashMap<(String, u64), Vec<i64>> = HashMap::new();
        for d in &p.drives {
            for (e, _) in cat.paths(d.id)? {
                let k = (low(&e.name), e.size);
                if matches!(e.kind, FILE | SEQUENCE) && want.contains(&k) {
                    have.entry(k).or_default().push(e.mtime);
                }
            }
        }
        let (mut n, mut z) = (0, 0);
        for (i, m) in mine.iter().enumerate() {
            let same = have
                .get(&(own(&m.0), m.1))
                .is_some_and(|v| v.iter().any(|t| same_time(*t, m.2)));
            if same && m.1 > 0 {
                hit[i] = true;
                n += m.3;
                z += m.1;
            }
        }
        if n > 0 {
            out.on.push((p.name.clone(), n, z));
        }
    }
    out.on.sort_by_key(|o| std::cmp::Reverse(o.2));
    for (m, hit) in mine.iter().zip(hit) {
        out.files += m.3;
        out.size += m.1;
        if hit {
            out.found += m.3;
            out.found_size += m.1;
            continue;
        }
        for f in &m.4 {
            out.rest.push(if f.is_empty() {
                (source.to_path_buf(), name.clone())
            } else {
                (source.join(f), join(&name, f))
            });
        }
    }
    Ok(out)
}
