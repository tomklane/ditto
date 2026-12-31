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
    let e = resolve::list(&no).unwrap_err();
    assert!(e.to_string().contains("External scripting"), "{e}");
    lib["closed"] = json!(false);
    set(&lib);

    // Listing shows everything and exports nothing.
    let l = resolve::list(&no).unwrap();
    assert_eq!(l.name, "Local: Database");
    let keys: Vec<&str> = l.projects.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(keys.len(), 5);
    let p = l.projects.iter().find(|p| p.name == "Night Drive").unwrap();
    assert_eq!((p.folder.as_str(), p.changed), ("Clients/Acme", 7));
    assert!(!home.join("resolve_projects").exists());
    let showing = json!(["Clients", "Acme"]);
    assert_eq!(get()["showing"], showing, "the view was put back");

    let pick = |k: &str, into: Option<&Path>| resolve::Pick {
        key: k.into(),
        into: into.map(|p| p.to_path_buf()),
    };
    let export = |picks: &[resolve::Pick], add: bool| {
        resolve::export("Local: Database", picks, add, &mut |_| {}, &no).unwrap()
    };
    let shared = resolve::shared_folder();
    let in_shared = || -> Vec<String> { contents(&shared).into_keys().collect() };

    // Only the chosen ones, each under its own name.
    let mut seen = Vec::new();
    let r = resolve::export(
        "Local: Database",
        &[pick("a?b", None), pick("Clients/Acme/Night Drive", None)],
        false,
        &mut |n| seen.push(n.to_string()),
        &no,
    )
    .unwrap();
    assert_eq!((r.exported, r.unchanged, r.failed.len()), (2, 0, 0));
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(r.sources, [shared.clone()]);
    assert_eq!(
        in_shared(),
        [
            "Local_ Database/Clients/Acme/Night Drive.drp",
            "Local_ Database/a_b_2.drp"
        ]
    );
    assert_eq!(get()["showing"], showing);
    // Adding keeps earlier choices; starting over doesn't. Unchanged ones aren't exported again.
    let r = export(&[pick("Harbor", None), pick("a?b", None)], true);
    assert_eq!((r.exported, r.unchanged), (1, 1));
    assert_eq!(in_shared().len(), 3);
    export(&[pick("Harbor", None)], false);
    assert_eq!(in_shared(), ["Local_ Database/Harbor.drp"]);
    // Projects that can't be exported or are gone are named.
    let r = export(&[pick("Clients/Acme/Bad", None), pick("Gone", None)], false);
    assert_eq!(r.failed, ["Clients/Acme/Bad", "Gone"]);
    assert!(r.sources.is_empty());
    // Another library was opened since the list was made.
    let e = resolve::export("Other", &[pick("Harbor", None)], false, &mut |_| {}, &no).unwrap_err();
    assert!(e.to_string().contains("Local: Database"), "{e}");

    // Into the project's own folder, never replacing what's there.
    let own = t.drive("work").join("2024-03_harbor");
    put(&own, "05_resolve/Harbor.drp", b"an older one");
    let r = export(&[pick("Harbor", Some(&own))], false);
    assert_eq!(r.sources, [own.clone()]);
    let files = contents(&own);
    assert_eq!(files.len(), 2, "{files:#?}");
    assert_eq!(
        fs::read(own.join("05_resolve/Harbor.drp")).unwrap(),
        b"an older one"
    );
    // Again, with nothing changed: no third file.
    export(&[pick("Harbor", Some(&own))], false);
    assert_eq!(contents(&own), files);
    // Changed twice on one day: both are kept.
    lib["library"]["projects"]["Harbor"]["changed"] = json!(6);
    set(&lib);
    let r = export(&[pick("Harbor", Some(&own))], false);
    assert_eq!((r.exported, r.unchanged), (1, 0));
    assert_eq!(contents(&own).len(), 3);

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
