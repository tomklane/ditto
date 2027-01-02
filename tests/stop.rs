//! Stopping a backup in the middle of a big file.

mod common;
use common::*;
use ditto::backup::{self, Backup, Target};
use ditto::disk::{Out, PART};
use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn a_big_file_is_left_halfway() {
    let t = T::new();
    for d in ["Backup1 A", "Backup1 B"] {
        t.drive(d);
        t.backup_drive(d);
        t.scan(d);
    }
    let p = t.dir.path().join("Lantern");
    put(&p, "a small one.mov", &big(1, 100_000));
    // Slow enough to be stopped in time, because of the pause below.
    put(&p, "big.mov", &big(2, 200 << 20));
    let to: Vec<Target> = ["Backup1 A", "Backup1 B"].map(|d| t.target(d)).into();
    let run = |cancel: Arc<AtomicBool>, slow: bool| {
        backup::run(Backup {
            placed: vec![],
            verify: true,
            catalog: &t.db(),
            name: "job".into(),
            sources: vec![p.clone()],
            sorted: HashMap::new(),
            targets: to.clone(),
            mounted: t.mounted(),
            lanes: to.iter().map(|_| Arc::default()).collect(),
            progress: &Default::default(),
            cancel,
            fault: slow.then(|| {
                Arc::new(|_, p: &std::path::Path| {
                    if p.to_string_lossy().contains("big") {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Ok(())
                }) as Arc<backup::Fault>
            }),
        })
        .unwrap()
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let c = cancel.clone();
    let at = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1000));
        c.store(true, Ordering::Relaxed);
        Instant::now()
    });
    let r = run(cancel, true);
    let took = at.join().unwrap().elapsed();
    eprintln!("stopped in {took:?}");
    assert!(r.cancelled);
    assert!(took < Duration::from_secs(10), "{took:?}");
    for d in ["Backup1 A", "Backup1 B"] {
        let names: Vec<String> = walkdir::WalkDir::new(t.drive(d))
            .into_iter()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"a small one.mov".to_string()), "{names:?}");
        assert!(
            !names.iter().any(|n| n.contains("big") || n.ends_with(PART)),
            "{names:?}"
        );
    }
    // It carries on with what's missing.
    let r = run(Arc::default(), false);
    assert!(r.drives.iter().all(|d| r.complete(d)), "{r:?}");
    let want = fs::read(p.join("big.mov")).unwrap();
    for d in ["Backup1 A", "Backup1 B"] {
        assert!(fs::read(t.drive(d).join("Lantern/big.mov")).unwrap() == want);
    }
}

/// A drive that goes away during its very last file doesn't keep the other one waiting.
#[test]
fn a_drive_that_stops_at_the_end_is_not_waited_for() {
    let t = T::new();
    for d in ["Backup1 A", "Backup1 B"] {
        t.drive(d);
        t.backup_drive(d);
        t.scan(d);
    }
    let p = t.dir.path().join("Lantern");
    put(&p, "last.mov", &big(2, 1 << 20));
    let b = t.drive("Backup1 B");
    let gone = b.clone();
    let to: Vec<Target> = ["Backup1 A", "Backup1 B"].map(|d| t.target(d)).into();
    let start = Instant::now();
    let r = backup::run(Backup {
        placed: vec![],
        verify: true,
        catalog: &t.db(),
        name: "job".into(),
        sources: vec![p],
        sorted: HashMap::new(),
        targets: to.clone(),
        mounted: t.mounted(),
        lanes: to.iter().map(|_| Arc::default()).collect(),
        progress: &Default::default(),
        cancel: Arc::default(),
        fault: Some(Arc::new(move |s, p: &std::path::Path| {
            if matches!(s, backup::Stage::Written) && p.starts_with(&gone) {
                // Long enough for everything else to be waiting for this drive.
                std::thread::sleep(Duration::from_millis(500));
                let _ = fs::remove_dir_all(gone.join("_ditto"));
                return Err(std::io::ErrorKind::NotConnected.into());
            }
            Ok(())
        })),
    })
    .unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(r.complete(&r.drives[0]), "{r:?}");
    assert!(r.drives[1].stopped.is_some(), "{r:?}");
}

/// Prints how long the computer still writes after it was given the last byte.
#[test]
fn how_much_is_held_in_memory() {
    let t = tempfile::tempdir().unwrap();
    let d = vec![9u8; 8 << 20];
    for (what, size) in [("held in memory", 0), ("straight to the drive", 1 << 30)] {
        let p = t.path().join("x");
        let start = Instant::now();
        let mut o = Out::create(&p, size).unwrap();
        for _ in 0..64 {
            o.write(&d).unwrap();
        }
        let written = start.elapsed();
        o.finish(|_| Ok(())).unwrap();
        let all = start.elapsed();
        eprintln!("{what}: 512 MB in {written:?}, then {:?}", all - written);
        fs::remove_file(&p).unwrap();
    }
}
