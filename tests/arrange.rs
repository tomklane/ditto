//! One plan for the whole archive.

mod common;
use common::*;
use ditto::arrange::{self, Kind, Plan, Spare, Why};
use ditto::catalog::{Catalog, Role};
use ditto::health::{FAILING, HEALTH};
use ditto::jobs;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64};

fn no() -> AtomicBool {
    AtomicBool::new(false)
}

/// Two sets and a working drive, messy in the ways that happen over the years.
fn messy() -> T {
    let t = T::new();
    for d in ["Backup3 A", "Backup3 B"] {
        let p = t.drive(d);
        put(
            &p,
            "archive/Night_Boat.dra/MediaFiles/c1.mov",
            &big(1, 300_000),
        );
        put(&p, "archive/Night_Boat.dra/project.drp", b"resolve");
        put(&p, "archive/Night Boat/Footage/c1.mov", &big(1, 300_000));
        put(&p, "archive/Night Boat/EXPORTS/final.mov", &big(2, 200_000));
        put(&p, "archive/Night Boat/notes.odd", b"keep me beside");
        put(&p, "archive/lemon_20170216/Audio/a.wav", &big(3, 150_000));
        put(
            &p,
            "archive/lemon_20170216/Footage/A/x.mov",
            &big(4, 400_000),
        );
        put(&p, "archive/lemon_20170216/VO/b.wav", &big(5, 150_000));
        put(&p, "zoe_projects/2017-06-08/r.mov", &big(6, 250_000));
        put(&p, "zoe_projects/Gate/r2.mov", &big(7, 250_000));
        put(&p, "Pictures_2017-03-14/trip/p1.jpg", &big(8, 180_000));
        put(&p, "LUTS/a.cube", b"lut");
        put(&p, "loose.mov", &big(9, 120_000));
    }
    for d in ["BACKUP_05A", "BACKUP_05B"] {
        let p = t.drive(d);
        // The same project under another name, and pictures again.
        put(&p, "Lemon (old)/cam/x.mov", &big(4, 400_000));
        put(&p, "Pictures/2019/p1.jpg", &big(8, 180_000));
        put(&p, "Pictures/2020/p2.jpg", &big(10, 180_000));
        // Same name and size, but not the same file.
        put(&p, "Gate/r2.mov", &big(77, 250_000));
    }
    let w = t.drive("work");
    // Deep down, and called something else.
    put(&w, "MAIN/old/stuff/boat final/c1.mov", &big(1, 300_000));
    put(&w, "MAIN/old/stuff/boat final/final.mov", &big(2, 200_000));
    put(&w, "MAIN/new/one.mov", &big(20, 500_000));
    put(&w, "copy of new/one.mov", &big(20, 500_000));
    for d in ["Backup3 A", "Backup3 B", "BACKUP_05A", "BACKUP_05B"] {
        t.backup_drive(d);
        t.scan(d);
    }
    t.scan("work");
    t.cat().set_role(t.id("work"), Role::Work).unwrap();
    t
}

fn plan(t: &T) -> Plan {
    arrange::plan(&t.cat()).unwrap()
}

fn to<'a>(p: &'a Plan, path: &str) -> (&'a Kind, &'a str) {
    let x = p.things.iter().find(|x| x.path == path).unwrap();
    (&x.kind, &x.to)
}

fn spare<'a>(p: &'a Plan, folder: &str) -> &'a Spare {
    p.spares
        .iter()
        .find(|s| s.folder == folder)
        .unwrap_or_else(|| panic!("{folder}: {:#?}", p.spares))
}

/// Every file on a drive that isn't DITTO's: path → contents.
fn all(root: &Path) -> BTreeMap<String, u128> {
    contents(root)
        .into_iter()
        .filter(|(p, _)| !p.starts_with("_ditto"))
        .collect()
}

fn read_everything(t: &T, drives: &[&str]) {
    for d in drives {
        jobs::run_check(
            &t.db(),
            t.id(d),
            &t.vol(d),
            &Default::default(),
            &AtomicU64::new(0),
            &no(),
        )
        .unwrap();
    }
}

fn go(t: &T, place: &str, d: &str) -> Result<u64, String> {
    arrange::apply(
        &t.db(),
        place,
        t.id(d),
        &t.vol(d),
        &Default::default(),
        &no(),
    )
    .map_err(|e| format!("{e:#}"))
}

#[test]
fn it_knows_what_folders_are() {
    for (n, d, r) in [
        ("canoe_20170216", "2017-02", "canoe_"),
        ("2017-06-08", "2017-06", ""),
        ("2016-07_tugboat", "2016-07", "tugboat"),
        ("paper_hat_2016", "2016", "paper_hat_"),
        ("4K_TAKES", "", "4K_TAKES"),
        ("Clip 20161399", "", "Clip 20161399"),
        ("1080p_master", "", "1080p_master"),
        ("A001_2016-03-04_x", "2016-03", "A001___x"),
    ] {
        let (date, rest) = arrange::date_in(n);
        assert_eq!(
            (date.as_str(), rest.trim_matches('_')),
            (d, r.trim_matches('_')),
            "{n}"
        );
    }
    let t = messy();
    let p = plan(&t);
    let names: Vec<&str> = p.places.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Backup3", "BACKUP_05", "work"]);
    assert_eq!(to(&p, "LUTS"), (&Kind::Resolve, "_resolve/LUTS"));
    assert_eq!(
        to(&p, "Pictures_2017-03-14"),
        (&Kind::Personal("pictures".into()), "_personal/pictures")
    );
    assert_eq!(to(&p, "loose.mov"), (&Kind::Stay, "loose.mov"));
    assert_eq!(
        to(&p, "archive/lemon_20170216"),
        (&Kind::Project, "2017-02_lemon")
    );
    assert_eq!(
        to(&p, "zoe_projects/2017-06-08"),
        (&Kind::Project, "2017-06-08_zoe")
    );
    // A Resolve archive goes with its project, whole.
    let boat = to(&p, "archive/Night Boat").1.to_string();
    assert!(boat.ends_with("_night_boat"), "{boat}");
    assert_eq!(
        to(&p, "archive/Night_Boat.dra"),
        (
            &Kind::Archive,
            format!("{boat}/05_resolve/Night_Boat.dra").as_str()
        )
    );
    // Somebody works on a working drive, so nothing is moved there.
    assert!(p
        .things
        .iter()
        .filter(|x| !p.places[x.place].backup)
        .all(|x| x.moves.is_empty()));
}

#[test]
fn duplicates_are_found_at_any_depth_on_any_drive() {
    let t = messy();
    let p = plan(&t);
    let s = spare(&p, "MAIN/old");
    assert!(s.why == Why::Archived && s.whole && s.count == 2, "{s:?}");
    assert_eq!(p.places[s.with[0].0].name, "Backup3");
    // On no backup drive at all: never offered for deleting.
    let only: Vec<_> = p.spares.iter().filter(|s| s.why == Why::Working).collect();
    assert_eq!(only.len(), 1, "{only:#?}");
    // Across two sets, personal things too.
    assert_eq!(spare(&p, "Lemon (old)").why, Why::Backups);
    assert_eq!(spare(&p, "Pictures_2017-03-14").why, Why::Backups);
    // Resolve's copy stays. The loose one inside the project beside it is a duplicate of it.
    assert!(p.spares.iter().all(|s| !s.folder.contains(".dra")));
    // Same name and size: only possible, until they've been read.
    assert!(p.spares.iter().any(|s| s.folder.contains("Gate")));
    read_everything(&t, &["Backup3 A", "BACKUP_05A"]);
    let p = plan(&t);
    assert!(
        p.spares.iter().all(|s| !s.folder.contains("Gate")),
        "{:#?}",
        p.spares
    );
    let s = spare(&p, "Lemon (old)");
    assert_eq!(s.proven, s.size);
}

#[test]
fn a_copy_and_its_backup_are_no_duplicates() {
    let t = messy();
    let all = |p: &Plan, w: Why| -> Vec<String> {
        let v = p.spares.iter().filter(|s| s.why == w);
        let mut v: Vec<String> = v
            .map(|s| format!("{}: {}", p.places[s.place].name, s.folder))
            .collect();
        v.sort();
        v
    };
    let p = plan(&t);
    assert!(all(&p, Why::Needed).is_empty(), "{:#?}", p.spares);
    assert!(all(&p, Why::Backups).contains(&"BACKUP_05: Lemon (old)".into()));
    // One drive of the set that would keep them is failing. Now both are needed.
    let bad = [(String::new(), FAILING.to_string())];
    t.cat()
        .set_problems(t.id("Backup3 B"), HEALTH, &bad)
        .unwrap();
    let p = plan(&t);
    // The good set is the one to keep, and the other has just one good drive left.
    let s = spare(&p, "archive/lemon_20170216/Footage");
    assert_eq!(
        (s.why, p.places[s.with[0].0].name.as_str()),
        (Why::Backups, "BACKUP_05")
    );
    // What's on the working drive has only one good backup.
    assert_eq!(spare(&p, "MAIN/old").why, Why::Needed);
    // Both sets with a bad drive: neither can go.
    t.cat()
        .set_problems(t.id("BACKUP_05A"), HEALTH, &bad)
        .unwrap();
    let p = plan(&t);
    assert!(all(&p, Why::Archived).is_empty(), "{:#?}", p.spares);
    assert!(
        !p.spares
            .iter()
            .any(|s| s.why == Why::Backups && s.folder.to_lowercase().contains("lemon")),
        "{:#?}",
        p.spares
    );
}

#[test]
fn a_folder_on_a_drive_that_is_indexed_too_is_not_a_copy() {
    let t = messy();
    let cat = t.cat();
    let root = t.drive("work").join("MAIN");
    let add = |ids: &str, root: &Path| {
        let mut v = ditto::volumes::folder(root);
        v.id = ids.into();
        let id = cat.ensure_drive("only MAIN").unwrap();
        let s = ditto::scan::scan(root, &Default::default(), &no()).unwrap();
        t.cat().save_scan(id, &v, &s).unwrap();
        cat.set_role(id, Role::Work).unwrap();
    };
    let names = |p: &Plan| -> Vec<String> { p.places.iter().map(|p| p.name.clone()).collect() };
    let before = plan(&t).spares.len();
    add("folder:D:\\MAIN", &root);
    let p = plan(&t);
    assert!(!names(&p).contains(&"only MAIN".into()), "{:?}", names(&p));
    assert_eq!(p.spares.len(), before);
    // A real copy somewhere else, though, is one.
    let other = t.dir.path().join("elsewhere");
    put(&other, "new/one.mov", &big(20, 500_000));
    let mut v = ditto::volumes::folder(&other);
    v.id = "folder:E:\\\\elsewhere".into();
    let id = cat.ensure_drive("elsewhere").unwrap();
    let s = ditto::scan::scan(&other, &Default::default(), &no()).unwrap();
    t.cat().save_scan(id, &v, &s).unwrap();
    cat.set_role(id, Role::Work).unwrap();
    assert!(names(&plan(&t)).contains(&"elsewhere".into()));
}

#[test]
fn what_a_person_decides_wins() {
    let t = messy();
    let cat = t.cat();
    let l = "archive/lemon_20170216";
    cat.choose("backup3", l, arrange::CLIENT, "Big Fruit")
        .unwrap();
    cat.choose("backup3", "zoe_projects", arrange::KIND, "project")
        .unwrap();
    cat.choose("backup3", "archive/Night Boat", arrange::INSIDE, "keep")
        .unwrap();
    cat.choose("backup5", "Lemon (old)", arrange::SPARE, "swap")
        .unwrap();
    let p = plan(&t);
    assert_eq!(to(&p, l).1, "2017-02_big_fruit_lemon");
    assert!(p.things.iter().any(|x| x.path == "zoe_projects"));
    let boat = p
        .things
        .iter()
        .find(|x| x.path == "archive/Night Boat")
        .unwrap();
    assert_eq!(boat.moves.len(), 1);
    assert!(p.spares.iter().all(|s| s.folder != "Lemon (old)"));
    assert!(p.spares.iter().any(|s| s.folder.starts_with(l)));
    // Empty takes it back.
    cat.choose("backup3", l, arrange::CLIENT, "").unwrap();
    assert_eq!(to(&plan(&t), l).1, "2017-02_lemon");
}

#[test]
fn a_set_is_tidied_one_drive_at_a_time_and_can_go_back() {
    let t = messy();
    read_everything(&t, &["Backup3 A"]);
    let (a, b) = (t.drive("Backup3 A"), t.drive("Backup3 B"));
    let before = all(&a);
    let n = go(&t, "backup3", "Backup3 A").unwrap();
    assert!(n > 5);
    let after = all(&a);
    // Every file is still there, and still the same.
    let sorted = |m: &BTreeMap<String, u128>| {
        let mut v: Vec<_> = m.values().cloned().collect();
        v.sort();
        v
    };
    assert_eq!(sorted(&before), sorted(&after));
    for p in [
        "2017-02_lemon/01_cam_orig/A/x.mov",
        "2017-02_lemon/03_audio/Audio/a.wav",
        "2017-02_lemon/03_audio/VO/b.wav",
        "2017-06-08_zoe/r.mov",
        "_personal/pictures/trip/p1.jpg",
        "_resolve/LUTS/a.cube",
        "loose.mov",
    ] {
        assert!(after.contains_key(p), "{p}: {:#?}", after.keys());
    }
    assert!(after
        .keys()
        .any(|k| k.ends_with("_night_boat/05_resolve/Night_Boat.dra/MediaFiles/c1.mov")));
    assert!(after.keys().any(|k| k.ends_with("_night_boat/notes.odd")));
    assert!(!a.join("archive").exists() && !a.join("zoe_projects").exists());
    // What was read before still counts: only its place changed.
    let e = t
        .cat()
        .entry_at(t.id("Backup3 A"), "2017-02_lemon/01_cam_orig/A/x.mov")
        .unwrap()
        .unwrap();
    assert!(e.hash.is_some() && e.checked > 0);
    // A tidy drive stays as it is.
    assert!(
        plan(&t)
            .things
            .iter()
            .all(|x| !x.path.starts_with("20") || x.moves.is_empty()),
        "{:#?}",
        plan(&t).things
    );
    // B is untouched, and A can't be changed again before B caught up.
    assert_eq!(all(&b), before);
    let e = go(&t, "backup3", "Backup3 A").unwrap_err();
    assert!(e.contains("Now do the same on Backup3 B"), "{e}");
    // Something decided in between doesn't make them different.
    t.cat()
        .choose("backup3", "2017-02_lemon", arrange::NAME, "melon")
        .unwrap();
    assert_eq!(go(&t, "backup3", "Backup3 B").unwrap(), n);
    assert_eq!(all(&b), after);
    // Now it does.
    go(&t, "backup3", "Backup3 A").unwrap();
    assert!(a.join("2017-02_melon/01_cam_orig/A/x.mov").exists());
    let back = |d: &str| {
        arrange::undo(&t.db(), "backup3", t.id(d), &t.vol(d), &Default::default()).unwrap()
    };
    back("Backup3 A");
    assert_eq!(all(&a), after);
    back("Backup3 A");
    back("Backup3 B");
    assert_eq!(all(&a), before);
    assert_eq!(all(&b), before);
    assert!(arrange::undo(
        &t.db(),
        "backup3",
        t.id("Backup3 A"),
        &t.vol("Backup3 A"),
        &Default::default()
    )
    .is_err());
}

#[test]
fn what_was_chosen_goes_along_when_a_set_is_tidied() {
    let t = messy();
    let cat = t.cat();
    let foot = "archive/Night Boat/Footage";
    cat.choose("backup5", "Lemon (old)", arrange::SPARE, "go")
        .unwrap();
    cat.choose("backup3", foot, arrange::SPARE, "go").unwrap();
    let chosen = || {
        let mut v: Vec<String> = plan(&t)
            .spares
            .into_iter()
            .filter(|s| s.choice == "go")
            .map(|s| s.folder)
            .collect();
        v.sort();
        v
    };
    let first = chosen();
    assert_eq!(first, ["Lemon (old)", foot]);
    for d in ["Backup3 A", "Backup3 B"] {
        go(&t, "backup3", d).unwrap();
        assert_eq!(chosen().len(), 2, "after {d}: {:?}", chosen());
    }
    for d in ["BACKUP_05A", "BACKUP_05B"] {
        go(&t, "backup5", d).unwrap();
        assert_eq!(chosen().len(), 2, "after {d}: {:?}", chosen());
    }
    // The footage is beside its Resolve archive now, and still one too many.
    let v = chosen();
    assert!(
        v.iter().any(|f| f.ends_with("_night_boat/01_cam_orig")),
        "{v:?}"
    );
    let lemon = v.iter().find(|f| f.ends_with("_lemon_old")).unwrap();
    // Changed since, so the old answer doesn't come back with the folders.
    t.cat()
        .choose("backup5", lemon, arrange::SPARE, "keep")
        .unwrap();
    for (s, d) in [
        ("backup5", "BACKUP_05B"),
        ("backup5", "BACKUP_05A"),
        ("backup3", "Backup3 A"),
        ("backup3", "Backup3 B"),
    ] {
        arrange::undo(&t.db(), s, t.id(d), &t.vol(d), &Default::default()).unwrap();
    }
    assert_eq!(chosen(), [foot]);
}

#[test]
fn nothing_moves_when_something_is_off() {
    let t = messy();
    let a = t.drive("Backup3 A");
    let before = all(&a);
    let same = |t: &T, e: Result<u64, String>, why: &str| {
        let e = e.unwrap_err();
        assert!(e.contains(why), "{e}");
        assert_eq!(
            all(&t.drive("Backup3 A")).len(),
            before.len().max(all(&a).len())
        );
    };
    // The other drive has something else.
    put(&t.drive("Backup3 B"), "extra.mov", b"x");
    t.scan("Backup3 B");
    same(&t, go(&t, "backup3", "Backup3 A"), "aren't the same yet");
    fs::remove_file(t.drive("Backup3 B").join("extra.mov")).unwrap();
    t.scan("Backup3 B");
    // The drive isn't what the index says.
    put(&a, "surprise.mov", b"x");
    same(
        &t,
        go(&t, "backup3", "Backup3 A"),
        "changed since it was scanned",
    );
    fs::remove_file(a.join("surprise.mov")).unwrap();
    // It's failing.
    t.cat()
        .set_problems(
            t.id("Backup3 A"),
            HEALTH,
            &[(String::new(), FAILING.into())],
        )
        .unwrap();
    same(&t, go(&t, "backup3", "Backup3 A"), "has shown errors");
    t.cat()
        .set_problems(t.id("Backup3 A"), HEALTH, &[])
        .unwrap();
    // The wrong drive is plugged in.
    let e = arrange::apply(
        &t.db(),
        "backup3",
        t.id("Backup3 A"),
        &t.vol("Backup3 B"),
        &Default::default(),
        &no(),
    );
    assert!(format!("{:#}", e.unwrap_err()).contains("isn't labelled"));
    assert_eq!(all(&a), before);
}

#[test]
fn a_duplicate_only_goes_when_two_others_are_proven() {
    let t = messy();
    let clear = |d: &str| {
        let m: Vec<_> = t.mounted();
        arrange::clear(&t.db(), t.id(d), &m, &Default::default(), &no())
    };
    let old = t.drive("BACKUP_05A").join("Lemon (old)/cam/x.mov");
    // Nothing was chosen.
    assert!(clear("BACKUP_05A").is_err());
    let pick = |place: &str, f: &str| t.cat().choose(place, f, arrange::SPARE, "go").unwrap();
    pick("backup5", "Lemon (old)");
    pick("work", "MAIN/old");
    // Not read yet, so nothing is proven.
    let left = |d: &str| {
        let cat = t.cat();
        let p = arrange::plan(&cat).unwrap();
        let v = arrange::left(&cat, &p).unwrap();
        v.into_iter().find(|l| l.drive == t.id(d)).unwrap()
    };
    let l = left("BACKUP_05A");
    assert!(
        l.spare == 400_000 && l.ready == 0 && l.read.len() == 1,
        "{l:?}"
    );
    assert!(left("Backup3 B").read.len() >= 2);
    let r = clear("BACKUP_05A").unwrap();
    assert!(r.files == 0 && old.exists(), "{r:?}");
    // One verified copy isn't enough.
    read_everything(&t, &["BACKUP_05A", "BACKUP_05B", "Backup3 A"]);
    let r = clear("BACKUP_05A").unwrap();
    assert!(r.files == 0 && old.exists(), "{r:?}");
    read_everything(&t, &["Backup3 B"]);
    assert_eq!(left("BACKUP_05A").ready, 400_000);
    let r = clear("BACKUP_05A").unwrap();
    assert_eq!((r.files, r.size), (1, 400_000), "{r:?}");
    assert!(!t.drive("BACKUP_05A").join("Lemon (old)").exists());
    assert!(t.drive("BACKUP_05B").join("Lemon (old)/cam/x.mov").exists());
    clear("BACKUP_05B").unwrap();
    // The working drive too: only what's proven, however deep.
    // It has no label, which doesn't matter for what goes.
    let l = left("work");
    assert!(l.read.len() == 2 && l.ready == 0, "{l:?}");
    read_everything(&t, &["work"]);
    let l = left("work");
    assert!(l.read.is_empty() && l.ready == 500_000, "{l:?}");
    let r = clear("work").unwrap();
    assert_eq!(r.files, 2, "{r:?}");
    assert!(!t.drive("work").join("MAIN/old").exists());
    assert!(t.drive("work").join("MAIN/new/one.mov").exists());
    // What stays is all there.
    assert!(t
        .drive("Backup3 A")
        .join("archive/lemon_20170216/Footage/A/x.mov")
        .exists());
}

#[test]
fn chosen_duplicates_never_vouch_for_each_other() {
    let t = messy();
    read_everything(&t, &["Backup3 A", "Backup3 B", "BACKUP_05A", "BACKUP_05B"]);
    // Both of a pair chosen, by hand, whatever the plan suggests.
    let p3 = "archive/lemon_20170216/Footage/A/x.mov";
    let going: Vec<(i64, String)> = ["Backup3 A", "Backup3 B", "BACKUP_05A", "BACKUP_05B"]
        .iter()
        .map(|d| {
            let f = if d.starts_with("Backup3") {
                p3
            } else {
                "Lemon (old)"
            };
            (t.id(d), f.to_string())
        })
        .collect();
    let cat = t.cat();
    let j = ditto::safety::Judge::new(&cat, going).unwrap();
    let e = cat.entry_at(t.id("Backup3 A"), p3).unwrap().unwrap();
    assert!(j.copies(e.kind, e.size, &e.hash.unwrap()).unwrap().is_err());
    // Something inside a Resolve archive can't be chosen, even by a made-up choice.
    cat.choose("backup3", "archive/Night_Boat.dra", arrange::SPARE, "go")
        .unwrap();
    let m = t.mounted();
    assert!(arrange::clear(&t.db(), t.id("Backup3 A"), &m, &Default::default(), &no()).is_err());
    assert!(t
        .drive("Backup3 A")
        .join("archive/Night_Boat.dra/MediaFiles/c1.mov")
        .exists());
}

#[test]
fn a_folder_says_when_it_is_backed_up_already() {
    let t = messy();
    let new = t.drive("work").join("incoming");
    put(&new, "renamed/c1.mov", &big(1, 300_000));
    put(&new, "renamed/brand_new.mov", &big(99, 50_000));
    let same = t
        .drive("Backup3 A")
        .join("archive/Night Boat/Footage/c1.mov");
    let when = fs::metadata(same).unwrap().modified().unwrap();
    fs::File::options()
        .write(true)
        .open(new.join("renamed/c1.mov"))
        .unwrap()
        .set_modified(when)
        .unwrap();
    let a = arrange::already(&t.db(), &new, &no()).unwrap();
    assert_eq!((a.files, a.found, a.found_size), (2, 1, 300_000), "{a:?}");
    assert_eq!(a.on, [("Backup3".to_string(), 1, 300_000)]);
    assert_eq!(a.rest.len(), 1);
    assert_eq!(a.rest[0].1, "incoming/renamed/brand_new.mov");
}

/// Prints the plan for an index, to read it.
#[test]
#[ignore]
fn show_a_plan() {
    let from = std::env::var_os("FROM").unwrap();
    let cat = Catalog::open(from.as_ref()).unwrap();
    let t = std::time::Instant::now();
    let p = arrange::plan(&cat).unwrap();
    println!("made in {:?}", t.elapsed());
    for (i, x) in p.places.iter().enumerate() {
        println!("== {} ({}) {} drives", x.name, x.key, x.drives.len());
        for t in p.things.iter().filter(|t| t.place == i && x.backup) {
            println!(
                "  {:>8.1} GB {:<9} {}  ->  {}  [{} moves]",
                t.size as f64 / 1e9,
                t.kind.key(),
                t.path,
                if t.to == t.path { "=" } else { &t.to },
                t.moves.len()
            );
        }
    }
    let name = |i: usize| &p.places[i].name;
    for w in [
        arrange::Why::Archived,
        arrange::Why::Backups,
        arrange::Why::Needed,
        arrange::Why::Working,
    ] {
        let v: Vec<_> = p.spares.iter().filter(|s| s.why == w).collect();
        println!(
            "## {w:?}: {} entries, {:.2} TB",
            v.len(),
            v.iter().map(|s| s.size).sum::<u64>() as f64 / 1e12
        );
        for s in v.iter().take(22) {
            println!(
                "  {:>7.1} of {:>7.1} GB {} {}: {}  =>  {}",
                s.size as f64 / 1e9,
                s.total as f64 / 1e9,
                if s.whole { "all " } else { "some" },
                name(s.place),
                s.folder,
                s.with
                    .iter()
                    .take(2)
                    .map(|(p, f, n)| format!("{}: {f} ({:.1})", name(*p), *n as f64 / 1e9))
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
        }
    }
    println!(
        "inside projects {:.2} TB, inside archives {:.2} TB",
        p.inside_projects as f64 / 1e12,
        p.inside_archives as f64 / 1e12
    );
}

/// Makes an index's drives out of empty files and carries the whole plan out on them, to see it
/// work at full size: FROM is the index, TO an empty folder.
#[test]
#[ignore]
fn carry_out_a_real_plan() {
    let from = std::env::var_os("FROM").unwrap();
    let to = std::path::PathBuf::from(std::env::var_os("TO").unwrap());
    let place = std::env::var("PLACE").unwrap();
    let cat = Catalog::open(from.as_ref()).unwrap();
    let p = arrange::plan(&cat).unwrap();
    let p = p.places.iter().find(|p| p.key == place).unwrap();
    for d in &p.drives {
        let root = to.join(&d.name);
        fs::create_dir_all(&root).unwrap();
        for (e, path) in cat.paths(d.id).unwrap() {
            let at = root.join(&path);
            if e.kind == 0 {
                fs::create_dir_all(at).unwrap();
                continue;
            }
            let files = match &e.seq {
                Some(q) => (q.first..=q.last)
                    .filter_map(|n| q.frame_name(&e.name, n))
                    .map(|n| at.with_file_name(n))
                    .collect(),
                None => vec![at],
            };
            let each = e.size / files.len() as u64;
            let n = files.len() as u64;
            for (i, f) in files.iter().enumerate() {
                let h = fs::File::create(f).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
                h.set_len(each + if i == 0 { e.size - each * n } else { 0 })
                    .unwrap();
                h.set_modified(
                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(e.mtime.max(0) as u64),
                )
                .unwrap();
            }
        }
    }
    drop(cat);
    let mut cat = Catalog::open(from.as_ref()).unwrap();
    let mut vols = Vec::new();
    for d in &p.drives {
        let mount = to.join(&d.name);
        let v = ditto::volumes::Volume {
            id: format!("x:{}", d.name),
            disk: format!("disk:{}", d.name),
            fs: "exfat".into(),
            ..ditto::volumes::folder(&mount)
        };
        ditto::safety::label_disk(&mut cat, d.id, &v, true).unwrap();
        let v = ditto::volumes::Volume {
            label_id: ditto::disk::read_label(&mount).unwrap().id,
            ..v
        };
        jobs::run_scan(from.as_ref(), d.id, &v, &Default::default(), &no()).unwrap();
        vols.push(v);
    }
    let files = |root: &Path| {
        walkdir::WalkDir::new(root)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
            .count()
    };
    for (d, v) in p.drives.iter().zip(&vols) {
        let (n, t) = (files(&v.mount), std::time::Instant::now());
        let r = arrange::apply(from.as_ref(), &place, d.id, v, &Default::default(), &no());
        println!("{}: {r:?} in {:?}, {n} files", d.name, t.elapsed());
        r.unwrap();
        assert_eq!(files(&v.mount), n + 1); // the list of moves
    }
    let p2 = arrange::plan(&cat).unwrap();
    let i = p2.places.iter().position(|p| p.key == place).unwrap();
    for t in p2
        .things
        .iter()
        .filter(|t| t.place == i && !t.moves.is_empty())
    {
        println!("still: {} -> {} {:?}", t.path, t.to, &t.moves[..1]);
    }
    for (d, v) in p.drives.iter().zip(&vols) {
        println!(
            "back {}: {:?}",
            d.name,
            arrange::undo(from.as_ref(), &place, d.id, v, &Default::default())
        );
    }
}
