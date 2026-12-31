//! Builds small fake drives and runs the whole engine on them.

use ditto::catalog::{Catalog, Copies};
use ditto::jobs::{run_fingerprint, run_scan, Outcome};
use ditto::scan::{DIR, SEQUENCE};
use ditto::sheet::ListedDrive;
use ditto::volumes;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

fn put(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}

fn big(seed: u8, n: usize) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn copy_all(a: &Path, b: &Path) {
    for e in walkdir::WalkDir::new(a) {
        let e = e.unwrap();
        let to = b.join(e.path().strip_prefix(a).unwrap());
        if e.file_type().is_dir() {
            fs::create_dir_all(&to).unwrap();
        } else {
            fs::copy(e.path(), &to).unwrap();
        }
    }
}

struct T {
    dir: tempfile::TempDir,
}

impl T {
    fn new() -> T {
        T {
            dir: tempfile::tempdir().unwrap(),
        }
    }
    fn db(&self) -> std::path::PathBuf {
        self.dir.path().join("home/catalog.db")
    }
    fn drive(&self, name: &str) -> std::path::PathBuf {
        let p = self.dir.path().join(name);
        fs::create_dir_all(&p).unwrap();
        p
    }
    fn vol(&self, name: &str) -> volumes::Volume {
        volumes::Volume {
            id: format!("test:{name}"),
            disk: format!("disk:{name}"),
            ..volumes::folder(&self.drive(name))
        }
    }
    fn cat(&self) -> Catalog {
        Catalog::open(&self.db()).unwrap()
    }
    fn scan(&self, name: &str) -> Outcome {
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
    fn fingerprint(&self, name: &str) -> Outcome {
        let id = self.cat().ensure_drive(name).unwrap();
        run_fingerprint(
            &self.db(),
            id,
            &self.vol(name),
            &Default::default(),
            &Default::default(),
            &AtomicBool::new(false),
        )
        .unwrap()
    }
    fn id(&self, name: &str) -> i64 {
        self.cat().drive_named(name).unwrap().unwrap()
    }
}

type Snapshot = Vec<(String, u64, u128, SystemTime)>;

/// Everything about a drive that must never change: names, sizes, contents, times.
fn snapshot(root: &Path) -> Snapshot {
    let mut v: Vec<_> = walkdir::WalkDir::new(root)
        .into_iter()
        .map(|e| {
            let e = e.unwrap();
            // Asks for the file itself: Windows can give out-of-date times in folder listings.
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
fn settled(root: &Path) -> Snapshot {
    let mut last = snapshot(root);
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(500));
        let now = snapshot(root);
        if now == last {
            return now;
        }
        last = now;
    }
    panic!("the test drive never settled");
}

fn differences(a: &Snapshot, b: &Snapshot) -> Vec<String> {
    let only = |x: &Snapshot, y: &Snapshot, when: &str| -> Vec<String> {
        x.iter()
            .filter(|i| !y.contains(i))
            .map(|i| format!("{when} {i:?}"))
            .collect()
    };
    [only(a, b, "before"), only(b, a, "after")].concat()
}

fn sample(t: &T, drive: &str) {
    let d = t.drive(drive);
    put(
        &d,
        "harbor_lights/cam_orig/A001/clip1.mov",
        &big(1, 1_500_000),
    );
    put(
        &d,
        "harbor_lights/cam_orig/A001/clip2.mov",
        &big(2, 1_200_000),
    );
    for n in 1001..1025 {
        put(
            &d,
            &format!("harbor_lights/renders/sh010.{n}.exr"),
            &big(n as u8, 5000),
        );
    }
    put(&d, "harbor_lights/notes.txt", b"hello");
    put(&d, "harbor_lights/.DS_Store", b"junk");
    put(&d, "$RECYCLE.BIN/x", b"junk");
}

#[test]
fn totals_match_and_nothing_on_the_drive_changes() {
    let t = T::new();
    sample(&t, "Backup01 A");
    let before = settled(&t.drive("Backup01 A"));
    let Outcome::Scanned { files, size, .. } = t.scan("Backup01 A") else {
        panic!()
    };
    assert_eq!(files, 2 + 24 + 1);
    assert_eq!(size, 1_500_000 + 1_200_000 + 24 * 5000 + 5);
    t.fingerprint("Backup01 A");
    let changed = differences(&before, &settled(&t.drive("Backup01 A")));
    assert!(changed.is_empty(), "the drive was changed: {changed:#?}");

    let c = t.cat();
    let d = &c.drives().unwrap()[0];
    assert_eq!((d.files, d.size), (files, size));
    assert_eq!(d.hashed, d.size);
    let top = c.children(d.id, None).unwrap();
    assert_eq!(top.len(), 1, "system folders are left out");
    assert_eq!((top[0].kind, top[0].files, top[0].size), (DIR, files, size));
    assert!(top[0].hash.is_some());
    let inside = c.children(d.id, Some(top[0].id)).unwrap();
    let renders = inside.iter().find(|e| e.name == "renders").unwrap();
    let seq = &c.children(d.id, Some(renders.id)).unwrap()[0];
    assert_eq!(
        (seq.kind, seq.name.as_str()),
        (SEQUENCE, "sh010.[1001-1024].exr")
    );
    assert_eq!(c.folder_of(seq.id).unwrap(), "harbor_lights/renders");
}

#[test]
fn browsing_works_after_the_drive_is_gone() {
    let t = T::new();
    sample(&t, "Backup01 A");
    t.scan("Backup01 A");
    fs::remove_dir_all(t.drive("Backup01 A")).unwrap();
    let (found, _) = t.cat().search("CLIP1", 50).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].folder, "harbor_lights/cam_orig/A001");
    assert_eq!(t.cat().search("clip mov", 50).unwrap().0.len(), 2);
    // "_" and "%" are ordinary characters.
    assert_eq!(t.cat().search("harbor_lights", 50).unwrap().0.len(), 1);
    assert_eq!(t.cat().search("%", 50).unwrap().0.len(), 0);
}

#[test]
fn a_failed_scan_keeps_the_last_index() {
    let t = T::new();
    sample(&t, "Backup01 A");
    t.scan("Backup01 A");
    fs::remove_dir_all(t.drive("Backup01 A")).unwrap();
    let gone = t.dir.path().join("Backup01 A");
    fs::remove_dir_all(&gone).ok();
    let r = run_scan(
        &t.db(),
        t.id("Backup01 A"),
        &volumes::folder(&gone),
        &Default::default(),
        &AtomicBool::new(false),
    );
    assert!(r.is_err());
    // Stopping also leaves it alone.
    sample(&t, "Backup01 A");
    let r = run_scan(
        &t.db(),
        t.id("Backup01 A"),
        &volumes::folder(&gone),
        &Default::default(),
        &AtomicBool::new(true),
    );
    assert!(r.is_err());
    assert_eq!(t.cat().drives().unwrap()[0].files, 27);
}

#[test]
fn a_rescan_reports_changes_and_keeps_good_fingerprints() {
    let t = T::new();
    sample(&t, "Backup01 A");
    t.scan("Backup01 A");
    t.fingerprint("Backup01 A");
    let d = t.drive("Backup01 A");
    fs::remove_file(d.join("harbor_lights/cam_orig/A001/clip2.mov")).unwrap();
    put(&d, "harbor_lights/new.txt", b"new");
    put(&d, "harbor_lights/notes.txt", b"longer than before");
    let Outcome::Scanned { changes, first, .. } = t.scan("Backup01 A") else {
        panic!()
    };
    assert!(!first);
    assert_eq!((changes.added, changes.removed, changes.changed), (1, 1, 1));
    let c = t.cat();
    let log = c.last_changes(t.id("Backup01 A")).unwrap();
    assert!(log.contains(&(
        "missing".into(),
        "harbor_lights/cam_orig/A001/clip2.mov".into(),
        1_200_000
    )));
    let todo: Vec<_> = c
        .without_fingerprint(t.id("Backup01 A"))
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(todo.len(), 2, "{todo:?}");
    assert!(c.children(t.id("Backup01 A"), None).unwrap()[0]
        .hash
        .is_none());
}

#[test]
fn a_damaged_copy_is_never_called_the_same() {
    let t = T::new();
    sample(&t, "Backup01 A");
    copy_all(&t.drive("Backup01 A"), &t.drive("Backup01 B"));
    // Same name, same size, same date, one byte wrong.
    let p = t
        .drive("Backup01 B")
        .join("harbor_lights/cam_orig/A001/clip1.mov");
    let when = fs::metadata(&p).unwrap().modified().unwrap();
    let mut b = fs::read(&p).unwrap();
    b[700_000] ^= 1;
    fs::write(&p, b).unwrap();
    fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(when)
        .unwrap();
    for d in ["Backup01 A", "Backup01 B"] {
        t.scan(d);
    }
    let p = &t.cat().projects().unwrap()[0];
    assert_eq!(
        p.copies,
        Copies::NotChecked,
        "names and sizes alone prove nothing"
    );
    for d in ["Backup01 A", "Backup01 B"] {
        t.fingerprint(d);
    }
    let p = &t.cat().projects().unwrap()[0];
    assert_eq!(p.copies, Copies::Checked(1));
    assert!(p.differs);
}

#[test]
fn an_exact_pair_counts_as_two_copies_and_not_as_duplicates() {
    let t = T::new();
    sample(&t, "Backup01 A");
    copy_all(&t.drive("Backup01 A"), &t.drive("Backup01 B"));
    for d in ["Backup01 A", "Backup01 B"] {
        t.scan(d);
        t.fingerprint(d);
    }
    let c = t.cat();
    let p = &c.projects().unwrap()[0];
    assert_eq!((p.copies.clone(), p.differs), (Copies::Checked(2), false));
    assert!(c.duplicates().unwrap().is_empty());
}

#[test]
fn duplicates_across_sets_show_the_whole_folder_once() {
    let t = T::new();
    sample(&t, "Backup01 A");
    copy_all(&t.drive("Backup01 A"), &t.drive("Backup02 A"));
    // And one loose copy on the same drive, under another name.
    put(
        &t.drive("Backup02 A"),
        "stuff/old clip.mov",
        &big(1, 1_500_000),
    );
    t.scan("Backup01 A");
    t.scan("Backup02 A");
    let likely = t.cat().duplicates().unwrap();
    assert_eq!(likely.len(), 1);
    assert!(!likely[0].confirmed);
    assert_eq!(likely[0].name, "harbor_lights");
    t.fingerprint("Backup01 A");
    t.fingerprint("Backup02 A");
    let d = t.cat().duplicates().unwrap();
    assert!(d.iter().all(|d| d.confirmed));
    let names: Vec<_> = d
        .iter()
        .map(|d| (d.name.as_str(), d.places.len()))
        .collect();
    assert_eq!(names, [("clip1.mov", 3), ("harbor_lights", 2)]);
}

#[test]
fn stopping_a_fingerprint_keeps_finished_files() {
    let t = T::new();
    sample(&t, "Backup01 A");
    t.scan("Backup01 A");
    let id = t.id("Backup01 A");
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    let progress = std::sync::Arc::new(ditto::scan::Progress::default());
    let p2 = progress.clone();
    let h = std::thread::spawn(move || {
        while p2.files.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            std::thread::sleep(Duration::from_micros(20));
        }
        c2.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    run_fingerprint(
        &t.db(),
        id,
        &t.vol("Backup01 A"),
        &progress,
        &Default::default(),
        &cancel,
    )
    .unwrap();
    h.join().unwrap();
    let left = t.cat().without_fingerprint(id).unwrap().len();
    assert!(left < 4, "at least one file was finished and kept");
    t.fingerprint("Backup01 A");
    assert!(t.cat().without_fingerprint(id).unwrap().is_empty());
}

#[test]
fn a_file_that_changes_after_the_scan_is_a_problem_not_a_fingerprint() {
    let t = T::new();
    sample(&t, "Backup01 A");
    t.scan("Backup01 A");
    put(
        &t.drive("Backup01 A"),
        "harbor_lights/notes.txt",
        b"edited since",
    );
    let Outcome::Fingerprinted { problems, .. } = t.fingerprint("Backup01 A") else {
        panic!()
    };
    assert_eq!(problems, 1);
    let c = t.cat();
    assert_eq!(
        c.problems(t.id("Backup01 A")).unwrap()[0].0,
        "harbor_lights/notes.txt"
    );
    assert!(c.children(t.id("Backup01 A"), None).unwrap()[0]
        .hash
        .is_none());
}

#[test]
fn the_old_list_is_searchable_and_checked_against_scans() {
    let t = T::new();
    t.cat()
        .import_list(&[ListedDrive {
            heading: "Backup1 - 3TB".into(),
            name: "Backup01 A".into(),
            capacity: Some(3_000_000_000_000),
            folders: vec!["Harbor Lights".into(), "night_drive".into()],
        }])
        .unwrap();
    let c = t.cat();
    assert_eq!(c.search("night_drive", 9).unwrap().1.len(), 1);
    assert_eq!(c.projects().unwrap()[0].copies, Copies::NotScanned);
    sample(&t, "Backup01 A");
    t.scan("Backup01 A");
    assert_eq!(
        c.listed_not_found(t.id("Backup01 A")).unwrap(),
        ["night_drive"]
    );
}

#[test]
fn the_catalog_can_be_backed_up_and_reopened() {
    let t = T::new();
    sample(&t, "Backup01 A");
    t.scan("Backup01 A");
    let b = t.cat().backup().unwrap();
    assert_eq!(Catalog::open(&b).unwrap().drives().unwrap()[0].files, 27);
    let mut c = t.cat();
    c.forget_drive(t.id("Backup01 A")).unwrap();
    assert!(c.drives().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn shortcuts_are_listed_but_not_followed() {
    let t = T::new();
    sample(&t, "Backup01 A");
    let d = t.drive("Backup01 A");
    std::os::unix::fs::symlink(&d, d.join("harbor_lights/loop")).unwrap();
    let Outcome::Scanned { files, .. } = t.scan("Backup01 A") else {
        panic!()
    };
    assert_eq!(files, 27);
}
