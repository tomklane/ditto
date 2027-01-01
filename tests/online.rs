//! The online index against a stand-in for Cloudflare.

mod common;
use common::*;
use ditto::catalog::Role;
use ditto::online::{self, Cloud, Online, Sent};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Fake {
    calls: Vec<(String, Vec<u8>)>,
    values: BTreeMap<String, Vec<u8>>,
    zero_trust: bool,
    app: Option<Value>,
    subdomain: Option<String>,
    script: bool,
    refuse: bool,
}

const A: &str = "/accounts/acc1";

fn answer(f: &mut Fake, call: &str, body: &[u8]) -> (u16, Vec<u8>) {
    f.calls.push((call.to_string(), body.to_vec()));
    let ok = |v: Value| {
        (
            200,
            json!({"success": true, "errors": [], "result": v})
                .to_string()
                .into_bytes(),
        )
    };
    let bad = |c: u16, n: u64, m: &str| {
        (
            c,
            json!({"success": false, "errors": [{"code": n, "message": m}], "result": null})
                .to_string()
                .into_bytes(),
        )
    };
    if f.refuse {
        return bad(403, 10000, "Authentication error");
    }
    let (method, path) = call.split_once(' ').unwrap();
    let path = path.split('?').next().unwrap();
    let sent = || serde_json::from_slice::<Value>(body).unwrap();
    let kv = format!("{A}/storage/kv/namespaces");
    if let Some(k) = path.strip_prefix(&format!("{kv}/ns1/values/")) {
        return match method {
            "GET" => match f.values.get(k) {
                Some(v) => (200, v.clone()),
                None => bad(404, 10009, "get: 'key not found'"),
            },
            "PUT" => {
                f.values.insert(k.into(), body.to_vec());
                ok(Value::Null)
            }
            _ => {
                f.values.remove(k);
                ok(Value::Null)
            }
        };
    }
    let app = |mut v: Value| {
        v["id"] = json!("app-1");
        v["aud"] = json!("a".repeat(64));
        v
    };
    match (method, path.strip_prefix(A).unwrap_or(path)) {
        ("GET", "/accounts") => ok(json!([{"id": "acc1", "name": "Mine"}])),
        ("GET", "/access/organizations") if f.zero_trust => {
            ok(json!({"auth_domain": "team.cloudflareaccess.com"}))
        }
        ("GET", "/access/organizations") => bad(404, 9999, "access.api.error.not_enabled"),
        ("GET", "/access/identity_providers") => ok(json!([])),
        ("POST", "/access/identity_providers") => ok(json!({"id": "otp-1"})),
        ("GET", "/workers/subdomain") => match &f.subdomain {
            Some(s) => ok(json!({"subdomain": s})),
            None => bad(404, 10007, "no subdomain"),
        },
        ("PUT", "/workers/subdomain") => {
            f.subdomain = Some(sent()["subdomain"].as_str().unwrap().into());
            ok(sent())
        }
        ("GET", "/access/apps") => ok(json!(f.app.iter().collect::<Vec<_>>())),
        ("POST", "/access/apps") | ("PUT", "/access/apps/app-1") => {
            f.app = Some(app(sent()));
            ok(f.app.clone().unwrap())
        }
        ("GET", "/storage/kv/namespaces") => ok(json!([])),
        ("POST", "/storage/kv/namespaces") => ok(json!({"id": "ns1"})),
        ("GET", "/storage/kv/namespaces/ns1/keys") => ok(json!(f
            .values
            .keys()
            .map(|k| json!({"name": k}))
            .collect::<Vec<_>>())),
        ("PUT", "/workers/scripts/ditto-index") => {
            // A page may never be there before its sign-in is.
            assert!(f.app.is_some());
            f.script = true;
            ok(json!({}))
        }
        ("POST", "/workers/scripts/ditto-index/subdomain") => {
            assert!(f.script && sent()["previews_enabled"] == false);
            ok(json!({}))
        }
        ("DELETE", "/workers/scripts/ditto-index") => {
            f.script = false;
            ok(json!({}))
        }
        ("DELETE", "/storage/kv/namespaces/ns1") => {
            f.values.clear();
            ok(json!({}))
        }
        ("DELETE", "/access/apps/app-1") => {
            assert!(!f.script);
            f.app = None;
            ok(json!({}))
        }
        x => panic!("unexpected: {x:?}"),
    }
}

fn cloud() -> (Cloud, Arc<Mutex<Fake>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let fake = Arc::new(Mutex::new(Fake {
        zero_trust: true,
        ..Default::default()
    }));
    let f = fake.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            r.read_line(&mut first).unwrap();
            let (mut n, mut token) = (0, false);
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                let h = h.trim();
                if h.is_empty() {
                    break;
                }
                let l = h.to_lowercase();
                if let Some(v) = l.strip_prefix("content-length:") {
                    n = v.trim().parse().unwrap();
                }
                token |= h == "Authorization: Bearer secret";
            }
            let mut body = vec![0; n];
            r.read_exact(&mut body).unwrap();
            assert!(token);
            let mut p = first.split(' ');
            let call = format!("{} {}", p.next().unwrap(), p.next().unwrap());
            let (c, b) = answer(&mut f.lock().unwrap(), &call, &body);
            write!(
                s,
                "HTTP/1.1 {c} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                b.len()
            )
            .unwrap();
            s.write_all(&b).unwrap();
        }
    });
    (Cloud::at(&url, " secret\n"), fake)
}

fn online_now(f: &Fake) -> Value {
    let m: Value = serde_json::from_slice(&f.values["now"]).unwrap();
    let mut z = Vec::new();
    for i in 0..m["pieces"].as_u64().unwrap() {
        z.extend(&f.values[&format!("{}-{i}", m["id"].as_str().unwrap())]);
    }
    let mut s = String::new();
    flate2::read::GzDecoder::new(&z[..])
        .read_to_string(&mut s)
        .unwrap();
    serde_json::from_str(&s).unwrap()
}

fn emails() -> Vec<String> {
    vec![" Me@Example.com".into(), "you@example.com".into()]
}

#[test]
fn setting_it_up_puts_the_sign_in_first() {
    let (c, f) = cloud();
    assert_eq!(c.accounts().unwrap(), [("acc1".into(), "Mine".into())]);
    f.lock().unwrap().zero_trust = false;
    let e = online::set_up(&c, "acc1", &emails(), &Online::default()).unwrap_err();
    assert!(e.to_string().contains(online::NO_ZERO_TRUST), "{e}");
    assert!(f.lock().unwrap().app.is_none());
    f.lock().unwrap().zero_trust = true;
    for wrong in [
        vec![],
        vec!["nobody".to_string()],
        vec!["a@b.c, d@e.f".into()],
    ] {
        assert!(online::set_up(&c, "acc1", &wrong, &Online::default()).is_err());
    }
    let o = online::set_up(&c, "acc1", &emails(), &Online::default()).unwrap();
    let g = f.lock().unwrap();
    let app = g.app.clone().unwrap();
    assert_eq!(app["domain"], o.url.trim_start_matches("https://"));
    assert_eq!(app["allowed_idps"], json!(["otp-1"]));
    assert_eq!(
        app["policies"][0]["include"],
        json!([{"email": {"email": "me@example.com"}}, {"email": {"email": "you@example.com"}}])
    );
    assert_eq!(app["policies"].as_array().unwrap().len(), 1);
    let (_, up) = g
        .calls
        .iter()
        .find(|c| c.0.starts_with("PUT") && c.0.ends_with("/workers/scripts/ditto-index"))
        .unwrap();
    let up = String::from_utf8_lossy(up);
    assert!(up.contains("https://team.cloudflareaccess.com") && up.contains(&"a".repeat(64)));
    assert!(!up.contains("secret\""));
    if let Some(p) = std::env::var_os("DITTO_SAVE_WORKER") {
        let js = up
            .split("application/javascript+module\r\n\r\n")
            .nth(1)
            .unwrap();
        std::fs::write(p, js.split("\r\n--ditto").next().unwrap()).unwrap();
    }
    drop(g);
    // Again, with other people: the same page and the same sign-in.
    let n = online::set_up(&c, "acc1", &["new@example.com".into()], &o).unwrap();
    assert_eq!((&n.url, &n.app, &n.me), (&o.url, &o.app, &o.me));
    online::take_down(&c, &n).unwrap();
    let g = f.lock().unwrap();
    assert!(g.app.is_none() && !g.script);
}

#[test]
fn only_the_list_goes_up_and_hidden_things_stay_home() {
    let t = T::new();
    let p = t.drive("work").join("Lantern");
    put(&p, "01_cam_orig/a.mov", &big(1, 9000));
    put(&p, "notes.txt", b"what the client said");
    put(&t.drive("work"), "Quiet Harbor/b.mov", &big(2, 9000));
    put(&t.drive("work"), "Lantern/Quiet_Harbor/c.mov", &big(3, 50));
    t.scan("work");
    let cat = t.cat();
    cat.set_role(t.id("work"), Role::Work).unwrap();
    cat.edit_drive(t.id("work"), "work", "shelf 2", "my private note")
        .unwrap();
    let (c, f) = cloud();
    let mut o = online::set_up(&c, "acc1", &emails(), &Online::default()).unwrap();
    assert!(matches!(
        online::send(&c, &cat, &mut o, false).unwrap(),
        Sent::New(_)
    ));
    let v = online_now(&f.lock().unwrap());
    let text = v.to_string();
    assert!(text.contains("Quiet Harbor") && text.contains("b.mov") && text.contains("shelf 2"));
    assert!(!text.contains("my private note") && !text.contains("client said"));
    assert_eq!(v["projects"].as_array().unwrap().len(), 2);
    // Nothing changed, so nothing is sent.
    assert_eq!(online::send(&c, &cat, &mut o, false).unwrap(), Sent::Same);
    // Hidden: gone from the new list, wherever it was, and the earlier list is gone too.
    o.hidden = vec!["quiet harbor".into()];
    online::send(&c, &cat, &mut o, false).unwrap();
    let g = f.lock().unwrap();
    let text = online_now(&g).to_string();
    assert!(text.contains("a.mov"));
    for gone in ["Quiet", "b.mov", "c.mov"] {
        assert!(!text.contains(gone), "{gone}");
    }
    assert_eq!(g.values.len(), 2, "{:?}", g.values.keys());
    // Every column has a place for every row, and parents come before what's in them.
    for d in online_now(&g)["drives"].as_array().unwrap() {
        let n = d["n"].as_array().unwrap().len();
        for k in ["p", "k", "s", "f", "m", "c", "t", "g"] {
            assert_eq!(d[k].as_array().unwrap().len(), n, "{k}");
        }
        for (i, p) in d["p"].as_array().unwrap().iter().enumerate() {
            assert!(p.as_i64().unwrap() < i as i64);
        }
    }
}

#[test]
fn another_computer_is_not_overwritten_without_asking() {
    let t = T::new();
    put(&t.drive("work"), "Lantern/a.mov", &big(1, 900));
    t.scan("work");
    let (c, _f) = cloud();
    let mut pc = online::set_up(&c, "acc1", &emails(), &Online::default()).unwrap();
    let mut mac = online::set_up(&c, "acc1", &emails(), &Online::default()).unwrap();
    online::send(&c, &t.cat(), &mut pc, false).unwrap();
    let e = online::send(&c, &t.cat(), &mut mac, false).unwrap_err();
    assert!(e.to_string().contains(online::OTHER));
    online::send(&c, &t.cat(), &mut mac, true).unwrap();
    assert!(online::send(&c, &t.cat(), &mut mac, false).is_ok());
}

#[test]
fn a_refused_token_is_explained() {
    let (c, f) = cloud();
    f.lock().unwrap().refuse = true;
    let e = c.accounts().unwrap_err().to_string();
    assert!(
        e.contains("refused the token") && !e.contains("secret"),
        "{e}"
    );
    assert!(online::token_page().contains("workers_kv_storage%22"));
}

/// Writes the list of an index to a file, to look at the page with.
#[test]
#[ignore]
fn save_a_list() {
    let env = |k| std::env::var_os(k).unwrap();
    let cat = ditto::catalog::Catalog::open(env("FROM").as_ref()).unwrap();
    let at = std::time::Instant::now();
    let b = serde_json::to_vec(&online::snapshot(&cat, &[]).unwrap()).unwrap();
    let f = std::fs::File::create(env("TO")).unwrap();
    let mut z = flate2::write::GzEncoder::new(f, flate2::Compression::new(7));
    z.write_all(&b).unwrap();
    let f = z.finish().unwrap();
    eprintln!(
        "{} bytes, {} compressed, {:?}",
        b.len(),
        f.metadata().unwrap().len(),
        at.elapsed()
    );
}

#[test]
fn the_key_is_kept_by_the_system() {
    if std::env::var_os("DITTO_REAL_FORMAT").is_none() {
        return; // Only on the build machines: this is the real keychain.
    }
    use ditto::online::token;
    token::forget();
    assert!(token::load().is_err());
    token::save("a-made-up-key").unwrap();
    assert_eq!(token::load().unwrap(), "a-made-up-key");
    token::forget();
    assert!(token::load().is_err());
}
