//! The one place that decides whether something may be deleted or moved.
//!
//! A file counts as safe only when two copies with the same contents exist on two different
//! physical backup drives, both labelled and both read in full within the last year. Everything
//! that deletes or reorganizes asks here first, and there is no way to skip it.

use crate::catalog::{Catalog, Drive, Entry, Hash, Role};
use crate::disk::Label;
use crate::scan::{join, Seq, DIR, FILE, SEQUENCE};
use crate::util::now;
use crate::volumes::Volume;
use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// A check older than this no longer counts.
pub const MAX_AGE: i64 = 365 * 24 * 3600;

/// Mac and Windows can store the same accented name in two ways. This makes them equal.
pub fn path_key(p: &str) -> String {
    p.nfc().collect()
}

/// Is `path` the item itself, or inside it?
pub fn within(path: &str, item: &str) -> bool {
    item.is_empty()
        || path == item
        || (path.len() > item.len()
            && path.starts_with(item)
            && path.as_bytes()[item.len()] == b'/')
}

/// A verified copy of a file on a backup drive.
#[derive(Clone, Debug)]
pub struct Copy {
    pub drive: i64,
    pub drive_name: String,
    pub path: String,
    pub entry: Entry,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReadFile {
    pub path: String,
    pub size: u64,
    pub mtime: i64,
    pub hash: Hash,
    pub checked: i64,
}

/// Decides about files, given what is about to go.
pub struct Judge<'a> {
    cat: &'a Catalog,
    drives: HashMap<i64, Drive>,
    /// What is being deleted: (drive, path). Copies in there don't count.
    going: Vec<(i64, String)>,
    now: i64,
    /// Drives that are plugged in and carry the right label. A copy on one of these only counts
    /// when it's really there.
    here: HashMap<i64, Volume>,
    /// The real location of what's being deleted, whatever path it was chosen by.
    gone: Vec<PathBuf>,
    /// Drives whose copies don't count because of errors, when going by the records alone.
    sick: HashSet<i64>,
}

impl<'a> Judge<'a> {
    pub fn new(cat: &'a Catalog, going: Vec<(i64, String)>) -> Result<Judge<'a>> {
        Judge::at(cat, going, now())
    }

    pub fn at(cat: &'a Catalog, going: Vec<(i64, String)>, now: i64) -> Result<Judge<'a>> {
        Ok(Judge {
            cat,
            drives: cat.drives()?.into_iter().map(|d| (d.id, d)).collect(),
            going: going.into_iter().map(|(d, p)| (d, path_key(&p))).collect(),
            now,
            here: HashMap::new(),
            gone: vec![],
            sick: HashSet::new(),
        })
    }

    /// For going by DITTO's records, without reading the copies again. A drive that had even one
    /// file that couldn't be read or didn't match isn't taken at its word about the others.
    pub fn by_record(mut self) -> Result<Judge<'a>> {
        for id in self.drives.keys() {
            if self.cat.is_sick(*id)? {
                self.sick.insert(*id);
            }
        }
        Ok(self)
    }

    /// Also looks at the disks themselves, not only at the index: copies on plugged-in drives have
    /// to be there, and can't be the very files in `items`.
    pub fn look(mut self, mounted: &[(i64, Volume)], items: &[PathBuf]) -> Judge<'a> {
        for (id, v) in mounted {
            let Some(d) = self.drives.get_mut(id) else {
                continue;
            };
            if !d.label_id.is_empty()
                && crate::disk::read_label(&v.mount).is_some_and(|l| l.id == d.label_id)
            {
                // Which physical drive it's on now matters more than where it was last seen.
                d.disk = v.disk.clone();
                self.here.insert(*id, v.clone());
            }
        }
        self.gone = items
            .iter()
            .filter_map(|i| std::fs::canonicalize(i).ok())
            .collect();
        self
    }

    /// The volume of a drive that's plugged in and carries the right label.
    pub fn volume(&self, drive: i64) -> Option<&Volume> {
        self.here.get(&drive)
    }

    fn missing(&self, path: &str, e: &Entry) -> Option<&'static str> {
        const GONE: &str = "isn't where it should be. Scan that drive again";
        let v = self.here.get(&e.drive)?;
        let files = files_of(&v.mount, path, e.kind, e.seq.as_ref());
        let mut total = 0;
        for f in &files {
            match std::fs::symlink_metadata(f) {
                Ok(m) if m.is_file() => total += m.len(),
                _ => return Some(GONE),
            }
        }
        if files.len() as u64 != e.files.max(1) || total != e.size {
            return Some(GONE);
        }
        let real = files.first().and_then(|f| std::fs::canonicalize(f).ok());
        if real.is_some_and(|r| self.gone.iter().any(|g| r.starts_with(g))) {
            return Some("is the file you chose");
        }
        None
    }

    /// The verified copies that will be left, or the reason it's locked.
    pub fn copies(&self, kind: u8, size: u64, hash: &Hash) -> Result<Result<Vec<Copy>, String>> {
        let mut good: Vec<Copy> = Vec::new();
        let mut why: Vec<(i64, String)> = Vec::new();
        for e in self.cat.same_contents(kind, size, hash)? {
            let Some(d) = self.drives.get(&e.drive) else {
                continue;
            };
            if d.role != Role::Backup {
                continue;
            }
            let path = join(&self.cat.folder_of(e.id)?, &e.name);
            let key = path_key(&path);
            if self
                .going
                .iter()
                .any(|(g, p)| *g == e.drive && within(&key, p))
            {
                continue;
            }
            let bad = if self.sick.contains(&d.id) {
                Some(format!("{} has shown errors", d.name))
            } else if d.label_id.is_empty() {
                Some(format!("{} has no label yet", d.name))
            } else if d.disk.is_empty() {
                Some(format!("{} isn't a drive DITTO can identify", d.name))
            } else if e.checked == crate::catalog::UNREAD {
                Some(format!("the copy on {} is waiting to be verified", d.name))
            } else if e.checked <= 0 {
                Some(format!("the copy on {} hasn't been verified", d.name))
            } else if self.now - e.checked > MAX_AGE {
                Some(format!(
                    "the copy on {} was last verified on {}, over a year ago",
                    d.name,
                    crate::util::date(e.checked)
                ))
            } else {
                self.missing(&path, &e)
                    .map(|w| format!("the copy on {} {w}", d.name))
            };
            match bad {
                Some(b) => {
                    if !why.contains(&(e.drive, b.clone())) {
                        why.push((e.drive, b));
                    }
                }
                None => good.push(Copy {
                    drive: e.drive,
                    drive_name: d.name.clone(),
                    path,
                    entry: e,
                }),
            }
        }
        why.retain(|(d, _)| !good.iter().any(|g| g.drive == *d));
        good.sort_by_cached_key(|c| crate::catalog::natural(&c.drive_name));
        let two = good.iter().any(|a| {
            good.iter()
                .any(|b| !self.drives[&a.drive].same_disk(&self.drives[&b.drive]))
        });
        if two {
            return Ok(Ok(good));
        }
        const LATER: &str = " is waiting to be verified";
        if good.is_empty() && !why.is_empty() && why.iter().all(|(_, w)| w.ends_with(LATER)) {
            let on: Vec<&str> = why
                .iter()
                .filter_map(|(d, _)| Some(self.drives.get(d)?.name.as_str()))
                .collect();
            return Ok(Err(format!(
                "Copied to {}, but waiting to be verified",
                on.join(" and ")
            )));
        }
        let mut names: Vec<&str> = good.iter().map(|c| c.drive_name.as_str()).collect();
        names.dedup();
        let mut t = match names.len() {
            0 if why.is_empty() => "Not backed up".to_string(),
            0 => "No verified copy".to_string(),
            1 => format!("Only 1 verified copy, on {}", names[0]),
            _ => format!("{} are on the same physical disk", names.join(" and ")),
        };
        for (_, w) in &why {
            t += "; ";
            t += w;
        }
        Ok(Err(t))
    }

    pub fn drive(&self, id: i64) -> Option<&Drive> {
        self.drives.get(&id)
    }
}

impl Catalog {
    /// Files or sequences with exactly these contents, on any drive.
    pub fn same_contents(&self, kind: u8, size: u64, hash: &Hash) -> Result<Vec<Entry>> {
        self.entries_where(
            "e.hash=?1 AND e.size=?2 AND e.kind=?3",
            params![&hash[..], size as i64, kind],
        )
    }

    pub fn entry_at(&self, drive: i64, path: &str) -> Result<Option<Entry>> {
        let mut at: Option<Entry> = None;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let want = path_key(part);
            let parent = at.as_ref().map(|e| e.id);
            at = self
                .children(drive, parent)?
                .into_iter()
                .find(|e| path_key(&e.name) == want);
            if at.is_none() {
                return Ok(None);
            }
        }
        Ok(at)
    }

    /// Everything at or under a path, with paths from the top of the drive.
    pub fn tree(&self, drive: i64, path: &str) -> Result<Vec<(Entry, String)>> {
        let Some(top) = self.entry_at(drive, path)? else {
            return Ok(vec![]);
        };
        let mut out = Vec::new();
        let mut todo = vec![(top, path.to_string())];
        while let Some((e, p)) = todo.pop() {
            if e.kind == DIR {
                for c in self.children(drive, Some(e.id))? {
                    let cp = join(&p, &c.name);
                    todo.push((c, cp));
                }
            }
            out.push((e, p));
        }
        out.sort_by(|a, b| a.1.cmp(&b.1));
        Ok(out)
    }

    /// Takes something out of the index, so it can't be counted as a copy from this moment on.
    pub fn forget_path(&mut self, drive: i64, path: &str) -> Result<()> {
        let ids: Vec<i64> = self
            .tree(drive, path)?
            .into_iter()
            .map(|(e, _)| e.id)
            .collect();
        let above: Vec<i64> = match self.entry_at(drive, path)? {
            Some(e) => self.ancestors(e.id)?.into_iter().map(|e| e.id).collect(),
            None => vec![],
        };
        let key = path_key(path);
        let tx = self.db.transaction()?;
        for id in ids {
            tx.execute("DELETE FROM entries WHERE id=?1", [id])?;
        }
        for id in above {
            // The folder isn't what it was, so its fingerprint no longer stands.
            tx.execute(
                "UPDATE entries SET hash=NULL, sig=NULL, content=NULL WHERE id=?1",
                [id],
            )?;
        }
        tx.execute(
            "DELETE FROM read_files WHERE drive=?1 AND (path=?2 OR substr(path,1,length(?2)+1)=?2||'/')",
            params![drive, key],
        )?;
        tx.commit()?;
        Ok(())
    }

    // ----- labels ---------------------------------------------------------------------------

    /// Records that this disk now carries this drive's label. If the disk carried another
    /// drive's label before, that drive's checks are cleared: they may have been made on this
    /// very disk, and one disk must never count as two.
    pub fn set_label(&mut self, drive: i64, label: &Label, disk: &str, before: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        for clear in ["entries", "read_files"] {
            tx.execute(
                &format!(
                    "UPDATE {clear} SET checked=MIN(checked,0) WHERE drive IN
                        (SELECT id FROM drives WHERE label_id=?1 AND label_id<>'')"
                ),
                [before],
            )?;
        }
        // A new label also starts this drive's checks afresh.
        tx.execute(
            "UPDATE entries SET checked=MIN(checked,0) WHERE drive=?1",
            [drive],
        )?;
        tx.execute(
            "UPDATE read_files SET checked=MIN(checked,0) WHERE drive=?1",
            [drive],
        )?;
        tx.execute(
            "UPDATE drives SET label_id=?2, disk=?3 WHERE id=?1",
            params![drive, label.id, disk],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_role(&self, drive: i64, role: Role) -> Result<()> {
        self.db.execute(
            "UPDATE drives SET role=?2 WHERE id=?1",
            params![drive, role.key()],
        )?;
        Ok(())
    }

    // ----- files read in full ---------------------------------------------------------------

    /// Remembers files that were just read from start to end. `drive` 0 is for files that aren't
    /// on an indexed drive; their path is the full path on this computer.
    pub fn save_read_files(&mut self, drive: i64, v: &[ReadFile]) -> Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut st =
                tx.prepare("INSERT OR REPLACE INTO read_files VALUES(?1,?2,?3,?4,?5,?6)")?;
            for f in v {
                st.execute(params![
                    drive,
                    path_key(&f.path),
                    f.size as i64,
                    f.mtime,
                    &f.hash[..],
                    f.checked
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// A copy was read and is what it should be, so its files count as checked too.
    pub fn mark_read(&self, drive: i64, path: &str, seq: Option<&Seq>, at: i64) -> Result<()> {
        let mut st = self
            .db
            .prepare_cached("UPDATE read_files SET checked=?3 WHERE drive=?1 AND path=?2")?;
        match seq {
            None => {
                st.execute(params![drive, path_key(path), at])?;
            }
            Some(q) => {
                let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
                for n in q.first..=q.last {
                    if let Some(f) = q.frame_name(name, n) {
                        st.execute(params![drive, path_key(&join(folder, &f)), at])?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Takes single files out of the index, all at once.
    pub fn forget_files(&mut self, drive: i64, top: &str, gone: &HashSet<String>) -> Result<()> {
        let mut ids = Vec::new();
        let mut dirs = Vec::new();
        for (e, p) in self.tree(drive, top)? {
            if e.kind == DIR {
                dirs.push(e.id);
            } else if gone.contains(&path_key(&p)) {
                ids.push(e.id);
                self.forget_read(drive, &p, e.seq.as_ref())?;
            }
        }
        if let Some(e) = self.entry_at(drive, top)? {
            dirs.extend(self.ancestors(e.id)?.into_iter().map(|e| e.id));
        }
        let tx = self.db.transaction()?;
        for id in ids {
            tx.execute("DELETE FROM entries WHERE id=?1", [id])?;
        }
        for id in dirs {
            tx.execute(
                "UPDATE entries SET hash=NULL, sig=NULL, content=NULL WHERE id=?1",
                [id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// What was read earlier no longer describes this file.
    pub fn forget_read(&self, drive: i64, path: &str, seq: Option<&Seq>) -> Result<()> {
        let mut st = self
            .db
            .prepare_cached("DELETE FROM read_files WHERE drive=?1 AND path=?2")?;
        match seq {
            None => {
                st.execute(params![drive, path_key(path)])?;
            }
            Some(q) => {
                let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
                for n in q.first..=q.last {
                    if let Some(f) = q.frame_name(name, n) {
                        st.execute(params![drive, path_key(&join(folder, &f))])?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn read_file(&self, drive: i64, path: &str) -> Result<Option<ReadFile>> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT path,size,mtime,hash,checked FROM read_files WHERE drive=?1 AND path=?2",
            )?
            .query_row(params![drive, path_key(path)], read_row)
            .optional()?)
    }

    fn read_files(&self, drive: i64) -> Result<HashMap<String, ReadFile>> {
        let mut st = self
            .db
            .prepare("SELECT path,size,mtime,hash,checked FROM read_files WHERE drive=?1")?;
        let v = st
            .query_map([drive], read_row)?
            .map(|r| r.map(|f| (f.path.clone(), f)))
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// Gives scanned files the fingerprints recorded while they were copied.
    pub fn apply_read_files(&mut self, drive: i64) -> Result<()> {
        let known = self.read_files(drive)?;
        if known.is_empty() {
            return Ok(());
        }
        let fits = |f: &ReadFile, size: u64, mtime: i64| {
            f.size == size && crate::catalog::same_time(f.mtime, mtime)
        };
        let mut set: Vec<(i64, Hash, i64)> = Vec::new();
        for (e, path) in self.paths(drive)? {
            let new = if e.kind == FILE {
                known
                    .get(&path_key(&path))
                    .filter(|f| fits(f, e.size, e.mtime))
                    .map(|f| (f.hash, f.checked))
            } else if e.kind == SEQUENCE {
                let Some(seq) = &e.seq else { continue };
                let folder = &path[..path.len() - e.name.len()];
                let mut h = crate::fingerprint::Frames::default();
                let (mut frames, mut size, mut newest, mut oldest) = (0, 0, 0, i64::MAX);
                for n in seq.first..=seq.last {
                    let Some(name) = seq.frame_name(&e.name, n) else {
                        break;
                    };
                    if let Some(f) = known.get(&path_key(&format!("{folder}{name}"))) {
                        h.add(n, &f.hash);
                        frames += 1;
                        size += f.size;
                        newest = newest.max(f.mtime);
                        oldest = oldest.min(f.checked);
                    }
                }
                (frames == e.files && size == e.size && crate::catalog::same_time(newest, e.mtime))
                    .then(|| (h.finish(), oldest))
            } else {
                None
            };
            if let Some((hash, checked)) = new {
                // Copying always records its read after any earlier check, so on a tie it's newer.
                if e.hash.is_none()
                    || checked >= e.checked
                    || (checked == crate::catalog::UNREAD && e.hash != Some(hash))
                {
                    set.push((e.id, hash, checked));
                }
            }
        }
        let tx = self.db.transaction()?;
        {
            let mut st = tx.prepare("UPDATE entries SET hash=?2, checked=?3 WHERE id=?1")?;
            for (id, h, c) in &set {
                st.execute(params![id, &h[..], c])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // ----- records --------------------------------------------------------------------------

    pub fn log(&self, what: &str, detail: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO log VALUES(?1,?2,?3)",
            params![now(), what, detail],
        )?;
        Ok(())
    }

    /// When something was last done to this. `start`: how its detail starts.
    pub fn last_log(&self, what: &str, start: &str) -> Result<Option<i64>> {
        Ok(self.db.query_row(
            "SELECT max(at) FROM log WHERE what=?1 AND substr(detail,1,length(?2))=?2",
            params![what, start],
            |r| r.get(0),
        )?)
    }

    /// Newest first: (when, what, detail).
    pub fn log_entries(&self, limit: usize) -> Result<Vec<(i64, String, String)>> {
        let mut st = self
            .db
            .prepare("SELECT at,what,detail FROM log ORDER BY rowid DESC LIMIT ?1")?;
        let v = st
            .query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }
}

fn read_row(r: &rusqlite::Row) -> rusqlite::Result<ReadFile> {
    let h: Vec<u8> = r.get(3)?;
    Ok(ReadFile {
        path: r.get(0)?,
        size: r.get::<_, i64>(1)? as u64,
        mtime: r.get(2)?,
        hash: h.try_into().unwrap_or([0; 16]),
        checked: r.get(4)?,
    })
}

/// Every file of a file or sequence, on disk.
pub fn files_of(top: &Path, path: &str, kind: u8, seq: Option<&Seq>) -> Vec<PathBuf> {
    let p = if path.is_empty() {
        top.to_path_buf()
    } else {
        top.join(path)
    };
    match (kind, seq) {
        (SEQUENCE, Some(q)) => {
            let name = path.rsplit('/').next().unwrap_or(path);
            (q.first..=q.last)
                .filter_map(|n| q.frame_name(name, n))
                .map(|n| p.with_file_name(n))
                .filter(|p| std::fs::symlink_metadata(p).is_ok())
                .collect()
        }
        _ => vec![p],
    }
}

/// The labelled drive something is on, found by looking for the label file above it. Works
/// whatever path leads there.
pub fn labelled_above(cat: &Catalog, path: &Path) -> Result<Option<i64>> {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let drives = cat.drives()?;
    for p in [real.as_path(), path] {
        for up in p.ancestors().skip(1) {
            if let Some(l) = crate::disk::read_label(up) {
                if let Some(d) = drives.iter().find(|d| d.label_id == l.id) {
                    return Ok(Some(d.id));
                }
            }
        }
    }
    Ok(None)
}

/// Which indexed drive a path on this computer is on, and its path from the top of that drive.
pub fn locate(mounted: &[(i64, Volume)], path: &Path) -> Option<(i64, String)> {
    let real = std::fs::canonicalize(path).ok();
    mounted
        .iter()
        .filter_map(|(id, v)| {
            let rel = path
                .strip_prefix(&v.mount)
                .map(relative)
                .ok()
                // The same place by another path, such as a shortcut or other capitals.
                .or_else(|| {
                    let m = std::fs::canonicalize(&v.mount).ok()?;
                    real.as_ref()?.strip_prefix(m).ok().map(relative)
                })?;
            Some((v.mount.as_os_str().len(), *id, rel))
        })
        .max_by_key(|(n, ..)| *n)
        .map(|(_, id, rel)| (id, rel))
}

/// A path inside a drive, written with "/" on every system.
pub fn relative(p: &Path) -> String {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Labels a disk, after making sure it isn't already labelled as something else unless
/// `replace` says so. Returns the label.
pub fn label_disk(cat: &mut Catalog, drive: i64, vol: &Volume, replace: bool) -> Result<Label> {
    if vol.disk.is_empty() {
        bail!(
            "{} isn't a drive DITTO can identify, so it can't be labelled",
            vol.label
        );
    }
    let d = cat
        .drives()?
        .into_iter()
        .find(|d| d.id == drive)
        .context("That drive isn't in the index")?;
    let on_disk = crate::disk::read_label(&vol.mount);
    if let Some(l) = &on_disk {
        if l.id == d.label_id {
            return Ok(l.clone());
        }
        if !replace {
            bail!("This disk already has the label \"{}\"", l.name);
        }
    }
    let label = Label {
        id: crate::disk::new_id(),
        name: d.name.clone(),
    };
    crate::disk::write_label(&vol.mount, &label)?;
    cat.set_label(
        drive,
        &label,
        &vol.disk,
        on_disk.as_ref().map(|l| l.id.as_str()).unwrap_or(""),
    )?;
    cat.log("Labelled", &d.name)?;
    Ok(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert!(within("a/b", "a"));
        assert!(within("a", "a"));
        assert!(within("a", ""));
        assert!(!within("ab", "a"));
        assert!(!within("a", "a/b"));
        assert_eq!(path_key("cafe\u{301}"), path_key("caf\u{e9}"));
        assert_eq!(relative(Path::new("a").join("b").as_path()), "a/b");
    }
}
