//! Reorganizes fake projects, undoes it, and tries to do it when it isn't safe.

mod common;
use common::*;
use ditto::backup::Backup;
use ditto::reorg::{self, Moved, Plan};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const P: &str = "Harbor Lights";

fn setup() -> (T, PathBuf) {
    let t = T::new();
    let src = t.drive("work").join(P);
    put(&src, "Footage/A001/A001C001.mov", &big(1, 300_000));
    put(&src, "Footage/B001/B001C001.mov", &big(2, 200_000));
    put(&src, "Audio/mix.wav", &big(3, 5000));
    put(&src, "Music/song.mp3", &big(4, 4000));
    put(&src, "Exports/harbor_v1.mov", &big(5, 6000));
    put(&src, "Exports/harbor_final.mov", &big(6, 7000));
    put(&src, "harbor.prproj", &big(7, 900));
    put(&src, "Misc/thing.xyz", &big(8, 100));
    put(&src, ".DS_Store", b"junk");
    for n in 1..=12 {
        put(&src, &format!("Comps/sh.{n:04}.exr"), &big(n as u8, 1000));
    }
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    let p = Default::default();
    let db = t.db();
    let r = ditto::backup::run(Backup {
        placed: vec![],
        verify: true,
        catalog: &db,
        name: "harbor".into(),
        sources: vec![src.clone()],
        targets: vec![t.target("Backup19 A"), t.target("Backup19 B")],
        sorted: Default::default(),
        mounted: t.mounted(),
        lanes: vec![Default::default(), Default::default()],
        progress: &p,
        cancel: Arc::new(AtomicBool::new(false)),
        fault: None,
    })
    .unwrap();
    assert!(r.drives.iter().all(|d| r.complete(d)));
    (t, src)
}

fn at<'a>(p: &'a Plan, from: &str) -> Option<&'a str> {
    p.units
        .iter()
        .find(|u| u.from == from)
        .unwrap_or_else(|| panic!("{from} isn't in the plan"))
        .to
        .as_deref()
}

fn put_in(p: &mut Plan, from: &str, to: &str) {
    p.units.iter_mut().find(|u| u.from == from).unwrap().to = Some(to.into());
}

/// The suggestion, with every open choice made.
fn plan(t: &T) -> Plan {
    let cat = t.cat();
    let a = t.id("Backup19 A");
    let mut p = reorg::propose(&cat, a, P).unwrap();
    let i = p.units.iter().position(|u| u.from == "Exports").unwrap();
    reorg::split(&cat, a, &mut p, i).unwrap();
    put_in(&mut p, "Exports/harbor_final.mov", "11_exports/final");
    put_in(&mut p, "Exports/harbor_v1.mov", "11_exports/review");
    put_in(&mut p, "Misc", "12_documents");
    p.new_name = "2024-03_harbor_lights".into();
    p
}

fn apply(t: &T, p: &Plan, d: &str) -> anyhow::Result<Moved> {
    reorg::apply(
        &t.db(),
        "r1",
        p,
        t.id(d),
        &t.vol(d),
        &Default::default(),
        &Default::default(),
        &AtomicBool::new(false),
    )
}

fn undo(t: &T, d: &str) -> anyhow::Result<Moved> {
    reorg::undo(
        &t.db(),
        "r1",
        t.id(d),
        &t.vol(d),
        &Default::default(),
        &Default::default(),
        &AtomicBool::new(false),
    )
}

/// The same files whatever folders they're in: contents → how many.
fn sums(m: &BTreeMap<String, u128>) -> Vec<u128> {
    let mut v: Vec<u128> = m.values().copied().collect();
    v.sort();
    v
}

#[test]
fn suggestions_are_sensible_and_leave_doubts_open() {
    let (t, _) = setup();
    let p = reorg::propose(&t.cat(), t.id("Backup19 A"), P).unwrap();
    assert_eq!(at(&p, "Footage"), Some("01_cam_orig"));
    assert_eq!(at(&p, "Audio"), Some("03_audio"));
    assert_eq!(at(&p, "Music"), Some("03_audio"));
    assert_eq!(at(&p, "Exports"), Some("11_exports"));
    assert_eq!(at(&p, "Comps"), Some("08_vfx"));
    assert_eq!(at(&p, "harbor.prproj"), Some("04_editorial"));
    assert_eq!(at(&p, "Misc"), None);
    assert!(p.new_name.ends_with("_harbor_lights"), "{}", p.new_name);
    // It can't start until every open choice is made.
    let e = reorg::moves(&t.cat(), t.id("Backup19 A"), &p).unwrap_err();
    assert!(e.to_string().contains("Misc"), "{e}");
}

#[test]
fn one_disk_at_a_time_and_every_file_survives() {
    let (t, _) = setup();
    let p = plan(&t);
    let (a, b) = (t.drive("Backup19 A"), t.drive("Backup19 B"));
    let was = contents(&a.join(P));
    let r = apply(&t, &p, "Backup19 A").unwrap();
    assert!(r.damaged.is_empty() && !r.cut_short, "{r:?}");
    assert_eq!(r.checked, 20);
    assert!(!a.join(P).exists());
    let now = contents(&a.join("2024-03_harbor_lights"));
    assert_eq!(sums(&now), sums(&was));
    for f in [
        "01_cam_orig/A001/A001C001.mov",
        "03_audio/Audio/mix.wav",
        "03_audio/Music/song.mp3",
        "04_editorial/harbor.prproj",
        "08_vfx/sh.0001.exr",
        "11_exports/final/harbor_final.mov",
        "11_exports/review/harbor_v1.mov",
        "12_documents/Misc/thing.xyz",
    ] {
        assert!(now.contains_key(f), "{f} in {:#?}", now.keys());
    }
    // Disk B wasn't touched, and the project still has two checked copies.
    assert_eq!(contents(&b.join(P)), was);
    assert_eq!(
        reorg::blocked(&t.cat(), t.id("Backup19 B"), P).unwrap(),
        None
    );

    // The old names still find it.
    let (found, _) = t.cat().search("footage", 50).unwrap();
    assert!(found
        .iter()
        .any(|f| f.was == "Harbor Lights/Footage" && f.entry.name == "01_cam_orig"));
    let (found, _) = t.cat().search("harbor lights", 50).unwrap();
    assert!(found
        .iter()
        .any(|f| f.entry.name == "2024-03_harbor_lights"));

    // Then disk B.
    apply(&t, &p, "Backup19 B").unwrap();
    assert_eq!(contents(&b.join("2024-03_harbor_lights")), now);
    let pr = t.cat().projects().unwrap();
    assert_eq!(pr.len(), 1);
    assert_eq!(pr[0].copies, ditto::catalog::Copies::Checked(2));

    // And all the way back.
    for d in ["Backup19 A", "Backup19 B"] {
        undo(&t, d).unwrap();
        assert_eq!(contents(&t.drive(d).join(P)), was, "{d}");
        assert!(!t.drive(d).join("2024-03_harbor_lights").exists());
    }
    assert!(t.cat().reorgs().unwrap().is_empty());
    assert_eq!(
        reorg::blocked(&t.cat(), t.id("Backup19 B"), P).unwrap(),
        None
    );
    assert!(undo(&t, "Backup19 A").is_err());
}

#[test]
fn it_needs_two_checked_copies_and_a_matching_index() {
    let (t, _) = setup();
    let p = plan(&t);
    let refused = |t: &T, d: &str, why: &str| {
        let before = contents(&t.drive(d));
        let e = format!("{:#}", apply(t, &p, d).unwrap_err());
        assert!(e.contains(why), "{e}");
        assert_eq!(contents(&t.drive(d)), before);
    };
    // Something was added since the scan.
    let extra = t.drive("Backup19 A").join(P).join("Footage/late.mov");
    fs::write(&extra, b"late").unwrap();
    refused(&t, "Backup19 A", "changed since the drive was scanned");
    // Scanned, but only on one drive.
    t.scan("Backup19 A");
    refused(&t, "Backup19 A", "two checked copies");
    fs::remove_file(&extra).unwrap();
    t.scan("Backup19 A");
    // The copy on B is gone.
    fs::remove_file(t.drive("Backup19 B").join(P).join("Audio/mix.wav")).unwrap();
    t.scan("Backup19 B");
    refused(&t, "Backup19 A", "Only 1 checked copy");
    // The wrong disk.
    ditto::disk::write_label(
        &t.drive("Backup19 A"),
        &ditto::disk::Label {
            id: ditto::disk::new_id(),
            name: "x".into(),
        },
    )
    .unwrap();
    refused(&t, "Backup19 A", "isn't labelled");
}

#[test]
fn a_failed_move_puts_everything_back() {
    let (t, _) = setup();
    let p = plan(&t);
    let root = t.drive("Backup19 A");
    let was = contents(&root.join(P));
    // A file is in the way of one of the later moves.
    put(&root, "2024-03_harbor_lights/12_documents", b"in the way");
    let e = format!("{:#}", apply(&t, &p, "Backup19 A").unwrap_err());
    assert!(e.contains("put back"), "{e}");
    assert_eq!(contents(&root.join(P)), was);
    assert_eq!(
        fs::read(root.join("2024-03_harbor_lights/12_documents")).unwrap(),
        b"in the way"
    );
    assert!(t.cat().reorgs().unwrap().is_empty());
    assert_eq!(
        reorg::blocked(&t.cat(), t.id("Backup19 A"), P).unwrap(),
        None
    );
}

#[test]
fn damage_shows_up_in_the_recheck_and_blocks_the_second_disk() {
    let (t, _) = setup();
    let p = plan(&t);
    let f = t.drive("Backup19 A").join(P).join("Audio/mix.wav");
    let when = fs::metadata(&f).unwrap().modified().unwrap();
    flip(&f, 50);
    set_time(&f, when);
    let r = apply(&t, &p, "Backup19 A").unwrap();
    assert_eq!(r.damaged, ["2024-03_harbor_lights/03_audio/Audio/mix.wav"]);
    // B now holds the only good copy, so it stays as it is.
    let e = format!("{:#}", apply(&t, &p, "Backup19 B").unwrap_err());
    assert!(e.contains("Only 1 checked copy, on Backup19 B"), "{e}");
}

#[test]
fn plans_that_would_lose_something_are_refused() {
    let (t, _) = setup();
    let a = t.id("Backup19 A");
    let cat = t.cat();
    let good = plan(&t);
    reorg::moves(&cat, a, &good).unwrap();
    let mut p = good.clone();
    p.new_name = "Harbor Lights".into();
    assert!(reorg::moves(&cat, a, &p).is_err());
    p.new_name = "../x".into();
    assert!(reorg::moves(&cat, a, &p).is_err());
    let mut p = good.clone();
    put_in(&mut p, "Misc", "../../elsewhere");
    assert!(reorg::moves(&cat, a, &p).is_err());
    // A project with that name is already there.
    put(&t.drive("Backup19 A"), "taken/x.txt", b"x");
    t.scan("Backup19 A");
    let mut p = good.clone();
    p.new_name = "taken".into();
    assert!(reorg::moves(&t.cat(), a, &p)
        .unwrap_err()
        .to_string()
        .contains("already a folder"));
}

#[test]
fn two_files_never_land_in_the_same_place() {
    let t = T::new();
    let root = t.drive("Backup19 A");
    // Both folder names only say what kind of file is inside, so neither is kept.
    put(&root, "p/Exports/a.txt", b"1");
    put(&root, "p/Output/a.txt", b"2");
    t.backup_drive("Backup19 A");
    let cat = t.cat();
    let a = t.id("Backup19 A");
    let mut p = reorg::propose(&cat, a, "p").unwrap();
    for f in ["Exports", "Output"] {
        let i = p.units.iter().position(|u| u.from == f).unwrap();
        reorg::split(&cat, a, &mut p, i).unwrap();
    }
    let e = reorg::moves(&cat, a, &p).unwrap_err().to_string();
    assert!(e.contains("same place"), "{e}");
}

/// A show with one folder per episode, and loose frames.
fn show(t: &T) -> PathBuf {
    let src = t.drive("work").join("Lantern S1");
    for e in ["102", "103"] {
        put(&src, &format!("{e}/pic.mov"), &big(e.as_bytes()[2], 9000));
        put(&src, &format!("{e}/turnover.edl"), e.as_bytes());
        put(
            &src,
            &format!("{e}/Audio/mix.wav"),
            &big(e.as_bytes()[2] + 9, 700),
        );
    }
    for n in 1..=12 {
        put(&src, &format!("103/fx.{n:04}.exr"), &big(n as u8, 500));
    }
    fs::create_dir_all(src.join("102/nothing here")).unwrap();
    src
}

fn sort_show(mut p: Plan) -> Plan {
    for e in ["102", "103"] {
        // Mixed folders are opened up without asking.
        assert!(!p.units.iter().any(|u| u.from == e));
        assert_eq!(at(&p, &format!("{e}/turnover.edl")), Some("04_editorial"));
        assert_eq!(at(&p, &format!("{e}/Audio")), Some("03_audio"));
        assert_eq!(at(&p, &format!("{e}/pic.mov")), None);
        put_in(&mut p, &format!("{e}/pic.mov"), "11_exports/final");
    }
    put_in(&mut p, "102/nothing here", "12_documents");
    put_in(&mut p, "103/fx.[0001-0012].exr", "08_vfx");
    p.new_name = "2025-11_lantern_s1".into();
    p
}

const SHOW: [&str; 6] = [
    "03_audio/102/mix.wav",
    "03_audio/103/mix.wav",
    "04_editorial/102/turnover.edl",
    "04_editorial/103/turnover.edl",
    "08_vfx/103/fx.0001.exr",
    "11_exports/final/103/pic.mov",
];

fn copy(t: &T, src: &Path, sorted: Option<reorg::Sorted>, to: &[&str]) -> ditto::backup::Report {
    let p = Default::default();
    let db = t.db();
    ditto::backup::run(Backup {
        placed: vec![],
        verify: true,
        catalog: &db,
        name: "show".into(),
        sources: vec![src.to_path_buf()],
        sorted: sorted.into_iter().map(|s| (src.to_path_buf(), s)).collect(),
        targets: to.iter().map(|n| t.target(n)).collect(),
        mounted: t.mounted(),
        lanes: to.iter().map(|_| Default::default()).collect(),
        progress: &p,
        cancel: Arc::new(AtomicBool::new(false)),
        fault: None,
    })
    .unwrap()
}

#[test]
fn a_copy_can_be_sorted_while_the_original_stays_as_it_is() {
    let t = T::new();
    let src = show(&t);
    put(&src, "102/._pic.mov", &[0, 5, 0x16, 7, 1, 2]);
    // The only copy, on a backup drive that was never checked.
    let old = t.drive("Backup18 A").join("Lantern S1");
    move_all(&src, &old);
    fs::create_dir_all(old.join("102/nothing here")).unwrap();
    t.backup_drive("Backup18 A");
    t.backup_drive("Backup18 B");
    let before = settled(&old);

    let db = t.dir.path().join("sort.db");
    let (d, p) = reorg::look(&old, &db, &AtomicBool::new(false)).unwrap();
    let cat = ditto::catalog::Catalog::open(&db).unwrap();
    let p = sort_show(p);
    let s = reorg::sorted(&cat, d, &p).unwrap();
    // Something new turned up after the plan was made. It's copied too.
    put(&old, "102/late.mov", b"late");
    let r = copy(&t, &old, Some(s.clone()), &["Backup18 B"]);
    assert!(r.complete(&r.drives[0]), "{r:#?}");
    fs::remove_file(old.join("102/late.mov")).unwrap();
    assert_eq!(
        differences(&before, &settled(&old))
            .into_iter()
            .filter(|d| !d.contains("102\"") && !d.contains("/102"))
            .collect::<Vec<_>>(),
        Vec::<String>::new()
    );

    let new = t.drive("Backup18 B").join("2025-11_lantern_s1");
    let got = contents(&new);
    for f in SHOW {
        assert!(got.contains_key(f), "{f} in {:#?}", got.keys());
    }
    assert!(got.contains_key("102/late.mov"));
    assert!(got.contains_key("11_exports/final/102/._pic.mov"));
    assert!(new.join("12_documents/102/nothing here").is_dir());
    assert!(!new.join("103").exists(), "no empty leftovers");
    fs::remove_file(new.join("102/late.mov")).unwrap();
    fs::remove_dir(new.join("102")).unwrap();
    assert_eq!(sums(&contents(&new)), sums(&contents(&old)));

    // Again: nothing to do.
    let r = copy(&t, &old, Some(s), &["Backup18 B"]);
    assert_eq!(r.drives[0].copied, 0, "{r:#?}");
    // DITTO sees the two as one project with two copies, whatever the folders are called.
    t.scan("Backup18 A");
    let pr = t.cat().projects().unwrap();
    assert_eq!(pr.len(), 1, "{pr:#?}");
    assert_eq!(
        (pr[0].copies.clone(), pr[0].differs),
        (ditto::catalog::Copies::Checked(2), false)
    );
}

#[test]
fn loose_sequences_and_episodes_move_and_come_back() {
    let t = T::new();
    let src = show(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    let r = copy(&t, &src, None, &["Backup19 A", "Backup19 B"]);
    assert!(r.complete(&r.drives[0]) && r.complete(&r.drives[1]));
    let a = t.id("Backup19 A");
    let cat = t.cat();
    let p = sort_show(reorg::propose(&cat, a, "Lantern S1").unwrap());
    let root = t.drive("Backup19 A");
    let was = contents(&root.join("Lantern S1"));
    let r = apply(&t, &p, "Backup19 A").unwrap();
    assert!(r.damaged.is_empty(), "{r:?}");
    let got = contents(&root.join("2025-11_lantern_s1"));
    for f in SHOW {
        assert!(got.contains_key(f), "{f} in {:#?}", got.keys());
    }
    assert!(!root.join("Lantern S1").exists());
    // Half way through, it's still two copies of one project.
    let pr = t.cat().projects().unwrap();
    assert_eq!(
        (pr.len(), pr[0].copies.clone()),
        (1, ditto::catalog::Copies::Checked(2))
    );
    let r = undo(&t, "Backup19 A").unwrap();
    assert!(r.damaged.is_empty(), "{r:?}");
    assert_eq!(contents(&root.join("Lantern S1")), was);
    assert!(!root.join("2025-11_lantern_s1").exists());
}

#[test]
fn a_blocked_frame_puts_the_whole_sequence_back() {
    let t = T::new();
    let src = show(&t);
    t.backup_drive("Backup19 A");
    t.backup_drive("Backup19 B");
    copy(&t, &src, None, &["Backup19 A", "Backup19 B"]);
    let a = t.id("Backup19 A");
    let cat = t.cat();
    let p = sort_show(reorg::propose(&cat, a, "Lantern S1").unwrap());
    let root = t.drive("Backup19 A");
    let was = contents(&root.join("Lantern S1"));
    put(
        &root,
        "2025-11_lantern_s1/08_vfx/103/fx.0007.exr",
        b"in the way",
    );
    let e = format!("{:#}", apply(&t, &p, "Backup19 A").unwrap_err());
    assert!(e.contains("put back"), "{e}");
    assert_eq!(contents(&root.join("Lantern S1")), was);
}
