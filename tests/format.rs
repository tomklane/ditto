//! What may be formatted, and on the build machines, formatting a virtual disk for real.

mod common;
use common::*;
use ditto::backup::{self, Backup, Target};
use ditto::catalog::Role;
use ditto::format::{self, Disk, Failed, Found, Fs, Part};
use ditto::volumes::Volume;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn no() -> AtomicBool {
    AtomicBool::new(false)
}

/// A disk with one readable part.
fn disk(mount: &Path) -> Disk {
    Disk {
        at: "99".into(),
        name: "Test disk".into(),
        serial: "1".into(),
        size: 4_000_000_000_000,
        bus: "USB".into(),
        parts: vec![Part {
            size: 4_000_000_000_000,
            fs: "exFAT".into(),
            label: "X".into(),
            mount: Some(mount.into()),
            reserved: false,
        }],
        ..Default::default()
    }
}

fn look(t: &T, d: &Disk) -> Found {
    format::look(&t.db(), d, &t.mounted(), &Default::default(), &no()).unwrap()
}

fn back_up(t: &T, source: &Path, to: &[&str]) {
    let to: Vec<Target> = to.iter().map(|d| t.target(d)).collect();
    let r = backup::run(Backup {
        placed: vec![],
        verify: true,
        catalog: &t.db(),
        name: "job".into(),
        sources: vec![source.into()],
        sorted: HashMap::new(),
        targets: to.clone(),
        mounted: t.mounted(),
        lanes: to.iter().map(|_| Arc::default()).collect(),
        progress: &Default::default(),
        cancel: Arc::default(),
        fault: None,
    })
    .unwrap();
    assert!(r.drives.iter().all(|d| r.complete(d)));
}

fn never(_: &format::Job) -> Result<PathBuf, Failed> {
    panic!("it went ahead")
}

/// It says no, and never gets as far as erasing.
fn refused(t: &T, d: &Disk, extras_ok: bool, name: &str, why: &str) {
    let e = format::format_with(
        &t.db(),
        d,
        Fs::ExFat,
        name,
        extras_ok,
        &t.mounted(),
        &Default::default(),
        &no(),
        &never,
    )
    .unwrap_err();
    assert!(format!("{e:#}").contains(why), "{e:#}");
}

#[test]
fn only_what_is_safe_elsewhere_can_go() {
    let t = T::new();
    let p = t.drive("work").join("Lantern");
    put(&p, "a.mov", &big(1, 9000));
    put(&p, "b.mov", &big(2, 9000));
    t.scan("work");
    t.cat().set_role(t.id("work"), Role::Work).unwrap();
    for d in ["Backup1 A", "Backup1 B", "Backup2 A"] {
        t.backup_drive(d);
    }
    let one = disk(&t.drive("Backup1 A"));
    assert!(look(&t, &one).empty(), "{:?}", look(&t, &one));
    back_up(&t, &p, &["Backup1 A", "Backup1 B"]);
    // Two copies, but one of them is on the disk itself.
    let f = look(&t, &one);
    assert_eq!(f.locked.len(), 1, "{f:?}");
    assert!(f.locked[0].1.contains("Only 1 verified copy"), "{f:?}");
    refused(&t, &one, true, "New", "Only 1 verified copy");
    // With a third there are still two others.
    back_up(&t, &p, &["Backup2 A"]);
    let f = look(&t, &one);
    assert!(f.locked.is_empty() && f.archived == 2, "{f:?}");
    assert_eq!(f.known[0].1, "Backup1 A");
    // Two parts of one disk go together, so they can't vouch for each other.
    let mut both = one.clone();
    both.parts
        .push(disk(&t.drive("Backup1 B")).parts[0].clone());
    assert!(!look(&t, &both).locked.is_empty());
    // One new file is enough to stop it, and so is a part that can't be read.
    put(&t.drive("Backup1 A"), "Lantern/new.mov", &big(3, 100));
    refused(&t, &one, true, "New", "Not verified");
    fs::remove_file(t.drive("Backup1 A").join("Lantern/new.mov")).unwrap();
    let mut odd = one.clone();
    odd.parts.push(Part {
        size: 9_000_000_000,
        ..Default::default()
    });
    refused(&t, &odd, true, "New", "can't read it");
    odd.parts[1].reserved = true;
    assert!(look(&t, &odd).locked.is_empty());
    // Used before, but nothing to see; and the computer's own disk.
    let mut gone = one.clone();
    gone.parts.clear();
    refused(&t, &gone, true, "New", "can't see what's on it");
    let mut own = one.clone();
    own.system = true;
    refused(&t, &own, true, "New", "runs from it");
    // Somebody else's name.
    refused(&t, &one, true, "backup1 b", "already called");
    // Things waiting to be erased, which an index leaves out.
    put(
        &t.drive("Backup1 A"),
        "_ditto_ready_to_delete/x/y.mov",
        b"y",
    );
    refused(&t, &one, true, "New", "waiting in here");
}

#[test]
fn a_failing_drive_is_not_one_of_the_two() {
    use ditto::health::{FAILING, HEALTH, STATUS, UNCLEAN};
    let t = T::new();
    let p = t.drive("work").join("Lantern");
    put(&p, "a.mov", &big(1, 9000));
    t.scan("work");
    t.cat().set_role(t.id("work"), Role::Work).unwrap();
    for d in ["Backup1 A", "Backup1 B", "Backup2 A"] {
        t.backup_drive(d);
    }
    back_up(&t, &p, &["Backup1 A", "Backup1 B", "Backup2 A"]);
    let one = disk(&t.drive("Backup1 A"));
    let set = |kind, m: &[&str]| {
        let v: Vec<(String, String)> = m.iter().map(|m| (String::new(), m.to_string())).collect();
        t.cat().set_problems(t.id("Backup2 A"), kind, &v).unwrap();
    };
    assert!(look(&t, &one).locked.is_empty());
    for kind in [STATUS, HEALTH] {
        set(kind, &[FAILING]);
        refused(&t, &one, true, "New", "Backup2 A has shown errors");
        // Scanning it again doesn't make it well.
        t.scan("Backup2 A");
        refused(&t, &one, true, "New", "Backup2 A has shown errors");
        set(kind, &[]);
        assert!(look(&t, &one).locked.is_empty());
    }
    // Unplugged without ejecting: worth a check, but its copies were still read and right.
    set(STATUS, &[UNCLEAN]);
    assert!(look(&t, &one).locked.is_empty());
}

#[test]
fn setup_files_on_a_new_disk_need_a_yes() {
    let t = T::new();
    let m = t.drive("New disk");
    put(&m, "Start_Here_Win.exe", &big(1, 50_000));
    put(&m, "Manual/Warranty.pdf", &big(2, 9000));
    let d = disk(&m);
    let f = look(&t, &d);
    assert!(f.locked.is_empty() && f.extras.len() == 2, "{f:?}");
    refused(&t, &d, false, "Backup9 A", "without a backup");
    assert!(!f.trash);
    put(&m, "$RECYCLE.BIN/S-1-5-21/desktop.ini", b"x");
    assert!(!look(&t, &d).trash);
    put(&m, "$RECYCLE.BIN/S-1-5-21/$RABC.mov", b"x");
    assert!(look(&t, &d).trash);
    // Too many to be that, or a drive that had a name.
    for i in 0..600 {
        put(&m, &format!("more/{i}.txt"), &[i as u8]);
    }
    let f = look(&t, &d);
    assert!(f.extras.is_empty() && !f.locked.is_empty(), "{f:?}");
    fs::remove_dir_all(m.join("more")).unwrap();
    t.backup_drive("New disk");
    assert!(look(&t, &d).extras.is_empty() && !look(&t, &d).locked.is_empty());
}

#[test]
fn its_copies_stop_counting_before_anything_is_erased() {
    let t = T::new();
    let p = t.drive("work").join("Lantern");
    put(&p, "a.mov", &big(1, 9000));
    t.scan("work");
    t.cat().set_role(t.id("work"), Role::Work).unwrap();
    let all = ["Backup1 A", "Backup1 B", "Backup2 A"];
    for d in all {
        t.backup_drive(d);
    }
    back_up(&t, &p, &all);
    let id = t.id("Backup1 A");
    let go = |touched: bool| {
        let seen = std::cell::Cell::new(false);
        let r = format::format_with(
            &t.db(),
            &disk(&t.drive("Backup1 A")),
            Fs::ExFat,
            "Fresh",
            false,
            &t.mounted(),
            &Default::default(),
            &no(),
            &|_| {
                seen.set(!t.cat().problems_of(id, "check").unwrap().is_empty());
                Err(Failed {
                    why: "No".into(),
                    touched,
                })
            },
        );
        assert!(seen.get());
        format!("{:#}", r.unwrap_err())
    };
    assert!(go(false).contains("Nothing was erased"));
    assert!(t.cat().problems_of(id, "check").unwrap().is_empty());
    assert!(go(true).contains("no longer usable"));
    assert!(!t.cat().problems_of(id, "check").unwrap().is_empty());
}

// ----- for real -------------------------------------------------------------------------------

/// The same drive, wherever it is now.
fn v_now(i: &Image, v: &Volume) -> Volume {
    // The system can take a moment to open it again.
    for _ in 0..40 {
        let d = i.disk();
        let p = d.parts.iter().find(|p| !p.reserved).unwrap();
        if let Some(m) = &p.mount {
            return Volume {
                mount: m.clone(),
                ..v.clone()
            };
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    panic!("The drive didn't come back");
}

/// A virtual disk, attached for as long as this exists.
struct Image {
    at: String,
    #[allow(dead_code)]
    file: PathBuf,
}

#[cfg(windows)]
fn diskpart(script: &str) -> String {
    let f = std::env::temp_dir().join(format!("{}.txt", ditto::disk::new_id()));
    fs::write(&f, script).unwrap();
    let o = std::process::Command::new("diskpart")
        .arg("/s")
        .arg(&f)
        .output()
        .unwrap();
    fs::remove_file(f).unwrap();
    let t = String::from_utf8_lossy(&o.stdout).into_owned();
    if !o.status.success() {
        eprintln!("diskpart: {t}");
    }
    t
}

impl Image {
    fn new(dir: &Path) -> Image {
        let before: Vec<String> = format::all().unwrap().into_iter().map(|d| d.at).collect();
        #[cfg(windows)]
        let file = {
            let f = dir.join("test.vhd");
            diskpart(&format!(
                "create vdisk file=\"{0}\" maximum=600 type=expandable\nselect vdisk file=\"{0}\"\nattach vdisk\n",
                f.display()
            ));
            f
        };
        #[cfg(not(windows))]
        let file = {
            let f = dir.join("test.img");
            fs::File::create(&f).unwrap().set_len(600 << 20).unwrap();
            let o = std::process::Command::new("hdiutil")
                .args([
                    "attach",
                    "-imagekey",
                    "diskimage-class=CRawDiskImage",
                    "-nomount",
                ])
                .arg(&f)
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            f
        };
        for _ in 0..30 {
            let new = format::all()
                .unwrap()
                .into_iter()
                .find(|d| !before.contains(&d.at) && d.image);
            if let Some(d) = new {
                return Image { at: d.at, file };
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        panic!("the image didn't show up: {:#?}", format::all());
    }
    fn disk(&self) -> Disk {
        format::all()
            .unwrap()
            .into_iter()
            .find(|d| d.at == self.at)
            .unwrap()
    }
    fn write_raw(&self, at: u64) {
        use std::io::{Seek, SeekFrom, Write};
        let p = if cfg!(windows) {
            format!(r"\\.\PhysicalDrive{}", self.at)
        } else {
            format!("/dev/r{}", self.at)
        };
        let mut f = fs::OpenOptions::new().write(true).open(p).unwrap();
        f.seek(SeekFrom::Start(at)).unwrap();
        f.write_all(&vec![7u8; 1 << 20]).unwrap();
    }
}

/// What somebody without administrator rights sees of a disk. Windows shows them less.
#[cfg(windows)]
fn seen_by_anyone(at: &str, dir: &Path) -> Disk {
    let to = dir.join("disks.json");
    let _ = fs::remove_file(&to);
    let o = std::process::Command::new("runas")
        .arg("/trustlevel:0x20000")
        .arg(format!(
            "\"{}\" --disks \"{}\"",
            env!("CARGO_BIN_EXE_ditto"),
            to.display()
        ))
        .output()
        .unwrap();
    eprintln!("runas: {}", String::from_utf8_lossy(&o.stdout));
    for _ in 0..120 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let v = fs::read(&to).ok();
        if let Some(v) = v.and_then(|b| serde_json::from_slice::<Vec<Disk>>(&b).ok()) {
            assert!(v.iter().any(|d| d.system));
            return v.into_iter().find(|d| d.at == at).unwrap();
        }
    }
    panic!("no list came back");
}

impl Image {
    /// Spoils the map of what's in use on an exFAT part, as a bad cable or sector would.
    fn damage(&self) {
        use std::io::{Read, Seek, SeekFrom, Write};
        #[cfg(windows)]
        let run = |t: &str| {
            let o = std::process::Command::new("powershell")
                .args(["-NoProfile", "-Command", t])
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        };
        #[cfg(windows)]
        run(&format!("Set-Disk -Number {} -IsOffline $true", self.at));
        #[cfg(not(windows))]
        let run = |t: &str| {
            let o = std::process::Command::new("diskutil")
                .args([t, &self.at])
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        };
        #[cfg(not(windows))]
        run("unmountDisk");
        let p = if cfg!(windows) {
            format!(r"\\.\PhysicalDrive{}", self.at)
        } else {
            format!("/dev/r{}", self.at)
        };
        let mut f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(p)
            .unwrap();
        let mut b = vec![0u8; 1 << 20];
        let mut done = false;
        for start in 0..300u64 {
            f.seek(SeekFrom::Start(start << 20)).unwrap();
            f.read_exact(&mut b).unwrap();
            if &b[3..11] != b"EXFAT   " {
                continue;
            }
            let heap = u32::from_le_bytes(b[88..92].try_into().unwrap()) as u64;
            let at = (start << 20) + (heap << b[108]);
            let edge = at >> 12 << 12;
            f.seek(SeekFrom::Start(edge)).unwrap();
            f.read_exact(&mut b[..8192]).unwrap();
            let i = (at - edge) as usize;
            b[i..i + 900].fill(0x5a);
            f.seek(SeekFrom::Start(edge)).unwrap();
            f.write_all(&b[..8192]).unwrap();
            done = true;
            break;
        }
        assert!(done);
        drop(f);
        #[cfg(windows)]
        run(&format!("Set-Disk -Number {} -IsOffline $false", self.at));
        #[cfg(not(windows))]
        run("mountDisk");
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        #[cfg(windows)]
        diskpart(&format!(
            "select vdisk file=\"{}\"\ndetach vdisk\n",
            self.file.display()
        ));
        #[cfg(not(windows))]
        let _ = std::process::Command::new("hdiutil")
            .args(["detach", "-force", &self.at])
            .output();
    }
}

#[test]
fn a_real_disk_is_formatted_named_and_used() {
    if std::env::var("DITTO_REAL_FORMAT").is_err() {
        eprintln!("only runs on the build machines");
        return;
    }
    let t = T::new();
    // The computer's own disk is recognised, and never offered.
    let all = format::all().unwrap();
    eprintln!("{all:#?}");
    let own: Vec<&Disk> = all.iter().filter(|d| d.system).collect();
    assert!(!own.is_empty());
    assert!(format::list()
        .unwrap()
        .iter()
        .all(|d| !d.system && !d.image));
    let job = |d: &Disk, fs| format::Job {
        disk: d.clone(),
        fs,
        label: "Backup20 A".into(),
    };
    for d in &own {
        let e = format::erase_now(&job(d, Fs::ExFat), true).unwrap_err();
        assert!(!e.touched, "{e}");
    }

    let i = Image::new(t.dir.path());
    let d = i.disk();
    assert!(d.raw && d.parts.is_empty() && !d.system, "{d:#?}");
    assert!(format::blank(&d.at, d.size).unwrap());
    #[cfg(windows)]
    {
        let u = seen_by_anyone(&i.at, t.dir.path());
        assert!(d.changed_since(&u).is_none(), "{u:#?} {d:#?}");
    }
    // Without the test's own permission, an image isn't touched; nor is a disk that changed.
    assert!(
        !format::erase_now(&job(&d, Fs::ExFat), false)
            .unwrap_err()
            .touched
    );
    if cfg!(windows) {
        // The whole way round, through the copy that gets administrator rights.
        let dir = t.dir.path().join("it's a folder");
        let exe = Path::new(env!("CARGO_BIN_EXE_ditto"));
        let e = format::erase_as_admin(exe, &dir, &job(&d, Fs::ExFat)).unwrap_err();
        assert!(
            !e.touched && e.why.contains("can't be formatted here"),
            "{e}"
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }
    let mut other = d.clone();
    other.serial.push('x');
    let e = format::erase_now(&job(&other, Fs::ExFat), true).unwrap_err();
    assert!(!e.touched && e.why.contains("changed"), "{e}");
    // Something in the middle of a "blank" disk.
    i.write_raw(300 << 20);
    assert!(!format::blank(&d.at, d.size).unwrap());
    let e = format::erase_now(&job(&d, Fs::ExFat), true).unwrap_err();
    assert!(!e.touched && e.why.contains("something on it"), "{e}");
    drop(i);

    let second = t.dir.path().join("second");
    fs::create_dir(&second).unwrap();
    let i = Image::new(&second);
    let erase = |j: &format::Job| format::erase_now(j, true);
    let go = |d: &Disk, fs, name: &str, ok, m: &[(i64, Volume)]| {
        format::format_with(
            &t.db(),
            d,
            fs,
            name,
            ok,
            m,
            &Default::default(),
            &no(),
            &erase,
        )
    };
    let (id, v) = go(&i.disk(), Fs::ExFat, "Backup20 A", false, &[]).unwrap();
    eprintln!("{v:#?}");
    assert!(v.fs.to_lowercase().contains("fat"), "{v:?}");
    assert_eq!(v.label, "Backup20 A");
    assert!(!v.disk.is_empty() && !v.label_id.is_empty());
    let x = t
        .cat()
        .drives()
        .unwrap()
        .into_iter()
        .find(|d| d.id == id)
        .unwrap();
    assert_eq!(
        (x.role, x.files, &x.label_id),
        (Role::Backup, 0, &v.label_id)
    );
    // Back something up to it for real.
    let p = t.drive("work").join("Lantern");
    put(&p, "a.mov", &big(1, 3_000_000));
    t.scan("work");
    t.cat().set_role(t.id("work"), Role::Work).unwrap();
    t.backup_drive("Backup20 B");
    let mut m = t.mounted();
    m.push((id, v.clone()));
    let to = vec![
        Target {
            drive: id,
            vol: v.clone(),
        },
        t.target("Backup20 B"),
    ];
    let r = backup::run(Backup {
        placed: vec![],
        verify: true,
        catalog: &t.db(),
        name: "job".into(),
        sources: vec![p.clone()],
        sorted: HashMap::new(),
        targets: to,
        mounted: m.clone(),
        lanes: vec![Arc::default(), Arc::default()],
        progress: &Default::default(),
        cancel: Arc::default(),
        fault: None,
    })
    .unwrap();
    assert!(r.drives.iter().all(|d| r.complete(d)), "{r:?}");
    // Now it holds one of only two copies, so it can't be formatted.
    let d = i.disk();
    #[cfg(windows)]
    {
        let u = seen_by_anyone(&i.at, t.dir.path());
        assert!(
            u.parts.iter().any(|p| p.mount.as_ref() == Some(&v.mount)),
            "{u:#?}"
        );
        assert!(d.changed_since(&u).is_none(), "{u:#?} {d:#?}");
    }
    let h = ditto::health::check_now(&v.mount).unwrap();
    eprintln!("{h:#?}");
    assert!(h.good() && h.files == Some(true), "{h:?}");
    assert!(
        !d.raw && d.parts.iter().any(|p| !p.reserved && p.mount.is_some()),
        "{d:#?}"
    );
    let e = format!(
        "{:#}",
        go(&d, Fs::ExFat, "Backup20 A", true, &m).unwrap_err()
    );
    assert!(e.contains("Only 1 verified copy"), "{e}");
    assert!(v.mount.join("Lantern/a.mov").exists());
    // With a third copy it can, in every format this computer makes.
    t.backup_drive("Backup21 A");
    back_up(&t, &p, &["Backup21 A"]);
    for f in Fs::ALL.into_iter().filter(|f| f.here()).rev() {
        let d = i.disk();
        let m: Vec<(i64, Volume)> = m
            .iter()
            .cloned()
            .map(|(k, x)| {
                let mount = d.parts.iter().find(|p| !p.reserved).unwrap().mount.clone();
                if k == id {
                    (
                        k,
                        Volume {
                            mount: mount.unwrap(),
                            ..x
                        },
                    )
                } else {
                    (k, x)
                }
            })
            .collect();
        let (k, v) = go(&d, f, "Backup20 A", false, &m).unwrap();
        assert_eq!(k, id);
        eprintln!("{f:?}: {v:?}");
        assert!(!v.mount.join("Lantern").exists());
        put(&v.mount, "test.txt", b"works");
        fs::remove_file(v.mount.join("test.txt")).unwrap();
        assert!(t.cat().entry_at(id, "Lantern").unwrap().is_none());
    }
    // A damaged one is noticed, and the check leaves it the way it is.
    let (_, v) = go(
        &i.disk(),
        Fs::ExFat,
        "Backup20 A",
        false,
        &[(id, v_now(&i, &v))],
    )
    .unwrap();
    put(&v.mount, "a.bin", &big(7, 2_000_000));
    i.damage();
    let v = v_now(&i, &v);
    for _ in 0..2 {
        let h = ditto::health::check_now(&v.mount).unwrap();
        eprintln!("{h:#?}");
        assert!(!h.good() && h.files == Some(false), "{h:?}");
    }
    if cfg!(windows) {
        let exe = Path::new(env!("CARGO_BIN_EXE_ditto"));
        let h = ditto::health::as_admin(exe, &t.dir.path().join("h"), &v.mount).unwrap();
        assert!(!h.good(), "{h:?}");
    }
    // A person can have it repaired, and the file on it is still whole.
    let h = if cfg!(windows) {
        let exe = Path::new(env!("CARGO_BIN_EXE_ditto"));
        ditto::health::ask_admin(exe, &t.dir.path().join("h"), &v.mount, true).unwrap()
    } else {
        ditto::health::repair_now(&v.mount).unwrap()
    };
    eprintln!("after the repair: {h:#?}");
    let v = v_now(&i, &v);
    for e in walkdir::WalkDir::new(&v.mount) {
        let e = e.unwrap();
        eprintln!("{} {}", e.path().display(), e.metadata().unwrap().len());
    }
    assert!(h.good() && h.files == Some(true), "{h:?}");
    assert_eq!(fs::read(v.mount.join("a.bin")).unwrap(), big(7, 2_000_000));
    if cfg!(target_os = "macos") {
        let v = i
            .disk()
            .parts
            .iter()
            .find(|p| !p.reserved)
            .unwrap()
            .mount
            .clone()
            .unwrap();
        // macOS can still be busy with a drive it has just opened.
        let mut left = 10;
        while let Err(e) = format::eject(&Volume {
            mount: v.clone(),
            ..ditto::volumes::folder(&v)
        }) {
            left -= 1;
            assert!(left > 0, "{e:#}");
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        assert!(!v.exists());
    }
}
