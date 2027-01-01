//! Tries hard to delete things that shouldn't be deleted. Only ever touches temporary folders.

mod common;
use common::*;
use ditto::backup::Backup;
use ditto::catalog::Role;
use ditto::delete::{self, Erased, Verdict};
use ditto::disk::HOLD_DIR;
use ditto::volumes::Volume;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const P: &str = "2026-12_acme_harbor";

/// A project on a work drive, backed up and checked on two drives.
fn setup() -> (T, PathBuf) {
    let t = T::new();
    let src = t.drive("work").join(P);
    put(&src, "01_cam_orig/A001/clip1.mov", &big(1, 900_000));
    put(&src, "01_cam_orig/A001/clip2.mov", &big(2, 50_000));
    put(&src, "03_audio/mix.wav", &big(3, 5000));
    put(&src, "12_documents/.DS_Store", b"junk");
    put(&src, "12_documents/notes.txt", b"hello");
    for n in 1..=12 {
        put(&src, &format!("08_vfx/sh.{n:04}.exr"), &big(n as u8, 1000));
    }
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    back_up(&t, &src, &["Backup19 A", "Backup19 B"]);
    (t, src)
}

fn back_up(t: &T, src: &Path, to: &[&str]) {
    let p = Default::default();
    let db = t.db();
    let r = ditto::backup::run(Backup {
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
        fault: None,
    })
    .unwrap();
    assert!(r.drives.iter().all(|d| r.complete(d)), "{r:#?}");
}

/// Only these drives are plugged in.
fn only(t: &T, names: &[&str]) -> Vec<(i64, Volume)> {
    names.iter().map(|n| (t.id(n), t.vol(n))).collect()
}

fn review(t: &T, items: &[&Path], mounted: &[(i64, Volume)]) -> Vec<Verdict> {
    let items: Vec<PathBuf> = items.iter().map(|p| p.to_path_buf()).collect();
    delete::review(
        &t.db(),
        &items,
        mounted,
        &Default::default(),
        &AtomicBool::new(false),
    )
    .unwrap()
}

fn hold(t: &T, items: &[&Path], mounted: &[(i64, Volume)]) -> anyhow::Result<Vec<Verdict>> {
    let items: Vec<PathBuf> = items.iter().map(|p| p.to_path_buf()).collect();
    delete::hold(
        &t.db(),
        &items,
        mounted,
        &Default::default(),
        &AtomicBool::new(false),
    )
}

fn erase(t: &T, mounted: &[(i64, Volume)]) -> anyhow::Result<Erased> {
    let ids: Vec<String> = t.cat().holds()?.into_iter().map(|h| h.id).collect();
    delete::erase(
        &t.db(),
        &ids,
        mounted,
        &Default::default(),
        &Default::default(),
        &AtomicBool::new(false),
    )
}

/// It's locked, trying anyway moves nothing, and the reason is a useful one.
fn refused(t: &T, item: &Path, mounted: &[(i64, Volume)], why: &str) {
    let before = settled(item);
    let v = review(t, &[item], mounted);
    assert!(!v[0].safe(), "{} should be locked ({why})", item.display());
    assert!(
        v[0].locked.iter().any(|(_, w)| w.contains(why)),
        "wanted {why:?}: {:#?}",
        v[0].locked
    );
    assert!(hold(t, &[item], mounted).is_err());
    assert_eq!(differences(&before, &settled(item)), Vec::<String>::new());
    assert!(t.cat().holds().unwrap().is_empty());
}

#[test]
fn a_backed_up_project_can_be_held_put_back_and_erased() {
    let (t, src) = setup();
    let all = t.mounted();
    let before = footage(&src);
    let a = footage(&t.drive("Backup19 A").join(P));

    let v = review(&t, &[&src], &all);
    assert!(v[0].safe(), "{:#?}", v[0].locked);
    assert_eq!((v[0].files, v[0].kept_on.len()), (16, 2));

    hold(&t, &[&src], &all).unwrap();
    assert!(!src.exists());
    let h = &t.cat().holds().unwrap()[0];
    assert_eq!(h.files, 16);
    delete::put_back(&t.db(), &h.id, &all).unwrap();
    assert_eq!(footage(&src), before);
    assert!(!t.drive("work").join(HOLD_DIR).exists());
    assert!(t.cat().holds().unwrap().is_empty());

    hold(&t, &[&src], &all).unwrap();
    let r = erase(&t, &all).unwrap();
    assert_eq!((r.items, r.files, r.problems.len()), (1, 16, 0), "{r:?}");
    assert!(!src.exists() && !t.drive("work").join(HOLD_DIR).exists());
    assert!(t.cat().holds().unwrap().is_empty());
    // The backups are exactly as they were, and there's a record of what went.
    assert_eq!(footage(&t.drive("Backup19 A").join(P)), a);
    assert_eq!(footage(&t.drive("Backup19 B").join(P)), a);
    assert_eq!(
        fs::read_dir(t.dir.path().join("home/deleted"))
            .unwrap()
            .count(),
        1
    );
    assert_eq!(t.cat().log_entries(1).unwrap()[0].1, "Erased");
}

#[test]
fn one_drive_is_enough_to_have_plugged_in() {
    let (t, src) = setup();
    let one = only(&t, &["Backup19 B"]);
    hold(&t, &[&src], &one).unwrap();
    let e = erase(&t, &[]).unwrap_err();
    assert!(format!("{e:#}").contains("Plug in"), "{e:#}");
    erase(&t, &one).unwrap();
    assert!(!src.exists());
}

#[test]
fn anything_not_safely_backed_up_is_refused() {
    let (t, src) = setup();
    let all = t.mounted();
    // No backup drive is plugged in.
    refused(&t, &src, &[], "Plug in Backup19 A or Backup19 B");

    // A new file nobody backed up, even a hidden or empty-looking one.
    put(&src, "01_cam_orig/A001/new.mov", b"never backed up");
    refused(&t, &src, &all, "Not backed up");
    fs::remove_file(src.join("01_cam_orig/A001/new.mov")).unwrap();
    put(
        &src,
        "01_cam_orig/._sneaky.mov",
        b"not one of Finder's files",
    );
    refused(&t, &src, &all, "hidden file");
    fs::remove_file(src.join("01_cam_orig/._sneaky.mov")).unwrap();
    put(&src, "01_cam_orig/half.mov.ditto-part", b"x");
    refused(&t, &src, &all, "Not backed up");
    fs::remove_file(src.join("01_cam_orig/half.mov.ditto-part")).unwrap();

    // Edited since the backup, by date or only by contents.
    let mix = src.join("03_audio/mix.wav");
    let (old, when) = (
        fs::read(&mix).unwrap(),
        fs::metadata(&mix).unwrap().modified().unwrap(),
    );
    later(&src, "03_audio/mix.wav", &big(77, 5000));
    refused(&t, &src, &all, "Not backed up");
    fs::write(&mix, old).unwrap();
    set_time(&mix, when);

    // One frame missing from a sequence's backup would show as a different sequence.
    put(&src, "08_vfx/sh.0013.exr", &big(13, 1000));
    refused(&t, &src, &all, "Not backed up");
    fs::remove_file(src.join("08_vfx/sh.0013.exr")).unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc", src.join("link")).unwrap();
        refused(&t, &src, &all, "shortcut");
        fs::remove_file(src.join("link")).unwrap();
    }

    // A backup drive stops counting.
    let b = t.id("Backup19 B");
    t.cat().set_role(b, Role::Finals).unwrap();
    refused(&t, &src, &all, "Only 1 verified copy, on Backup19 A");
    t.cat().set_role(b, Role::Backup).unwrap();

    // The label on the disk isn't the one it should be.
    let other = ditto::disk::Label {
        id: ditto::disk::new_id(),
        name: "x".into(),
    };
    let good = ditto::disk::read_label(&t.drive("Backup19 B")).unwrap();
    ditto::disk::write_label(&t.drive("Backup19 B"), &other).unwrap();
    refused(&t, &src, &only(&t, &["Backup19 B"]), "Plug in");
    ditto::disk::write_label(&t.drive("Backup19 B"), &good).unwrap();

    // And after all that, it's safe again.
    assert!(review(&t, &[&src], &all)[0].safe());
}

#[test]
fn a_missing_or_shorter_backup_is_noticed() {
    let (t, src) = setup();
    for d in ["Backup19 A", "Backup19 B"] {
        fs::remove_file(t.drive(d).join(P).join("03_audio/mix.wav")).unwrap();
    }
    refused(&t, &src, &t.mounted(), "Scan that drive again");
    // After a scan the index knows, too.
    t.scan("Backup19 A");
    refused(&t, &src, &t.mounted(), "No verified copy");
}

#[test]
fn whole_drives_and_dittos_own_folders_cannot_be_chosen() {
    let (t, src) = setup();
    let all = t.mounted();
    for (p, why) in [
        (t.drive("Backup19 A"), "whole drive"),
        (t.dir.path().to_path_buf(), "whole drive"),
        (t.drive("Backup19 A").join("_ditto"), "belongs to DITTO"),
        (t.dir.path().join("home"), "own index"),
    ] {
        let v = review(&t, &[&p], &all);
        assert!(v[0].locked[0].1.contains(why), "{:?}", v[0].locked);
        assert!(hold(&t, &[&p], &all).is_err());
        assert!(p.exists());
    }
    hold(&t, &[&src], &all).unwrap();
    let held = t.drive("work").join(HOLD_DIR);
    assert!(!review(&t, &[&held], &all)[0].safe());
}

#[test]
fn a_backup_can_only_go_when_two_others_stay() {
    let (t, src) = setup();
    let on_a = t.drive("Backup19 A").join(P);
    // Copies on A and B: neither can go, together or alone.
    refused(
        &t,
        &on_a,
        &t.mounted(),
        "Only 1 verified copy, on Backup19 B",
    );
    let on_b = t.drive("Backup19 B").join(P);
    for v in review(&t, &[&on_a, &on_b], &t.mounted()) {
        assert!(!v.safe());
        assert!(v.locked[0].1.contains("Not backed up"), "{:?}", v.locked);
    }
    // With a third, exactly one of the three can go.
    t.backup_drive("Backup20 A");
    back_up(&t, &src, &["Backup20 A"]);
    let all = t.mounted();
    assert!(!review(&t, &[&on_a, &on_b], &all)[0].safe());
    hold(&t, &[&on_a], &all).unwrap();
    // While it waits it doesn't count, and neither does it after a scan.
    refused_while_held(&t, &on_b);
    t.scan("Backup19 A");
    refused_while_held(&t, &on_b);
    erase(&t, &all).unwrap();
    assert!(!on_a.exists() && on_b.exists());
}

fn refused_while_held(t: &T, item: &Path) {
    let v = review(t, &[item], &t.mounted());
    assert!(!v[0].safe());
    assert!(
        v[0].locked[0]
            .1
            .contains("Only 1 verified copy, on Backup20 A"),
        "{:?}",
        v[0].locked
    );
}

#[test]
fn the_same_file_twice_on_one_drive_counts_once() {
    let (t, src) = setup();
    // A duplicate inside the same backup drive may go; the pair still holds two.
    let dup = t.drive("Backup19 A").join("old/clip1 copy.mov");
    put(
        &t.drive("Backup19 A"),
        "old/clip1 copy.mov",
        &fs::read(src.join("01_cam_orig/A001/clip1.mov")).unwrap(),
    );
    t.scan("Backup19 A");
    let v = review(&t, &[&dup], &t.mounted());
    assert!(v[0].safe(), "{:?}", v[0].locked);
    // But two copies on A alone never add up to two.
    fs::remove_dir_all(t.drive("Backup19 B").join(P)).unwrap();
    t.scan("Backup19 B");
    refused(
        &t,
        &src,
        &t.mounted(),
        "Only 1 verified copy, on Backup19 A",
    );
}

#[test]
fn erasing_stops_if_a_backup_went_bad() {
    let (t, src) = setup();
    let all = t.mounted();
    hold(&t, &[&src], &all).unwrap();
    let held = t.cat().holds().unwrap()[0].folder(&all).unwrap().join(P);
    let before = footage(&held);
    // The copy on A rots: same size, same date, other contents.
    let f = t
        .drive("Backup19 A")
        .join(P)
        .join("01_cam_orig/A001/clip1.mov");
    let when = fs::metadata(&f).unwrap().modified().unwrap();
    flip(&f, 4321);
    set_time(&f, when);
    let e = format!("{:#}", erase(&t, &only(&t, &["Backup19 A"])).unwrap_err());
    assert!(e.contains("no longer matches"), "{e}");
    // Not one file went, not even the ones that were fine.
    assert_eq!(footage(&held), before);
}

#[test]
fn erasing_stops_if_the_held_files_changed() {
    let (t, src) = setup();
    let all = t.mounted();
    hold(&t, &[&src], &all).unwrap();
    let held = t.cat().holds().unwrap()[0].folder(&all).unwrap().join(P);
    let n = footage(&held).len();
    // Something new was put in there.
    put(&held, "precious.mov", b"only copy");
    assert!(format!("{:#}", erase(&t, &all).unwrap_err()).contains("precious.mov"));
    assert_eq!(footage(&held).len(), n + 1);
    fs::remove_file(held.join("precious.mov")).unwrap();
    // Contents changed, with the same size and date.
    let f = held.join("01_cam_orig/A001/clip2.mov");
    let when = fs::metadata(&f).unwrap().modified().unwrap();
    flip(&f, 10);
    set_time(&f, when);
    assert!(format!("{:#}", erase(&t, &all).unwrap_err()).contains("isn't what it was"));
    assert_eq!(footage(&held).len(), n);
}

#[test]
fn erasing_stops_if_the_copies_no_longer_count() {
    let (t, src) = setup();
    let all = t.mounted();
    hold(&t, &[&src], &all).unwrap();
    t.cat().set_role(t.id("Backup19 B"), Role::Work).unwrap();
    assert!(format!("{:#}", erase(&t, &all).unwrap_err()).contains("Only 1 verified copy"));
    assert_eq!(t.cat().holds().unwrap().len(), 1);
}

#[test]
fn a_locked_folder_offers_the_parts_that_are_safe() {
    let (t, src) = setup();
    put(&src, "01_cam_orig/A001/new.mov", b"never backed up");
    let all = t.mounted();
    let v = review(&t, &[&src], &all);
    let mut inside: Vec<String> = v[0]
        .safe_inside
        .iter()
        .map(|p| ditto::safety::relative(p.strip_prefix(&src).unwrap()))
        .collect();
    inside.sort();
    assert_eq!(
        inside,
        [
            "01_cam_orig/A001/clip1.mov",
            "01_cam_orig/A001/clip2.mov",
            "03_audio",
            "08_vfx",
            "12_documents"
        ]
    );
    let parts: Vec<&Path> = v[0].safe_inside.iter().map(|p| p.as_path()).collect();
    hold(&t, &parts, &all).unwrap();
    erase(&t, &all).unwrap();
    assert_eq!(footage(&src).len(), 1);
    assert!(src.join("01_cam_orig/A001/new.mov").exists());
}

#[test]
fn putting_back_never_replaces_something_new() {
    let (t, src) = setup();
    let all = t.mounted();
    hold(&t, &[&src], &all).unwrap();
    put(&src, "new.txt", b"new");
    let id = t.cat().holds().unwrap()[0].id.clone();
    assert!(delete::put_back(&t.db(), &id, &all).is_err());
    assert_eq!(footage(&src).len(), 1);
    assert_eq!(t.cat().holds().unwrap().len(), 1);
}

/// A backup reached by another path must never count as its own second copy.
#[test]
#[cfg(unix)]
fn a_backup_chosen_through_a_shortcut_is_still_recognised() {
    let (t, _) = setup();
    let alias = t.dir.path().join("shortcut");
    std::os::unix::fs::symlink(t.drive("Backup19 A"), &alias).unwrap();
    let item = alias.join(P);
    let all = t.mounted();
    let v = review(&t, &[&item], &all);
    assert!(!v[0].safe(), "{v:#?}");
    assert!(hold(&t, &[&item], &all).is_err());
    // Even when DITTO doesn't know that drive is plugged in.
    let b = only(&t, &["Backup19 B"]);
    for i in [&item, &t.drive("Backup19 A").join(P)] {
        let v = review(&t, &[i], &b);
        assert!(
            v[0].locked[0].1.contains("one of your backup drives"),
            "{v:#?}"
        );
        assert!(hold(&t, &[i], &b).is_err());
    }
    assert!(t
        .drive("Backup19 A")
        .join(P)
        .join("03_audio/mix.wav")
        .exists());
}

/// If something slipped past every earlier check, the last one still looks at the disks.
#[test]
fn erasing_counts_only_copies_that_are_really_there() {
    let (t, src) = setup();
    let all = t.mounted();
    hold(&t, &[&src], &all).unwrap();
    // The copy on A disappears without DITTO being told.
    fs::remove_dir_all(t.drive("Backup19 A").join(P)).unwrap();
    let e = format!("{:#}", erase(&t, &all).unwrap_err());
    assert!(e.contains("Only 1 verified copy, on Backup19 B"), "{e}");
    assert_eq!(t.cat().holds().unwrap().len(), 1);
}

/// Two labels on one physical drive, noticed because both are plugged in.
#[test]
fn two_partitions_seen_together_count_once() {
    let (t, src) = setup();
    let mut all = t.mounted();
    for (_, v) in &mut all {
        v.disk = "disk:same".into();
        v.id = String::new();
    }
    refused(&t, &src, &all, "same physical disk");
}

/// Not run by default: `cargo test --release --test delete -- --ignored --nocapture`
#[test]
#[ignore]
fn a_big_project_stays_quick() {
    let t = T::new();
    let src = t.drive("work").join(P);
    for d in 0..100 {
        fs::create_dir_all(src.join(format!("d{d}"))).unwrap();
        for n in 0..400u32 {
            let p = src.join(format!("d{d}/clip_{n}_x.mov"));
            fs::write(p, format!("{d} {n}").repeat(200)).unwrap();
        }
    }
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    let at = std::time::Instant::now();
    back_up(&t, &src, &["Backup19 A", "Backup19 B"]);
    eprintln!("backed up in {:?}", at.elapsed());
    let all = t.mounted();
    let at = std::time::Instant::now();
    back_up(&t, &src, &["Backup19 A", "Backup19 B"]);
    eprintln!("nothing new to copy: {:?}", at.elapsed());
    let at = std::time::Instant::now();
    assert!(review(&t, &[&src], &all)[0].safe());
    eprintln!("reviewed in {:?}", at.elapsed());
    let at = std::time::Instant::now();
    hold(&t, &[&src], &all).unwrap();
    eprintln!("held in {:?}", at.elapsed());
    let at = std::time::Instant::now();
    erase(&t, &all).unwrap();
    eprintln!("erased in {:?}", at.elapsed());
}
