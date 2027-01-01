//! Verify later, quick compare, MHL, and the two ways to delete in one step.

mod common;
use common::*;
use ditto::backup::{self, Backup, Report, Target};
use ditto::catalog::{Role, UNREAD};
use ditto::delete::{self, Cleared};
use ditto::jobs::{run_check, run_verify, Outcome};
use ditto::standing::{self, Status};
use ditto::{mhl, pair, reorg, resolve};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

const A: &str = "Backup20 A";
const B: &str = "Backup20 B";

fn no() -> AtomicBool {
    AtomicBool::new(false)
}

fn job<'a>(
    t: &T,
    db: &'a Path,
    p: &'a ditto::scan::Progress,
    sources: Vec<PathBuf>,
    placed: Vec<(PathBuf, String)>,
    to: &[Target],
    verify: bool,
) -> Backup<'a> {
    Backup {
        placed,
        verify,
        catalog: db,
        name: "job".into(),
        sources,
        sorted: HashMap::new(),
        targets: to.to_vec(),
        mounted: t.mounted(),
        lanes: to.iter().map(|_| Arc::default()).collect(),
        progress: p,
        cancel: Arc::default(),
        fault: None,
    }
}

fn back_up(t: &T, source: &Path, to: &[&str], verify: bool) -> Report {
    let to: Vec<Target> = to.iter().map(|d| t.target(d)).collect();
    backup::run(job(
        t,
        &t.db(),
        &Default::default(),
        vec![source.into()],
        vec![],
        &to,
        verify,
    ))
    .unwrap()
}

/// A working drive with a project, and two empty backup drives.
fn start() -> (T, PathBuf) {
    let t = T::new();
    let p = t.drive("work").join("Lantern S1");
    put(&p, "cam/A001.mov", &big(1, 90_000));
    put(&p, "cam/A002.mov", &big(2, 70_000));
    put(&p, "audio/mix & master.wav", &big(3, 9_000));
    for n in 1..=12 {
        put(&p, &format!("vfx/sh010.{n:04}.exr"), &big(n as u8, 500));
    }
    put(&p, "notes.txt", b"notes");
    t.scan("work");
    t.cat().set_role(t.id("work"), Role::Work).unwrap();
    t.backup_drive(A);
    t.backup_drive(B);
    (t, p)
}

fn verify(t: &T, d: &str) -> Outcome {
    run_verify(
        &t.db(),
        t.id(d),
        &t.vol(d),
        &Default::default(),
        &AtomicU64::new(0),
        &no(),
    )
    .unwrap()
}

/// Only the working drive is plugged in.
fn alone(t: &T) -> Vec<(i64, ditto::volumes::Volume)> {
    t.mounted()
        .into_iter()
        .filter(|(d, _)| *d == t.id("work"))
        .collect()
}

fn clear(t: &T, p: &Path, reread: bool) -> anyhow::Result<Cleared> {
    delete::clear(
        &t.db(),
        &[p.to_path_buf()],
        &alone(t),
        reread,
        &Default::default(),
        &AtomicU64::new(0),
        &no(),
    )
}

/// A delete that leaves everything, for this reason.
fn stays(t: &T, p: &Path, why: &str) {
    let before = contents(p);
    let r = clear(t, p, false).unwrap();
    assert_eq!(r.files, 0);
    assert!(r.kept.iter().any(|(_, w)| w.contains(why)), "{:?}", r.kept);
    assert_eq!(contents(p), before);
}

// ----- verify later ---------------------------------------------------------------------------

#[test]
fn a_copy_counts_only_after_it_was_read_back() {
    let (t, p) = start();
    let r = back_up(&t, &p, &[A, B], false);
    assert!(!r.verified);
    assert!(r.drives.iter().all(|d| r.complete(d)), "{r:?}");
    for d in [A, B] {
        assert_eq!(
            contents(&p),
            contents(&t.drive(d).join("Lantern S1"))
                .into_iter()
                .filter(|(k, _)| !k.starts_with("ascmhl"))
                .collect()
        );
        assert!(!t.cat().unread(t.id(d)).unwrap().is_empty());
    }
    stays(&t, &p, "waiting to be verified");
    // Nothing in the index calls this two copies.
    let e = t
        .cat()
        .entry_at(t.id("work"), "Lantern S1/notes.txt")
        .unwrap()
        .unwrap();
    assert_eq!(t.cat().copies_of(&[e.clone()]).unwrap()[&e.id], 0);
    // One drive isn't enough.
    assert!(matches!(
        verify(&t, A),
        Outcome::Checked {
            damaged: 0,
            problems: 0,
            counts: true,
            ..
        }
    ));
    stays(&t, &p, "waiting to be verified");
    verify(&t, B);
    assert!(t.cat().unread(t.id(A)).unwrap().is_empty());
    // A second backup has nothing to do, and doesn't read it all again.
    let r = back_up(&t, &p, &[A, B], true);
    assert!(r
        .drives
        .iter()
        .all(|d| d.copied == 0 && d.already == r.files));
    let r = clear(&t, &p, false).unwrap();
    assert_eq!((r.files, r.kept), (16, vec![]));
    assert!(!p.exists());
}

#[test]
fn a_bad_copy_is_found_when_it_is_verified() {
    let (t, p) = start();
    back_up(&t, &p, &[A, B], false);
    flip(&t.drive(A).join("Lantern S1/cam/A001.mov"), 40_000);
    let Outcome::Checked {
        damaged, problems, ..
    } = verify(&t, A)
    else {
        panic!()
    };
    assert_eq!((damaged, problems), (1, 1));
    verify(&t, B);
    // A drive that returned something wrong isn't trusted for anything else either.
    stays(&t, &p, "has shown errors");
    // Backing up again replaces it, and a full check clears the drive.
    let r = back_up(&t, &p, &[A], true);
    assert_eq!((r.drives[0].copied, r.drives[0].replaced), (1, 1));
    stays(&t, &p, "has shown errors");
    run_check(
        &t.db(),
        t.id(A),
        &t.vol(A),
        &Default::default(),
        &AtomicU64::new(0),
        &no(),
    )
    .unwrap();
    assert!(!clear(&t, &p, false).unwrap().files.eq(&0));
    assert!(!p.exists());
}

#[test]
fn a_disk_without_its_label_cannot_be_verified() {
    let (t, p) = start();
    back_up(&t, &p, &[A], false);
    let l = ditto::disk::label_path(&t.drive(A));
    fs::remove_file(l).unwrap();
    assert!(run_verify(
        &t.db(),
        t.id(A),
        &t.vol(A),
        &Default::default(),
        &AtomicU64::new(0),
        &no()
    )
    .is_err());
    let cat = t.cat();
    let e = cat
        .entry_at(t.id(A), "Lantern S1/notes.txt")
        .unwrap()
        .unwrap();
    assert_eq!(e.checked, UNREAD);
}

// ----- delete what's archived -----------------------------------------------------------------

#[test]
fn only_archived_files_go() {
    let (t, p) = start();
    back_up(&t, &p, &[A, B], true);
    put(&p, "cam/new.mov", &big(9, 5000));
    later(&p, "notes.txt", b"other");
    put(&p, "vfx/.DS_Store", b"junk");
    put(&p, "audio/._mix & master.wav", &[0, 5, 0x16, 7, 1]);
    t.scan("work");
    let archives = (contents(&t.drive(A)), contents(&t.drive(B)));
    let r = clear(&t, &p, true).unwrap();
    assert_eq!(r.files, 15);
    let kept: Vec<&str> = r.kept.iter().map(|k| k.0.as_str()).collect();
    assert_eq!(kept, ["Lantern S1/cam/new.mov", "Lantern S1/notes.txt"]);
    let left: Vec<String> = contents(&p).into_keys().collect();
    assert_eq!(left, ["cam/new.mov", "notes.txt"]);
    assert!(!p.join("vfx").exists() && !p.join("audio").exists());
    assert_eq!(archives, (contents(&t.drive(A)), contents(&t.drive(B))));
    let cat = t.cat();
    assert!(cat
        .entry_at(t.id("work"), "Lantern S1/cam/A001.mov")
        .unwrap()
        .is_none());
    assert!(cat
        .entry_at(t.id("work"), "Lantern S1/cam/new.mov")
        .unwrap()
        .is_some());
}

#[test]
fn one_backup_or_a_backup_drive_is_refused() {
    let (t, p) = start();
    back_up(&t, &p, &[A], true);
    stays(&t, &p, "Only 1 verified copy");
    back_up(&t, &p, &[B], true);
    let on = t.drive(A).join("Lantern S1");
    for m in [t.mounted(), alone(&t)] {
        let before = contents(&on);
        let r = delete::clear(
            &t.db(),
            &[on.clone()],
            &m,
            false,
            &Default::default(),
            &AtomicU64::new(0),
            &no(),
        )
        .unwrap();
        assert_eq!(r.files, 0, "{r:?}");
        assert_eq!(contents(&on), before);
    }
    // A damaged original with its old size and date is caught by reading it again.
    let f = p.join("cam/A001.mov");
    let was = fs::metadata(&f).unwrap().modified().unwrap();
    flip(&f, 10);
    set_time(&f, was);
    let e = format!("{:#}", clear(&t, &p, true).unwrap_err());
    assert!(e.contains("Nothing was deleted"), "{e}");
    assert_eq!(contents(&p).len(), 16);
}

// ----- quick compare --------------------------------------------------------------------------

fn compare(t: &T) -> pair::Compared {
    pair::compare(
        &t.db(),
        &(t.id(A), t.vol(A)),
        &(t.id(B), t.vol(B)),
        &Default::default(),
        &no(),
    )
    .unwrap()
}

#[test]
fn a_quick_compare_finds_what_is_missing_and_copies_it() {
    let (t, p) = start();
    back_up(&t, &p, &[A, B], true);
    let c = compare(&t);
    assert!(c.identical());
    assert_eq!((c.files, c.verified), (16, 16));
    // Sorted into other folders on one side is still the same.
    let b = t.drive(B).join("Lantern S1");
    fs::create_dir_all(b.join("01_cam_orig")).unwrap();
    fs::rename(b.join("cam/A001.mov"), b.join("01_cam_orig/A001.mov")).unwrap();
    assert!(compare(&t).identical());
    // What a repair left behind is nobody's file.
    put(&t.drive(B), "FOUND.000/FILE0000.CHK", &big(8, 321));
    let c = compare(&t);
    assert!(c.identical(), "{c:?}");
    assert_eq!(c.pieces, [(0, 0), (1, 321)]);
    // Missing, cut short, and a frame gone.
    fs::remove_file(b.join("cam/A002.mov")).unwrap();
    fs::write(b.join("notes.txt"), b"no").unwrap();
    fs::remove_file(b.join("vfx/sh010.0012.exr")).unwrap();
    put(&t.drive(B), "Only here/x.mov", &big(7, 777));
    let c = compare(&t);
    let names = |v: &[pair::Item]| v.iter().map(|i| i.path.clone()).collect::<Vec<_>>();
    assert!(
        names(&c.only_a).contains(&"Lantern S1/cam/A002.mov".to_string()),
        "{c:?}"
    );
    assert!(names(&c.only_b).contains(&"Only here/x.mov".to_string()));
    assert!(c.differ.iter().any(|d| d.0.path == "Lantern S1/notes.txt"));
    // Copy across in both directions. What differs is left for a person.
    for (from, to, v) in [(A, B, &c.only_a), (B, A, &c.only_b)] {
        let list = pair::to_copy(&t.drive(from), v, |p| p.to_string());
        let p = Default::default();
        let db = t.db();
        let r = backup::run(job(&t, &db, &p, vec![], list, &[t.target(to)], true)).unwrap();
        assert!(r.complete(&r.drives[0]), "{r:?}");
    }
    let c = compare(&t);
    assert!(c.only_a.is_empty() && c.only_b.is_empty(), "{c:?}");
    assert_eq!(c.differ.len(), 1);
}

#[test]
fn a_compare_never_makes_anything_verified() {
    let (t, p) = start();
    back_up(&t, &p, &[A, B], false);
    let c = compare(&t);
    assert!(c.identical());
    assert_eq!((c.verified, c.verified_at), (0, 0));
    stays(&t, &p, "waiting to be verified");
}

// ----- compare and delete ---------------------------------------------------------------------

fn both(t: &T) -> Vec<Target> {
    vec![t.target(A), t.target(B)]
}

fn against(t: &T, p: &Path) -> anyhow::Result<pair::Against> {
    delete::compare(
        &t.db(),
        p,
        &both(t),
        &t.mounted(),
        &Default::default(),
        &no(),
    )
}

fn clear_compared(t: &T, p: &Path) -> anyhow::Result<Cleared> {
    delete::clear_compared(
        &t.db(),
        p,
        &both(t),
        &t.mounted(),
        &Default::default(),
        &no(),
    )
}

fn refused(t: &T, p: &Path, why: &str) {
    let before = contents(p);
    let e = format!("{:#}", clear_compared(t, p).unwrap_err());
    assert!(e.contains(why), "{e}");
    assert_eq!(contents(p), before);
}

/// Copies made by hand, which DITTO has never read.
fn by_hand(t: &T, p: &Path) {
    for d in [A, B] {
        for (f, _) in contents(p) {
            let to = t.drive(d).join("Lantern S1").join(&f);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(p.join(&f), &to).unwrap();
            set_time(&to, fs::metadata(p.join(&f)).unwrap().modified().unwrap());
        }
    }
}

#[test]
fn a_compare_unlocks_a_delete_and_fills_in_what_is_missing() {
    let (t, p) = start();
    by_hand(&t, &p);
    t.scan(A);
    t.scan(B);
    stays(&t, &p, "Not backed up");
    let b = t.drive(B).join("Lantern S1");
    fs::remove_file(b.join("cam/A002.mov")).unwrap();
    fs::remove_file(b.join("vfx/sh010.0007.exr")).unwrap();
    fs::write(b.join("notes.txt"), b"old").unwrap();
    refused(&t, &p, "On Backup20 B");
    let a = against(&t, &p).unwrap();
    assert!(!a.complete() && a.sides[0].complete());
    let pr = Default::default();
    let db = t.db();
    let r = pair::finish(&a, &both(&t), |list, to| {
        job(&t, &db, &pr, vec![], list, &[to], false)
    })
    .unwrap();
    assert!(r.iter().all(|r| r.complete(&r.drives[0])), "{r:?}");
    assert!(against(&t, &p).unwrap().complete(), "{:?}", against(&t, &p));
    let was = contents(&p);
    let r = clear_compared(&t, &p).unwrap();
    assert_eq!((r.files, r.kept.len()), (16, 0));
    assert!(!p.exists());
    for d in [A, B] {
        let now = contents(&t.drive(d).join("Lantern S1"));
        for (f, h) in &was {
            assert_eq!(now.get(f), Some(h), "{d}: {f}");
        }
    }
    // The cut-off version that was there wasn't thrown away.
    assert!(contents(&b)
        .keys()
        .any(|k| k.starts_with("_older_versions/")));
}

#[test]
fn new_files_join_a_copy_that_was_sorted_before() {
    let (t, p) = start();
    by_hand(&t, &p);
    for d in [A, B] {
        let old = t.drive(d).join("Lantern S1");
        let new = t.drive(d).join("2025-11_lantern_s1");
        fs::create_dir_all(&new).unwrap();
        fs::rename(old.join("cam"), new.join("01_cam_orig")).unwrap();
        fs::rename(old.join("audio"), new.join("03_audio")).unwrap();
        fs::rename(old.join("vfx"), new.join("08_vfx")).unwrap();
        fs::rename(&old, new.join("12_documents")).unwrap();
        t.scan(d);
    }
    put(&p, "05_resolve/grade.drp", b"drp");
    put(&p, "cam/A003.mov", &big(8, 800));
    let to = [t.id(A), t.id(B)];
    let x = pair::same_place(&t.cat(), &p, &to, &no()).unwrap().unwrap();
    let (db, pr) = (t.db(), Default::default());
    let mut b = job(&t, &db, &pr, vec![p.clone()], vec![], &both(&t), true);
    b.sorted.insert(p.clone(), x);
    let r = backup::run(b).unwrap();
    for d in &r.drives {
        assert!(r.complete(d), "{r:?}");
        assert_eq!((d.copied, d.replaced), (2, 0));
    }
    assert!(!t.drive(A).join("Lantern S1").exists());
    let got = contents(&t.drive(B).join("2025-11_lantern_s1"));
    assert!(got.contains_key("05_resolve/grade.drp") && got.contains_key("01_cam_orig/A003.mov"));
    clear(&t, &p, false).unwrap();
    assert!(!p.exists());
    // Something else with a few equal files isn't taken for the same project.
    let q = t.drive("work").join("Other");
    put(&q, "a.mov", &big(20, 100));
    put(&q, "b.mov", &big(21, 100));
    put(&q, "notes.txt", b"notes");
    assert!(pair::same_place(&t.cat(), &q, &to, &no())
        .unwrap()
        .is_none());
}

#[test]
fn missing_files_land_beside_their_neighbours_in_a_sorted_copy() {
    let (t, p) = start();
    by_hand(&t, &p);
    for d in [A, B] {
        let old = t.drive(d).join("Lantern S1");
        let new = t.drive(d).join("2025-11_lantern_s1");
        fs::create_dir_all(new.join("12_documents")).unwrap();
        fs::rename(old.join("cam"), new.join("01_cam_orig")).unwrap();
        fs::rename(old.join("audio"), new.join("03_audio")).unwrap();
        fs::rename(old.join("vfx"), new.join("08_vfx")).unwrap();
        fs::rename(old.join("notes.txt"), new.join("12_documents/notes.txt")).unwrap();
        fs::remove_dir(old).unwrap();
    }
    put(&p, "cam/A003.mov", &big(8, 800));
    put(&p, "loose.mov", &big(9, 900));
    let a = against(&t, &p).unwrap();
    let pr = Default::default();
    let db = t.db();
    pair::finish(&a, &both(&t), |list, to| {
        job(&t, &db, &pr, vec![], list, &[to], false)
    })
    .unwrap();
    let got = contents(&t.drive(A).join("2025-11_lantern_s1"));
    assert!(got.contains_key("01_cam_orig/A003.mov"), "{:?}", got.keys());
    assert!(
        got.contains_key("00_downloads/loose.mov"),
        "{:?}",
        got.keys()
    );
    clear_compared(&t, &p).unwrap();
    assert!(!p.exists());
}

#[test]
fn a_compare_cannot_be_fooled() {
    let (t, p) = start();
    back_up(&t, &p, &[A, B], true);
    // DITTO knows this copy is wrong, even though it looks the same from the outside.
    let f = t.drive(A).join("Lantern S1/cam/A001.mov");
    let was = fs::metadata(&f).unwrap().modified().unwrap();
    flip(&f, 5);
    set_time(&f, was);
    run_check(
        &t.db(),
        t.id(A),
        &t.vol(A),
        &Default::default(),
        &AtomicU64::new(0),
        &no(),
    )
    .unwrap();
    refused(&t, &p, "has shown errors");
    let (t, p) = start();
    by_hand(&t, &p);
    // The same disk twice, one drive, or the folder on a backup drive itself.
    let m = t.mounted();
    let two = |a: Target, b: Target| {
        delete::clear_compared(&t.db(), &p, &[a, b], &m, &Default::default(), &no())
    };
    assert!(two(t.target(A), t.target(A)).is_err());
    let mut same = t.target(B);
    same.vol.disk = t.vol(A).disk;
    assert!(two(t.target(A), same).is_err());
    assert!(
        delete::clear_compared(&t.db(), &p, &[t.target(A)], &m, &Default::default(), &no())
            .is_err()
    );
    refused(&t, &t.drive(A).join("Lantern S1"), "backup drive");
    // A hidden file nobody backed up.
    put(&p, "cam/._odd", b"not finder");
    refused(&t, &p, "cam/._odd");
    fs::remove_file(p.join("cam/._odd")).unwrap();
    assert!(p.join("cam/A001.mov").exists());
    clear_compared(&t, &p).unwrap();
}

// ----- MHL ------------------------------------------------------------------------------------

#[test]
fn every_backup_leaves_a_list_that_can_be_checked() {
    let (t, p) = start();
    back_up(&t, &p, &[A, B], false);
    let on = t.drive(A).join("Lantern S1");
    let check = |p: &Path| mhl::check(p, &Default::default(), &AtomicU64::new(0), &no()).unwrap();
    let c = check(&on);
    assert_eq!(
        (c.lists, c.good, c.bad.len(), c.unknown),
        (1, 16, 0, 0),
        "{c:?}"
    );
    put(&p, "cam/A003.mov", &big(5, 5000));
    back_up(&t, &p, &[A, B], true);
    let lists: Vec<_> = contents(&on.join("ascmhl")).into_keys().collect();
    assert_eq!(lists.len(), 3, "{lists:?}");
    assert_eq!(check(&on).good, 17);
    // The list isn't mistaken for a part of the project.
    let c = t.cat();
    let e = |d: &str| c.entry_at(t.id(d), "Lantern S1").unwrap().unwrap();
    assert!(e(A).content.is_some() && e(A).content == e(B).content);
    // The reference tool agrees, where it's installed.
    if let Ok(o) = std::process::Command::new("ascmhl-debug")
        .arg("verify")
        .arg(&on)
        .output()
    {
        assert!(
            o.status.success(),
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
    }
    flip(&on.join("cam/A003.mov"), 9);
    fs::remove_file(on.join("notes.txt")).unwrap();
    let c = check(&on);
    assert_eq!(c.bad.len(), 2, "{c:?}");
    // A list that was tampered with is refused.
    let l = on.join("ascmhl").join(&lists[0]);
    let text = fs::read_to_string(&l).unwrap();
    fs::write(&l, text.replace("A001", "A00X")).unwrap();
    assert!(mhl::find(&on).is_err());
}

#[test]
fn older_lists_are_read_too() {
    let t = T::new();
    let p = t.drive("card");
    put(&p, "CLIP/a.mov", b"abc");
    put(&p, "CLIP/b.mov", b"abc");
    put(&p, "CLIP/c.mov", b"abc");
    put(&p, "CLIP/d.mov", b"abc");
    let h = |f: &str, k: &str, v: &str| {
        format!("<hash><file>CLIP\\{f}</file><size>3</size><{k}>{v}</{k}></hash>")
    };
    let list = format!(
        "<?xml version=\"1.0\"?><hashlist version=\"1.1\">{}{}{}{}{}</hashlist>",
        h("a.mov", "md5", "900150983cd24fb0d6963f7d28e17f72"),
        h("b.mov", "sha1", "A9993E364706816ABA3E25717850C26C9CD0D89D"),
        h("c.mov", "xxhash64be", "44bc2cf5ad770999"),
        h("d.mov", "md5", "00000000000000000000000000000000"),
        h("../../x", "md5", "0"),
    );
    fs::write(p.join("card.mhl"), list).unwrap();
    assert!(mhl::has_any(&p));
    let c = mhl::check(&p, &Default::default(), &AtomicU64::new(0), &no()).unwrap();
    assert_eq!(c.good, 3, "{c:?}");
    assert_eq!(c.bad.len(), 2, "{c:?}");
}

#[test]
fn a_list_that_came_with_the_footage_is_left_alone() {
    let (t, p) = start();
    back_up(&t, &p, &[A], true);
    // Bring a project back with the list in it, and back that up.
    let work = t.drive("work").join("Restored");
    for (f, _) in contents(&t.drive(A).join("Lantern S1")) {
        put(
            &work,
            &f,
            &fs::read(t.drive(A).join("Lantern S1").join(&f)).unwrap(),
        );
    }
    back_up(&t, &work, &[B], true);
    let on = t.drive(B).join("Restored");
    let clean = |p: &Path| contents(p);
    assert_eq!(clean(&on), clean(&work));
    let r = back_up(&t, &work, &[B], true);
    assert_eq!(r.drives[0].copied, 0);
    assert!(t.drive(B).join("_ditto/mhl").is_dir());
}

// ----- folders --------------------------------------------------------------------------------

#[test]
fn turnovers_downloads_and_own_names() {
    let t = T::new();
    let p = t.drive("work").join("Harbor");
    put(&p, "Turnover_0412/ep1.mov", b"1");
    put(&p, "Turnover_0412/ep1.edl", b"2");
    put(&p, "ep2 raw stringout v1.mov", b"3");
    put(&p, "00_downloads/song.wav", b"4");
    put(&p, "00_downloads/what.mov", b"5");
    put(&p, "cut.edl", b"6");
    t.scan("work");
    let (cat, d) = (t.cat(), t.id("work"));
    let mut plan = reorg::propose(&cat, d, "Harbor").unwrap();
    let to = |p: &reorg::Plan, f: &str| p.units.iter().find(|u| u.from == f).unwrap().to.clone();
    assert_eq!(
        to(&plan, "Turnover_0412").as_deref(),
        Some(reorg::STRINGOUTS)
    );
    assert_eq!(
        to(&plan, "ep2 raw stringout v1.mov").as_deref(),
        Some(reorg::STRINGOUTS)
    );
    assert_eq!(
        to(&plan, "00_downloads/song.wav").as_deref(),
        Some("03_audio")
    );
    assert_eq!(to(&plan, "00_downloads/what.mov"), None);
    let extra = plan.add_folder();
    plan.names.insert(extra.clone(), "Screeners".into());
    plan.names.insert("01_cam_orig".into(), "01_Camera".into());
    for u in plan.units.iter_mut().filter(|u| u.to.is_none()) {
        u.to = Some(extra.clone());
    }
    plan.new_name = "harbor".into();
    let m = reorg::moves(&cat, d, &plan).unwrap();
    let goes = |f: &str| reorg::follow(&m, &format!("Harbor/{f}")).unwrap();
    assert_eq!(
        goes("Turnover_0412/ep1.edl"),
        "harbor/01_Camera/stringouts/Turnover_0412/ep1.edl"
    );
    assert_eq!(goes("00_downloads/what.mov"), "harbor/Screeners/what.mov");
    assert_eq!(goes("cut.edl"), "harbor/04_editorial/cut.edl");
    for bad in ["", "a/b", "con", "03_audio", "ASCMHL", ".x"] {
        plan.names.insert(extra.clone(), bad.into());
        assert!(reorg::moves(&cat, d, &plan).is_err(), "{bad:?}");
    }
}

// ----- the index ------------------------------------------------------------------------------

#[test]
fn the_index_says_what_a_delete_would() {
    let (t, p) = start();
    let status = |d: &str, path: &str| {
        let cat = t.cat();
        let all = standing::all(&cat).unwrap();
        let e = cat.entry_at(t.id(d), path).unwrap().unwrap();
        all.get(e.id).status()
    };
    let w = |f: &str| status("work", f);
    assert_eq!(w("Lantern S1"), Status::Nothing);
    back_up(&t, &p, &[A, B], false);
    assert_eq!(w("Lantern S1"), Status::Waiting);
    verify(&t, A);
    assert_eq!(w("Lantern S1/notes.txt"), Status::Waiting);
    verify(&t, B);
    assert_eq!(w("Lantern S1"), Status::Both);
    assert_eq!(status(A, "Lantern S1"), Status::Both);
    put(&p, "cam/new.mov", &big(9, 5000));
    t.scan("work");
    assert_eq!(w("Lantern S1"), Status::Partly);
    assert_eq!(w("Lantern S1/cam/new.mov"), Status::Nothing);
    // A working file DITTO hasn't read since it was touched may still be the one in the backups.
    let f = std::fs::File::options()
        .write(true)
        .open(p.join("notes.txt"))
        .unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(99))
        .unwrap();
    drop(f);
    t.scan("work");
    assert_eq!(w("Lantern S1/notes.txt"), Status::Unread);
    assert_eq!(w("Lantern S1/audio"), Status::Both);
    // A found drive with a copy under another name that nobody has read yet.
    put(&t.drive("Found"), "old/renamed.mov", &big(9, 5000));
    t.scan("Found");
    assert_eq!(w("Lantern S1/cam/new.mov"), Status::Unread);
    clear(&t, &p, false).unwrap();
    assert_eq!(status(A, "Lantern S1/notes.txt"), Status::Archive);
    // An error on one drive takes its copies out of the count, here and in a delete.
    t.cat()
        .set_problems(t.id(A), "check", &[("x".into(), "bad".into())])
        .unwrap();
    assert_eq!(status(B, "Lantern S1/notes.txt"), Status::One);
}

#[test]
fn pairs_are_named_together() {
    let n = ["Backup9 A", "Backup9 B", "Backup10 A", "WORK SSD"];
    assert_eq!(standing::short(&n), "Backup9 A + B, Backup10 A, WORK SSD");
}

#[test]
fn a_list_follows_its_project_when_it_is_reorganized() {
    let (t, p) = start();
    back_up(&t, &p, &[A, B], true);
    let plan = {
        let mut plan = reorg::propose(&t.cat(), t.id(A), "Lantern S1").unwrap();
        for u in plan.units.iter_mut().filter(|u| u.to.is_none()) {
            u.to = Some("12_documents".into());
        }
        plan
    };
    let go = |undo: bool| {
        let (db, id, v) = (t.db(), t.id(A), t.vol(A));
        let (p, n, c) = Default::default();
        if undo {
            reorg::undo(&db, "abc", id, &v, &p, &n, &c).unwrap()
        } else {
            reorg::apply(&db, "abc", &plan, id, &v, &p, &n, &c).unwrap()
        }
    };
    let good = |name: &str| {
        let on = t.drive(A).join(name);
        let c = mhl::check(&on, &Default::default(), &AtomicU64::new(0), &no()).unwrap();
        assert_eq!((c.lists, c.good, c.bad.len()), (1, 16, 0), "{c:?}");
    };
    go(false);
    good(&plan.new_name);
    assert!(!t.drive(A).join("Lantern S1").exists());
    go(true);
    good("Lantern S1");
    assert!(!t.drive(A).join(&plan.new_name).exists());
}

#[test]
fn resolve_projects_keep_their_links() {
    let t = T::new();
    let mut cat = t.cat();
    let project = |k: &str, changed| resolve::Project {
        key: k.into(),
        name: k.into(),
        changed,
        ..Default::default()
    };
    let lib = |v: Vec<resolve::Project>| resolve::Library {
        name: "Color".into(),
        projects: v,
        failed: vec![],
    };
    cat.resolve_seen(&lib(vec![project("a", 5), project("b", 6)]))
        .unwrap();
    cat.resolve_link("Color", "a", "/work/A").unwrap();
    let k = cat
        .resolve_projects()
        .unwrap()
        .into_iter()
        .find(|k| k.key == "a")
        .unwrap();
    cat.resolve_archived(&k, true).unwrap();
    cat.resolve_seen(&lib(vec![project("a", 9), project("c", 7)]))
        .unwrap();
    let v = cat.resolve_projects().unwrap();
    let keys: Vec<&str> = v.iter().map(|k| k.key.as_str()).collect();
    assert_eq!(keys, ["a", "c"]);
    assert_eq!(
        (v[0].folder.as_str(), v[0].archived, v[0].changed),
        ("/work/A", 5, 9)
    );
    cat.resolve_link("Color", "a", "/work/B").unwrap();
    assert_eq!(cat.resolve_projects().unwrap()[0].archived, 0);
    let folders = ["Harbor Coffee spot", "Lantern S1", "Museum loop"];
    assert_eq!(
        resolve::guess("Harbor_Coffee_color_v3", &folders),
        Some("Harbor Coffee spot")
    );
    assert_eq!(resolve::guess("LUT tests", &folders), None);
}

#[test]
fn folders_with_the_same_name_show_what_every_drive_has() {
    let t = T::new();
    let (w, b) = (t.drive("work"), t.drive("Backup9 A"));
    // An empty one on the working drive hid the full one on the backup drive.
    std::fs::create_dir_all(w.join("archive")).unwrap();
    put(&b, "Archive/2019_spot/a.mov", &big(1, 900));
    put(&b, "Archive/2020_film/b.mov", &big(2, 900));
    put(&w, "show/both.mov", &big(3, 900));
    put(&w, "show/day1/new.mov", &big(4, 900));
    put(&b, "show/both.mov", &big(3, 900));
    put(&b, "show/day1/old.mov", &big(5, 900));
    put(&b, "show/readme.txt", b"one");
    put(&w, "show/readme.txt", b"other!");
    t.scan("work");
    t.scan("Backup9 A");
    let cat = t.cat();
    let work = t.id("work");
    cat.set_role(work, Role::Work).unwrap();
    cat.set_role(t.id("Backup9 A"), Role::Backup).unwrap();
    let working = std::collections::HashSet::from([work]);
    let all = cat.projects().unwrap();
    let open = |name: &str| {
        let p = all
            .iter()
            .find(|p| p.title.eq_ignore_ascii_case(name))
            .unwrap();
        let spots = p
            .places
            .iter()
            .filter_map(|x| x.entry.clone())
            .map(|e| (e.clone(), e.name))
            .collect();
        (
            standing::main_place(p).unwrap().0.drive,
            standing::inside(&cat, &spots, &working).unwrap(),
        )
    };
    let names = |v: &[standing::Spots]| -> Vec<String> {
        v.iter()
            .map(|r| format!("{} x{}", r[0].0.name, r.len()))
            .collect()
    };
    let (main, v) = open("archive");
    assert_eq!(main, t.id("Backup9 A"));
    assert_eq!(names(&v), ["2019_spot x1", "2020_film x1"]);
    let (main, v) = open("show");
    assert_eq!(main, work);
    // The two readme files aren't the same file.
    assert_eq!(
        names(&v),
        ["day1 x2", "both.mov x2", "readme.txt x1", "readme.txt x1"]
    );
    assert_eq!(v[1][0].0.drive, work);
    let day = standing::inside(&cat, &v[0], &working).unwrap();
    assert_eq!(names(&day), ["new.mov x1", "old.mov x1"]);
    assert_eq!(day[1][0].1.to_lowercase(), "show/day1/old.mov");
}
