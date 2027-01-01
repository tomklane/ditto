//! Sorts an older project into the standard folders.
//!
//! Only whole files and folders are moved, and only by renaming them on the same disk. File names
//! never change. One disk is done and re-checked at a time, so the other always holds an
//! untouched copy, and every move is written down before it happens so it can be undone.

use crate::catalog::{same_time, Catalog, Entry, Hash, Role};
use crate::disk::{self, Awake, Buf, OWN_DIR};
use crate::fingerprint;
use crate::safety::{path_key, Judge};
use crate::scan::{self, join, Progress, DIR, FILE, LINK, SEQUENCE};
use crate::util::now;
use crate::volumes::Volume;
use anyhow::{bail, Context, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Where new files land until they're sorted.
pub const DOWNLOADS: &str = "00_downloads";
/// Raw stringouts and turnovers: footage that somebody else has already cut together.
pub const STRINGOUTS: &str = "01_cam_orig/stringouts";

/// The standard layout. Exports are split because finals must be easy to find.
pub const FOLDERS: &[&str] = &[
    DOWNLOADS,
    "01_cam_orig",
    STRINGOUTS,
    "02_cam_orig_trim",
    "03_audio",
    "04_editorial",
    "05_resolve",
    "06_graphics",
    "07_titles",
    "08_vfx",
    "09_renders",
    "10_stills",
    "11_exports",
    "11_exports/final",
    "11_exports/review",
    "12_documents",
];

/// Folder names that say what's inside. Compared without spaces, capitals or punctuation.
const NAMES: &[(&str, &[&str])] = &[
    (
        "01_cam_orig",
        &[
            "camorig",
            "cameraoriginals",
            "cameraoriginal",
            "camera",
            "cameras",
            "cam",
            "footage",
            "raw",
            "rawfootage",
            "originals",
            "ocf",
            "ocn",
            "rushes",
            "media",
            "video",
            "videos",
            "clips",
            "card",
            "cards",
            "gopro",
            "drone",
            "cameracards",
        ],
    ),
    (
        STRINGOUTS,
        &[
            "stringout",
            "stringouts",
            "rawstringout",
            "rawstringouts",
            "turnover",
            "turnovers",
        ],
    ),
    (
        "02_cam_orig_trim",
        &["camorigtrim", "trimmed", "consolidated", "mediamanaged"],
    ),
    (
        "03_audio",
        &[
            "audio",
            "sound",
            "music",
            "sfx",
            "vo",
            "voiceover",
            "mix",
            "mixes",
            "wav",
            "wavs",
            "soundmix",
            "productionaudio",
            "score",
            "songs",
            "foley",
        ],
    ),
    (
        "04_editorial",
        &[
            "editorial",
            "edit",
            "edits",
            "premiere",
            "premierepro",
            "avid",
            "finalcut",
            "fcp",
            "fcpx",
            "xml",
            "xmls",
            "edl",
            "edls",
            "aaf",
            "aafs",
            "conform",
            "offline",
            "projectfiles",
            "references",
            "reference",
            "refs",
            "ref",
        ],
    ),
    (
        "05_resolve",
        &[
            "resolve",
            "davinci",
            "davinciresolve",
            "drp",
            "drps",
            "grade",
            "grades",
            "color",
            "colour",
            "lut",
            "luts",
            "powergrades",
            "colorgrade",
        ],
    ),
    (
        "06_graphics",
        &[
            "graphics",
            "gfx",
            "logo",
            "logos",
            "art",
            "artwork",
            "design",
            "photoshop",
            "illustrator",
            "assets",
            "brand",
            "branding",
        ],
    ),
    (
        "07_titles",
        &[
            "titles",
            "title",
            "credits",
            "lowerthirds",
            "supers",
            "subtitles",
            "captions",
        ],
    ),
    (
        "08_vfx",
        &[
            "vfx",
            "comp",
            "comps",
            "aftereffects",
            "ae",
            "nuke",
            "fusion",
            "plates",
            "cg",
            "3d",
        ],
    ),
    (
        "09_renders",
        &[
            "renders",
            "render",
            "prerenders",
            "intermediates",
            "cache",
            "proxies",
            "proxy",
        ],
    ),
    (
        "10_stills",
        &[
            "stills",
            "still",
            "frames",
            "grabs",
            "framegrabs",
            "screengrabs",
            "bts",
            "photos",
            "photo",
        ],
    ),
    (
        "11_exports",
        &["exports", "export", "output", "outputs", "out"],
    ),
    (
        "11_exports/final",
        &[
            "final",
            "finals",
            "master",
            "masters",
            "deliverables",
            "deliverable",
            "delivery",
            "deliveries",
            "delivered",
        ],
    ),
    (
        "11_exports/review",
        &[
            "review",
            "reviews",
            "wip",
            "drafts",
            "draft",
            "dailies",
            "forreview",
            "approvals",
        ],
    ),
    (
        "12_documents",
        &[
            "documents",
            "document",
            "docs",
            "doc",
            "paperwork",
            "script",
            "scripts",
            "notes",
            "contracts",
            "releases",
            "callsheets",
            "schedule",
            "invoices",
            "admin",
            "legal",
            "treatment",
        ],
    ),
];

/// File types that belong in one place wherever they turn up. Movie files don't: a .mov can be a
/// camera original, a render or a final.
const TYPES: &[(&str, &[&str])] = &[
    (
        "01_cam_orig",
        &[
            "r3d", "ari", "arx", "braw", "crm", "rdc", "nev", "mts", "m2ts", "insv", "lrv",
        ],
    ),
    (
        "03_audio",
        &[
            "wav", "aif", "aiff", "mp3", "m4a", "flac", "caf", "ptx", "ptf",
        ],
    ),
    (
        "04_editorial",
        &[
            "prproj", "xml", "fcpxml", "fcpxmld", "edl", "aaf", "otio", "otioz", "avb", "avp",
            "ale",
        ],
    ),
    (
        "05_resolve",
        &["drp", "dra", "drx", "drt", "cube", "dctl", "drb"],
    ),
    (
        "06_graphics",
        &["psd", "ai", "eps", "svg", "indd", "ttf", "otf"],
    ),
    ("07_titles", &["srt", "vtt", "ass", "scc"]),
    (
        "08_vfx",
        &[
            "aep", "aet", "nk", "comp", "blend", "c4d", "obj", "fbx", "abc",
        ],
    ),
    (
        "12_documents",
        &[
            "pdf", "doc", "docx", "txt", "rtf", "xls", "xlsx", "csv", "pages", "numbers", "key",
            "pptx", "md",
        ],
    ),
];

/// One file or folder that moves as a whole.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Unit {
    /// Path inside the project.
    pub from: String,
    pub is_dir: bool,
    pub files: u64,
    pub size: u64,
    /// The standard folder it goes in, or `None` while that's undecided.
    pub to: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    /// The project's folder now, from the top of the drive.
    pub project: String,
    pub new_name: String,
    pub units: Vec<Unit>,
    /// Folders this project calls something else: standard folder → its own name for it.
    #[serde(default)]
    pub names: BTreeMap<String, String>,
    /// Folders added for this project only.
    #[serde(default)]
    pub extra: Vec<String>,
}

impl Plan {
    /// Every folder things can go in, as the keys used in [`Unit::to`].
    pub fn folders(&self) -> Vec<String> {
        let mut v: Vec<String> = FOLDERS.iter().map(|f| f.to_string()).collect();
        v.extend(self.extra.iter().cloned());
        v
    }

    /// The last part of a folder's name, as this project calls it.
    pub fn name_of(&self, key: &str) -> String {
        self.names
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.rsplit('/').next().unwrap_or(key).to_string())
    }

    /// The whole path of a folder inside the project.
    pub fn shown(&self, key: &str) -> String {
        match key.rsplit_once('/') {
            Some((up, _)) => format!("{}/{}", self.shown(up), self.name_of(key)),
            None => self.name_of(key),
        }
    }

    /// Adds a folder and returns its key.
    pub fn add_folder(&mut self) -> String {
        let taken: HashSet<String> = self.folders().into_iter().collect();
        let key = (1..)
            .map(|n| format!("new_folder_{n}"))
            .find(|k| !taken.contains(k))
            .unwrap();
        self.extra.push(key.clone());
        key
    }

    fn check_names(&self) -> Result<()> {
        let mut seen: HashMap<String, String> = HashMap::new();
        for key in self.folders() {
            let n = self.name_of(&key);
            if n.trim().is_empty() {
                bail!("Give {key} a name");
            }
            if n.contains(['/', '\\']) || crate::backup::unsafe_name(&n).is_some() {
                bail!("\"{n}\" can't be used as a folder name");
            }
            if n.starts_with('.')
                || n.to_lowercase() == crate::mhl::FOLDER
                || scan::is_system_dir(&n)
            {
                bail!("\"{n}\" is kept for something else. Choose another folder name");
            }
            if seen
                .insert(path_key(&self.shown(&key)).to_lowercase(), n.clone())
                .is_some()
            {
                bail!("Two folders are called {n}");
            }
        }
        Ok(())
    }
}

fn word(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Which standard folder a name means, ignoring a leading number: "02 - Audio" is audio.
fn by_name(name: &str) -> Option<&'static str> {
    let w = word(name.trim_start_matches(|c: char| !c.is_alphabetic() && c != '3'));
    let full = word(name);
    NAMES
        .iter()
        .find(|(_, v)| v.contains(&w.as_str()) || v.contains(&full.as_str()))
        .map(|(f, _)| *f)
}

/// Which standard folder something in a project belongs in, by its name alone.
pub(crate) fn belongs(name: &str, is_dir: bool) -> Option<&'static str> {
    if is_dir {
        return by_name(name).or(is_stringout(name).then_some(STRINGOUTS));
    }
    match by_type(name) {
        None | Some("01_cam_orig") if is_stringout(name) && is_movie(name) => Some(STRINGOUTS),
        t => t,
    }
}

fn by_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_lowercase();
    TYPES
        .iter()
        .find(|(_, v)| v.contains(&ext.as_str()))
        .map(|(f, _)| *f)
}

/// "Harbor Lights (v2)" → "harbor_lights_v2"
pub fn clean_name(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() || c == '-' {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches(['_', '-']).to_string()
}

fn is_dated(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 8
        && b[4] == b'-'
        && b[7] == b'_'
        && [0, 1, 2, 3, 5, 6].iter().all(|i| b[*i].is_ascii_digit())
}

/// Suggests a new layout for a project, from the index alone. Anything it isn't sure about is
/// left for a person to choose.
pub fn propose(cat: &Catalog, drive: i64, project: &str) -> Result<Plan> {
    let top = cat
        .entry_at(drive, project)?
        .filter(|e| e.kind == DIR)
        .filter(|_| !project.contains('/'))
        .context("Choose a folder at the top of a drive")?;
    let mut units = Vec::new();
    for e in cat.children(drive, Some(top.id))? {
        if e.name == crate::mhl::FOLDER && e.kind == DIR {
            // A hash list has to stay at the top of its project.
            continue;
        }
        if e.name == DOWNLOADS && e.kind == DIR {
            // Whatever is waiting in here is what needs sorting.
            for c in cat.children(drive, Some(e.id))? {
                suggest(cat, &c, DOWNLOADS, &mut units)?;
            }
            continue;
        }
        suggest(cat, &e, "", &mut units)?;
    }
    // A folder that mixes kinds, such as an episode, is opened up so each part finds its place.
    for _ in 0..3 {
        let mut out = Vec::new();
        for u in std::mem::take(&mut units) {
            let mut inner = Vec::new();
            if u.is_dir && u.to.is_none() {
                if let Some(e) = cat.entry_at(drive, &join(project, &u.from))? {
                    for c in cat.children(drive, Some(e.id))? {
                        suggest(cat, &c, &u.from, &mut inner)?;
                    }
                }
            }
            if inner.len() <= 100 && inner.iter().any(|x| x.to.is_some()) {
                out.extend(inner);
            } else {
                out.push(u);
            }
        }
        units = out;
    }
    let name = clean_name(&top.name);
    Ok(Plan {
        project: project.into(),
        new_name: if is_dated(&name) || top.mtime <= 0 {
            name
        } else {
            format!("{}_{name}", &crate::util::date(top.mtime)[..7])
        },
        units,
        names: BTreeMap::new(),
        extra: vec![],
    })
}

fn suggest(cat: &Catalog, e: &Entry, above: &str, out: &mut Vec<Unit>) -> Result<()> {
    let from = join(above, &e.name);
    let to = if above.is_empty() && FOLDERS.contains(&e.name.as_str()) {
        Some(e.name.clone())
    } else if e.kind == DIR {
        by_name(&e.name)
            .or(is_stringout(&e.name).then_some(STRINGOUTS))
            .or(all_one_kind(cat, e)?)
            .map(String::from)
    } else {
        match by_type(&e.name) {
            None | Some("01_cam_orig") if is_stringout(&e.name) && is_movie(&e.name) => {
                Some(STRINGOUTS.to_string())
            }
            t => t.map(String::from),
        }
    };
    out.push(Unit {
        from,
        is_dir: e.kind == DIR,
        files: e.files,
        size: e.size,
        to,
    });
    Ok(())
}

/// "Turnover_0412" or "ep102 raw stringout v2".
fn is_stringout(name: &str) -> bool {
    let w = word(name);
    w.contains("stringout") || w.starts_with("turnover")
}

fn is_movie(name: &str) -> bool {
    by_type(name) == Some("01_cam_orig")
        || name.rsplit_once('.').is_some_and(|(_, x)| {
            ["mov", "mxf", "mp4", "m4v", "avi", "mts"].contains(&x.to_lowercase().as_str())
        })
}

/// The folder for a directory whose files all belong together, by type.
fn all_one_kind(cat: &Catalog, e: &Entry) -> Result<Option<&'static str>> {
    let mut found = None;
    let mut todo = vec![e.id];
    let mut n = 0;
    while let Some(id) = todo.pop() {
        for c in cat.children(e.drive, Some(id))? {
            if c.kind == DIR {
                todo.push(c.id);
                continue;
            }
            n += 1;
            let k = by_type(&c.name);
            if k.is_none() || (found.is_some() && found != k) || n > 20_000 {
                return Ok(None);
            }
            found = k;
        }
    }
    Ok(found)
}

/// Replaces a folder in the plan with what's inside it, so each part can go somewhere else.
pub fn split(cat: &Catalog, drive: i64, plan: &mut Plan, i: usize) -> Result<()> {
    let u = plan.units[i].clone();
    let e = cat
        .entry_at(drive, &join(&plan.project, &u.from))?
        .context("That folder isn't in the index")?;
    let mut inner = Vec::new();
    for c in cat.children(drive, Some(e.id))? {
        suggest(cat, &c, &u.from, &mut inner)?;
    }
    for x in &mut inner {
        x.to = x.to.take().or(u.to.clone());
    }
    if inner.is_empty() {
        bail!("That folder is empty");
    }
    plan.units.splice(i..=i, inner);
    Ok(())
}

/// The folders above a part that say more than what kind of file it is, such as an episode number,
/// and its own name. "Exports/102/a.mov" → ("102", "a.mov").
fn kept(from: &str) -> (String, &str) {
    let mut parts: Vec<&str> = from.split('/').collect();
    let name = parts.pop().unwrap_or(from);
    parts.retain(|p| by_name(p).is_none() && !FOLDERS.contains(p));
    (parts.join("/"), name)
}

/// The moves a plan comes down to: (old, new), as paths from the top of the drive.
///
/// A folder whose name already says what it holds becomes the standard folder itself, so
/// "Audio" turns into "03_audio" instead of "03_audio/Audio".
pub fn moves(cat: &Catalog, drive: i64, plan: &Plan) -> Result<Vec<(String, String)>> {
    if plan.new_name.is_empty() || plan.new_name != clean_name(&plan.new_name) {
        bail!("Use lower-case letters, numbers, - and _ in the project name");
    }
    if let Some(why) = crate::backup::unsafe_name(&plan.new_name) {
        bail!("{why}");
    }
    plan.check_names()?;
    let folders = plan.folders();
    let tree = cat.tree(drive, &plan.project)?;
    if tree.is_empty() {
        bail!("DITTO lost track of this project. Start sorting it again");
    }
    let kids = |from: &str| -> Vec<String> {
        let p = format!("{}/", join(&plan.project, from));
        tree.iter()
            .filter_map(|(_, t)| t.strip_prefix(&p))
            .filter(|r| !r.contains('/'))
            .map(|r| path_key(r).to_lowercase())
            .collect()
    };
    let mut goes: HashMap<&str, Vec<&Unit>> = HashMap::new();
    for u in &plan.units {
        let to =
            u.to.as_deref()
                .with_context(|| format!("Choose where {} goes", u.from))?;
        if !folders.iter().any(|f| f == to) {
            bail!("{to} isn't one of this project's folders");
        }
        goes.entry(to).or_default().push(u);
    }
    let mut out: Vec<(String, String)> = Vec::new();
    let mut inside: Vec<(String, String)> = Vec::new();
    for to in folders.iter().map(String::as_str) {
        let Some(v) = goes.get(to) else { continue };
        let target = join(&plan.new_name, &plan.shown(to));
        // The one folder that can become the standard folder itself.
        let become_it = v
            .iter()
            .find(|u| u.is_dir && u.from == to)
            .or_else(|| {
                let mut c = v.iter().filter(|u| {
                    u.is_dir
                        && kept(&u.from).0.is_empty()
                        && by_name(u.from.rsplit('/').next().unwrap()) == Some(to)
                });
                let one = c.next();
                // Two folders with the same meaning are kept apart inside it.
                one.filter(|_| c.next().is_none())
            })
            .filter(|u| {
                let k = kids(&u.from);
                let clear = |n: &str| !k.contains(&path_key(n).to_lowercase());
                v.iter().filter(|o| o.from != u.from).all(|o| {
                    let (above, name) = kept(&o.from);
                    clear(
                        above
                            .split('/')
                            .next()
                            .filter(|a| !a.is_empty())
                            .unwrap_or(name),
                    )
                }) && folders
                    .iter()
                    .filter(|f| f.strip_prefix(to).is_some_and(|r| r.starts_with('/')))
                    .all(|sub| !goes.contains_key(sub.as_str()) || clear(&plan.name_of(sub)))
            });
        for u in v {
            let old = join(&plan.project, &u.from);
            if become_it.is_some_and(|b| b.from == u.from) {
                out.push((old, target.clone()));
                continue;
            }
            // "102/Audio" and "102/x.edl" stay apart from episode 103: they go in "102" inside
            // the standard folder.
            let (above, name) = kept(&u.from);
            let means = |o: &Unit| o.is_dir && by_name(kept(&o.from).1) == Some(to);
            let alone = v.iter().filter(|o| kept(&o.from).0 == above).count() == 1;
            let dir = if above.is_empty() {
                target.clone()
            } else {
                join(&target, &above)
            };
            inside.push((
                old,
                if !above.is_empty() && alone && means(u) {
                    dir
                } else {
                    join(&dir, name)
                },
            ));
        }
    }
    // Somebody else's hash list stays at the top of the project.
    let list = join(&plan.project, crate::mhl::FOLDER);
    if tree.iter().any(|(e, p)| e.kind == DIR && *p == list) {
        out.push((list, join(&plan.new_name, crate::mhl::FOLDER)));
    }
    // Standard folders first, then what goes in them.
    out.sort_by_key(|(_, n)| n.len());
    out.extend(inside);
    out.retain(|(a, b)| a != b);

    // Follow every file through the moves and make sure no two end up in one place.
    let mut seen: HashMap<String, String> = HashMap::new();
    for (e, p) in tree.iter().filter(|(e, _)| e.kind != DIR) {
        let new = follow(&out, p).unwrap_or_else(|| p.clone());
        if e.kind != LINK && new.rsplit('/').next() != p.rsplit('/').next() {
            bail!("{p} would change its name");
        }
        if let Some(other) = seen.insert(path_key(&new).to_lowercase(), p.clone()) {
            bail!("{p} and {other} would end up in the same place, {new}");
        }
    }
    if plan.new_name != plan.project {
        let taken = cat.children(drive, None)?.into_iter().any(|e| {
            path_key(&e.name).to_lowercase() == plan.new_name.to_lowercase()
                && path_key(&e.name) != path_key(&plan.project)
        });
        if taken {
            bail!("There is already a folder called {}", plan.new_name);
        }
    }
    Ok(out)
}

/// A loose frame sequence is one item in the index and many files on the disk.
pub(crate) type Frames = HashMap<String, Vec<String>>;

/// The frames of every moved item that is a sequence. `new` looks where the items are now.
pub(crate) fn frames_of(
    cat: &Catalog,
    drive: i64,
    list: &[(String, String)],
    new: bool,
) -> Result<Frames> {
    let mut out = Frames::new();
    for (a, b) in list {
        let at = if new { b } else { a };
        // Only something named like a sequence can be one, which saves looking up the rest.
        if !at.ends_with(']') && !at.contains("].") {
            continue;
        }
        if let Some(e) = cat.entry_at(drive, at)?.filter(|e| e.kind == SEQUENCE) {
            if let Some(q) = &e.seq {
                let v = (q.first..=q.last)
                    .filter_map(|n| q.frame_name(&e.name, n))
                    .collect();
                out.insert(a.clone(), v);
            }
        }
    }
    Ok(out)
}

fn beside(path: &str, name: &str) -> String {
    join(path.rsplit_once('/').map(|x| x.0).unwrap_or(""), name)
}

/// Is an item there? For a sequence, any of its frames.
pub(crate) fn there(vol: &Volume, path: &str, frames: Option<&Vec<String>>) -> bool {
    let is = |p: &str| fs::symlink_metadata(vol.mount.join(p)).is_ok();
    match frames {
        None => is(path),
        Some(v) => v.iter().any(|n| is(&beside(path, n))),
    }
}

/// Moves one item, or every frame of a sequence. If a frame fails, the ones before it go back.
pub(crate) fn shift(
    vol: &Volume,
    from: &str,
    to: &str,
    frames: Option<&Vec<String>>,
) -> Result<()> {
    let up = |p: &str| {
        p.rsplit_once('/')
            .map(|x| x.0.to_string())
            .unwrap_or_default()
    };
    fs::create_dir_all(vol.mount.join(up(to)))?;
    let Some(v) = frames else {
        disk::move_new(&vol.mount.join(from), &vol.mount.join(to))?;
        // Finder's notes about a file stay beside it. Losing track of them does no harm.
        let note = |p: &str| {
            let name = p.rsplit('/').next().unwrap_or(p);
            vol.mount.join(beside(p, &format!("._{name}")))
        };
        if fs::symlink_metadata(note(from)).is_ok_and(|m| m.is_file()) {
            let _ = disk::move_new(&note(from), &note(to));
        }
        return Ok(());
    };
    let mut done: Vec<&String> = Vec::new();
    for n in v {
        let (a, b) = (
            vol.mount.join(beside(from, n)),
            vol.mount.join(beside(to, n)),
        );
        // Frames can be missing from a sequence, or already moved by a run that was cut off.
        if fs::symlink_metadata(&a).is_err() {
            continue;
        }
        if let Err(e) = disk::move_new(&a, &b) {
            for n in done.iter().rev() {
                disk::move_new(
                    &vol.mount.join(beside(to, n)),
                    &vol.mount.join(beside(from, n)),
                )?;
            }
            return Err(e);
        }
        done.push(n);
    }
    Ok(())
}

/// Where a path ends up.
pub fn follow(moves: &[(String, String)], p: &str) -> Option<String> {
    moves
        .iter()
        .filter(|(a, _)| crate::safety::within(p, a))
        .max_by_key(|(a, _)| a.len())
        .map(|(a, b)| format!("{b}{}", &p[a.len()..]))
}

/// The new layout for a copy. The original isn't moved.
#[derive(Clone, Debug, Default)]
pub struct Sorted {
    pub new_name: String,
    /// Old path → new path, for whole folders and single files.
    map: HashMap<String, String>,
}

impl Sorted {
    /// A layout that's known already: (path in the original, path in the copy).
    pub(crate) fn known(new_name: &str, map: impl IntoIterator<Item = (String, String)>) -> Sorted {
        Sorted {
            new_name: new_name.into(),
            map: map.into_iter().map(|(a, b)| (path_key(&a), b)).collect(),
        }
    }

    /// Where a file or folder goes in the copy.
    pub fn place(&self, path: &str) -> String {
        let get = |p: &str| self.map.get(&path_key(p));
        // Finder's notes stay with the file they're about.
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        if let Some(to) = name.strip_prefix("._").and_then(|n| get(&join(folder, n))) {
            return beside(to, name);
        }
        let mut at = path;
        loop {
            if let Some(to) = get(at) {
                return format!("{to}{}", &path[at.len()..]);
            }
            match at.rsplit_once('/') {
                Some((up, _)) => at = up,
                None => return path.to_string(),
            }
        }
    }
}

/// Turns a finished plan into a layout for a copy.
pub fn sorted(cat: &Catalog, drive: i64, plan: &Plan) -> Result<Sorted> {
    let list = moves(cat, drive, plan)?;
    let frames = frames_of(cat, drive, &list, false)?;
    Ok(places(&plan.project, &plan.new_name, &list, &frames, false))
}

/// Where everything in a list of moves ends up. `back` is for undoing them.
fn places(was: &str, new: &str, list: &[(String, String)], frames: &Frames, back: bool) -> Sorted {
    let mut map = HashMap::new();
    map.insert(path_key(was), new.to_string());
    for (a, b) in list {
        let (from, to) = if back { (b, a) } else { (a, b) };
        match frames.get(a) {
            None => {
                map.insert(path_key(from), to.clone());
            }
            Some(v) => {
                for n in v {
                    map.insert(path_key(&beside(from, n)), beside(to, n));
                }
            }
        }
    }
    Sorted {
        new_name: new.to_string(),
        map,
    }
}

/// Lists a project folder, wherever it is, in a small index of its own so it can be sorted before
/// it's copied. Only reads. Returns the drive number in that index and the suggestion.
pub fn look(source: &Path, db: &Path, cancel: &AtomicBool) -> Result<(i64, Plan)> {
    let name = source
        .file_name()
        .context("Choose a project folder, not a whole drive")?
        .to_string_lossy()
        .into_owned();
    if !source.is_dir() {
        bail!("Only a folder can be sorted");
    }
    let s = scan::scan(source, &Progress::default(), cancel)?;
    if let Some((p, why)) = s.problems.first() {
        bail!("{p} can't be read: {why}");
    }
    // The project itself goes on top.
    let mut nodes = vec![scan::Node {
        parent: None,
        name: name.clone(),
        kind: DIR,
        size: s.total_size,
        mtime: s.nodes.iter().map(|n| n.mtime).max().unwrap_or(0),
        files: s.total_files,
        seq: None,
        incomplete: false,
        sig: None,
    }];
    nodes.extend(s.nodes.into_iter().map(|mut n| {
        n.parent = Some(n.parent.map_or(0, |p| p + 1));
        n
    }));
    let whole = scan::Scan {
        nodes,
        problems: vec![],
        total_size: s.total_size,
        total_files: s.total_files,
        ..Default::default()
    };
    let mut cat = Catalog::open(db)?;
    let drive = cat.ensure_drive("source")?;
    let vol = crate::volumes::folder(source.parent().unwrap_or(source));
    cat.save_scan(drive, &vol, &whole)?;
    let plan = propose(&cat, drive, &name)?;
    Ok((drive, plan))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moved {
    pub moved: u64,
    pub checked: u64,
    pub damaged: Vec<String>,
    /// Stopped during the re-check. The moves are done and can still be checked later.
    pub cut_short: bool,
}

pub(crate) fn drive_of(cat: &Catalog, drive: i64) -> Result<crate::catalog::Drive> {
    cat.drives()?
        .into_iter()
        .find(|d| d.id == drive)
        .context("That drive isn't in the index")
}

/// A backup drive has to carry its label, so A and B can't be mixed up.
pub(crate) fn right_disk(d: &crate::catalog::Drive, vol: &Volume) -> Result<()> {
    let label = disk::read_label(&vol.mount).map(|l| l.id);
    if (d.role == Role::Backup || label.is_some())
        && (d.label_id.is_empty() || label.as_ref() != Some(&d.label_id))
    {
        if d.label_id.is_empty() {
            bail!("{} has no DITTO label yet. Update its index first", d.name);
        }
        bail!("The disk plugged in isn't labelled {}", d.name);
    }
    Ok(())
}

/// Why this drive can't be reorganized now, or `None`.
pub fn blocked(cat: &Catalog, drive: i64, project: &str) -> Result<Option<String>> {
    let j = Judge::new(cat, vec![])?;
    let tree = cat.tree(drive, project)?;
    if tree.is_empty() {
        return Ok(Some("This project isn't on that drive".into()));
    }
    for (e, p) in &tree {
        if e.incomplete {
            return Ok(Some(format!("Part of {p} couldn't be read")));
        }
        if e.kind != FILE && e.kind != SEQUENCE {
            continue;
        }
        let why = match &e.hash {
            None => Err("it hasn't been verified on this drive".to_string()),
            Some(h) => j.copies(e.kind, e.size, h)?.map(|_| ()),
        };
        if let Err(w) = why {
            return Ok(Some(format!(
                "Every file needs two verified copies first. {p}: {w}"
            )));
        }
    }
    Ok(None)
}

/// Moves a project into its new layout on one drive, then reads all of it again.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    catalog: &Path,
    id: &str,
    plan: &Plan,
    drive: i64,
    vol: &Volume,
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Moved> {
    let _awake = Awake::new();
    let mut cat = Catalog::open(catalog)?;
    let d = drive_of(&cat, drive)?;
    right_disk(&d, vol)?;
    // The index has to match the disk exactly, or the plan could miss something.
    *progress.now.lock().unwrap() = "Comparing the drive with its index".into();
    matches_index(&cat, drive, vol, &plan.project)?;
    if let Some(why) = blocked(&cat, drive, &plan.project)? {
        bail!("Nothing was moved. {why}");
    }
    let list = moves(&cat, drive, plan)?;
    if list.is_empty() {
        bail!("Everything is already where it belongs");
    }
    // What each file must still be afterwards.
    let expect: HashMap<String, (Hash, u64)> = cat
        .tree(drive, &plan.project)?
        .into_iter()
        .filter(|(e, _)| e.kind == FILE || e.kind == SEQUENCE)
        .filter_map(|(e, p)| {
            let new = follow(&list, &p).unwrap_or(p);
            Some((path_key(&new), (e.hash?, e.size)))
        })
        .collect();
    total.store(expect.values().map(|(_, s)| *s).sum(), Ordering::Relaxed);

    // Written down before anything moves, in the index and on the drive itself.
    cat.db.execute(
        "INSERT OR IGNORE INTO reorgs(id,at,project,plan) VALUES(?1,?2,?3,?4)",
        params![id, now(), plan.project, serde_json::to_string(plan)?],
    )?;
    let journal: String = list.iter().map(|(a, b)| format!("{a}\t{b}\n")).collect();
    let file = vol
        .mount
        .join(OWN_DIR)
        .join("moves")
        .join(format!("{id}.txt"));
    disk::write_small(&file, journal.as_bytes())?;

    let frames = frames_of(&cat, drive, &list, false)?;
    let r = move_all(&mut cat, id, drive, vol, &list, &frames, progress);
    if r.is_ok() {
        tidy(vol, &plan.project, &list);
    }
    // Whatever happened, the index follows the disk.
    crate::backup::rescan(&mut cat, drive, vol)?;
    r?;
    crate::mhl::after_move(
        &vol.mount,
        &plan.project,
        &plan.new_name,
        &places(&plan.project, &plan.new_name, &list, &frames, false),
    )?;
    crate::backup::rescan(&mut cat, drive, vol)?;
    cat.log(
        "Reorganized",
        &format!("{} on {} as {}", plan.project, d.name, plan.new_name),
    )?;
    recheck(
        &mut cat,
        drive,
        vol,
        &plan.new_name,
        &expect,
        list.len() as u64,
        progress,
        cancel,
    )
}

pub(crate) fn matches_index(cat: &Catalog, drive: i64, vol: &Volume, project: &str) -> Result<()> {
    let s = scan::scan(
        &vol.mount.join(project),
        &Progress::default(),
        &AtomicBool::new(false),
    )?;
    if let Some((p, why)) = s.problems.first() {
        bail!("Nothing was moved. {p} can't be read: {why}");
    }
    let mut paths: Vec<String> = Vec::new();
    let mut here = HashMap::new();
    for n in &s.nodes {
        let p = match n.parent {
            Some(i) => join(&paths[i], &n.name),
            None => n.name.clone(),
        };
        paths.push(p.clone());
        here.insert(path_key(&join(project, &p)), n);
    }
    let known = cat.tree(drive, project)?;
    let same = known.len() == here.len() + 1
        && known.iter().skip(1).all(|(e, p)| {
            here.get(&path_key(p)).is_some_and(|n| {
                n.kind == e.kind
                    && (e.kind == DIR
                        || (n.size == e.size && n.files == e.files && same_time(n.mtime, e.mtime)))
            })
        });
    if !same {
        bail!("Nothing was moved. This project changed since the drive was scanned. Scan it again first.");
    }
    Ok(())
}

pub(crate) fn move_all(
    cat: &mut Catalog,
    id: &str,
    drive: i64,
    vol: &Volume,
    list: &[(String, String)],
    frames: &Frames,
    progress: &Progress,
) -> Result<()> {
    let mut done: Vec<&(String, String)> = Vec::new();
    for m in list {
        *progress.now.lock().unwrap() = format!("Moving {}", m.0);
        cat.db.execute(
            "INSERT INTO moves(reorg,drive,at,old,new) VALUES(?1,?2,?3,?4,?5)",
            params![id, drive, now(), m.0, m.1],
        )?;
        let r = shift(vol, &m.0, &m.1, frames.get(&m.0));
        if let Err(e) = r {
            // Everything goes back, newest first.
            let mut stuck = Vec::new();
            for (a, b) in done.iter().rev() {
                if let Err(e) = shift(vol, b, a, frames.get(a)) {
                    stuck.push(format!("{b}: {e:#}"));
                }
            }
            if stuck.is_empty() {
                cat.db.execute(
                    "UPDATE moves SET undone=1 WHERE reorg=?1 AND drive=?2",
                    params![id, drive],
                )?;
                remove_empty_new(vol, list);
                return Err(e.context("One move failed, so everything was put back"));
            }
            return Err(e.context(format!(
                "One move failed, and these couldn't be put back: {}. Press Undo to try again",
                stuck.join("; ")
            )));
        }
        done.push(m);
    }
    Ok(())
}

/// Removes the folders that things were moved out of, once they're empty. The system's own
/// leftovers don't count.
pub(crate) fn tidy(vol: &Volume, project: &str, list: &[(String, String)]) {
    let mut dirs: HashSet<&str> = HashSet::new();
    for (old, _) in list {
        let mut at = old.as_str();
        while let Some((up, _)) = at.rsplit_once('/') {
            if crate::safety::within(up, project) {
                dirs.insert(up);
            }
            at = up;
        }
    }
    let mut dirs: Vec<_> = dirs.into_iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for d in dirs {
        let d = vol.mount.join(d);
        let Ok(inside) = fs::read_dir(&d).and_then(|r| r.collect::<std::io::Result<Vec<_>>>())
        else {
            continue;
        };
        let junk = |e: &fs::DirEntry| {
            e.file_type().is_ok_and(|t| t.is_file())
                && scan::is_junk(&e.file_name().to_string_lossy())
        };
        if inside.iter().all(junk) {
            for e in inside {
                let _ = fs::remove_file(e.path());
            }
            // Only ever removes an empty folder.
            let _ = fs::remove_dir(d);
        }
    }
}

pub(crate) fn remove_empty_new(vol: &Volume, list: &[(String, String)]) {
    let mut dirs: HashSet<&str> = HashSet::new();
    for (_, n) in list {
        let mut at = n.as_str();
        while let Some((up, _)) = at.rsplit_once('/') {
            dirs.insert(up);
            at = up;
        }
    }
    let mut dirs: Vec<_> = dirs.into_iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for d in dirs {
        let _ = fs::remove_dir(vol.mount.join(d));
    }
}

#[allow(clippy::too_many_arguments)]
fn recheck(
    cat: &mut Catalog,
    drive: i64,
    vol: &Volume,
    project: &str,
    expect: &HashMap<String, (Hash, u64)>,
    moved: u64,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Moved> {
    let mut out = Moved {
        moved,
        ..Default::default()
    };
    let mut buf = Buf::new(4 << 20);
    let mut ready: Vec<(i64, Hash)> = Vec::new();
    let mut seen = 0;
    for (e, p) in cat.tree(drive, project)? {
        if e.kind != FILE && e.kind != SEQUENCE {
            continue;
        }
        let Some((want, _)) = expect.get(&path_key(&p)) else {
            continue;
        };
        seen += 1;
        *progress.now.lock().unwrap() = format!("Checking {p}");
        let folder = p.rsplit_once('/').map(|x| x.0).unwrap_or("");
        let r = fingerprint::item(
            &vol.mount.join(folder),
            &fingerprint::Item {
                kind: e.kind,
                shown: &e.name,
                size: e.size,
                files: e.files,
                seq: e.seq.as_ref(),
            },
            &mut buf,
            cancel,
            &mut |n| {
                progress.bytes.fetch_add(n, Ordering::Relaxed);
            },
        );
        match r {
            Ok(h) => {
                if h != *want {
                    out.damaged.push(p);
                }
                ready.push((e.id, h));
                out.checked += e.files;
            }
            Err(_) if cancel.load(Ordering::Relaxed) => {
                out.cut_short = true;
                break;
            }
            Err(e) => out.damaged.push(format!("{p}: {e:#}")),
        }
        if ready.len() >= 200 {
            cat.save_fingerprints(&ready, now())?;
            ready.clear();
        }
    }
    cat.save_fingerprints(&ready, now())?;
    cat.refresh_folder_hashes(drive)?;
    if !out.cut_short && seen != expect.len() {
        out.damaged.push(format!(
            "{} of {} files weren't found after the move",
            expect.len() - seen,
            expect.len()
        ));
    }
    Ok(out)
}

/// A reorganization, and where it stands on each drive.
#[derive(Clone, Debug)]
pub struct Done {
    pub id: String,
    pub at: i64,
    pub plan: Plan,
    pub drives: Vec<i64>,
}

impl Catalog {
    /// Reorganizations that are in place on at least one drive, newest first.
    pub fn reorgs(&self) -> Result<Vec<Done>> {
        let mut st = self
            .db
            .prepare("SELECT id,at,plan FROM reorgs ORDER BY at DESC, rowid DESC")?;
        let rows: Vec<(String, i64, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut st = self.db.prepare(
            "SELECT DISTINCT drive FROM moves WHERE reorg=?1 AND undone=0 ORDER BY drive",
        )?;
        let mut out = Vec::new();
        for (id, at, plan) in rows {
            let drives: Vec<i64> = st
                .query_map([&id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if !drives.is_empty() {
                out.push(Done {
                    id,
                    at,
                    plan: serde_json::from_str(&plan)?,
                    drives,
                });
            }
        }
        Ok(out)
    }

    pub fn moves_of(&self, reorg: &str, drive: i64) -> Result<Vec<(String, String)>> {
        let mut st = self.db.prepare(
            "SELECT old,new FROM moves WHERE reorg=?1 AND drive=?2 AND undone=0 ORDER BY id",
        )?;
        let v = st
            .query_map(params![reorg, drive], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// Old names still find things: (drive, where it is now, what it was called).
    pub fn old_names(&self, words: &[String], limit: usize) -> Result<Vec<(i64, String, String)>> {
        let mut out: Vec<(i64, String, String)> = Vec::new();
        let hit = |s: &str| {
            let s = s.to_lowercase();
            words.iter().all(|w| s.contains(&w.to_lowercase()))
        };
        for r in self.reorgs()? {
            for d in &r.drives {
                if hit(&r.plan.project) && r.plan.project != r.plan.new_name {
                    out.push((*d, r.plan.new_name.clone(), r.plan.project.clone()));
                }
                for (old, new) in self.moves_of(&r.id, *d)? {
                    if hit(old.rsplit('/').next().unwrap_or(&old)) && out.len() < limit {
                        out.push((*d, new, old));
                    }
                }
            }
        }
        Ok(out)
    }
}

/// Puts a project back the way it was on one drive, then reads it again.
pub fn undo(
    catalog: &Path,
    id: &str,
    drive: i64,
    vol: &Volume,
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Moved> {
    let _awake = Awake::new();
    let mut cat = Catalog::open(catalog)?;
    let d = drive_of(&cat, drive)?;
    right_disk(&d, vol)?;
    let r = cat
        .reorgs()?
        .into_iter()
        .find(|r| r.id == id)
        .context("That was already undone")?;
    let list = cat.moves_of(id, drive)?;
    if list.is_empty() {
        bail!("That was already undone on {}", d.name);
    }
    let frames = frames_of(&cat, drive, &list, true)?;
    // Both ends are looked at first, so a half-finished run can be undone too.
    for (old, new) in &list {
        let f = frames.get(old);
        // Frames can be on both sides when a run was cut off; one file can't be.
        if f.is_none()
            && there(vol, new, None)
            && there(vol, old, None)
            && !inside_another(&list, old)
        {
            bail!("Nothing was moved. There is something new at {old}");
        }
    }
    let expect: HashMap<String, (Hash, u64)> = cat
        .tree(drive, &r.plan.new_name)?
        .into_iter()
        .filter(|(e, _)| e.kind == FILE || e.kind == SEQUENCE)
        .filter_map(|(e, p)| {
            let old = back(&list, &p);
            Some((path_key(&old), (e.hash?, e.size)))
        })
        .collect();
    total.store(expect.values().map(|(_, s)| *s).sum(), Ordering::Relaxed);
    let mut undone = 0;
    let mut res = Ok(());
    for (old, new) in list.iter().rev() {
        *progress.now.lock().unwrap() = format!("Moving {new}");
        let f = frames.get(old);
        if there(vol, new, f) {
            res = shift(vol, new, old, f);
            if res.is_err() {
                break;
            }
            undone += 1;
        }
        cat.db.execute(
            "UPDATE moves SET undone=1 WHERE reorg=?1 AND drive=?2 AND old=?3 AND new=?4",
            params![id, drive, old, new],
        )?;
    }
    remove_empty_new(vol, &list);
    crate::backup::rescan(&mut cat, drive, vol)?;
    res.context("One move failed. The rest can still be undone")?;
    crate::mhl::after_move(
        &vol.mount,
        &r.plan.new_name,
        &r.plan.project,
        &places(&r.plan.new_name, &r.plan.project, &list, &frames, true),
    )?;
    crate::backup::rescan(&mut cat, drive, vol)?;
    cat.log("Undone", &format!("{} on {}", r.plan.project, d.name))?;
    recheck(
        &mut cat,
        drive,
        vol,
        &r.plan.project,
        &expect,
        undone,
        progress,
        cancel,
    )
}

/// Is this old path inside a folder that itself was moved from an older place?
fn inside_another(list: &[(String, String)], old: &str) -> bool {
    list.iter()
        .any(|(a, _)| a != old && crate::safety::within(old, a))
}

/// Where a path was before the moves.
fn back(list: &[(String, String)], p: &str) -> String {
    list.iter()
        .filter(|(_, n)| crate::safety::within(p, n))
        .max_by_key(|(_, n)| n.len())
        .map(|(o, n)| format!("{o}{}", &p[n.len()..]))
        .unwrap_or_else(|| p.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(clean_name("Harbor Lights (v2)"), "harbor_lights_v2");
        assert_eq!(clean_name("  __A & B__ "), "a_b");
        assert!(is_dated("2024-03_acme"));
        assert!(!is_dated("2024_acme_x"));
        for (n, f) in [
            ("Footage", Some("01_cam_orig")),
            ("02 - Audio", Some("03_audio")),
            ("EXPORTS", Some("11_exports")),
            ("Deliverables", Some("11_exports/final")),
            ("3D", Some("08_vfx")),
            ("harbor", None),
        ] {
            assert_eq!(by_name(n), f, "{n}");
        }
        assert_eq!(by_type("a.R3D"), Some("01_cam_orig"));
        assert_eq!(by_type("a.mov"), None);
    }

    #[test]
    fn following_moves() {
        let m = vec![
            ("p/Footage".to_string(), "n/01_cam_orig".to_string()),
            ("p/x.wav".to_string(), "n/03_audio/x.wav".to_string()),
        ];
        assert_eq!(
            follow(&m, "p/Footage/A/1.mov").as_deref(),
            Some("n/01_cam_orig/A/1.mov")
        );
        assert_eq!(follow(&m, "p/Footage2/1.mov"), None);
        assert_eq!(back(&m, "n/01_cam_orig/A/1.mov"), "p/Footage/A/1.mov");
        assert_eq!(back(&m, "n/03_audio/x.wav"), "p/x.wav");
    }
}
