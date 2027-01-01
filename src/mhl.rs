//! Media hash lists.
//!
//! Every backup leaves an ASC MHL in each project it copied, made from the hashes DITTO already
//! has. Lists that came with footage, in that format or the older one, can be checked too.

use crate::backup::{Original, Target};
use crate::catalog::{Catalog, UNREAD};
use crate::disk::{self, Buf, OWN_DIR};
use crate::scan::Progress;
use crate::util::now;
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha512};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use xxhash_rust::{xxh3::Xxh3, xxh64::Xxh64};

/// Where the format keeps its lists, at the top of a project.
pub const FOLDER: &str = "ascmhl";
const CHAIN: &str = "ascmhl_chain.xml";

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o += "&amp;",
            '<' => o += "&lt;",
            '>' => o += "&gt;",
            '"' => o += "&quot;",
            c => o.push(c),
        }
    }
    o
}

/// The identification the format uses for its own files: a SHA-512 written in base 58.
pub fn c4(data: &[u8]) -> String {
    c4_text(&Sha512::digest(data))
}

fn c4_text(hash: &[u8]) -> String {
    const ABC: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let mut n: Vec<u8> = hash.to_vec();
    let mut out = Vec::new();
    while n.iter().any(|b| *b != 0) {
        let mut left = 0u32;
        for b in n.iter_mut() {
            let x = left * 256 + *b as u32;
            *b = (x / 58) as u8;
            left = x % 58;
        }
        out.push(ABC[left as usize]);
    }
    while out.len() < 88 {
        out.push(b'1');
    }
    out.reverse();
    format!("c4{}", String::from_utf8(out).unwrap())
}

fn time(secs: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(secs, 0)
        .single()
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%S%:z")
        .to_string()
}

fn host() -> String {
    ["COMPUTERNAME", "HOSTNAME", "HOST"]
        .iter()
        .find_map(|k| std::env::var(k).ok())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

/// One line of a list: path inside the project, size, date, XXH128.
pub struct Line {
    pub path: String,
    pub size: u64,
    pub mtime: i64,
    pub hash: crate::catalog::Hash,
}

/// The text of one generation. `known` are the files an earlier generation already lists.
fn text(lines: &[Line], known: &HashSet<String>, at: i64) -> String {
    let when = time(at);
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <hashlist version=\"2.0\" xmlns=\"urn:ASC:MHL:v2.0\">\n  <creatorinfo>\n    \
         <creationdate>{when}</creationdate>\n    <hostname>{}</hostname>\n    \
         <tool version=\"{}\">DITTO</tool>\n  </creatorinfo>\n  <processinfo>\n    \
         <process>transfer</process>\n    <ignore>\n      <pattern>.DS_Store</pattern>\n      \
         <pattern>ascmhl</pattern>\n      <pattern>ascmhl/</pattern>\n    </ignore>\n  \
         </processinfo>\n  <hashes>\n",
        esc(&host()),
        env!("CARGO_PKG_VERSION"),
    );
    for l in lines {
        s += &format!(
            "    <hash>\n      <path size=\"{}\" lastmodificationdate=\"{}\">{}</path>\n      \
             <xxh128 action=\"{}\" hashdate=\"{when}\">{}</xxh128>\n    </hash>\n",
            l.size,
            time(l.mtime),
            esc(&l.path),
            if known.contains(&l.path) {
                "verified"
            } else {
                "original"
            },
            disk::hex(&l.hash),
        );
    }
    s + "  </hashes>\n</hashlist>\n"
}

/// Adds a generation to a project's history.
pub fn write(project: &Path, lines: &[Line], at: i64) -> Result<PathBuf> {
    let dir = project.join(FOLDER);
    let chain = dir.join(CHAIN);
    let mut links: Vec<(String, String)> = Vec::new();
    let mut known = HashSet::new();
    if chain.exists() {
        links = read_chain(&chain)?;
        for (name, _) in &links {
            for e in parse(&fs::read_to_string(dir.join(name))?)?.files {
                known.insert(e.path);
            }
        }
    }
    let name = project
        .file_name()
        .context("No project name")?
        .to_string_lossy()
        .into_owned();
    let n = links.len() + 1;
    let stamp = chrono::DateTime::from_timestamp(at, 0)
        .unwrap_or_default()
        .format("%Y-%m-%d_%H%M%SZ");
    let file = format!("{n:04}_{name}_{stamp}.mhl");
    let body = text(lines, &known, at);
    disk::write_small(&dir.join(&file), body.as_bytes())?;
    links.push((file.clone(), c4(body.as_bytes())));
    let mut s = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <ascmhldirectory xmlns=\"urn:ASC:MHL:DIRECTORY:v2.0\">\n",
    );
    for (i, (p, c)) in links.iter().enumerate() {
        s += &format!(
            "  <hashlist sequencenr=\"{}\">\n    <path>{}</path>\n    <c4>{c}</c4>\n  </hashlist>\n",
            i + 1,
            esc(p)
        );
    }
    s += "</ascmhldirectory>\n";
    disk::write_small(&chain, s.as_bytes())?;
    Ok(dir.join(file))
}

fn read_chain(p: &Path) -> Result<Vec<(String, String)>> {
    let t = fs::read_to_string(p)?;
    let d = roxmltree::Document::parse(&t).context("The list of MHL files is damaged")?;
    let mut v = Vec::new();
    for h in d
        .descendants()
        .filter(|n| n.tag_name().name() == "hashlist")
    {
        let get = |k: &str| {
            h.children()
                .find(|c| c.tag_name().name() == k)
                .and_then(|c| c.text())
                .map(|t| t.trim().to_string())
        };
        let name = get("path").context("The list of MHL files is damaged")?;
        if name.contains(['/', '\\']) {
            bail!("The list of MHL files is damaged");
        }
        v.push((name, get("c4").unwrap_or_default()));
    }
    Ok(v)
}

/// Leaves a list in every project a backup copied something to.
pub fn after_backup(cat: &Catalog, t: &Target, files: &[Original], stamp: &str) -> Result<()> {
    let mut by: BTreeMap<&str, Vec<Line>> = BTreeMap::new();
    let mut theirs: HashSet<&str> = HashSet::new();
    for f in files {
        let Some((project, path)) = f.rel.split_once('/') else {
            continue;
        };
        if path.split('/').next() == Some(FOLDER) {
            // The originals came with a list of their own. Adding to it would change their files.
            theirs.insert(project);
            continue;
        }
        if let Some(r) = cat
            .read_file(t.drive, &f.rel)?
            .filter(|r| r.checked > 0 || r.checked == UNREAD)
        {
            by.entry(project).or_default().push(Line {
                path: path.into(),
                size: r.size,
                mtime: r.mtime,
                hash: r.hash,
            });
        }
    }
    for (project, mut lines) in by {
        lines.sort_by(|a, b| a.path.cmp(&b.path));
        if theirs.contains(project) {
            let to = t
                .vol
                .mount
                .join(OWN_DIR)
                .join("mhl")
                .join(format!("{stamp}_{project}.mhl"));
            disk::write_small(&to, text(&lines, &HashSet::new(), now()).as_bytes())?;
        } else {
            write(&t.vol.mount.join(project), &lines, now())?;
        }
    }
    Ok(())
}

/// After a project was reorganized its files have new paths. The list DITTO made before goes to
/// DITTO's own folder, and a new one is made from the hashes it has.
pub fn after_move(cat: &Catalog, drive: i64, mount: &Path, was: &str, project: &str) -> Result<()> {
    let Some(dir) = [was, project]
        .iter()
        .map(|p| mount.join(p).join(FOLDER))
        .find(|d| is_ours(d))
    else {
        return Ok(());
    };
    let mut lines = Vec::new();
    for (e, p) in cat.tree(drive, project)? {
        let Some(path) = p.strip_prefix(&format!("{project}/")) else {
            continue;
        };
        if path.split('/').next() == Some(FOLDER) || e.kind == crate::scan::DIR {
            continue;
        }
        for (path, r) in match &e.seq {
            None => vec![(path.to_string(), cat.read_file(drive, &p)?)],
            Some(q) => {
                let up = |p: &str| p[..p.len() - e.name.len()].to_string();
                let mut v = Vec::new();
                for n in q.first..=q.last {
                    if let Some(f) = q.frame_name(&e.name, n) {
                        let r = cat.read_file(drive, &format!("{}{f}", up(&p)))?;
                        if r.is_some() {
                            v.push((format!("{}{f}", up(path)), r));
                        }
                    }
                }
                v
            }
        } {
            if let Some(r) = r.filter(|r| r.checked != 0) {
                lines.push(Line {
                    path,
                    size: r.size,
                    mtime: r.mtime,
                    hash: r.hash,
                });
            }
        }
    }
    let old = mount
        .join(OWN_DIR)
        .join("mhl")
        .join(format!("{}_{project}", now()));
    fs::create_dir_all(old.parent().unwrap())?;
    disk::move_new(&dir, &old)?;
    // Only if nothing else is left in it.
    let _ = fs::remove_dir(mount.join(was));
    if !lines.is_empty() {
        lines.sort_by(|a, b| a.path.cmp(&b.path));
        write(&mount.join(project), &lines, now())?;
    }
    Ok(())
}

/// Did DITTO make every list in this folder?
pub fn is_ours(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| n == FOLDER)
        && dir.join(CHAIN).is_file()
        && ours(dir)
        // Nothing else may hide in here.
        && fs::read_dir(dir).is_ok_and(|r| {
            r.flatten().all(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n == CHAIN || n.ends_with(".mhl") || crate::scan::is_system_file(&n)
            })
        })
}

fn ours(dir: &Path) -> bool {
    read_chain(&dir.join(CHAIN)).is_ok_and(|v| {
        !v.is_empty()
            && v.iter().all(|(n, _)| {
                fs::read_to_string(dir.join(n)).is_ok_and(|t| t.contains(">DITTO</tool>"))
            })
    })
}

// ----- lists that came with footage -----------------------------------------------------------

/// A file in a list, with the first hash in it that can be checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub path: String,
    pub size: Option<u64>,
    /// (kind, value)
    pub hash: Option<(String, String)>,
}

#[derive(Default)]
struct Parsed {
    files: Vec<Listed>,
}

const KINDS: &[&str] = &[
    "xxh128",
    "xxh3",
    "xxh64",
    "xxhash64be",
    "xxhash64",
    "md5",
    "sha1",
    "c4",
];

fn parse(text: &str) -> Result<Parsed> {
    let d = roxmltree::Document::parse(text.trim_start_matches('\u{feff}'))
        .context("This MHL file is damaged")?;
    if d.root_element().tag_name().name() != "hashlist" {
        bail!("This isn't an MHL file");
    }
    let mut out = Parsed::default();
    for h in d.descendants().filter(|n| n.tag_name().name() == "hash") {
        let kid = |k: &str| h.children().find(|c| c.tag_name().name() == k);
        let Some(p) = kid("path").or(kid("file")) else {
            continue;
        };
        let hash = KINDS.iter().find_map(|k| {
            let t = kid(k)?.text()?.trim().to_string();
            Some((k.to_string(), t))
        });
        out.files.push(Listed {
            path: p.text().unwrap_or_default().trim().replace('\\', "/"),
            size: p
                .attribute("size")
                .or(kid("size").and_then(|s| s.text()))
                .and_then(|s| s.trim().parse().ok()),
            hash,
        });
    }
    Ok(out)
}

/// The lists in a folder: (the folder each one is about, its files).
pub fn find(folder: &Path) -> Result<Vec<(PathBuf, Vec<Listed>)>> {
    let mut out: Vec<(PathBuf, Vec<Listed>)> = Vec::new();
    for e in walkdir::WalkDir::new(folder)
        .sort_by_file_name()
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
    {
        let Some(dir) = e.path().parent() else {
            continue;
        };
        let inside = dir.file_name().is_some_and(|n| n == FOLDER);
        let name = e.file_name().to_string_lossy();
        if inside && name == CHAIN {
            // Later generations have the last word on a file.
            let mut all: BTreeMap<String, Listed> = BTreeMap::new();
            for (n, want) in read_chain(e.path())? {
                let t = fs::read(dir.join(&n)).with_context(|| format!("{n} is missing"))?;
                if !want.is_empty() && c4(&t) != want {
                    bail!("{n} was changed after it was made, so it can't be trusted");
                }
                for l in parse(&String::from_utf8_lossy(&t))?.files {
                    all.insert(l.path.clone(), l);
                }
            }
            out.push((
                dir.parent().unwrap_or(dir).to_path_buf(),
                all.into_values().collect(),
            ));
        } else if !inside && name.to_lowercase().ends_with(".mhl") && !name.starts_with("._") {
            let p = parse(&String::from_utf8_lossy(&fs::read(e.path())?))
                .with_context(|| e.path().display().to_string())?;
            out.push((dir.to_path_buf(), p.files));
        }
    }
    Ok(out)
}

/// A quick look for any list, for showing that there is one.
pub fn has_any(folder: &Path) -> bool {
    walkdir::WalkDir::new(folder)
        .max_depth(4)
        .into_iter()
        .flatten()
        .take(20_000)
        .any(|e| {
            let n = e.file_name().to_string_lossy();
            e.file_type().is_file()
                && !n.starts_with("._")
                && (n == CHAIN || n.to_lowercase().ends_with(".mhl"))
        })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Checked {
    pub lists: u64,
    pub good: u64,
    /// Damaged, missing or the wrong size: (path, why).
    pub bad: Vec<(String, String)>,
    /// Listed without a hash that DITTO can make.
    pub unknown: u64,
}

/// Reads every listed file and compares it with its list.
pub fn check(
    folder: &Path,
    progress: &Progress,
    total: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Checked> {
    let _awake = disk::Awake::new();
    let lists = find(folder)?;
    if lists.is_empty() {
        bail!("There is no MHL in {}", folder.display());
    }
    let mut out = Checked {
        lists: lists.len() as u64,
        ..Default::default()
    };
    let size = |p: &Path| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    total.store(
        lists
            .iter()
            .flat_map(|(b, v)| v.iter().map(move |l| size(&b.join(&l.path))))
            .sum(),
        Ordering::Relaxed,
    );
    let mut buf = Buf::new(4 << 20);
    for (base, v) in &lists {
        for l in v {
            let p = base.join(&l.path);
            let shown = crate::safety::relative(p.strip_prefix(folder).unwrap_or(&p));
            *progress.now.lock().unwrap() = shown.clone();
            if l.path.split('/').any(|x| x == "..") || Path::new(&l.path).is_absolute() {
                out.bad
                    .push((l.path.clone(), "Its path leads somewhere else".into()));
                continue;
            }
            let Ok(m) = fs::metadata(&p) else {
                out.bad.push((shown, "Missing".into()));
                continue;
            };
            if l.size.is_some_and(|s| s != m.len()) {
                out.bad.push((shown, "Not the size in the list".into()));
                continue;
            }
            let Some((kind, want)) = &l.hash else {
                out.unknown += 1;
                continue;
            };
            match hash_as(&p, kind, &mut buf, cancel, progress) {
                Ok(got) => {
                    if got.iter().any(|g| {
                        if kind == "c4" {
                            g == want
                        } else {
                            g.eq_ignore_ascii_case(want)
                        }
                    }) {
                        out.good += 1;
                        progress.files.fetch_add(1, Ordering::Relaxed);
                    } else {
                        out.bad.push((shown, "Doesn't match the list".into()));
                    }
                }
                Err(e) if cancel.load(Ordering::Relaxed) => return Err(e),
                Err(e) => out.bad.push((shown, format!("Can't be read: {e:#}"))),
            }
        }
    }
    Ok(out)
}

/// The file's hash, in every spelling the list may use for it.
fn hash_as(
    p: &Path,
    kind: &str,
    buf: &mut Buf,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<Vec<String>> {
    use std::io::Read;
    enum H {
        X3(Box<Xxh3>),
        X64(Xxh64),
        Md5(md5::Md5),
        Sha1(sha1::Sha1),
        C4(Sha512),
    }
    let mut h = match kind {
        "xxh128" | "xxh3" => H::X3(Box::new(Xxh3::new())),
        "xxh64" | "xxhash64" | "xxhash64be" => H::X64(Xxh64::new(0)),
        "md5" => H::Md5(md5::Md5::new()),
        "sha1" => H::Sha1(sha1::Sha1::new()),
        _ => H::C4(Sha512::new()),
    };
    let mut f = disk::open_uncached(p)?;
    let len = f.metadata()?.len();
    let mut n = 0;
    while n < len {
        if cancel.load(Ordering::Relaxed) {
            bail!("Stopped");
        }
        let k = f.read(buf)?;
        if k == 0 {
            bail!("It ended too early");
        }
        let b = &buf[..k];
        match &mut h {
            H::X3(h) => h.update(b),
            H::X64(h) => h.update(b),
            H::Md5(h) => h.update(b),
            H::Sha1(h) => h.update(b),
            H::C4(h) => h.update(b),
        }
        n += k as u64;
        progress.bytes.fetch_add(k as u64, Ordering::Relaxed);
    }
    Ok(match h {
        H::X3(h) if kind == "xxh128" => vec![disk::hex(&h.digest128().to_be_bytes())],
        H::X3(h) => vec![disk::hex(&h.digest().to_be_bytes())],
        H::X64(h) => {
            let d = h.digest();
            let mut v = vec![disk::hex(&d.to_be_bytes())];
            if kind == "xxhash64" {
                v.push(disk::hex(&d.to_le_bytes()));
            }
            v
        }
        H::Md5(h) => vec![disk::hex(&h.finalize())],
        H::Sha1(h) => vec![disk::hex(&h.finalize())],
        H::C4(h) => vec![c4_text(&h.finalize())],
    })
}

/// Checks found for each file by path, for tests and reports.
pub fn listed(folder: &Path) -> Result<HashMap<String, Listed>> {
    Ok(find(folder)?
        .into_iter()
        .flat_map(|(_, v)| v)
        .map(|l| (l.path.clone(), l))
        .collect())
}
