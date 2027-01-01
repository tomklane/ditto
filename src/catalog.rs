//! The index: one SQLite file on this computer. Drives can be browsed from it while unplugged.

use crate::scan::{join, Node, Scan, Seq, DIR, FILE, SEQUENCE};
use crate::sheet::ListedDrive;
use crate::util::{name_key, now, pair_key};
use crate::volumes::Volume;
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use xxhash_rust::xxh3::Xxh3;

pub type Hash = [u8; 16];
/// In place of the time of a check: this copy was written but never read back. Its fingerprint
/// is the original's, so it says what the copy should be, not what it is.
pub const UNREAD: i64 = -1;
const SCHEMA: i32 = 5;
/// Files smaller than this aren't listed as duplicates.
pub const MIN_DUPLICATE: u64 = 1_000_000;

#[derive(Clone, Debug, Default)]
pub struct Drive {
    pub id: i64,
    pub name: String,
    pub label: String,
    pub ids: Vec<String>,
    pub fs: String,
    pub total: u64,
    pub free: u64,
    /// Where the disk is kept.
    pub location: String,
    pub notes: String,
    /// 0 = never scanned (known from a list only).
    pub scanned: i64,
    pub files: u64,
    pub size: u64,
    /// Bytes that have a fingerprint.
    pub hashed: u64,
    pub problems: u64,
    pub listed: u64,
    /// The ID in the label file DITTO wrote on the disk. Empty until it's labelled.
    pub label_id: String,
    /// The physical drive it was last seen on.
    pub disk: String,
    pub role: Role,
    /// Bytes read in full and checked, on a labelled disk.
    pub checked: u64,
    /// The check now under way covers everything not checked since this moment.
    pub check_from: i64,
}

/// What a drive is for. Only backup drives count towards "2 copies".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Backup,
    Work,
    Finals,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Backup, Role::Work, Role::Finals];
    pub fn key(self) -> &'static str {
        match self {
            Role::Backup => "backup",
            Role::Work => "work",
            Role::Finals => "finals",
        }
    }
    pub fn from_key(s: &str) -> Role {
        Role::ALL
            .into_iter()
            .find(|r| r.key() == s)
            .unwrap_or_default()
    }
    pub fn label(self) -> &'static str {
        match self {
            Role::Backup => "Backups",
            Role::Work => "Work in progress",
            Role::Finals => "Finals",
        }
    }
}

impl Drive {
    /// Is this the disk that's plugged in? A label settles it; without one, a clone and its
    /// original can't be told apart.
    pub fn matches(&self, v: &Volume) -> bool {
        if !self.label_id.is_empty() || !v.label_id.is_empty() {
            return self.label_id == v.label_id;
        }
        if !v.id.is_empty() && self.ids.contains(&v.id) {
            return true;
        }
        // The same disk has a different ID on Mac and Windows; fall back to its name and size.
        let other_system = !self.ids.is_empty()
            && !v.id.is_empty()
            && !self
                .ids
                .iter()
                .any(|i| i[..4.min(i.len())] == v.id[..4.min(v.id.len())]);
        self.is_scanned()
            && other_system
            && v.total > 0
            && self.label.eq_ignore_ascii_case(&v.label)
            && self.total.abs_diff(v.total) < v.total / 500
    }

    /// Two volumes on one physical drive. A cloned pair has the same volume ID on both disks, so
    /// that isn't mistaken for two partitions.
    pub fn same_disk(&self, other: &Drive) -> bool {
        self.id == other.id
            || (self.disk == other.disk && !self.ids.iter().any(|i| other.ids.contains(i)))
    }

    pub fn is_scanned(&self) -> bool {
        self.scanned > 0
    }
    pub fn fingerprinted(&self) -> f32 {
        if self.size == 0 {
            0.0
        } else {
            (self.hashed as f64 / self.size as f64) as f32
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: i64,
    pub drive: i64,
    pub parent: Option<i64>,
    pub name: String,
    pub kind: u8,
    pub size: u64,
    pub mtime: i64,
    pub files: u64,
    pub seq: Option<Seq>,
    pub incomplete: bool,
    pub sig: Option<Hash>,
    pub hash: Option<Hash>,
    /// When it was last read in full on a labelled disk. 0 = never.
    pub checked: i64,
    /// For folders: the same for the same files, however they're arranged.
    pub content: Option<Hash>,
}

#[derive(Clone, Debug)]
pub struct Found {
    pub entry: Entry,
    pub drive_name: String,
    /// The folder it's in.
    pub folder: String,
    /// What it was called before its project was reorganized, when that's why it was found.
    pub was: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    pub added: u64,
    pub removed: u64,
    pub changed: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Copies {
    NotScanned,
    NotChecked,
    Checked(usize),
}

impl Copies {
    pub fn label(&self) -> String {
        match self {
            Copies::NotScanned => "Not scanned".into(),
            Copies::NotChecked => "Not checked".into(),
            Copies::Checked(0) => "Not backed up".into(),
            Copies::Checked(1) => "1 copy".into(),
            Copies::Checked(n) => format!("{n} copies"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Place {
    pub drive: i64,
    pub drive_name: String,
    /// None when it's only on the imported list.
    pub entry: Option<Entry>,
    pub name: String,
    pub role: Role,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub title: String,
    pub places: Vec<Place>,
    pub copies: Copies,
    /// Same name, but the contents aren't the same everywhere.
    pub differs: bool,
}

#[derive(Clone, Debug)]
pub struct Duplicate {
    pub name: String,
    pub kind: u8,
    pub size: u64,
    pub files: u64,
    /// Space taken by the extra copies.
    pub wasted: u64,
    /// Contents compared (fingerprints match), not just names and sizes.
    pub confirmed: bool,
    pub places: Vec<Found>,
}

#[derive(Clone, Debug)]
pub struct Todo {
    pub id: i64,
    pub folder: String,
    pub name: String,
    pub kind: u8,
    pub size: u64,
    pub files: u64,
    pub seq: Option<Seq>,
    pub hash: Option<Hash>,
    pub checked: i64,
}

/// What a person decided about folders in the plan for the archive.
const UPGRADE_5: &str = "
    CREATE TABLE choices(
        place TEXT NOT NULL, path TEXT NOT NULL, what TEXT NOT NULL, value TEXT NOT NULL,
        PRIMARY KEY(place, path, what)) WITHOUT ROWID;
    PRAGMA user_version = 5;";

/// Projects in Resolve's libraries, and the folder each one belongs to.
const UPGRADE_4: &str = "
    CREATE TABLE resolve_projects(
        library TEXT NOT NULL, key TEXT NOT NULL, name TEXT NOT NULL,
        changed INTEGER NOT NULL DEFAULT 0, folder TEXT NOT NULL DEFAULT '',
        archived INTEGER NOT NULL DEFAULT 0, verified INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY(library, key)) WITHOUT ROWID;
    PRAGMA user_version = 4;";

/// `content` is the same for two folders with the same files, however they're arranged.
const UPGRADE_3: &str = "
    ALTER TABLE entries ADD COLUMN content BLOB;
    CREATE INDEX entries_content ON entries(content) WHERE content IS NOT NULL;
    PRAGMA user_version = 3;";

const UPGRADE_2: &str = "
    ALTER TABLE drives ADD COLUMN label_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE drives ADD COLUMN disk TEXT NOT NULL DEFAULT '';
    ALTER TABLE drives ADD COLUMN role TEXT NOT NULL DEFAULT 'backup';
    ALTER TABLE drives ADD COLUMN check_from INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE entries ADD COLUMN checked INTEGER NOT NULL DEFAULT 0;
    CREATE TABLE read_files(
        drive INTEGER NOT NULL, path TEXT NOT NULL, size INTEGER NOT NULL,
        mtime INTEGER NOT NULL, hash BLOB NOT NULL, checked INTEGER NOT NULL,
        PRIMARY KEY(drive, path)) WITHOUT ROWID;
    CREATE TABLE runs(
        id INTEGER PRIMARY KEY, at INTEGER NOT NULL, name TEXT NOT NULL, source TEXT NOT NULL,
        drives TEXT NOT NULL, files INTEGER NOT NULL, size INTEGER NOT NULL,
        problems INTEGER NOT NULL);
    CREATE TABLE holds(
        id TEXT PRIMARY KEY, at INTEGER NOT NULL, drive INTEGER NOT NULL, base TEXT NOT NULL,
        original TEXT NOT NULL, name TEXT NOT NULL, size INTEGER NOT NULL,
        files INTEGER NOT NULL);
    CREATE TABLE moves(
        id INTEGER PRIMARY KEY, reorg TEXT NOT NULL, drive INTEGER NOT NULL, at INTEGER NOT NULL,
        old TEXT NOT NULL, new TEXT NOT NULL, undone INTEGER NOT NULL DEFAULT 0);
    CREATE TABLE reorgs(
        id TEXT PRIMARY KEY, at INTEGER NOT NULL, project TEXT NOT NULL, plan TEXT NOT NULL,
        undone INTEGER NOT NULL DEFAULT 0);
    CREATE TABLE log(at INTEGER NOT NULL, what TEXT NOT NULL, detail TEXT NOT NULL);
    UPDATE drives SET role='work' WHERE ids LIKE 'folder:%';
    PRAGMA user_version = 2;";

pub struct Catalog {
    pub(crate) db: Connection,
    path: PathBuf,
}

fn blob16(v: Option<Vec<u8>>) -> Option<Hash> {
    v.and_then(|b| b.try_into().ok())
}

const ENTRY: &str =
    "e.id,e.drive,e.parent,e.name,e.kind,e.size,e.mtime,e.files,e.seq,e.incomplete,e.sig,e.hash,e.checked,e.content";

fn entry(r: &Row) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: r.get(0)?,
        drive: r.get(1)?,
        parent: r.get(2)?,
        name: r.get(3)?,
        kind: r.get(4)?,
        size: r.get::<_, i64>(5)? as u64,
        mtime: r.get(6)?,
        files: r.get::<_, i64>(7)? as u64,
        seq: r.get::<_, Option<String>>(8)?.and_then(|s| Seq::decode(&s)),
        incomplete: r.get(9)?,
        sig: blob16(r.get(10)?),
        hash: blob16(r.get(11)?),
        checked: r.get(12)?,
        content: blob16(r.get(13)?),
    })
}

/// Same moment, allowing for exFAT drives that shift by whole hours between Mac and Windows.
pub fn same_time(a: i64, b: i64) -> bool {
    let d = (a - b).abs();
    d <= 2 || (d <= 14 * 3600 && (d % 1800 <= 2 || d % 1800 >= 1798))
}

impl Catalog {
    pub fn default_path() -> PathBuf {
        crate::util::data_dir().join("catalog.db")
    }

    pub fn open(path: &Path) -> Result<Catalog> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).with_context(|| format!("Can't create {}", d.display()))?;
        }
        let db = Connection::open(path).context("Can't open the catalog")?;
        db.busy_timeout(std::time::Duration::from_secs(30))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        let v: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v > SCHEMA {
            bail!("This catalog was made by a newer version of DITTO. Update the app to open it.");
        }
        if v == 0 {
            db.execute_batch(
                "BEGIN;
                CREATE TABLE drives(
                    id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE,
                    label TEXT NOT NULL DEFAULT '', ids TEXT NOT NULL DEFAULT '',
                    fs TEXT NOT NULL DEFAULT '', total INTEGER NOT NULL DEFAULT 0,
                    free INTEGER NOT NULL DEFAULT 0, location TEXT NOT NULL DEFAULT '',
                    notes TEXT NOT NULL DEFAULT '', scanned INTEGER NOT NULL DEFAULT 0,
                    files INTEGER NOT NULL DEFAULT 0, size INTEGER NOT NULL DEFAULT 0);
                CREATE TABLE entries(
                    id INTEGER PRIMARY KEY, drive INTEGER NOT NULL, parent INTEGER,
                    name TEXT NOT NULL, kind INTEGER NOT NULL, size INTEGER NOT NULL,
                    mtime INTEGER NOT NULL, files INTEGER NOT NULL, seq TEXT,
                    incomplete INTEGER NOT NULL, sig BLOB, hash BLOB);
                CREATE INDEX entries_parent ON entries(drive, parent);
                CREATE INDEX entries_hash ON entries(hash) WHERE hash IS NOT NULL;
                CREATE INDEX entries_sig ON entries(sig) WHERE sig IS NOT NULL;
                CREATE TABLE listed(drive INTEGER NOT NULL, name TEXT NOT NULL);
                CREATE TABLE problems(drive INTEGER NOT NULL, kind TEXT NOT NULL,
                    path TEXT NOT NULL, message TEXT NOT NULL);
                CREATE TABLE scans(id INTEGER PRIMARY KEY, drive INTEGER NOT NULL,
                    at INTEGER NOT NULL, added INTEGER NOT NULL, removed INTEGER NOT NULL,
                    changed INTEGER NOT NULL);
                CREATE TABLE changes(scan INTEGER NOT NULL, drive INTEGER NOT NULL,
                    what TEXT NOT NULL, path TEXT NOT NULL, size INTEGER NOT NULL);
                PRAGMA user_version = 1;
                COMMIT;",
            )?;
        }
        let cat = Catalog {
            db,
            path: path.to_path_buf(),
        };
        let mut cat = cat;
        if v < SCHEMA {
            if v > 0 {
                cat.backup()?;
            }
            // Another window may be doing the same upgrade; the lock makes one of them wait.
            cat.db.execute_batch("BEGIN IMMEDIATE")?;
            let v: i32 = cat.db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            let steps = [
                (2, UPGRADE_2),
                (3, UPGRADE_3),
                (4, UPGRADE_4),
                (5, UPGRADE_5),
            ];
            let r = steps
                .iter()
                .filter(|(n, _)| v < *n)
                .try_for_each(|(_, sql)| cat.db.execute_batch(sql));
            cat.db
                .execute_batch(if r.is_ok() { "COMMIT" } else { "ROLLBACK" })?;
            r?;
            for d in cat.drives()? {
                cat.refresh_folder_hashes(d.id)?;
            }
        }
        Ok(cat)
    }

    /// Opens the catalog so that nothing in it can be changed.
    pub fn open_read_only(path: &Path) -> Result<Catalog> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .context("Open DITTO once first, so there's an index to read")?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        let v: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v != SCHEMA {
            bail!("Open the DITTO app once, then try again");
        }
        Ok(Catalog {
            db,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Copies the catalog to `backups/`, keeping the newest five.
    pub fn backup(&self) -> Result<PathBuf> {
        let dir = self
            .path
            .parent()
            .context("No catalog folder")?
            .join("backups");
        std::fs::create_dir_all(&dir)?;
        let dest = dir.join(format!(
            "catalog-{}.db",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        ));
        if !dest.exists() {
            self.db
                .execute("VACUUM INTO ?1", [dest.to_string_lossy()])?;
        }
        let mut old: Vec<PathBuf> = std::fs::read_dir(&dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("catalog-"))
                    .unwrap_or(false)
            })
            .collect();
        old.sort();
        while old.len() > 5 {
            let _ = std::fs::remove_file(old.remove(0));
        }
        Ok(dest)
    }

    // ----- drives ---------------------------------------------------------------------------

    pub fn drives(&self) -> Result<Vec<Drive>> {
        let mut st = self.db.prepare(
            "SELECT d.id,d.name,d.label,d.ids,d.fs,d.total,d.free,d.location,d.notes,d.scanned,d.files,d.size,
                (SELECT COALESCE(SUM(size),0) FROM entries WHERE drive=d.id AND hash IS NOT NULL AND checked>=0 AND kind IN (1,2)),
                (SELECT COUNT(*) FROM problems WHERE drive=d.id),
                (SELECT COUNT(*) FROM listed WHERE drive=d.id),
                d.label_id,d.disk,d.role,d.check_from,
                (SELECT COALESCE(SUM(size),0) FROM entries WHERE drive=d.id AND checked>0 AND kind IN (1,2))
             FROM drives d",
        )?;
        let mut v: Vec<Drive> = st
            .query_map([], |r| {
                Ok(Drive {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    label: r.get(2)?,
                    ids: r
                        .get::<_, String>(3)?
                        .split('\n')
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect(),
                    fs: r.get(4)?,
                    total: r.get::<_, i64>(5)? as u64,
                    free: r.get::<_, i64>(6)? as u64,
                    location: r.get(7)?,
                    notes: r.get(8)?,
                    scanned: r.get(9)?,
                    files: r.get::<_, i64>(10)? as u64,
                    size: r.get::<_, i64>(11)? as u64,
                    hashed: r.get::<_, i64>(12)? as u64,
                    problems: r.get::<_, i64>(13)? as u64,
                    listed: r.get::<_, i64>(14)? as u64,
                    label_id: r.get(15)?,
                    disk: r.get(16)?,
                    role: Role::from_key(&r.get::<_, String>(17)?),
                    check_from: r.get(18)?,
                    checked: r.get::<_, i64>(19)? as u64,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        v.sort_by_key(|d| natural(&d.name));
        Ok(v)
    }

    pub fn drive_named(&self, name: &str) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row("SELECT id FROM drives WHERE name=?1", [name.trim()], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn ensure_drive(&self, name: &str) -> Result<i64> {
        let name = name.trim();
        if name.is_empty() {
            bail!("Give the drive a name");
        }
        if let Some(id) = self.drive_named(name)? {
            return Ok(id);
        }
        self.db
            .execute("INSERT INTO drives(name) VALUES(?1)", [name])?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn edit_drive(&self, id: i64, name: &str, location: &str, notes: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("Give the drive a name");
        }
        if let Some(other) = self.drive_named(name)? {
            if other != id {
                bail!("Another drive is already called {name}");
            }
        }
        self.db.execute(
            "UPDATE drives SET name=?2, location=?3, notes=?4 WHERE id=?1",
            params![id, name, location.trim(), notes.trim()],
        )?;
        Ok(())
    }

    /// Removes a drive from the index. The disk itself isn't touched.
    /// The disk was erased. The drive stays in the list, with nothing on it and no label.
    pub fn emptied(&mut self, id: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        for t in [
            "entries",
            "listed",
            "problems",
            "scans",
            "changes",
            "read_files",
        ] {
            tx.execute(&format!("DELETE FROM {t} WHERE drive=?1"), [id])?;
        }
        tx.execute(
            "UPDATE drives SET label_id='', disk='', ids='', scanned=0, files=0, size=0,
                check_from=0 WHERE id=?1",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn forget_drive(&mut self, id: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        for t in [
            "entries",
            "listed",
            "problems",
            "scans",
            "changes",
            "read_files",
        ] {
            tx.execute(&format!("DELETE FROM {t} WHERE drive=?1"), [id])?;
        }
        tx.execute("DELETE FROM drives WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    // ----- scans ----------------------------------------------------------------------------

    /// Paths of everything on a drive: id → path.
    pub fn paths(&self, drive: i64) -> Result<Vec<(Entry, String)>> {
        let mut st = self.db.prepare(&format!(
            "SELECT {ENTRY} FROM entries e WHERE e.drive=?1 ORDER BY e.id"
        ))?;
        let mut folders: HashMap<i64, String> = HashMap::new();
        let mut out = Vec::new();
        for e in st.query_map([drive], entry)? {
            let e = e?;
            let path = match e.parent {
                Some(p) => join(folders.get(&p).map(String::as_str).unwrap_or(""), &e.name),
                None => e.name.clone(),
            };
            if e.kind == DIR {
                folders.insert(e.id, path.clone());
            }
            out.push((e, path));
        }
        Ok(out)
    }

    /// Replaces a drive's index with a new scan, in one step: it either all happens or nothing
    /// changes. Fingerprints of files that haven't changed are kept.
    pub fn save_scan(&mut self, drive: i64, vol: &Volume, scan: &Scan) -> Result<Changes> {
        struct Old {
            size: u64,
            mtime: i64,
            files: u64,
            kind: u8,
            hash: Option<Hash>,
            checked: i64,
            seen: bool,
        }
        let first = self
            .db
            .query_row("SELECT scanned FROM drives WHERE id=?1", [drive], |r| {
                r.get::<_, i64>(0)
            })?
            == 0;
        let mut old: HashMap<String, Old> = HashMap::new();
        for (e, path) in self.paths(drive)? {
            if e.kind == FILE || e.kind == SEQUENCE {
                old.insert(
                    path,
                    Old {
                        size: e.size,
                        mtime: e.mtime,
                        files: e.files,
                        kind: e.kind,
                        hash: e.hash,
                        checked: e.checked,
                        seen: false,
                    },
                );
            }
        }
        let mut ch = Changes::default();
        let mut log: Vec<(&str, String, u64)> = Vec::new();
        let tx = self.db.transaction()?;
        if vol.id.starts_with("folder:") || vol.system {
            // Not a disk that can hold a backup.
            tx.execute(
                "UPDATE drives SET role='work' WHERE id=?1 AND scanned=0",
                [drive],
            )?;
        }
        tx.execute("DELETE FROM entries WHERE drive=?1", [drive])?;
        let base: i64 = tx.query_row("SELECT COALESCE(MAX(id),0)+1 FROM entries", [], |r| {
            r.get(0)
        })?;
        {
            let mut ins = tx.prepare(
                "INSERT INTO entries(id,drive,parent,name,kind,size,mtime,files,seq,incomplete,sig,hash,checked)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            )?;
            let mut paths: Vec<Option<String>> = vec![None; scan.nodes.len()];
            for (i, n) in scan.nodes.iter().enumerate() {
                let path = match n.parent {
                    Some(p) => join(paths[p].as_deref().unwrap_or(""), &n.name),
                    None => n.name.clone(),
                };
                let mut hash = None;
                let mut checked = 0;
                if n.kind == FILE || n.kind == SEQUENCE {
                    match old.get_mut(&path) {
                        Some(o) => {
                            o.seen = true;
                            if o.size == n.size
                                && o.files == n.files
                                && o.kind == n.kind
                                && same_time(o.mtime, n.mtime)
                            {
                                hash = o.hash;
                                checked = o.checked;
                            } else {
                                ch.changed += 1;
                                log.push(("changed", path.clone(), n.size));
                            }
                        }
                        None => {
                            ch.added += 1;
                            if !first {
                                log.push(("added", path.clone(), n.size));
                            }
                        }
                    }
                }
                insert(&mut ins, base, drive, i, n, hash, checked)?;
                if n.kind == DIR {
                    paths[i] = Some(path);
                }
            }
        }
        for (path, o) in &old {
            if !o.seen {
                ch.removed += 1;
                log.push(("missing", path.clone(), o.size));
            }
        }
        let ids: String =
            tx.query_row("SELECT ids FROM drives WHERE id=?1", [drive], |r| r.get(0))?;
        let mut ids: Vec<&str> = ids.split('\n').filter(|s| !s.is_empty()).collect();
        if !vol.id.is_empty() && !ids.contains(&vol.id.as_str()) {
            ids.push(&vol.id);
        }
        tx.execute(
            "UPDATE drives SET label=?2, ids=?3, fs=?4, total=?5, free=?6, scanned=?7, files=?8, size=?9 WHERE id=?1",
            params![
                drive,
                vol.label,
                ids.join("\n"),
                vol.fs,
                vol.total as i64,
                vol.free as i64,
                now(),
                scan.total_files as i64,
                scan.total_size as i64
            ],
        )?;
        if !vol.label_id.is_empty() {
            // A disk labelled on another computer keeps that label here.
            tx.execute(
                "UPDATE drives SET label_id=?2 WHERE id=?1 AND label_id=''",
                params![drive, vol.label_id],
            )?;
        }
        if !vol.disk.is_empty() {
            tx.execute(
                "UPDATE drives SET disk=?2 WHERE id=?1",
                params![drive, vol.disk],
            )?;
        }
        // What a check found stays on the report until the next check, and so does what the
        // drive or the system said about its health. Listing files says nothing about that.
        tx.execute(
            "DELETE FROM problems WHERE drive=?1 AND kind NOT IN ('check','health','status')",
            [drive],
        )?;
        {
            let mut p = tx.prepare("INSERT INTO problems VALUES(?1,'scan',?2,?3)")?;
            for (path, msg) in &scan.problems {
                p.execute(params![drive, path, msg])?;
            }
        }
        tx.execute(
            "INSERT INTO scans(drive,at,added,removed,changed) VALUES(?1,?2,?3,?4,?5)",
            params![
                drive,
                now(),
                ch.added as i64,
                ch.removed as i64,
                ch.changed as i64
            ],
        )?;
        let scan_id = tx.last_insert_rowid();
        tx.execute("DELETE FROM changes WHERE drive=?1", [drive])?;
        {
            log.sort();
            let mut c = tx.prepare("INSERT INTO changes VALUES(?1,?2,?3,?4,?5)")?;
            for (what, path, size) in &log {
                c.execute(params![scan_id, drive, what, path, *size as i64])?;
            }
        }
        tx.commit()?;
        self.apply_read_files(drive)?;
        self.refresh_folder_hashes(drive)?;
        Ok(ch)
    }

    /// What changed in the last scan: (what, path, size).
    pub fn last_changes(&self, drive: i64) -> Result<Vec<(String, String, u64)>> {
        let mut st = self.db.prepare(
            "SELECT what,path,size FROM changes WHERE drive=?1 ORDER BY what DESC, path LIMIT 5000",
        )?;
        let v = st
            .query_map([drive], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    pub fn problems(&self, drive: i64) -> Result<Vec<(String, String)>> {
        let mut st = self
            .db
            .prepare("SELECT path,message FROM problems WHERE drive=?1 ORDER BY path LIMIT 5000")?;
        let v = st
            .query_map([drive], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// Everything on a drive with exactly this name.
    pub fn entries_named(&self, drive: i64, name: &str) -> Result<Vec<Entry>> {
        self.entries_where("e.drive=?1 AND e.name=?2", params![drive, name])
    }

    /// Has this drive shown anything that means its copies can't be relied on? A file that
    /// couldn't be read or didn't match, or a drive or file list in trouble.
    pub fn is_sick(&self, drive: i64) -> Result<bool> {
        use crate::health::{HEALTH, SERIOUS, STATUS};
        if !self.problems_of(drive, "check")?.is_empty() {
            return Ok(true);
        }
        for k in [STATUS, HEALTH] {
            let v = self.problems_of(drive, k)?;
            if v.iter().any(|p| SERIOUS.contains(&p.1.as_str())) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn problems_of(&self, drive: i64, kind: &str) -> Result<Vec<(String, String)>> {
        let mut st = self.db.prepare(
            "SELECT path,message FROM problems WHERE drive=?1 AND kind=?2 ORDER BY path",
        )?;
        let v = st
            .query_map(params![drive, kind], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// The file couldn't be read, so an earlier check no longer stands.
    pub fn clear_check(&self, entry: i64) -> Result<()> {
        self.db.execute(
            "UPDATE entries SET checked=0, hash=NULL WHERE id=?1",
            [entry],
        )?;
        Ok(())
    }

    // ----- fingerprints ---------------------------------------------------------------------

    /// When the file in a folder that was checked longest ago was checked. 0 if one never was.
    pub fn oldest_check(&self, e: &Entry) -> Result<i64> {
        Ok(self.db.query_row(
            "WITH RECURSIVE t(id, kind, checked) AS (
                SELECT id, kind, checked FROM entries WHERE id=?1
                UNION ALL
                SELECT e.id, e.kind, e.checked FROM entries e JOIN t ON e.parent=t.id
                    WHERE e.drive=?2)
             SELECT COALESCE(MAX(MIN(checked),0),0) FROM t WHERE kind IN (1,2)",
            params![e.id, e.drive],
            |r| r.get(0),
        )?)
    }

    /// When the file on a drive that was checked longest ago was checked.
    pub fn oldest_on(&self, drive: i64) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT COALESCE(MIN(checked),0) FROM entries WHERE drive=?1 AND kind IN (1,2) AND checked>0",
            [drive],
            |r| r.get(0),
        )?)
    }

    /// Files on a drive that don't have a fingerprint yet.
    pub fn without_fingerprint(&self, drive: i64) -> Result<Vec<Todo>> {
        self.todo(drive, |e| e.hash.is_none())
    }

    /// Copies that were written but not read back yet.
    pub fn unread(&self, drive: i64) -> Result<Vec<Todo>> {
        self.todo(drive, |e| e.checked == UNREAD)
    }

    /// Files that haven't been read in full since `from`.
    pub fn not_checked_since(&self, drive: i64, from: i64) -> Result<Vec<Todo>> {
        self.todo(drive, |e| e.checked < from.max(1))
    }

    fn todo(&self, drive: i64, want: impl Fn(&Entry) -> bool) -> Result<Vec<Todo>> {
        Ok(self
            .paths(drive)?
            .into_iter()
            .filter(|(e, _)| (e.kind == FILE || e.kind == SEQUENCE) && want(e))
            .map(|(e, path)| Todo {
                id: e.id,
                folder: path[..path.len() - e.name.len()]
                    .trim_end_matches('/')
                    .to_string(),
                name: e.name,
                kind: e.kind,
                size: e.size,
                files: e.files,
                seq: e.seq,
                hash: e.hash,
                checked: e.checked,
            })
            .collect())
    }

    /// `checked` is the time of the read, or 0 when the disk has no label to prove which it is.
    pub fn save_fingerprints(&mut self, v: &[(i64, Hash)], checked: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut st = tx.prepare("UPDATE entries SET hash=?2, checked=?3 WHERE id=?1")?;
            for (id, h) in v {
                st.execute(params![id, &h[..], checked])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// (some files, every file) read in full since `from`.
    pub fn checked_since(&self, drive: i64, from: i64) -> Result<(bool, bool)> {
        let any = |cond: &str| -> Result<bool> {
            Ok(self.db.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM entries WHERE drive=?1 AND kind IN (1,2) AND checked{cond}?2)"
                ),
                params![drive, from],
                |r| r.get(0),
            )?)
        };
        Ok((any(">=")?, !any("<")?))
    }

    pub fn set_check_from(&self, drive: i64, from: i64) -> Result<()> {
        self.db.execute(
            "UPDATE drives SET check_from=?2 WHERE id=?1",
            params![drive, from],
        )?;
        Ok(())
    }

    /// Replaces the problems of one kind: "fingerprint" or "check".
    pub fn set_problems(&mut self, drive: i64, kind: &str, v: &[(String, String)]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "DELETE FROM problems WHERE drive=?1 AND kind=?2",
            params![drive, kind],
        )?;
        for (path, msg) in v {
            tx.execute(
                "INSERT INTO problems VALUES(?1,?2,?3,?4)",
                params![drive, kind, path, msg],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Gives a folder a fingerprint once everything inside it has one.
    pub fn refresh_folder_hashes(&mut self, drive: i64) -> Result<()> {
        type Child = (String, u8, u64, Hash);
        let mut kids: HashMap<i64, Option<(Vec<Child>, u128)>> = HashMap::new();
        let mut set: Vec<(i64, Option<Hash>, Option<Hash>)> = Vec::new();
        {
            let mut st = self.db.prepare(&format!(
                "SELECT {ENTRY} FROM entries e WHERE e.drive=?1 ORDER BY e.id DESC"
            ))?;
            // Children always have higher ids than their folder, so this goes from the bottom up.
            for e in st.query_map([drive], entry)? {
                let e = e?;
                // (fingerprint, sum over the files inside)
                let mine: Option<(Hash, u128)> = if e.kind == DIR {
                    let h = match (
                        e.incomplete,
                        kids.remove(&e.id)
                            .unwrap_or_else(|| Some(Default::default())),
                    ) {
                        (false, Some((mut v, sum))) => {
                            v.sort();
                            let mut h = Xxh3::new();
                            for (name, kind, size, hash) in &v {
                                h.update(&(name.len() as u64).to_le_bytes());
                                h.update(name.as_bytes());
                                h.update(&[*kind]);
                                h.update(&size.to_le_bytes());
                                h.update(hash);
                            }
                            Some((h.digest128().to_be_bytes(), sum))
                        }
                        _ => None,
                    };
                    let (hash, content) = (h.map(|h| h.0), h.map(|h| h.1.to_be_bytes()));
                    if hash != e.hash || content != e.content {
                        set.push((e.id, hash, content));
                    }
                    h
                } else {
                    let h = if e.checked == UNREAD {
                        // Nobody knows yet what's really in it.
                        None
                    } else if e.kind == FILE || e.kind == SEQUENCE {
                        e.hash
                    } else {
                        Some([0; 16])
                    };
                    h.map(|h| {
                        let mut x = Xxh3::new();
                        x.update(&[e.kind]);
                        x.update(&e.size.to_le_bytes());
                        x.update(&h);
                        (h, x.digest128())
                    })
                };

                if let Some(p) = e.parent {
                    let slot = kids.entry(p).or_insert_with(|| Some(Default::default()));
                    match (mine, slot.as_mut()) {
                        (Some((h, sum)), Some(v)) => {
                            v.0.push((e.name, e.kind, e.size, h));
                            // Adding doesn't depend on the order, so neither does the result.
                            v.1 = v.1.wrapping_add(sum);
                        }
                        _ => *slot = None,
                    }
                }
            }
        }
        let tx = self.db.transaction()?;
        {
            let mut st = tx.prepare("UPDATE entries SET hash=?2, content=?3 WHERE id=?1")?;
            for (id, h, c) in &set {
                st.execute(params![
                    id,
                    h.as_ref().map(|h| &h[..]),
                    c.as_ref().map(|h| &h[..])
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // ----- browsing -------------------------------------------------------------------------

    pub fn children(&self, drive: i64, parent: Option<i64>) -> Result<Vec<Entry>> {
        let mut st = self.db.prepare_cached(&format!(
            "SELECT {ENTRY} FROM entries e WHERE e.drive=?1 AND e.parent IS ?2"
        ))?;
        let mut v: Vec<Entry> = st
            .query_map(params![drive, parent], entry)?
            .collect::<rusqlite::Result<_>>()?;
        v.sort_by_cached_key(|e| (e.kind != DIR, natural(&e.name)));
        Ok(v)
    }

    pub fn entry(&self, id: i64) -> Result<Option<Entry>> {
        Ok(self
            .db
            .query_row(
                &format!("SELECT {ENTRY} FROM entries e WHERE e.id=?1"),
                [id],
                entry,
            )
            .optional()?)
    }

    pub(crate) fn entries_where(
        &self,
        cond: &str,
        args: impl rusqlite::Params,
    ) -> Result<Vec<Entry>> {
        let mut st = self
            .db
            .prepare_cached(&format!("SELECT {ENTRY} FROM entries e WHERE {cond}"))?;
        let v = st
            .query_map(args, entry)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// The folders above an entry, outermost first.
    pub fn ancestors(&self, id: i64) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        let mut at = self.entry(id)?.and_then(|e| e.parent);
        while let Some(p) = at {
            let Some(e) = self.entry(p)? else { break };
            at = e.parent;
            out.push(e);
        }
        out.reverse();
        Ok(out)
    }

    pub fn folder_of(&self, id: i64) -> Result<String> {
        Ok(self
            .ancestors(id)?
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>()
            .join("/"))
    }

    /// Finds names containing every word typed, on every drive. Also searches the imported list
    /// for drives that haven't been scanned.
    pub fn search(
        &self,
        text: &str,
        limit: usize,
    ) -> Result<(Vec<Found>, Vec<(i64, String, String)>)> {
        let words: Vec<String> = text
            .split_whitespace()
            .map(|w| {
                format!(
                    "%{}%",
                    w.replace('\\', "\\\\")
                        .replace('%', "\\%")
                        .replace('_', "\\_")
                )
            })
            .collect();
        if words.is_empty() {
            return Ok((vec![], vec![]));
        }
        let cond = |col: &str| {
            (1..=words.len())
                .map(|i| format!("{col} LIKE ?{i} ESCAPE '\\'"))
                .collect::<Vec<_>>()
                .join(" AND ")
        };
        let mut st = self.db.prepare(&format!(
            "SELECT {ENTRY}, d.name FROM entries e JOIN drives d ON d.id=e.drive
             WHERE {} ORDER BY e.kind<>0, e.size DESC LIMIT {limit}",
            cond("e.name")
        ))?;
        let hits: Vec<(Entry, String)> = st
            .query_map(rusqlite::params_from_iter(&words), |r| {
                Ok((entry(r)?, r.get(14)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut found = Vec::with_capacity(hits.len());
        for (entry, drive_name) in hits {
            found.push(Found {
                was: String::new(),
                folder: self.folder_of(entry.id)?,
                entry,
                drive_name,
            });
        }
        let mut st = self.db.prepare(&format!(
            "SELECT DISTINCT d.id, d.name, l.name FROM listed l JOIN drives d ON d.id=l.drive
             WHERE d.scanned=0 AND {} ORDER BY l.name LIMIT {limit}",
            cond("l.name")
        ))?;
        let listed = st
            .query_map(rusqlite::params_from_iter(&words), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let plain: Vec<String> = text.split_whitespace().map(String::from).collect();
        for (drive, path, was) in self.old_names(&plain, limit)? {
            let Some(entry) = self.entry_at(drive, &path)? else {
                continue;
            };
            if found.iter().any(|f| f.entry.id == entry.id) {
                continue;
            }
            found.push(Found {
                was,
                folder: self.folder_of(entry.id)?,
                drive_name: self.db.query_row(
                    "SELECT name FROM drives WHERE id=?1",
                    [drive],
                    |r| r.get(0),
                )?,
                entry,
            });
        }
        Ok((found, listed))
    }

    // ----- the old list ---------------------------------------------------------------------

    /// Adds drives and folder names from a spreadsheet. Scanned drives keep their index.
    pub fn import_list(&mut self, drives: &[ListedDrive]) -> Result<()> {
        let ids: Vec<i64> = drives
            .iter()
            .map(|d| self.ensure_drive(&d.name))
            .collect::<Result<_>>()?;
        let tx = self.db.transaction()?;
        for (d, id) in drives.iter().zip(ids) {
            tx.execute("DELETE FROM listed WHERE drive=?1", [id])?;
            if let Some(cap) = d.capacity {
                tx.execute(
                    "UPDATE drives SET total=?2 WHERE id=?1 AND total=0",
                    params![id, cap as i64],
                )?;
            }
            for f in &d.folders {
                tx.execute("INSERT INTO listed VALUES(?1,?2)", params![id, f])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn listed(&self, drive: i64) -> Result<Vec<String>> {
        let mut st = self
            .db
            .prepare("SELECT name FROM listed WHERE drive=?1 ORDER BY rowid")?;
        let v = st
            .query_map([drive], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// Names on the imported list that the scan didn't find at the top of the drive.
    pub fn listed_not_found(&self, drive: i64) -> Result<Vec<String>> {
        let have: HashSet<String> = self
            .children(drive, None)?
            .iter()
            .map(|e| name_key(&e.name))
            .collect();
        Ok(self
            .listed(drive)?
            .into_iter()
            .filter(|n| !have.contains(&name_key(n)))
            .collect())
    }

    // ----- projects and duplicates ----------------------------------------------------------

    /// Files at the top of a drive, in no folder: (drive, its name, files, bytes).
    pub fn loose(&self) -> Result<Vec<(i64, String, u64, u64)>> {
        let mut out = Vec::new();
        for d in self.drives()?.into_iter().filter(Drive::is_scanned) {
            let v = self.children(d.id, None)?;
            let v = v.iter().filter(|e| matches!(e.kind, FILE | SEQUENCE));
            let (n, s) = v.fold((0, 0), |a, e| (a.0 + e.files, a.1 + e.size));
            if n > 0 {
                out.push((d.id, d.name, n, s));
            }
        }
        Ok(out)
    }

    /// Top-level folders on every drive, grouped by name.
    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut map: HashMap<String, Vec<Place>> = HashMap::new();
        for d in self.drives()? {
            if d.is_scanned() {
                for e in self.children(d.id, None)? {
                    if e.kind == DIR {
                        map.entry(name_key(&e.name)).or_default().push(Place {
                            drive: d.id,
                            drive_name: d.name.clone(),
                            name: e.name.clone(),
                            role: d.role,
                            entry: Some(e),
                        });
                    }
                }
            } else {
                for name in self.listed(d.id)? {
                    map.entry(name_key(&name)).or_default().push(Place {
                        drive: d.id,
                        drive_name: d.name.clone(),
                        name,
                        role: d.role,
                        entry: None,
                    });
                }
            }
        }
        let mut out: Vec<Project> = merge_same(map)
            .into_iter()
            .map(|places| {
                let (copies, differs) = status(&places);
                Project {
                    title: places[0].name.clone(),
                    places,
                    copies,
                    differs,
                }
            })
            .collect();
        out.sort_by_cached_key(|p| natural(&p.title));
        Ok(out)
    }

    /// Items that exist more than once. The A and B disks of a pair count as one place, because
    /// that is a backup. If a whole folder is a duplicate, the files inside it aren't repeated.
    pub fn duplicates(&self) -> Result<Vec<Duplicate>> {
        let names: HashMap<i64, String> =
            self.drives()?.into_iter().map(|d| (d.id, d.name)).collect();
        let mut out = Vec::new();
        let confirmed = self.groups(
            "SELECT {E} FROM entries e WHERE e.hash IN (
                SELECT hash FROM entries WHERE hash IS NOT NULL AND kind<>3 AND size>=?1
                GROUP BY hash, size HAVING COUNT(*)>1) AND e.size>=?1",
            |e| e.hash.map(|h| (h.to_vec(), e.size)),
        )?;
        self.collect(confirmed, &names, true, &mut out)?;
        // Not fingerprinted everywhere yet: same name and size (files), or same names and sizes
        // all the way down (folders).
        let likely = self.groups(
            "SELECT {E} FROM entries e WHERE (e.kind=0 AND e.sig IN (
                    SELECT sig FROM entries WHERE sig IS NOT NULL AND kind=0 AND size>=?1
                    GROUP BY sig HAVING COUNT(*)>1 AND COUNT(*)<>COUNT(hash)) AND e.size>=?1)
                OR (e.kind IN (1,2) AND e.size>=?1 AND (lower(e.name),e.size) IN (
                    SELECT lower(name),size FROM entries WHERE kind IN (1,2) AND size>=?1
                    GROUP BY lower(name),size HAVING COUNT(*)>1 AND COUNT(*)<>COUNT(hash)))",
            |e| match e.kind {
                DIR => e.sig.map(|s| (s.to_vec(), e.size)),
                _ => Some((e.name.to_lowercase().into_bytes(), e.size)),
            },
        )?;
        self.collect(likely, &names, false, &mut out)?;
        out.sort_by(|a, b| (b.confirmed, b.wasted, &a.name).cmp(&(a.confirmed, a.wasted, &b.name)));
        Ok(out)
    }

    #[allow(clippy::type_complexity)]
    fn groups(
        &self,
        sql: &str,
        key: impl Fn(&Entry) -> Option<(Vec<u8>, u64)>,
    ) -> Result<HashMap<(Vec<u8>, u64), Vec<Entry>>> {
        let mut st = self.db.prepare(&sql.replace("{E}", ENTRY))?;
        let mut map: HashMap<(Vec<u8>, u64), Vec<Entry>> = HashMap::new();
        for e in st.query_map([MIN_DUPLICATE as i64], entry)? {
            let e = e?;
            if let Some(k) = key(&e) {
                map.entry(k).or_default().push(e);
            }
        }
        Ok(map)
    }

    #[allow(clippy::type_complexity)]
    fn collect(
        &self,
        groups: HashMap<(Vec<u8>, u64), Vec<Entry>>,
        names: &HashMap<i64, String>,
        confirmed: bool,
        out: &mut Vec<Duplicate>,
    ) -> Result<()> {
        let places = |v: &[Entry]| -> usize {
            // Each pair of disks, and each place on the same disk, counts once.
            let mut per_set: HashMap<String, HashMap<i64, usize>> = HashMap::new();
            for e in v {
                *per_set
                    .entry(pair_key(
                        names.get(&e.drive).map(String::as_str).unwrap_or(""),
                    ))
                    .or_default()
                    .entry(e.drive)
                    .or_default() += 1;
            }
            per_set
                .values()
                .map(|d| d.values().copied().max().unwrap_or(0))
                .sum()
        };
        let group_of: HashMap<i64, &(Vec<u8>, u64)> = groups
            .iter()
            .filter(|(_, v)| places(v) > 1)
            .flat_map(|(k, v)| v.iter().map(move |e| (e.id, k)))
            .collect();
        for v in groups.values() {
            let n = places(v);
            if n < 2 {
                continue;
            }
            if !confirmed {
                let mut h: Vec<_> = v.iter().filter_map(|e| e.hash).collect();
                h.sort();
                h.dedup();
                // Fingerprints already show these are different files.
                if h.len() > 1 {
                    continue;
                }
            }
            // Every copy sits in a folder that is itself the same duplicate: show only that.
            let parents: HashSet<_> = v
                .iter()
                .map(|e| e.parent.and_then(|p| group_of.get(&p)))
                .collect();
            let folders: HashSet<_> = v.iter().map(|e| e.parent).collect();
            if parents.len() == 1 && !parents.contains(&None) && folders.len() == v.len() {
                continue;
            }
            let mut found = Vec::new();
            for e in v {
                found.push(Found {
                    was: String::new(),
                    folder: self.folder_of(e.id)?,
                    drive_name: names.get(&e.drive).cloned().unwrap_or_default(),
                    entry: e.clone(),
                });
            }
            found.sort_by(|a, b| {
                (natural(&a.drive_name), &a.folder).cmp(&(natural(&b.drive_name), &b.folder))
            });
            out.push(Duplicate {
                name: found[0].entry.name.clone(),
                kind: v[0].kind,
                size: v[0].size,
                files: v[0].files,
                wasted: v[0].size * (n as u64 - 1),
                confirmed,
                places: found,
            });
        }
        Ok(())
    }
}

fn insert(
    st: &mut rusqlite::Statement,
    base: i64,
    drive: i64,
    i: usize,
    n: &Node,
    hash: Option<Hash>,
    checked: i64,
) -> Result<()> {
    st.execute(params![
        base + i as i64,
        drive,
        n.parent.map(|p| base + p as i64),
        n.name,
        n.kind,
        n.size as i64,
        n.mtime,
        n.files as i64,
        n.seq.as_ref().map(Seq::encode),
        n.incomplete,
        n.sig.as_ref().map(|s| &s[..]),
        hash.as_ref().map(|h| &h[..]),
        checked,
    ])?;
    Ok(())
}

fn status(places: &[Place]) -> (Copies, bool) {
    let scanned: Vec<&Entry> = places.iter().filter_map(|p| p.entry.as_ref()).collect();
    if scanned.is_empty() {
        return (Copies::NotScanned, false);
    }
    let mut by_content: HashMap<Hash, HashSet<i64>> = HashMap::new();
    for p in places {
        if let Some((e, h)) = p.entry.as_ref().and_then(|e| Some((e, e.content?))) {
            let on = by_content.entry(h).or_default();
            // Only backup drives count as copies.
            if p.role == Role::Backup {
                on.insert(e.drive);
            }
        }
    }
    // Once every file has been read, only the files matter and not how they're arranged.
    let differs = if scanned.iter().all(|e| e.content.is_some()) {
        by_content.len() > 1
    } else {
        let sigs: HashSet<_> = scanned.iter().map(|e| e.sig).collect();
        sigs.len() > 1 || by_content.len() > 1
    };
    match by_content.values().map(HashSet::len).max() {
        Some(n) => (Copies::Checked(n), differs),
        None => (Copies::NotChecked, differs),
    }
}

/// Puts projects with exactly the same files together, even when one was sorted into other
/// folders under another name.
fn merge_same(map: HashMap<String, Vec<Place>>) -> Vec<Vec<Place>> {
    let mut groups: Vec<Vec<Place>> = map.into_values().collect();
    groups.sort_by_cached_key(|g| natural(&g[0].name));
    let mut at: HashMap<Hash, usize> = HashMap::new();
    let mut out: Vec<Vec<Place>> = Vec::new();
    for g in groups {
        let contents: Vec<Hash> = g
            .iter()
            .filter_map(|p| p.entry.as_ref())
            .filter(|e| e.size > 0)
            .filter_map(|e| e.content)
            .collect();
        match contents.iter().find_map(|c| at.get(c)).copied() {
            Some(i) => out[i].extend(g),
            None => out.push(g),
        }
        let i = contents
            .iter()
            .find_map(|c| at.get(c))
            .copied()
            .unwrap_or(out.len() - 1);
        for c in contents {
            at.entry(c).or_insert(i);
        }
    }
    out
}

/// Sort key that puts "Backup2" before "Backup10".
pub fn natural(s: &str) -> Vec<(u8, u128, String)> {
    let mut out = Vec::new();
    let low = s.to_lowercase();
    let mut it = low.chars().peekable();
    while let Some(&c) = it.peek() {
        if c.is_ascii_digit() {
            let mut d = String::new();
            while let Some(&c) = it.peek() {
                if !c.is_ascii_digit() {
                    break;
                }
                d.push(c);
                it.next();
            }
            out.push((0, d.parse().unwrap_or(u128::MAX), d));
        } else {
            let mut t = String::new();
            while let Some(&c) = it.peek() {
                if c.is_ascii_digit() {
                    break;
                }
                t.push(c);
                it.next();
            }
            out.push((1, 0, t));
        }
    }
    out
}

impl Catalog {
    /// How many drives hold an identical copy of each entry (by fingerprint).
    pub fn copies_of(&self, entries: &[Entry]) -> Result<HashMap<i64, usize>> {
        let mut st = self.db.prepare_cached(
            "SELECT COUNT(DISTINCT e.drive) FROM entries e JOIN drives d ON d.id=e.drive
             WHERE e.hash=?1 AND e.size=?2 AND e.checked>=0 AND d.role='backup'",
        )?;
        let mut folders = self.db.prepare_cached(
            "SELECT COUNT(DISTINCT e.drive) FROM entries e JOIN drives d ON d.id=e.drive
             WHERE e.content=?1 AND ?2>0 AND e.kind=0 AND d.role='backup'",
        )?;
        let mut out = HashMap::new();
        for e in entries {
            let (h, st) = if e.kind == DIR {
                (e.content, &mut folders)
            } else {
                (e.hash, &mut st)
            };
            if let (Some(h), true) = (h, e.size > 0) {
                let n: i64 = st.query_row(params![&h[..], e.size as i64], |r| r.get(0))?;
                out.insert(e.id, n as usize);
            }
        }
        Ok(out)
    }

    /// Other places holding the same thing: (place, contents confirmed identical).
    pub fn elsewhere(&self, e: &Entry) -> Result<Vec<(Found, bool)>> {
        let names: HashMap<i64, String> =
            self.drives()?.into_iter().map(|d| (d.id, d.name)).collect();
        let mut out: Vec<(Entry, bool)> = Vec::new();
        if e.size == 0 {
            return Ok(vec![]);
        }
        if let Some(h) = e.hash {
            let mut st = self.db.prepare(&format!(
                "SELECT {ENTRY} FROM entries e WHERE e.hash=?1 AND e.size=?2 AND e.checked>=0 AND e.id<>?3 LIMIT 200"
            ))?;
            for r in st.query_map(params![&h[..], e.size as i64, e.id], entry)? {
                out.push((r?, true));
            }
        }
        // Looks the same, but at least one side has no fingerprint yet.
        let likely: Vec<Entry> = if e.kind == DIR {
            let mut st = self.db.prepare(&format!(
                "SELECT {ENTRY} FROM entries e WHERE e.sig=?1 AND e.kind=0 AND e.id<>?2 LIMIT 200"
            ))?;
            let v = st
                .query_map(params![e.sig.as_ref().map(|s| &s[..]), e.id], entry)?
                .collect::<rusqlite::Result<_>>()?;
            v
        } else {
            let mut st = self.db.prepare(&format!(
                "SELECT {ENTRY} FROM entries e WHERE e.size=?1 AND lower(e.name)=lower(?2) AND e.kind=?3 AND e.id<>?4 LIMIT 200"
            ))?;
            let v = st
                .query_map(params![e.size as i64, e.name, e.kind, e.id], entry)?
                .collect::<rusqlite::Result<_>>()?;
            v
        };
        for l in likely {
            if (l.hash.is_none() || e.hash.is_none()) && !out.iter().any(|(o, _)| o.id == l.id) {
                out.push((l, false));
            }
        }
        let mut v = Vec::new();
        for (entry, sure) in out {
            v.push((
                Found {
                    was: String::new(),
                    folder: self.folder_of(entry.id)?,
                    drive_name: names.get(&entry.drive).cloned().unwrap_or_default(),
                    entry,
                },
                sure,
            ));
        }
        v.sort_by_cached_key(|(f, sure)| (!sure, natural(&f.drive_name), f.folder.clone()));
        Ok(v)
    }
}
