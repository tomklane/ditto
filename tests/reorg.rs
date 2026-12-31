//! Reorganizes fake projects, undoes it, and tries to do it when it isn't safe.

mod common;
use common::*;
use ditto::backup::Backup;
use ditto::reorg::{self, Moved, Plan};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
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
        catalog: &db,
        name: "harbor".into(),
        sources: vec![src.clone()],
        targets: vec![t.target("Backup19 A"), t.target("Backup19 B")],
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
    put(&root, "p/One/a.txt", b"1");
    put(&root, "p/Two/a.txt", b"2");
    t.backup_drive("Backup19 A");
    let cat = t.cat();
    let a = t.id("Backup19 A");
    let mut p = reorg::propose(&cat, a, "p").unwrap();
    for f in ["One", "Two"] {
        let i = p.units.iter().position(|u| u.from == f).unwrap();
        reorg::split(&cat, a, &mut p, i).unwrap();
    }
    let e = reorg::moves(&cat, a, &p).unwrap_err().to_string();
    assert!(e.contains("same place"), "{e}");
}
