//! Talks to DITTO the way Claude does, and makes sure talking is all it can do.

mod common;
use common::*;
use ditto::mcp;
use serde_json::{json, Value};
use std::fs;

fn ask(t: &T, qs: &[Value]) -> Vec<Value> {
    let text: String = qs.iter().map(|q| format!("{q}\n")).collect();
    let mut out = Vec::new();
    mcp::serve(&t.db(), text.as_bytes(), &mut out).unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn tool(t: &T, name: &str, args: Value) -> Result<Value, String> {
    let r = ask(
        t,
        &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": args}})],
    );
    let r = &r[0]["result"];
    let text = r["content"][0]["text"].as_str().unwrap().to_string();
    if r["isError"].as_bool().unwrap() {
        Err(text)
    } else {
        Ok(serde_json::from_str(&text).unwrap())
    }
}

fn setup() -> T {
    let t = T::new();
    let a = t.drive("Backup01 A");
    put(&a, "harbor/cam/clip.mov", &big(1, 5000));
    put(&a, "harbor/notes.txt", b"hi");
    t.backup_drive("Backup01 A");
    t
}

#[test]
fn it_speaks_the_protocol() {
    let t = setup();
    let r = ask(
        &t,
        &[
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                "params": {"protocolVersion": "2025-03-26", "capabilities": {}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": "a", "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "nonsense"}),
        ],
    );
    assert_eq!(r.len(), 3, "notifications get no answer");
    assert_eq!(r[0]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(r[1]["id"], "a");
    assert_eq!(r[1]["result"]["tools"].as_array().unwrap().len(), 8);
    assert!(r[2]["error"]["code"] == -32601);
}

#[test]
fn it_answers_questions() {
    let t = setup();
    let d = tool(&t, "list_drives", json!({})).unwrap();
    assert_eq!(d[0]["name"], "Backup01 A");
    let f = tool(&t, "search_archive", json!({"words": "clip"})).unwrap();
    assert_eq!(f["found"][0]["path"], "harbor/cam/clip.mov");
    let b = tool(
        &t,
        "browse_folder",
        json!({"drive": "backup01 a", "path": "/harbor/"}),
    )
    .unwrap();
    assert_eq!(b["total"], 2);
    let w = tool(
        &t,
        "why_locked",
        json!({"drive": "Backup01 A", "path": "harbor"}),
    )
    .unwrap();
    assert_eq!(
        (w["could_be_deleted"].clone(), w["locked_files"].clone()),
        (json!(false), json!(2))
    );
    assert_eq!(
        tool(&t, "list_projects", json!({"filter": "HAR"})).unwrap()["total"],
        1
    );
    tool(&t, "find_duplicates", json!({})).unwrap();
    assert_eq!(
        tool(&t, "history", json!({})).unwrap()[0]["what"],
        "Labelled"
    );
    assert!(tool(&t, "browse_folder", json!({"drive": "nope"})).is_err());
    assert!(tool(&t, "search_archive", json!({})).is_err());
}

#[test]
fn it_cannot_change_anything() {
    let t = setup();
    let root = t.drive("Backup01 A");
    let before = settled(&root);
    // No tool sounds like it could, and made-up ones don't exist.
    let r = ask(
        &t,
        &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})],
    );
    for x in r[0]["result"]["tools"].as_array().unwrap() {
        assert_eq!(x["annotations"]["destructiveHint"], false);
        if x["name"] != "suggest_list" {
            assert_eq!(x["annotations"]["readOnlyHint"], true);
        }
    }
    for n in ["delete", "erase", "hold", "move", "backup", "run", "label"] {
        assert!(tool(&t, n, json!({"drive": "Backup01 A", "path": "harbor"})).is_err());
    }
    // The index itself refuses changes on this connection.
    let ro = ditto::catalog::Catalog::open_read_only(&t.db()).unwrap();
    assert!(ro.log("x", "y").is_err());
    // A suggested delete list is only a list.
    let items = json!([{"drive": "Backup01 A", "path": "harbor"}]);
    tool(
        &t,
        "suggest_list",
        json!({"purpose": "delete", "title": "Old", "items": items}),
    )
    .unwrap();
    assert_eq!(differences(&before, &settled(&root)), Vec::<String>::new());
    assert!(t.cat().holds().unwrap().is_empty());
    let s = mcp::suggestions(&t.db());
    assert_eq!(
        s[0].items,
        [("Backup01 A".to_string(), "harbor".to_string())]
    );
    mcp::dismiss(&t.db(), "../catalog");
    mcp::dismiss(&t.db(), &s[0].id);
    assert!(mcp::suggestions(&t.db()).is_empty());
    assert!(t.db().exists());
    // Nonsense lists are refused.
    for bad in [
        json!({"purpose": "erase", "title": "x", "items": items}),
        json!({"purpose": "delete", "title": "x", "items": [{"drive": "Backup01 A", "path": "../x"}]}),
        json!({"purpose": "delete", "title": "x", "items": []}),
    ] {
        assert!(tool(&t, "suggest_list", bad).is_err());
    }
}

#[test]
fn adding_it_to_claude_keeps_the_other_settings() {
    let t = T::new();
    let f = t.dir.path().join("claude_desktop_config.json");
    mcp::add_to(&f).unwrap();
    fs::write(
        &f,
        r#"{"theme":"dark","mcpServers":{"other":{"command":"x"}}}"#,
    )
    .unwrap();
    mcp::add_to(&f).unwrap();
    let v: Value = serde_json::from_slice(&fs::read(&f).unwrap()).unwrap();
    assert_eq!(v["theme"], "dark");
    assert_eq!(v["mcpServers"]["other"]["command"], "x");
    assert_eq!(v["mcpServers"]["ditto"]["args"][0], "--mcp");
    // A file it can't understand is left exactly as it is.
    fs::write(&f, "{ broken").unwrap();
    assert!(mcp::add_to(&f).is_err());
    assert_eq!(fs::read_to_string(&f).unwrap(), "{ broken");
}
