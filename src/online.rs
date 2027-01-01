//! The online Index: a private, read-only page on the user's own Cloudflare account.
//!
//! What goes up is a list: names, sizes, dates, drives and how each thing stands. Never a file,
//! a hash, a note or anything about Resolve. People sign in by email through Cloudflare Access,
//! and the page checks that sign-in again itself, so it shows nothing if Access is ever off.
//!
//! DITTO writes through Cloudflare's API with the user's own token. The page has no way to change
//! anything.

use crate::catalog::{Catalog, Hash, Role};
use crate::scan::{DIR, LINK};
use crate::standing::{self, Status};
use crate::util::{self, name_key, now};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

pub const NAME: &str = "ditto-index";
const PIECE: usize = 20 << 20;

/// What DITTO remembers about the page. The token isn't in here.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Online {
    pub account: String,
    pub namespace: String,
    pub app: String,
    pub url: String,
    pub emails: Vec<String>,
    /// Names of projects that stay off the page.
    pub hidden: Vec<String>,
    /// Upload by itself whenever the index changes.
    pub auto: bool,
    /// This computer, so two indexes don't overwrite each other without asking.
    pub me: String,
    pub sent: i64,
    /// What was sent last, to tell whether anything changed.
    pub sum: String,
}

fn file() -> PathBuf {
    util::data_dir().join("online.json")
}

impl Online {
    pub fn load() -> Online {
        fs::read(file())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) -> Result<()> {
        crate::disk::write_small(&file(), &serde_json::to_vec_pretty(self)?)
    }
    pub fn on(&self) -> bool {
        !self.url.is_empty()
    }
}

// ----- the token --------------------------------------------------------------------------------

/// Kept by the system: Credential Manager on Windows, the keychain on a Mac.
#[cfg(any(windows, target_os = "macos"))]
pub mod token {
    use anyhow::{Context, Result};
    fn entry() -> Result<keyring::Entry> {
        Ok(keyring::Entry::new("DITTO", "Cloudflare")?)
    }
    pub fn save(t: &str) -> Result<()> {
        entry()?
            .set_password(t)
            .context("Can't save the Cloudflare token")
    }
    pub fn load() -> Result<String> {
        entry()?
            .get_password()
            .context("The Cloudflare token isn't on this computer any more. Set it up again")
    }
    pub fn forget() {
        if let Ok(e) = entry() {
            let _ = e.delete_credential();
        }
    }
}

/// Only for working on DITTO itself.
#[cfg(not(any(windows, target_os = "macos")))]
pub mod token {
    use anyhow::{Context, Result};
    fn file() -> std::path::PathBuf {
        crate::util::data_dir().join("online.token")
    }
    pub fn save(t: &str) -> Result<()> {
        Ok(std::fs::write(file(), t)?)
    }
    pub fn load() -> Result<String> {
        std::fs::read_to_string(file()).context("The Cloudflare token isn't here. Set it up again")
    }
    pub fn forget() {
        let _ = std::fs::remove_file(file());
    }
}

/// Cloudflare's page for a new token, with the right boxes already ticked.
pub fn token_page() -> String {
    let want = json!([
        {"key": "workers_scripts", "type": "edit"},
        {"key": "workers_kv_storage", "type": "edit"},
        {"key": "access", "type": "edit"},
        {"key": "access_acct", "type": "edit"},
        {"key": "account_settings", "type": "read"},
    ])
    .to_string();
    format!(
        "https://dash.cloudflare.com/profile/api-tokens?permissionGroupKeys={}&accountId=%2A&zoneId=all&name=DITTO",
        escape(&want)
    )
}

fn escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// ----- what goes up -----------------------------------------------------------------------------

/// The list, without anything in `hidden`. The same index always gives the same text.
pub fn snapshot(cat: &Catalog, hidden: &[String]) -> Result<Value> {
    let hide: HashSet<String> = hidden.iter().map(|h| name_key(h)).collect();
    let st = standing::all(cat)?;
    let code = |s: Status| Status::ALL.iter().position(|x| *x == s);
    let mut drives = cat.drives()?;
    drives.sort_by_cached_key(|d| {
        (
            d.role == Role::Backup,
            crate::catalog::natural(&d.name),
            d.id,
        )
    });
    let all: Vec<Vec<_>> = drives
        .iter()
        .map(|d| {
            let mut gone: HashSet<i64> = HashSet::new();
            Ok(cat
                .paths(d.id)?
                .into_iter()
                .filter(|(e, _)| {
                    // Parents come first, so what's inside a hidden folder goes with it.
                    let out = e.kind == LINK
                        || hide.contains(&name_key(&e.name))
                        || e.parent.is_some_and(|p| gone.contains(&p));
                    if out {
                        gone.insert(e.id);
                    }
                    !out
                })
                .map(|(e, _)| e)
                .collect())
        })
        .collect::<Result<_>>()?;
    // Things with the same contents get the same number. The hashes themselves stay here.
    let same = |e: &crate::catalog::Entry| -> Option<(u8, u64, Hash)> {
        let h = if e.kind == DIR { e.content } else { e.hash };
        h.map(|h| (e.kind, e.size, h))
    };
    let mut times: HashMap<_, u32> = HashMap::new();
    for e in all.iter().flatten() {
        if let Some(k) = same(e) {
            *times.entry(k).or_default() += 1;
        }
    }
    let mut number: HashMap<_, u32> = HashMap::new();
    let mut where_is: HashMap<i64, (usize, usize)> = HashMap::new();
    let mut out = Vec::new();
    for (i, (d, es)) in drives.iter().zip(&all).enumerate() {
        let n = es.len();
        let (mut names, mut up, mut kinds) = (Vec::with_capacity(n), Vec::new(), Vec::new());
        let (mut sizes, mut files, mut dates) = (Vec::new(), Vec::new(), Vec::new());
        let (mut checked, mut stands, mut copies) = (Vec::new(), Vec::new(), Vec::new());
        for (j, e) in es.iter().enumerate() {
            where_is.insert(e.id, (i, j));
            names.push(e.name.clone());
            up.push(match e.parent {
                Some(p) => where_is.get(&p).map_or(-1, |x| x.1 as i64),
                None => -1,
            });
            kinds.push(e.kind);
            sizes.push(e.size);
            files.push(e.files);
            dates.push(e.mtime.max(0));
            checked.push(if e.kind == DIR { 0 } else { e.checked.max(0) });
            stands.push(code(st.get(e.id).status()).map_or(-1, |c| c as i64));
            copies.push(match same(e).filter(|k| times[k] > 1) {
                Some(k) => {
                    let next = number.len() as u32 + 1;
                    *number.entry(k).or_insert(next)
                }
                None => 0,
            });
        }
        let mut listed = if d.is_scanned() {
            cat.listed_not_found(d.id)?
        } else {
            cat.listed(d.id)?
        };
        listed.retain(|n| !hide.contains(&name_key(n)));
        out.push(json!({
            "name": d.name, "backup": d.role == Role::Backup, "kept": d.location,
            "total": d.total, "free": d.free, "scanned": d.scanned,
            "errors": !cat.problems_of(d.id, "check")?.is_empty(),
            "listed": listed,
            "n": names, "p": up, "k": kinds, "s": sizes, "f": files, "m": dates,
            "c": checked, "t": stands, "g": copies,
        }));
    }
    // Which drives share a row: [name of the set or null, drives].
    let order = drives
        .iter()
        .enumerate()
        .partition::<Vec<_>, _>(|(_, d)| d.role != Role::Backup);
    let mut sets: Vec<Value> = order.0.iter().map(|(i, _)| json!([null, [i]])).collect();
    for (name, v) in util::sets(order.1.iter().map(|(i, d)| (d.name.clone(), *i)).collect()) {
        sets.push(json!([name, v.iter().map(|x| x.1).collect::<Vec<_>>()]));
    }
    let index: HashMap<i64, usize> = drives.iter().enumerate().map(|(i, d)| (d.id, i)).collect();
    let projects: Vec<Value> = cat
        .projects()?
        .iter()
        .filter(|p| !p.places.iter().any(|x| hide.contains(&name_key(&x.name))))
        .map(|p| {
            let s = standing::of_project(p, &st);
            json!({
                "name": p.title,
                "t": code(s).map_or(-1, |c| c as i64),
                // (drive, row on it), or -1 when it's only on an imported list.
                "at": p.places.iter().map(|x| {
                    let row = x.entry.as_ref().and_then(|e| where_is.get(&e.id));
                    json!([index[&x.drive], row.map_or(-1, |r| r.1 as i64)])
                }).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(json!({
        "v": 1,
        "statuses": Status::ALL.iter().map(|s| json!([s.label(), s.about()])).collect::<Vec<_>>(),
                "drives": out,
        "sets": sets,
        "projects": projects,
    }))
}

fn squeeze(b: &[u8]) -> Result<Vec<u8>> {
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(7));
    z.write_all(b)?;
    Ok(z.finish()?)
}

// ----- Cloudflare -------------------------------------------------------------------------------

pub struct Cloud {
    base: String,
    token: String,
    agent: ureq::Agent,
}

/// (code, message) of the first error Cloudflare gave.
#[derive(Debug)]
struct Refused(u16, u64, String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.0 {
            401 | 403 => write!(
                f,
                "Cloudflare refused the token for this. Make a new one with the button, and leave \
                 every box that's ticked as it is ({})",
                self.2
            ),
            429 => write!(
                f,
                "Cloudflare's free limit for today is used up. Try again tomorrow"
            ),
            _ => write!(f, "Cloudflare says: {}", self.2),
        }
    }
}
impl std::error::Error for Refused {}

enum Body<'a> {
    None,
    Json(Value),
    Raw(&'a str, &'a [u8]),
}

impl Cloud {
    pub fn new(token: &str) -> Cloud {
        #[cfg(debug_assertions)]
        if let Ok(b) = std::env::var("DITTO_CLOUD_URL") {
            return Cloud::at(&b, token);
        }
        Cloud::at("https://api.cloudflare.com/client/v4", token)
    }

    pub fn at(base: &str, token: &str) -> Cloud {
        Cloud {
            base: base.into(),
            token: token.trim().into(),
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(10))
                .timeout_read(Duration::from_secs(60))
                .timeout_write(Duration::from_secs(300))
                .redirects(0)
                .try_proxy_from_env(!base.starts_with("http://127.0.0.1"))
                .build(),
        }
    }

    fn call(&self, method: &str, path: &str, body: Body) -> Result<Value> {
        let r = self
            .agent
            .request(method, &format!("{}{path}", self.base))
            .set("Authorization", &format!("Bearer {}", self.token));
        let r = match body {
            Body::None => r.call(),
            Body::Json(v) => r
                .set("Content-Type", "application/json")
                .send_bytes(&serde_json::to_vec(&v)?),
            Body::Raw(t, b) => r.set("Content-Type", t).send_bytes(b),
        };
        let (code, text) = match r {
            Ok(r) => (r.status(), r.into_string().unwrap_or_default()),
            Err(ureq::Error::Status(c, r)) => (c, r.into_string().unwrap_or_default()),
            Err(_) => bail!("Can't reach Cloudflare. Check your internet connection"),
        };
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if code < 300 && v["success"].as_bool().unwrap_or(text.trim().is_empty()) {
            return Ok(v["result"].clone());
        }
        let e = &v["errors"][0];
        Err(Refused(
            code,
            e["code"].as_u64().unwrap_or(0),
            e["message"]
                .as_str()
                .unwrap_or("no reason given")
                .to_string(),
        )
        .into())
    }

    /// (id, name) of every account the token is for.
    pub fn accounts(&self) -> Result<Vec<(String, String)>> {
        let v = self.call("GET", "/accounts?per_page=50", Body::None)?;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let v: Vec<_> = v
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| (text(&a["id"]), text(&a["name"])))
            .filter(|a| plain_id(&a.0))
            .collect();
        if v.is_empty() {
            bail!("This token isn't for any Cloudflare account. Make a new one with the button");
        }
        Ok(v)
    }
}

/// IDs go into addresses, so nothing odd may be in them.
fn plain_id(s: &str) -> bool {
    !s.is_empty() && s.len() < 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn id_of(v: &Value, key: &str) -> Result<String> {
    v[key]
        .as_str()
        .filter(|s| plain_id(s))
        .map(String::from)
        .ok_or_else(|| anyhow!("Cloudflare's answer wasn't what DITTO expected"))
}

pub fn good_email(e: &str) -> bool {
    let (a, b) = e.split_once('@').unwrap_or_default();
    !a.is_empty()
        && b.contains('.')
        && !b.starts_with('.')
        && !b.ends_with('.')
        && !b.contains('@')
        && !e.chars().any(|c| c.is_whitespace() || c == ',' || c == '"')
}

/// Zero Trust, which does the sign-in, has to be turned on by hand once.
pub const ZERO_TRUST: &str = "https://one.dash.cloudflare.com/";
pub const NO_ZERO_TRUST: &str = "Zero Trust isn't turned on in your Cloudflare account yet";

fn rules(emails: &[String], login: &str, host: &str) -> Value {
    let who: Vec<Value> = emails
        .iter()
        .map(|e| json!({"email": {"email": e}}))
        .collect();
    json!({
        "type": "self_hosted",
        "name": "DITTO Index",
        "domain": host,
        "session_duration": "720h",
        "allowed_idps": [login],
        "auto_redirect_to_identity": true,
        "app_launcher_visible": false,
        "http_only_cookie_attribute": true,
        "policies": [{"name": "People who can see the index", "decision": "allow", "include": who}],
    })
}

/// Puts the page on the account, behind a sign-in for these people. Running it again updates it.
pub fn set_up(c: &Cloud, account: &str, emails: &[String], old: &Online) -> Result<Online> {
    if !plain_id(account) {
        bail!("Choose an account first");
    }
    let emails: Vec<String> = emails
        .iter()
        .map(|e| e.trim().to_lowercase())
        .filter(|e| !e.is_empty())
        .collect();
    if emails.is_empty() || !emails.iter().all(|e| good_email(e)) {
        bail!("Enter the email addresses of the people who may see the index");
    }
    let a = format!("/accounts/{account}");
    let list = |v: Value| v.as_array().cloned().unwrap_or_default();

    // The sign-in first. Until it exists, there's nothing for it to protect.
    let team = match c.call("GET", &format!("{a}/access/organizations"), Body::None) {
        Ok(v) => v["auth_domain"].as_str().unwrap_or_default().to_string(),
        Err(e) => match e.downcast_ref::<Refused>() {
            Some(r) if r.0 == 404 || r.1 == 9999 || r.2.contains("not_enabled") => String::new(),
            _ => return Err(e),
        },
    };
    if team.is_empty() {
        bail!("{NO_ZERO_TRUST}");
    }
    let ok = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !team.split('.').all(|p| !p.is_empty() && ok(p)) {
        bail!("Cloudflare's answer wasn't what DITTO expected");
    }
    let idps = format!("{a}/access/identity_providers");
    let login = match list(c.call("GET", &idps, Body::None)?)
        .iter()
        .find(|p| p["type"] == "onetimepin")
    {
        Some(p) => id_of(p, "id")?,
        None => id_of(
            &c.call(
                "POST",
                &idps,
                Body::Json(json!({"name": "One-time PIN", "type": "onetimepin", "config": {}})),
            )?,
            "id",
        )?,
    };

    let sub = format!("{a}/workers/subdomain");
    let host = match c.call("GET", &sub, Body::None) {
        Ok(v) => v["subdomain"].as_str().unwrap_or_default().to_string(),
        Err(e) if e.downcast_ref::<Refused>().is_some_and(|r| r.0 == 404) => String::new(),
        Err(e) => return Err(e),
    };
    let host = if host.is_empty() {
        // The account has never had a page. The address can't be guessed from anything.
        let n = format!("d{}", &crate::disk::new_id()[..12].to_lowercase());
        c.call("PUT", &sub, Body::Json(json!({"subdomain": n})))?;
        n
    } else {
        host
    };
    if !ok(&host) {
        bail!("Cloudflare's answer wasn't what DITTO expected");
    }
    let host = format!("{NAME}.{host}.workers.dev");

    let apps = format!("{a}/access/apps");
    let rule = rules(&emails, &login, &host);
    let app = match list(c.call("GET", &format!("{apps}?per_page=1000"), Body::None)?)
        .iter()
        .find(|x| x["domain"] == host.as_str())
    {
        Some(x) => c.call(
            "PUT",
            &format!("{apps}/{}", id_of(x, "id")?),
            Body::Json(rule),
        )?,
        None => c.call("POST", &apps, Body::Json(rule))?,
    };
    let (app_id, aud) = (id_of(&app, "id")?, app["aud"].as_str().unwrap_or_default());
    if aud.len() < 20 || !ok(aud) {
        bail!("Cloudflare's answer wasn't what DITTO expected");
    }

    let kv = format!("{a}/storage/kv/namespaces");
    let space = match list(c.call("GET", &format!("{kv}?per_page=1000"), Body::None)?)
        .iter()
        .find(|n| n["title"] == NAME)
    {
        Some(n) => id_of(n, "id")?,
        None => id_of(
            &c.call("POST", &kv, Body::Json(json!({"title": NAME})))?,
            "id",
        )?,
    };

    let (kind, body) = program(&format!("https://{team}"), aud, &space);
    let script = format!("{a}/workers/scripts/{NAME}");
    c.call("PUT", &script, Body::Raw(&kind, &body))?;
    c.call(
        "POST",
        &format!("{script}/subdomain"),
        Body::Json(json!({"enabled": true, "previews_enabled": false})),
    )?;
    Ok(Online {
        account: account.into(),
        namespace: space,
        app: app_id,
        url: format!("https://{host}"),
        emails,
        me: if old.me.is_empty() {
            crate::disk::new_id()
        } else {
            old.me.clone()
        },
        sum: String::new(),
        sent: 0,
        ..old.clone()
    })
}

/// The page and the program that guards it, as one upload.
pub fn program(team: &str, aud: &str, space: &str) -> (String, Vec<u8>) {
    let meta = json!({
        "main_module": "worker.js",
        "compatibility_date": "2026-06-01",
        "bindings": [
            {"type": "kv_namespace", "name": "INDEX", "namespace_id": space},
            {"type": "plain_text", "name": "TEAM", "text": team},
            {"type": "plain_text", "name": "AUD", "text": aud},
        ],
    })
    .to_string();
    let edge = format!("ditto{}", crate::disk::new_id());
    let mut b = format!(
        "--{edge}\r\nContent-Disposition: form-data; name=\"metadata\"\r\nContent-Type: application/json\r\n\r\n{meta}\r\n"
    );
    b += &format!(
        "--{edge}\r\nContent-Disposition: form-data; name=\"worker.js\"; filename=\"worker.js\"\r\nContent-Type: application/javascript+module\r\n\r\n"
    );
    for (name, text) in [
        ("PAGE", include_str!("../web/page.html")),
        ("SCRIPT", include_str!("../web/page.js")),
        ("STYLE", include_str!("../web/page.css")),
    ] {
        b += &format!("const {name} = {};\n", json!(text));
    }
    b += include_str!("../web/worker.js");
    b += "\r\n";
    b += &format!("--{edge}--\r\n");
    (
        format!("multipart/form-data; boundary={edge}"),
        b.into_bytes(),
    )
}

/// Does somebody who isn't signed in get sent to the sign-in page? None: it can't be reached yet,
/// which is normal for a few minutes after the first time.
pub fn is_private(url: &str) -> Option<bool> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .redirects(0)
        .try_proxy_from_env(true)
        .build();
    match agent.get(&format!("{url}/data/now")).call() {
        Ok(r) if (300..400).contains(&r.status()) => Some(
            r.header("location")
                .is_some_and(|l| l.contains(".cloudflareaccess.com/")),
        ),
        Ok(_) => Some(false),
        Err(ureq::Error::Status(401 | 403, _)) => Some(true),
        Err(_) => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Sent {
    Same,
    /// Bytes that went up.
    New(u64),
}

/// How a job for the page ended.
#[derive(Clone, Debug)]
pub enum Ended {
    /// The token is for more than one account: (id, name).
    Choose(Vec<(String, String)>),
    /// None: another computer's index is online, and it was left alone.
    Up(Box<Online>, Option<Sent>),
    Down,
}

pub const OTHER: &str = "The online index came from another computer";

/// Uploads the list, if it changed. `replace`: even when another computer sent the one online.
pub fn send(c: &Cloud, cat: &Catalog, o: &mut Online, replace: bool) -> Result<Sent> {
    if !o.on() {
        bail!("Set up the online index first");
    }
    let plain = serde_json::to_vec(&snapshot(cat, &o.hidden)?)?;
    let sum = format!("{:032x}", xxhash_rust::xxh3::xxh3_128(&plain));
    if sum == o.sum && !replace {
        return Ok(Sent::Same);
    }
    let values = format!(
        "/accounts/{}/storage/kv/namespaces/{}/values",
        o.account, o.namespace
    );
    let before = c.manifest(&values)?;
    if let Some(b) = &before {
        if b["me"].as_str() != Some(&o.me) && !replace {
            bail!("{OTHER}");
        }
    }
    let z = squeeze(&plain)?;
    let id = crate::disk::new_id().to_lowercase();
    let n = z.chunks(PIECE).count();
    for (i, p) in z.chunks(PIECE).enumerate() {
        c.call(
            "PUT",
            &format!("{values}/{id}-{i}"),
            Body::Raw("application/octet-stream", p),
        )?;
    }
    // Last, so the page never points at something that isn't all there.
    let at = now();
    let m = json!({"v": 1, "id": id, "pieces": n, "size": z.len(), "at": at, "me": o.me});
    c.call(
        "PUT",
        &format!("{values}/now"),
        Body::Raw("application/octet-stream", m.to_string().as_bytes()),
    )?;
    // Earlier lists go right away, because something in them may have been hidden since.
    let keys = values.trim_end_matches("values").to_string() + "keys?limit=1000";
    for k in c
        .call("GET", &keys, Body::None)?
        .as_array()
        .into_iter()
        .flatten()
    {
        let k = k["name"].as_str().unwrap_or_default();
        if k != "now" && !k.starts_with(&id) && plain_id(k) {
            c.call("DELETE", &format!("{values}/{k}"), Body::None)?;
        }
    }
    o.sum = sum;
    o.sent = at;
    Ok(Sent::New(z.len() as u64))
}

impl Cloud {
    /// What's online now. This answers with the value itself and not with a result.
    fn manifest(&self, values: &str) -> Result<Option<Value>> {
        let r = self
            .agent
            .get(&format!("{}{values}/now", self.base))
            .set("Authorization", &format!("Bearer {}", self.token))
            .call();
        match r {
            Ok(r) => {
                let mut b = Vec::new();
                r.into_reader().take(1 << 20).read_to_end(&mut b)?;
                Ok(serde_json::from_slice(&b).ok())
            }
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(ureq::Error::Status(c @ (401 | 403), _)) => {
                Err(Refused(c, 0, "no access to its storage".into()).into())
            }
            Err(ureq::Error::Status(c, _)) => bail!("Cloudflare returned error {c}"),
            Err(_) => bail!("Can't reach Cloudflare. Check your internet connection"),
        }
    }
}

/// Takes the page and everything on it away.
pub fn take_down(c: &Cloud, o: &Online) -> Result<()> {
    let a = format!("/accounts/{}", o.account);
    // The page before its sign-in, so there's never a page without one.
    for p in [
        format!("{a}/workers/scripts/{NAME}?force=true"),
        format!("{a}/storage/kv/namespaces/{}", o.namespace),
        format!("{a}/access/apps/{}", o.app),
    ] {
        match c.call("DELETE", &p, Body::None) {
            Ok(_) => {}
            Err(e) if e.downcast_ref::<Refused>().is_some_and(|r| r.0 == 404) => {}
            Err(e) => return Err(e).context("It isn't all gone yet. Try again"),
        }
    }
    Ok(())
}
