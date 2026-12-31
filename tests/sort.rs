//! Sorts messy folders in place, and tries it where it shouldn't work.

mod common;
use common::*;
use ditto::catalog::Role;
use ditto::reorg::{self, Plan};
use ditto::sort::{self, Around, Sorted};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

const P: &str = "Client Download (3)";

fn mess(t: &T) -> PathBuf {
    let p = t.drive("work").join(P);
    put(&p, "A001C001.R3D", &big(1, 40_000));
    put(&p, "final mix v2.wav", &big(2, 3000));
    put(&p, "._final mix v2.wav", &[0, 5, 0x16, 7, 9]);
    put(&p, "turnover.edl", b"edl");
    put(&p, "New Folder/logo.psd", &big(3, 900));
    put(&p, "New Folder/New Folder/song.mp3", &big(4, 800));
    put(&p, "Exports/spot_v1.mov", &big(5, 700));
    put(&p, "what is this.bin", &big(6, 60));
    put(&p, ".DS_Store", b"junk");
    for n in 1..=12 {
        put(&p, &format!("plate.{n:04}.dpx"), &big(n as u8, 300));
    }
    p
}

struct Look {
    db: PathBuf,
    drive: i64,
    plan: Plan,
}

fn look(t: &T, src: &Path) -> Look {
    let db = t.dir.path().join("small.db");
    for e in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(t.dir.path().join(format!("small.db{e}")));
    }
    let (drive, mut plan) = reorg::look(src, &db, &AtomicBool::new(false)).unwrap();
    for u in plan.units.iter_mut().filter(|u| u.to.is_none()) {
        u.to = Some(
            if u.from.ends_with(".dpx") {
                "08_vfx"
            } else {
                "12_documents"
            }
            .into(),
        );
    }
    plan.new_name = "2026-12_client".into();
    Look { db, drive, plan }
}

fn apply(t: &T, src: &Path, l: &Look) -> anyhow::Result<Sorted> {
    let home = t.dir.path().join("me");
    sort::apply(
        &t.db(),
        src,
        &l.db,
        l.drive,
        &l.plan,
        &Around {
            drives: &t.mounted(),
            mounts: &[t.drive("New disk")],
            home: Some(&home),
        },
        &Default::default(),
    )
}

/// It says no, for this reason, and nothing moved.
fn refused(t: &T, src: &Path, l: &Look, why: &str) {
    let before = contents(src);
    let e = format!("{:#}", apply(t, src, l).unwrap_err());
    assert!(e.contains(why), "{e}");
    assert_eq!(contents(src), before);
    assert!(sort::list(&t.db()).is_empty());
}

#[test]
fn a_mess_is_sorted_without_a_backup_and_put_back() {
    let t = T::new();
    let src = mess(&t);
    // The work drive is indexed, so the index has to follow.
    t.scan("work");
    t.cat().set_role(t.id("work"), Role::Work).unwrap();
    let was = contents(&src);
    let l = look(&t, &src);
    let s = apply(&t, &src, &l).unwrap();
    assert!(!src.exists());
    let got = contents(&s.folder());
    for f in [
        "01_cam_orig/A001C001.R3D",
        "03_audio/final mix v2.wav",
        "03_audio/._final mix v2.wav",
        "03_audio/New Folder/New Folder/song.mp3",
        "04_editorial/turnover.edl",
        "06_graphics/New Folder/logo.psd",
        "08_vfx/plate.0007.dpx",
        "11_exports/spot_v1.mov",
        "12_documents/what is this.bin",
    ] {
        assert!(got.contains_key(f), "{f} in {:#?}", got.keys());
    }
    assert_eq!(got.len(), was.len());
    let cat = t.cat();
    assert!(cat
        .entry_at(t.id("work"), "2026-12_client/01_cam_orig")
        .unwrap()
        .is_some());
    assert!(cat.entry_at(t.id("work"), P).unwrap().is_none());
    // A file added since stays, and everything else goes back.
    put(&s.folder(), "03_audio/added later.wav", b"new");
    let back = sort::undo(&t.db(), &s.id, &t.mounted(), &Default::default()).unwrap();
    assert_eq!(back, src);
    assert_eq!(
        contents(&src),
        was.into_iter().filter(|(k, _)| k != ".DS_Store").collect()
    );
    assert_eq!(contents(&s.folder()).len(), 1);
    assert!(sort::list(&t.db()).is_empty());
    assert!(sort::undo(&t.db(), &s.id, &t.mounted(), &Default::default()).is_err());
}

#[test]
fn backup_drives_and_system_folders_are_refused() {
    let t = T::new();
    let src = mess(&t);
    let l = look(&t, &src);
    // The same folder on a backup drive, labelled or not, plugged in or not.
    let on = t.drive("Backup19 A").join(P);
    move_all(&src, &on);
    t.scan("Backup19 A");
    t.cat().set_role(t.id("Backup19 A"), Role::Backup).unwrap();
    let l2 = look(&t, &on);
    refused(&t, &on, &l2, "is a backup drive");
    t.backup_drive("Backup19 A");
    refused(&t, &on, &l2, "is a backup drive");
    #[cfg(unix)]
    {
        let alias = t.dir.path().join("alias");
        std::os::unix::fs::symlink(t.drive("Backup19 A"), &alias).unwrap();
        refused(&t, &alias.join(P), &l2, "is a backup drive");
    }
    // A whole drive that was never indexed.
    let l3 = look(&t, &t.drive("New disk"));
    refused(&t, &t.drive("New disk"), &l3, "not a whole drive");
    // The home folder, what's directly in it, and programs.
    let home = t.dir.path().join("me");
    let mounted = t.mounted();
    let no = |p: &Path| {
        let around = Around {
            drives: &mounted,
            mounts: &[],
            home: Some(&home),
        };
        sort::refused(&t.db(), p, &around)
    };
    for (p, why) in [
        (home.clone(), "needs this folder"),
        (home.join("Downloads"), "needs this folder"),
        (home.join("AppData/Thing"), "leaves it alone"),
        (t.dir.path().join("home"), "leaves it alone"),
    ] {
        put(&p, "x.wav", b"x");
        let r = no(&p).unwrap();
        assert!(
            r.as_deref().is_some_and(|r| r.contains(why)),
            "{}: {r:?}",
            p.display()
        );
    }
    put(&home, "Downloads/job/x.wav", b"x");
    assert_eq!(no(&home.join("Downloads/job")).unwrap(), None);
    // A project folder may have the same name as a system one.
    for p in [
        home.join("Projects/Library/job"),
        t.drive("New disk").join("System/Applications/job"),
    ] {
        put(&p, "x.wav", b"x");
        assert_eq!(no(&p).unwrap(), None, "{}", p.display());
    }
    // Nothing of the computer's own.
    #[cfg(windows)]
    let own = "C:\\Windows\\System32";
    #[cfg(not(windows))]
    let own = "/usr/bin";
    assert!(no(Path::new(own)).unwrap().is_some());
    drop(l);
}

#[test]
fn it_only_does_what_was_shown() {
    let t = T::new();
    let src = mess(&t);
    let l = look(&t, &src);
    // Still downloading.
    put(&src, "part two.mov", b"more");
    refused(&t, &src, &l, "changed since");
    let l = look(&t, &src);
    // A folder with the new name is already there.
    put(&t.drive("work"), "2026-12_client/x.txt", b"x");
    refused(&t, &src, &l, "already a folder");
    // Something undecided.
    let mut l = l;
    l.plan.new_name = "2026-12_other".into();
    l.plan.units[0].to = None;
    refused(&t, &src, &l, "Choose where");
}

#[test]
#[cfg(unix)]
fn a_failed_move_puts_everything_back() {
    use std::os::unix::fs::PermissionsExt;
    let t = T::new();
    let src = mess(&t);
    // Sorting under its own name, with something in the way that the plan can't know about.
    let clean = t.drive("work").join("2026-12_client");
    fs::rename(&src, &clean).unwrap();
    let l = look(&t, &clean);
    let was = contents(&clean);
    // A folder nobody may change. Root can, so then there's nothing to test.
    let locked = clean.join("New Folder");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    let r = apply(&t, &clean, &l);
    let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o755));
    if let Err(e) = r {
        assert!(format!("{e:#}").contains("put back"), "{e:#}");
        assert_eq!(contents(&clean), was);
        assert!(sort::list(&t.db()).is_empty());
    }
}
