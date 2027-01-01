//! Backs up fake projects to fake drives, with things going wrong on purpose.

mod common;
use common::*;
use ditto::backup::{Backup, Fault, Report, Stage, OLDER};
use ditto::catalog::{Copies, Role};
use ditto::jobs::{run_check, Outcome};
use ditto::safety::{self, Judge};
use ditto::scan::{DIR, SEQUENCE};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

fn project(t: &T) -> std::path::PathBuf {
    let p = t.drive("work").join("2026-12_acme_harbor");
    put(&p, "01_cam_orig/A001/A001C001.mov", &big(1, 3_000_000));
    put(&p, "01_cam_orig/A001/A001C002.mov", &big(2, 20_000_001));
    put(&p, "03_audio/mix.wav", &big(3, 5000));
    put(&p, "12_documents/notes.txt", b"hello");
    put(&p, "12_documents/empty.txt", b"");
    put(&p, "12_documents/.DS_Store", b"junk");
    fs::create_dir_all(p.join("11_exports/final")).unwrap();
    for n in 1..=12 {
        put(
            &p,
            &format!("08_vfx/sh010.{n:04}.exr"),
            &big(n as u8, 1000 + n),
        );
    }
    p
}

const FILES: u64 = 5 + 12;

fn go(t: &T, src: &Path, to: &[&str], fault: Option<Arc<Fault>>) -> anyhow::Result<Report> {
    let p = Default::default();
    let db = t.db();
    ditto::backup::run(Backup {
        placed: vec![],
        verify: true,
        catalog: &db,
        name: "harbor".into(),
        sources: vec![src.to_path_buf()],
        targets: to.iter().map(|n| t.target(n)).collect(),
        sorted: Default::default(),
        mounted: t.mounted(),
        lanes: to.iter().map(|_| Default::default()).collect(),
        progress: &p,
        cancel: Arc::new(AtomicBool::new(false)),
        fault,
    })
}

#[test]
fn both_copies_match_and_the_original_is_untouched() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    let before = settled(&src);
    let r = go(&t, &src, &["Backup19 A", "Backup19 B"], None).unwrap();
    assert!(
        r.complete(&r.drives[0]) && r.complete(&r.drives[1]),
        "{r:#?}"
    );
    assert_eq!((r.files, r.drives[0].copied), (FILES, FILES));
    assert_eq!(differences(&before, &settled(&src)), Vec::<String>::new());

    let cat = t.cat();
    for d in ["Backup19 A", "Backup19 B"] {
        let root = t.drive(d);
        assert_eq!(
            contents(&src),
            contents(&root.join("2026-12_acme_harbor")),
            "{d}"
        );
        assert!(root.join("2026-12_acme_harbor/11_exports/final").is_dir());
        assert!(no_parts(&root));
        // Dates are kept.
        let f = "01_cam_orig/A001/A001C001.mov";
        let (a, b) = (
            fs::metadata(src.join(f)).unwrap().modified().unwrap(),
            fs::metadata(root.join("2026-12_acme_harbor").join(f))
                .unwrap()
                .modified()
                .unwrap(),
        );
        assert_eq!(a, b);
        let list = fs::read_to_string(root.join("_ditto/contents.txt")).unwrap();
        assert!(list.contains("01_cam_orig/A001/A001C002.mov\t20000001\t1\t"));
        // The checksum list on the drive matches the files.
        let list = fs::read_dir(root.join("_ditto/checksums"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let list = fs::read_to_string(list).unwrap();
        assert_eq!(list.lines().count() as u64, FILES);
        for l in list.lines() {
            let (h, p) = l.split_once("  ").unwrap();
            let b = fs::read(root.join(p)).unwrap();
            assert_eq!(
                h,
                format!("{:032x}", xxhash_rust::xxh3::xxh3_128(&b)),
                "{p}"
            );
        }
    }
    let p = &cat.projects().unwrap()[0];
    assert_eq!((p.copies.clone(), p.differs), (Copies::Checked(2), false));
    // Every file and the frame sequence is safe, straight after the backup.
    let j = Judge::new(&cat, vec![]).unwrap();
    let tree = cat.tree(t.id("Backup19 A"), "2026-12_acme_harbor").unwrap();
    assert!(tree.iter().any(|(e, _)| e.kind == SEQUENCE));
    for (e, p) in tree.iter().filter(|(e, _)| e.kind != DIR) {
        let r = j.copies(e.kind, e.size, &e.hash.unwrap()).unwrap();
        assert!(r.is_ok(), "{p}: {r:?}");
    }

    // Doing it again copies nothing and changes nothing.
    let was = settled(&t.drive("Backup19 A").join("2026-12_acme_harbor"));
    let r = go(&t, &src, &["Backup19 A", "Backup19 B"], None).unwrap();
    assert_eq!((r.drives[0].copied, r.drives[0].already), (0, FILES));
    assert!(r.complete(&r.drives[1]));
    let now = settled(&t.drive("Backup19 A").join("2026-12_acme_harbor"));
    assert_eq!(differences(&was, &now), Vec::<String>::new());
}

#[test]
fn a_copy_damaged_on_its_way_is_caught_and_made_again() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let bad = t.drive("Backup19 B");
    // One flipped bit, once, on one of the two drives.
    let fault: Arc<Fault> = Arc::new(move |s: Stage, p: &Path| {
        if s == Stage::Written
            && p.starts_with(&bad)
            && p.to_string_lossy().contains("A001C002")
            && h.fetch_add(1, Ordering::SeqCst) == 0
        {
            flip(p, 12_345_678);
        }
        Ok(())
    });
    let r = go(&t, &src, &["Backup19 A", "Backup19 B"], Some(fault)).unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2, "tried again");
    assert!(
        r.complete(&r.drives[0]) && r.complete(&r.drives[1]),
        "{r:#?}"
    );
    assert_eq!(
        contents(&src),
        contents(&t.drive("Backup19 B").join("2026-12_acme_harbor"))
    );
}

#[test]
fn a_disk_that_keeps_damaging_files_never_gets_a_finished_copy() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    let bad = t.drive("Backup19 B");
    let b2 = bad.clone();
    let fault: Arc<Fault> = Arc::new(move |s: Stage, p: &Path| {
        if s == Stage::Written && p.starts_with(&b2) && p.to_string_lossy().contains("A001C002") {
            flip(p, 5);
        }
        Ok(())
    });
    let r = go(&t, &src, &["Backup19 A", "Backup19 B"], Some(fault)).unwrap();
    assert!(r.complete(&r.drives[0]));
    assert!(!r.complete(&r.drives[1]));
    assert_eq!(r.drives[1].problems.len(), 1, "{r:#?}");
    assert!(!bad
        .join("2026-12_acme_harbor/01_cam_orig/A001/A001C002.mov")
        .exists());
    assert!(no_parts(&bad));
    let cat = t.cat();
    assert_ne!(cat.projects().unwrap()[0].copies, Copies::Checked(2));
}

#[test]
fn a_full_drive_stops_and_the_other_one_finishes() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    let bad = t.drive("Backup19 A");
    let n = AtomicUsize::new(0);
    let b2 = bad.clone();
    let fault: Arc<Fault> = Arc::new(move |s: Stage, p: &Path| {
        if s == Stage::Write && p.starts_with(&b2) && n.fetch_add(1, Ordering::SeqCst) >= 2 {
            return Err(io::Error::from(io::ErrorKind::StorageFull));
        }
        Ok(())
    });
    let r = go(&t, &src, &["Backup19 A", "Backup19 B"], Some(fault)).unwrap();
    assert_eq!(r.drives[0].stopped.as_deref(), Some("It's full"));
    assert!(r.complete(&r.drives[1]), "{r:#?}");
    assert!(no_parts(&bad));
    // With room again, it carries on with only what's missing.
    let done = r.drives[0].copied;
    assert!(done > 0 && done < FILES);
    let r = go(&t, &src, &["Backup19 A"], None).unwrap();
    assert_eq!(
        (r.drives[0].already, r.drives[0].copied),
        (done, FILES - done)
    );
    assert!(r.complete(&r.drives[0]));
}

#[test]
fn an_unplugged_drive_stops_and_nothing_is_written_where_it_was() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    let gone = t.drive("Backup19 A");
    let away = t.dir.path().join("in the drawer");
    let n = AtomicUsize::new(0);
    let (g2, a2) = (gone.clone(), away.clone());
    // The drive goes, and its empty folder stays behind, as can happen on a Mac.
    let fault: Arc<Fault> = Arc::new(move |s: Stage, p: &Path| {
        if s == Stage::Written && p.starts_with(&g2) && n.fetch_add(1, Ordering::SeqCst) == 2 {
            // Windows won't move a folder with open files, so empty it instead.
            fs::create_dir_all(&a2).unwrap();
            move_all(&g2, &a2);
            return Err(io::Error::other("device not configured"));
        }
        Ok(())
    });
    let r = go(&t, &src, &["Backup19 A", "Backup19 B"], Some(fault)).unwrap();
    assert!(
        r.drives[0]
            .stopped
            .as_deref()
            .unwrap()
            .contains("unplugged"),
        "{r:#?}"
    );
    assert!(r.complete(&r.drives[1]));
    let left: Vec<_> = walkdir::WalkDir::new(&gone)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    // Plug it back in and finish.
    move_all(&away, &gone);
    let r = go(&t, &src, &["Backup19 A"], None).unwrap();
    assert!(r.complete(&r.drives[0]), "{r:#?}");
    assert_eq!(contents(&src), contents(&gone.join("2026-12_acme_harbor")));
}

#[test]
fn an_edited_file_never_replaces_the_older_copy() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    go(&t, &src, &["Backup19 A"], None).unwrap();
    let old = fs::read(src.join("03_audio/mix.wav")).unwrap();
    later(&src, "03_audio/mix.wav", &big(9, 7000));
    // Same size this time, so only the contents give it away.
    later(&src, "12_documents/notes.txt", b"HELLO");
    let r = go(&t, &src, &["Backup19 A"], None).unwrap();
    assert!(r.complete(&r.drives[0]), "{r:#?}");
    assert_eq!((r.drives[0].copied, r.drives[0].replaced), (2, 2));
    let p = t.drive("Backup19 A").join("2026-12_acme_harbor");
    assert_eq!(fs::read(p.join("03_audio/mix.wav")).unwrap(), big(9, 7000));
    assert_eq!(
        fs::read(p.join("12_documents/notes.txt")).unwrap(),
        b"HELLO"
    );
    let stamp = fs::read_dir(p.join(OLDER))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(
        fs::read(stamp.path().join("03_audio/mix.wav")).unwrap(),
        old
    );
    // The older version still counts as a checked copy.
    let cat = t.cat();
    let e = cat
        .tree(t.id("Backup19 A"), "2026-12_acme_harbor/_older_versions")
        .unwrap();
    assert!(e.iter().any(|(e, _)| e.name == "mix.wav" && e.checked > 0));
}

#[test]
fn an_original_damaged_since_last_time_is_not_copied() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    go(&t, &src, &["Backup19 A"], None).unwrap();
    // The contents change, the size and date don't: that isn't an edit.
    let f = src.join("01_cam_orig/A001/A001C001.mov");
    let when = fs::metadata(&f).unwrap().modified().unwrap();
    flip(&f, 777);
    set_time(&f, when);
    let r = go(&t, &src, &["Backup19 B"], None).unwrap();
    assert!(!r.complete(&r.drives[0]));
    assert_eq!(r.held.len(), 1, "{r:#?}");
    assert!(r.held[0].1.contains("damaged"));
    assert!(!t
        .drive("Backup19 B")
        .join("2026-12_acme_harbor/01_cam_orig/A001/A001C001.mov")
        .exists());
}

#[test]
fn what_cannot_be_copied_is_reported() {
    let t = T::new();
    let src = project(&t);
    #[cfg(unix)]
    {
        put(&src, "Scene 4: take 2.mov", b"x");
        std::os::unix::fs::symlink("/etc", src.join("elsewhere")).unwrap();
    }
    // Most Mac and Windows disks can't hold both of these.
    #[cfg(target_os = "linux")]
    {
        put(&src, "Case.txt", b"1");
        put(&src, "case.txt", b"2");
    }
    t.backup_drive("Backup19 A");
    let r = go(&t, &src, &["Backup19 A"], None).unwrap();
    #[cfg(target_os = "linux")]
    {
        assert_eq!(r.held.len(), 4, "{:#?}", r.held);
        assert!(!r.complete(&r.drives[0]));
        assert!(!t
            .drive("Backup19 A")
            .join("2026-12_acme_harbor/elsewhere")
            .exists());
    }
    assert_eq!(r.drives[0].copied, FILES);
}

#[test]
fn the_wrong_disks_are_refused() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    t.backup_drive("Backup20 A");
    let refused = |to: &[&str], why: &str| {
        let e = format!("{:#}", go(&t, &src, to, None).unwrap_err());
        assert!(e.contains(why), "{e}");
    };
    // Two partitions on one disk.
    let mut a = t.target("Backup19 A");
    let mut b = t.target("Backup19 B");
    a.vol.disk = "disk:one".into();
    b.vol.disk = "disk:one".into();
    let e = ditto::backup::check_targets(&t.cat(), &[a, b]).unwrap_err();
    assert!(e.to_string().contains("same physical disk"));
    // The label says it's another disk.
    let l = ditto::disk::read_label(&t.drive("Backup20 A")).unwrap();
    ditto::disk::write_label(&t.drive("Backup19 B"), &l).unwrap();
    refused(&["Backup19 B"], "isn't labelled");
    // No label, not a backup drive, or nothing chosen.
    fs::remove_dir_all(t.drive("Backup20 A").join("_ditto")).unwrap();
    refused(&["Backup20 A"], "isn't labelled");
    t.cat().set_role(t.id("Backup19 A"), Role::Finals).unwrap();
    refused(&["Backup19 A"], "isn't set up as a backup");
    refused(&[], "at least one");
    // Onto itself.
    t.cat().set_role(t.id("Backup19 A"), Role::Backup).unwrap();
    put(&t.drive("Backup19 A"), "p/x.mov", b"x");
    let e = go(&t, &t.drive("Backup19 A").join("p"), &["Backup19 A"], None).unwrap_err();
    assert!(format!("{e}").contains("already on"));
}

#[test]
fn a_full_check_finds_damage_and_stops_counting_that_copy() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    go(&t, &src, &["Backup19 A", "Backup19 B"], None).unwrap();
    let rel = "2026-12_acme_harbor/01_cam_orig/A001/A001C001.mov";
    let f = t.drive("Backup19 B").join(rel);
    let when = fs::metadata(&f).unwrap().modified().unwrap();
    flip(&f, 99);
    set_time(&f, when);
    let check = |n: &str| {
        run_check(
            &t.db(),
            t.id(n),
            &t.vol(n),
            &Default::default(),
            &Default::default(),
            &AtomicBool::new(false),
        )
        .unwrap()
    };
    match check("Backup19 A") {
        Outcome::Checked {
            files,
            damaged,
            counts,
            ..
        } => {
            assert_eq!((files, damaged, counts), (FILES, 0, true))
        }
        o => panic!("{o:?}"),
    }
    match check("Backup19 B") {
        Outcome::Checked { damaged, .. } => assert_eq!(damaged, 1),
        o => panic!("{o:?}"),
    }
    let verdict = |t: &T| {
        let cat = t.cat();
        let e = cat.entry_at(t.id("Backup19 A"), rel).unwrap().unwrap();
        let j = Judge::new(&cat, vec![]).unwrap();
        j.copies(e.kind, e.size, &e.hash.unwrap())
            .unwrap()
            .map(|v| v.len())
    };
    assert!(verdict(&t).unwrap_err().contains("Only 1 checked copy"));
    // Scanning again doesn't bring the old result back, and the damage stays on the report.
    t.scan("Backup19 B");
    assert!(verdict(&t).is_err());
    assert_eq!(t.cat().problems(t.id("Backup19 B")).unwrap().len(), 1);
    // Backing up again repairs it, and keeps the damaged file to one side.
    let r = go(&t, &src, &["Backup19 B"], None).unwrap();
    assert!(r.complete(&r.drives[0]));
    assert_eq!((r.drives[0].copied, r.drives[0].replaced), (1, 1));
    assert_eq!(verdict(&t), Ok(2));
}

#[test]
fn only_two_labelled_checked_disks_make_a_file_safe() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    go(&t, &src, &["Backup19 A", "Backup19 B"], None).unwrap();
    let (a, b) = (t.id("Backup19 A"), t.id("Backup19 B"));
    let rel = "2026-12_acme_harbor/03_audio/mix.wav";
    let e = t.cat().entry_at(a, rel).unwrap().unwrap();
    let ask = |going: Vec<(i64, String)>, later: i64| {
        let cat = t.cat();
        let j = Judge::at(&cat, going, ditto::util::now() + later).unwrap();
        j.copies(e.kind, e.size, &e.hash.unwrap()).unwrap()
    };
    assert_eq!(ask(vec![], 0).unwrap().len(), 2);
    // What's about to go doesn't count, whatever level was chosen.
    for p in [rel, "2026-12_acme_harbor", ""] {
        assert!(ask(vec![(b, p.into())], 0).is_err(), "{p}");
    }
    assert!(ask(vec![(b, "2026-12_acme".into())], 0).is_ok());
    // Checks go stale.
    assert!(ask(vec![], safety::MAX_AGE - 60).is_ok());
    assert!(ask(vec![], safety::MAX_AGE + 60)
        .unwrap_err()
        .contains("over a year ago"));
    // Work and finals drives don't count.
    for r in [Role::Work, Role::Finals] {
        t.cat().set_role(b, r).unwrap();
        assert!(ask(vec![], 0).unwrap_err().contains("Only 1"));
    }
    t.cat().set_role(b, Role::Backup).unwrap();
    // Two partitions on one disk count once.
    let mut v = t.vol("Backup19 B");
    v.disk = t.vol("Backup19 A").disk;
    let mut cat = t.cat();
    ditto::backup::rescan(&mut cat, b, &v).unwrap();
    assert!(ask(vec![], 0).unwrap_err().contains("same physical disk"));
    // A clone has the same volume ID too, and is a different disk.
    v.id = t.vol("Backup19 A").id;
    ditto::backup::rescan(&mut cat, b, &v).unwrap();
    assert!(ask(vec![], 0).is_ok());
}

#[test]
fn relabelling_a_disk_clears_the_checks_made_on_it() {
    let t = T::new();
    let src = project(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    go(&t, &src, &["Backup19 A", "Backup19 B"], None).unwrap();
    // Somebody says disk A is really "Backup21 B". Its checks can't stay on "Backup19 A" too.
    let mut cat = t.cat();
    let c = cat.ensure_drive("Backup21 B").unwrap();
    let vol = t.vol("Backup19 A");
    assert!(
        safety::label_disk(&mut cat, c, &vol, false).is_err(),
        "asks first"
    );
    safety::label_disk(&mut cat, c, &vol, true).unwrap();
    let e = cat
        .entry_at(t.id("Backup19 B"), "2026-12_acme_harbor/03_audio/mix.wav")
        .unwrap()
        .unwrap();
    let j = Judge::new(&cat, vec![]).unwrap();
    let why = j
        .copies(e.kind, e.size, &e.hash.unwrap())
        .unwrap()
        .unwrap_err();
    assert!(why.contains("hasn't been checked"), "{why}");
}
