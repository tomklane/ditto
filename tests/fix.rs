mod common;
use common::*;
use ditto::fix::{self, Wrong};
use ditto::health::{Health, FAILING, HEALTH, MESSY};
use std::cell::Cell;
use std::fs;

fn no() -> std::sync::atomic::AtomicBool {
    Default::default()
}

fn well() -> Health {
    Health {
        files: Some(true),
        ..Default::default()
    }
}

fn set() -> T {
    let t = T::new();
    for d in ["Backup1 A", "Backup1 B"] {
        let p = t.drive(d);
        put(&p, "Lantern/a.mov", &big(1, 200_000));
        put(&p, "Lantern/b.mov", &big(2, 200_000));
        t.backup_drive(d);
        t.scan(d);
    }
    t
}

fn say(t: &T, d: &str, kind: &str, what: &str) {
    let v = [(String::new(), what.to_string())];
    t.cat().set_problems(t.id(d), kind, &v).unwrap();
}

fn mend(
    t: &T,
    anyway: bool,
    m: &dyn Fn(&ditto::volumes::Volume) -> anyhow::Result<Health>,
) -> Result<fix::Repaired, String> {
    let d = "Backup1 B";
    fix::repair(
        &t.db(),
        t.id(d),
        &t.vol(d),
        anyway,
        &Default::default(),
        &no(),
        m,
    )
    .map_err(|e| format!("{e:#}"))
}

#[test]
fn it_knows_what_the_other_drive_has() {
    let t = set();
    let b = t.id("Backup1 B");
    assert!(fix::look(&t.cat(), b).unwrap().is_none());
    say(&t, "Backup1 B", HEALTH, MESSY);
    let f = fix::look(&t.cat(), b).unwrap().unwrap();
    assert_eq!(
        (f.wrong, f.both, f.verified, f.only),
        (Wrong::List, 2, 0, (0, 0))
    );
    assert!(f.safe() && !f.repaired());
    assert_eq!(f.other.unwrap().1, "Backup1 A");
    // Something only here, and something that isn't the same.
    put(&t.drive("Backup1 B"), "new.mov", &big(3, 1000));
    put(&t.drive("Backup1 B"), "Lantern/b.mov", &big(4, 5000));
    t.scan("Backup1 B");
    let f = fix::look(&t.cat(), b).unwrap().unwrap();
    assert_eq!((f.both, f.only), (1, (2, 6000)));
    assert!(!f.safe());
    // A drive that's failing isn't a safe place either.
    say(&t, "Backup1 A", HEALTH, FAILING);
    assert!(!fix::look(&t.cat(), b).unwrap().unwrap().safe());
    let a = fix::look(&t.cat(), t.id("Backup1 A")).unwrap().unwrap();
    assert_eq!(a.wrong, Wrong::Drive);
}

#[test]
fn leftovers_of_a_repair_say_it_was_done() {
    let t = set();
    let b = t.id("Backup1 B");
    say(&t, "Backup1 B", HEALTH, MESSY);
    put(
        &t.drive("Backup1 B"),
        "FOUND.000/FILE0000.CHK",
        &big(3, 1000),
    );
    t.scan("Backup1 B");
    let f = fix::look(&t.cat(), b).unwrap().unwrap();
    // They aren't files of yours, so nothing is missing elsewhere.
    assert!(f.safe() && f.repaired(), "{f:?}");
    assert_eq!(f.pieces.unwrap().0, 1);
    // Checked since, and still damaged: then it does need another one.
    t.cat().log("Checked health", "Backup1 B: no").unwrap();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
    let p = t.drive("Backup1 B").join("FOUND.000/FILE0000.CHK");
    let f = fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(old).unwrap();
    t.scan("Backup1 B");
    assert!(!fix::look(&t.cat(), b).unwrap().unwrap().repaired());
}

#[test]
fn it_says_when_a_repair_did_not_help() {
    let t = set();
    let b = t.id("Backup1 B");
    say(&t, "Backup1 B", HEALTH, MESSY);
    let look = || fix::look(&t.cat(), b).unwrap().unwrap();
    assert!(!look().useless());
    t.cat()
        .log("Checked health", "Backup1 B: has errors")
        .unwrap();
    assert!(!look().useless());
    // Repairs of another drive, and ones that didn't work, say nothing about this.
    t.cat().log("Repaired", "Backup1 A: done").unwrap();
    t.cat().log("Repaired", "Backup1 B: failed").unwrap();
    assert!(!look().useless());
    t.cat().log("Repaired", "Backup1 B: done").unwrap();
    t.cat()
        .log("Checked health", "Backup1 B: has errors")
        .unwrap();
    assert!(look().useless() && !look().repaired());
}

#[test]
fn a_repair_only_starts_when_it_is_safe_and_says_what_it_cost() {
    let t = set();
    let ran = Cell::new(0);
    let fine = |_: &ditto::volumes::Volume| {
        ran.set(ran.get() + 1);
        Ok(well())
    };
    // Nothing's wrong.
    assert!(mend(&t, true, &fine).unwrap_err().contains("no errors"));
    say(&t, "Backup1 B", HEALTH, FAILING);
    assert!(mend(&t, true, &fine).unwrap_err().contains("failing"));
    say(&t, "Backup1 B", HEALTH, MESSY);
    // New on the drive since it was indexed, and nowhere else.
    put(&t.drive("Backup1 B"), "new.mov", &big(3, 1000));
    let e = mend(&t, false, &fine).unwrap_err();
    assert!(e.contains("Nothing was changed. 1 file"), "{e}");
    assert_eq!(ran.get(), 0);
    let r = mend(&t, true, &fine).unwrap();
    assert!(r.lost.is_empty() && r.kept == 3, "{r:?}");
    assert_eq!(ran.get(), 1);
    // One that cuts a file short, loses one and finds a piece.
    fs::remove_file(t.drive("Backup1 B").join("new.mov")).unwrap();
    let bad = |v: &ditto::volumes::Volume| {
        put(&v.mount, "Lantern/a.mov", &big(1, 1000));
        fs::remove_file(v.mount.join("Lantern/b.mov")).unwrap();
        put(&v.mount, "FOUND.000/FILE0000.CHK", &big(9, 10));
        Ok(well())
    };
    let mut r = mend(&t, false, &bad).unwrap();
    r.lost.sort();
    let paths: Vec<&str> = r.lost.iter().map(|l| l.0.as_str()).collect();
    assert_eq!(paths, ["Lantern/a.mov", "Lantern/b.mov"]);
    assert_eq!(r.kept, 0);
    // The other drive wasn't touched.
    assert!(t.drive("Backup1 A").join("Lantern/b.mov").exists());
}
