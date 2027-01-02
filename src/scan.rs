//! Reads a drive's folders into memory. Never writes to the drive.

use crate::disk::{HOLD_DIR, OWN_DIR};
use anyhow::{bail, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;
use xxhash_rust::xxh3::Xxh3;

pub const DIR: u8 = 0;
pub const FILE: u8 = 1;
/// Numbered frames (DPX, EXR…) shown as one item.
pub const SEQUENCE: u8 = 2;
/// Shortcut to somewhere else. Listed, never followed.
pub const LINK: u8 = 3;

/// Frame formats that are grouped. JPEG is left out on purpose: photo folders are numbered too.
const FRAME_TYPES: &[&str] = &[
    "dpx", "exr", "cin", "ari", "arx", "dng", "tif", "tiff", "tga", "png", "j2c", "jp2", "sgi",
];
const MIN_FRAMES: usize = 10;

/// Things the operating system leaves on every drive.
const SYSTEM_DIRS: &[&str] = &[
    "$recycle.bin",
    "system volume information",
    ".spotlight-v100",
    ".fseventsd",
    ".trashes",
    ".documentrevisions-v100",
    ".temporaryitems",
    ".hfs+ private directory data\r",
];
const SYSTEM_FILES: &[&str] = &[
    ".ds_store",
    "thumbs.db",
    "desktop.ini",
    ".apdisk",
    ".volumeicon.icns",
    ".com.apple.timemachine.donotpresent",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Seq {
    pub first: u64,
    pub last: u64,
    pub width: usize,
}

impl Seq {
    pub fn tag(&self) -> String {
        let w = self.width;
        format!("[{:0w$}-{:0w$}]", self.first, self.last)
    }
    pub fn encode(&self) -> String {
        format!("{},{},{}", self.first, self.last, self.width)
    }
    pub fn decode(s: &str) -> Option<Seq> {
        let mut it = s.split(',');
        Some(Seq {
            first: it.next()?.parse().ok()?,
            last: it.next()?.parse().ok()?,
            width: it.next()?.parse().ok()?,
        })
    }
    /// The file name of one frame, given the group's display name.
    pub fn frame_name(&self, shown: &str, n: u64) -> Option<String> {
        let tag = self.tag();
        let at = shown.rfind(&tag)?;
        let w = self.width;
        Some(format!(
            "{}{:0w$}{}",
            &shown[..at],
            n,
            &shown[at + tag.len()..]
        ))
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub parent: Option<usize>,
    pub name: String,
    pub kind: u8,
    pub size: u64,
    pub mtime: i64,
    /// Files inside (folders), frames (sequences) or 1.
    pub files: u64,
    pub seq: Option<Seq>,
    /// Something inside couldn't be read, so totals may be short.
    pub incomplete: bool,
    /// Folders: a signature of every name and size inside. Not a content check.
    pub sig: Option<[u8; 16]>,
}

#[derive(Default, Debug)]
pub struct Scan {
    pub nodes: Vec<Node>,
    pub problems: Vec<(String, String)>,
    /// Hidden system files that were left out of the index.
    pub skipped: u64,
    pub total_size: u64,
    pub total_files: u64,
}

#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    pub now: Mutex<String>,
}

/// Files the operating system makes by itself. They aren't copied.
pub fn is_junk(name: &str) -> bool {
    SYSTEM_FILES.contains(&name.to_lowercase().as_str())
}

pub fn is_system_file(name: &str) -> bool {
    name.starts_with("._") || SYSTEM_FILES.contains(&name.to_lowercase().as_str())
}

pub fn is_system_dir(name: &str) -> bool {
    SYSTEM_DIRS.contains(&name.to_lowercase().as_str())
}

struct Plain {
    name: String,
    size: u64,
    mtime: i64,
}

/// Splits "shot_001001.dpx" into ("shot_", 1001, 6, ".dpx") for frame formats.
fn frame_parts(name: &str) -> Option<(&str, u64, usize, &str)> {
    let dot = name.rfind('.')?;
    let ext = name[dot + 1..].to_lowercase();
    if !FRAME_TYPES.contains(&ext.as_str()) {
        return None;
    }
    let stem = &name[..dot];
    let digits = stem
        .bytes()
        .rev()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits < 3 || digits > 12 {
        return None;
    }
    let at = stem.len() - digits;
    Some((&stem[..at], stem[at..].parse().ok()?, digits, &name[dot..]))
}

/// Groups numbered frames; returns the leftovers and the groups.
fn group_frames(files: Vec<Plain>) -> (Vec<Plain>, Vec<Node>) {
    let mut groups: BTreeMap<(String, usize, String), Vec<(u64, usize)>> = BTreeMap::new();
    for (i, f) in files.iter().enumerate() {
        if let Some((pre, n, w, post)) = frame_parts(&f.name) {
            groups
                .entry((pre.to_string(), w, post.to_string()))
                .or_default()
                .push((n, i));
        }
    }
    let mut used = vec![false; files.len()];
    let mut out = Vec::new();
    for ((pre, width, post), mut v) in groups {
        if v.len() < MIN_FRAMES {
            continue;
        }
        v.sort_unstable();
        let seq = Seq {
            first: v[0].0,
            last: v[v.len() - 1].0,
            width,
        };
        // Mostly-empty ranges are unrelated numbered files, not one shot.
        if seq.last - seq.first + 1 > v.len() as u64 * 4 {
            continue;
        }
        let mut size = 0;
        let mut mtime = 0;
        for (_, i) in &v {
            used[*i] = true;
            size += files[*i].size;
            mtime = mtime.max(files[*i].mtime);
        }
        out.push(Node {
            parent: None,
            name: format!("{pre}{}{post}", seq.tag()),
            kind: SEQUENCE,
            size,
            mtime,
            files: v.len() as u64,
            seq: Some(seq),
            incomplete: false,
            sig: None,
        });
    }
    let rest = files
        .into_iter()
        .zip(used)
        .filter_map(|(f, u)| (!u).then_some(f))
        .collect();
    (rest, out)
}

struct Walker<'a> {
    out: Scan,
    progress: &'a Progress,
    cancel: &'a AtomicBool,
}

impl Walker<'_> {
    /// Returns (size, files, newest change, incomplete, signature).
    fn dir(&mut self, path: &Path, shown: &str, parent: Option<usize>) -> Result<DirTotals> {
        if self.cancel.load(Ordering::Relaxed) {
            bail!("Stopped");
        }
        *self.progress.now.lock().unwrap() = shown.to_string();
        let mut t = DirTotals::default();
        let entries = match crate::disk::list(path) {
            Ok(e) => e,
            Err(e) if parent.is_none() => bail!("Can't read this drive: {e}"),
            Err(e) => {
                self.out.problems.push((shown.to_string(), e.to_string()));
                t.incomplete = true;
                return Ok(t);
            }
        };
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        let mut nodes = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    self.out.problems.push((shown.to_string(), e.to_string()));
                    t.incomplete = true;
                    // A drive that vanished repeats the same error for ever.
                    break;
                }
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            // On every system this reads the entry itself, not what a link points to.
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(e) => {
                    self.out.problems.push((join(shown, &name), e.to_string()));
                    t.incomplete = true;
                    continue;
                }
            };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            if meta.file_type().is_symlink() {
                nodes.push(Node {
                    parent,
                    name,
                    kind: LINK,
                    size: 0,
                    mtime,
                    files: 0,
                    seq: None,
                    incomplete: false,
                    sig: None,
                });
            } else if meta.is_dir() {
                // Files waiting to be erased must never look like a backup.
                if name == HOLD_DIR
                                        || (parent.is_none() && (is_system_dir(&name) || name == OWN_DIR))
                    // The list DITTO left here describes these files. It isn't one of them.
                    || crate::mhl::is_ours(&path.join(&name))
                {
                    continue;
                }
                dirs.push((name, mtime));
            } else if is_system_file(&name) {
                self.out.skipped += 1;
            } else {
                self.progress.files.fetch_add(1, Ordering::Relaxed);
                self.progress.bytes.fetch_add(meta.len(), Ordering::Relaxed);
                files.push(Plain {
                    name,
                    size: meta.len(),
                    mtime,
                });
            }
        }
        let (plain, groups) = group_frames(files);
        nodes.extend(groups.into_iter().map(|mut n| {
            n.parent = parent;
            n
        }));
        nodes.extend(plain.into_iter().map(|f| Node {
            parent,
            name: f.name,
            kind: FILE,
            size: f.size,
            mtime: f.mtime,
            files: 1,
            seq: None,
            incomplete: false,
            sig: None,
        }));
        let mut parts: Vec<(String, u8, u64, [u8; 16])> = Vec::new();
        for n in nodes {
            t.size += n.size;
            t.files += n.files;
            t.newest = t.newest.max(n.mtime);
            parts.push((n.name.clone(), n.kind, n.size, [0; 16]));
            self.out.nodes.push(n);
        }
        for (name, mtime) in dirs {
            let id = self.out.nodes.len();
            self.out.nodes.push(Node {
                parent,
                name: name.clone(),
                kind: DIR,
                size: 0,
                mtime,
                files: 0,
                seq: None,
                incomplete: false,
                sig: None,
            });
            let sub = self.dir(&path.join(&name), &join(shown, &name), Some(id))?;
            let n = &mut self.out.nodes[id];
            n.size = sub.size;
            n.files = sub.files;
            n.mtime = if sub.newest > 0 { sub.newest } else { mtime };
            n.incomplete = sub.incomplete;
            n.sig = sub.sig;
            t.size += sub.size;
            t.files += sub.files;
            t.newest = t.newest.max(n.mtime);
            match sub.sig {
                Some(s) => parts.push((name, DIR, sub.size, s)),
                None => t.incomplete = true,
            }
        }
        if !t.incomplete {
            parts.sort();
            let mut h = Xxh3::new();
            for (name, kind, size, sig) in &parts {
                h.update(&(name.len() as u64).to_le_bytes());
                h.update(name.as_bytes());
                h.update(&[*kind]);
                h.update(&size.to_le_bytes());
                h.update(sig);
            }
            t.sig = Some(h.digest128().to_be_bytes());
        }
        Ok(t)
    }
}

#[derive(Default)]
struct DirTotals {
    size: u64,
    files: u64,
    newest: i64,
    incomplete: bool,
    sig: Option<[u8; 16]>,
}

pub fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_string()
    } else {
        format!("{a}/{b}")
    }
}

/// Reads everything under `root`. If the drive disappears part way, this fails so the caller
/// keeps the last good index.
pub fn scan(root: &Path, progress: &Progress, cancel: &AtomicBool) -> Result<Scan> {
    let mut w = Walker {
        out: Scan::default(),
        progress,
        cancel,
    };
    let t = w.dir(root, "", None)?;
    if !w.out.problems.is_empty() && fs::read_dir(root).is_err() {
        bail!("The drive was unplugged. The last index was kept.");
    }
    w.out.total_size = t.size;
    w.out.total_files = t.files;
    Ok(w.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(name: &str) -> Plain {
        Plain {
            name: name.into(),
            size: 10,
            mtime: 5,
        }
    }

    #[test]
    fn frames_are_grouped() {
        let mut v: Vec<Plain> = (1001..=1050)
            .map(|n| f(&format!("sh010.{n}.exr")))
            .collect();
        v.push(f("notes.txt"));
        v.push(f("sh010.mov"));
        let (rest, seqs) = group_frames(v);
        assert_eq!(rest.len(), 2);
        assert_eq!(seqs.len(), 1);
        assert_eq!(seqs[0].name, "sh010.[1001-1050].exr");
        assert_eq!((seqs[0].files, seqs[0].size), (50, 500));
        let q = seqs[0].seq.clone().unwrap();
        assert_eq!(q.frame_name(&seqs[0].name, 1007).unwrap(), "sh010.1007.exr");
        assert_eq!(Seq::decode(&q.encode()), Some(q));
    }

    #[test]
    fn photos_and_short_runs_are_not_grouped() {
        let v: Vec<Plain> = (1..=300).map(|n| f(&format!("DSC_{n:04}.JPG"))).collect();
        assert_eq!(group_frames(v).1.len(), 0);
        let v: Vec<Plain> = (1..=5).map(|n| f(&format!("a{n:04}.dpx"))).collect();
        assert_eq!(group_frames(v).1.len(), 0);
        // Scattered numbers aren't a shot.
        let v: Vec<Plain> = (1..=20)
            .map(|n| f(&format!("a{:06}.dpx", n * 1000)))
            .collect();
        assert_eq!(group_frames(v).1.len(), 0);
    }
}
