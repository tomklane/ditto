//! Fake drives: folders that look like labelled disks.
#![allow(dead_code)]

use ditto::backup::Target;
use ditto::catalog::Catalog;
use ditto::jobs::{run_scan, Outcome};
use ditto::volumes::{self, Volume};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

pub fn put(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}

/// Writes a file with a date clearly after the last one.
pub fn later(root: &Path, rel: &str, data: &[u8]) {
    put(root, rel, data);
    set_time(
        &root.join(rel),
        SystemTime::now() + Duration::from_secs(100),
    );
}

pub fn set_time(p: &Path, t: SystemTime) {
    let f = fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}

pub fn big(seed: u8, n: usize) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

pub fn flip(p: &Path, at: u64) {
    let mut f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(p)
        .unwrap();
    let mut b = [0];
    f.seek(SeekFrom::Start(at)).unwrap();
    f.read_exact(&mut b).unwrap();
    f.seek(SeekFrom::Start(at)).unwrap();
    f.write_all(&[b[0] ^ 1]).unwrap();
    f.sync_all().unwrap();
}

/// Moves every file, leaving the top folder where it is.
pub fn move_all(a: &Path, b: &Path) {
    let v: Vec<_> = walkdir::WalkDir::new(a)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect();
    for p in v {
        let to = b.join(p.strip_prefix(a).unwrap());
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(&p, &to).unwrap();
        set_time(&to, fs::metadata(&p).unwrap().modified().unwrap());
        fs::remove_file(&p).unwrap();
    }
}

pub fn no_parts(root: &Path) -> bool {
    !walkdir::WalkDir::new(root)
        .into_iter()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().ends_with(".ditto-part"))
}

/// Path → contents, without the system's own files.
pub fn contents(root: &Path) -> BTreeMap<String, u128> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().is_file() && e.file_name() != ".DS_Store")
        .map(|e| {
            (
                ditto::safety::relative(e.path().strip_prefix(root).unwrap()),
                xxhash_rust::xxh3::xxh3_128(&fs::read(e.path()).unwrap()),
            )
        })
        .collect()
}

pub type Snapshot = Vec<(String, u64, u128, SystemTime)>;

/// Everything that must not change: names, sizes, contents, times.
pub fn snapshot(root: &Path) -> Snapshot {
    let mut v: Vec<_> = walkdir::WalkDir::new(root)
        .into_iter()
        .map(|e| {
            let e = e.unwrap();
            let m = fs::metadata(e.path()).unwrap();
            let (len, sum) = if m.is_file() {
                let b = fs::read(e.path()).unwrap();
                (m.len(), xxhash_rust::xxh3::xxh3_128(&b))
            } else {
                (0, 0)
            };
            (
                e.path().display().to_string(),
                len,
                sum,
                m.modified().unwrap(),
            )
        })
        .collect();
    v.sort();
    v
}

/// Waits until the system has finished recording the test's own writes.
pub fn settled(root: &Path) -> Snapshot {
    let mut last = snapshot(root);
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(300));
        let now = snapshot(root);
        if now == last {
            return now;
        }
        last = now;
    }
    panic!("the test drive never settled");
}

pub fn differences(a: &Snapshot, b: &Snapshot) -> Vec<String> {
    let only = |x: &Snapshot, y: &Snapshot, when: &str| -> Vec<String> {
        x.iter()
            .filter(|i| !y.contains(i))
            .map(|i| format!("{when} {i:?}"))
            .collect()
    };
    [only(a, b, "before"), only(b, a, "after")].concat()
}

pub struct T {
    pub dir: tempfile::TempDir,
}

impl T {
    pub fn new() -> T {
        T {
            dir: tempfile::tempdir().unwrap(),
        }
    }
    pub fn db(&self) -> PathBuf {
        self.dir.path().join("home/catalog.db")
    }
    pub fn drive(&self, name: &str) -> PathBuf {
        let p = self.dir.path().join(name);
        fs::create_dir_all(&p).unwrap();
        p
    }
    pub fn cat(&self) -> Catalog {
        Catalog::open(&self.db()).unwrap()
    }
    pub fn id(&self, name: &str) -> i64 {
        self.cat().drive_named(name).unwrap().unwrap()
    }
    pub fn vol(&self, name: &str) -> Volume {
        let mount = self.drive(name);
        Volume {
            id: format!("test:{name}"),
            disk: format!("disk:{name}"),
            fs: "exfat".into(),
            label_id: ditto::disk::read_label(&mount)
                .map(|l| l.id)
                .unwrap_or_default(),
            ..volumes::folder(&mount)
        }
    }
    /// A labelled, indexed backup drive.
    pub fn backup_drive(&self, name: &str) -> i64 {
        let mut cat = self.cat();
        let id = cat.ensure_drive(name).unwrap();
        ditto::safety::label_disk(&mut cat, id, &self.vol(name), false).unwrap();
        self.scan(name);
        id
    }
    pub fn scan(&self, name: &str) -> Outcome {
        let id = self.cat().ensure_drive(name).unwrap();
        run_scan(
            &self.db(),
            id,
            &self.vol(name),
            &Default::default(),
            &AtomicBool::new(false),
        )
        .unwrap()
    }
    pub fn target(&self, name: &str) -> Target {
        Target {
            drive: self.id(name),
            vol: self.vol(name),
        }
    }
    /// Every indexed drive, as if all were plugged in.
    pub fn mounted(&self) -> Vec<(i64, Volume)> {
        self.cat()
            .drives()
            .unwrap()
            .into_iter()
            .filter(|d| self.dir.path().join(&d.name).is_dir())
            .map(|d| (d.id, self.vol(&d.name)))
            .collect()
    }
}

/// The contents without the hash list a backup leaves in each project.
pub fn footage(root: &Path) -> BTreeMap<String, u128> {
    contents(root)
        .into_iter()
        .filter(|(p, _)| !p.split('/').any(|x| x == ditto::mhl::FOLDER))
        .collect()
}
