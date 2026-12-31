//! Runs DITTO's Resolve scripts against a stand-in for Resolve. One test, because it sets
//! environment variables.

mod common;
use common::*;
use ditto::resolve;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

#[test]
fn exporting_and_relinking() {
    let py = if cfg!(windows) { "python" } else { "python3" };
    if std::process::Command::new(py)
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("no Python here, so this test was skipped");
        return;
    }
    let t = T::new();
    let state = t.dir.path().join("fake.json");
    let home = t.dir.path().join("home");
    std::env::set_var("DITTO_RESOLVE_PYTHON", py);
    std::env::set_var("DITTO_HOME", &home);
    std::env::set_var("FAKE_RESOLVE", &state);
    std::env::set_var(
        "PYTHONPATH",
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_resolve"),
    );
    let set = |v: &Value| fs::write(&state, v.to_string()).unwrap();
    let get = || -> Value { serde_json::from_slice(&fs::read(&state).unwrap()).unwrap() };
    let no = AtomicBool::new(false);
    let mut lib = json!({
        "open": {"root": {}}, "showing": ["Clients", "Acme"],
        "library": {
            "projects": {"Harbor": {"changed": 5, "root": {}}, "a:b": {"changed": 1, "root": {}},
                "a?b": {"changed": 1, "root": {}}},
            "folders": {"Clients": {"folders": {"Acme": {"projects":
                {"Night Drive": {"changed": 7, "root": {}}, "Bad": {"changed": 1, "broken": true}}}}}}
        }
    });

    lib["closed"] = json!(true);
    set(&lib);
    let e = resolve::export_all(&mut |_| {}, &no).unwrap_err();
    assert!(e.to_string().contains("External scripting"), "{e}");
    lib["closed"] = json!(false);
    set(&lib);

    let mut seen = Vec::new();
    let r = resolve::export_all(&mut |n| seen.push(n.to_string()), &no).unwrap();
    assert_eq!((r.exported, r.unchanged), (4, 0));
    assert_eq!(r.failed, ["Clients/Acme/Bad"]);
    assert_eq!(seen.len(), 5);
    let files: Vec<String> = contents(&r.folder).into_keys().collect();
    assert_eq!(
        files,
        [
            "Local_ Database/Clients/Acme/Night Drive.drp",
            "Local_ Database/Harbor.drp",
            "Local_ Database/a_b.drp",
            "Local_ Database/a_b_2.drp",
        ]
    );
    assert_eq!(
        get()["showing"],
        json!(["Clients", "Acme"]),
        "the view was put back"
    );
    // Only what changed is exported again.
    lib["library"]["projects"]["Harbor"]["changed"] = json!(6);
    set(&lib);
    let r = resolve::export_all(&mut |_| {}, &no).unwrap();
    assert_eq!((r.exported, r.unchanged), (1, 3));

    // Relinking after a reorganize.
    let root = t.drive("Backup19 A").join("2024-03_harbor");
    put(&root, "01_cam_orig/A001/c1.mov", b"1");
    put(&root, "03_audio/Music/song.wav", b"2");
    let drp = t.dir.path().join("Harbor.drp");
    let p = json!({"root": {"clips": [{"path": "D:\\Jobs\\Harbor\\Footage\\A001\\c1.mov"}],
        "bins": [{"clips": [{"path": "/Volumes/Work/harbor/Music/song.wav"},
            {"path": "/Volumes/Work/Harbor/Music/lost.wav"}, {"path": "/other/place.mov"}]}]}});
    fs::write(&drp, p.to_string()).unwrap();
    let moves = vec![
        ("Footage".to_string(), "01_cam_orig".to_string()),
        ("Music".to_string(), "03_audio/Music".to_string()),
    ];
    // Never while something is open.
    lib["open"] = json!({"root": {}, "timelines": 1});
    set(&lib);
    let e = resolve::relink(&drp, "Harbor", &root, &moves, &mut |_| {}, &no).unwrap_err();
    assert!(e.to_string().contains("is open in Resolve"), "{e}");
    lib["open"] = json!({"root": {}});
    set(&lib);
    let r = resolve::relink(&drp, "Harbor", &root, &moves, &mut |_| {}, &no).unwrap();
    assert_eq!((r.project.as_str(), r.clips), ("Harbor_reorganized", 4));
    assert_eq!(r.offline.len(), 2, "{r:?}");
    assert_eq!(fs::read_to_string(&drp).unwrap(), p.to_string());
    let again = resolve::relink(&drp, "Harbor", &root, &moves, &mut |_| {}, &no).unwrap();
    assert_eq!(again.project, "Harbor_reorganized_2");
}
