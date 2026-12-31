//! Talks to DaVinci Resolve through small scripts, run with the Python that ships inside Resolve
//! 21.1 and later.

use crate::disk;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

const EXPORT: &str = include_str!("../scripts/resolve_export.py");
const RELINK: &str = include_str!("../scripts/resolve_relink.py");

/// The folder name Resolve projects get on a backup drive.
pub const FOLDER: &str = "resolve_projects";

pub const HOW_TO_CONNECT: &str =
    "Open DaVinci Resolve Studio. In Preferences > System > General, set \
    \"External scripting using\" to Local. Then try again.";

/// Resolve's own Python, if Resolve 21.1 or later is installed in its usual place.
/// `DITTO_RESOLVE_PYTHON` overrides it.
pub fn python() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("DITTO_RESOLVE_PYTHON") {
        return Some(p.into());
    }
    let p: PathBuf = if cfg!(windows) {
        let base = std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into());
        Path::new(&base).join(r"Blackmagic Design\DaVinci Resolve\ResolvePython\ResolvePython.exe")
    } else if cfg!(target_os = "macos") {
        "/Applications/DaVinci Resolve/DaVinci Resolve.app/Contents/Applications/ResolvePython"
            .into()
    } else {
        "/opt/resolve/bin/ResolvePython".into()
    };
    // On a Mac this can be the program itself or a folder holding it.
    if p.is_dir() {
        return [p.join("ResolvePython"), p.join("bin/python3")]
            .into_iter()
            .find(|p| p.is_file());
    }
    p.is_file().then_some(p)
}

fn run(
    script: &str,
    name: &str,
    job: &Value,
    now: &mut dyn FnMut(&str),
    cancel: &AtomicBool,
) -> Result<Value> {
    let py = python().context(
        "DaVinci Resolve 21.1 or later wasn't found on this computer. DITTO uses the Python that comes with it",
    )?;
    let dir = crate::util::data_dir().join("scripts");
    let (s, j) = (
        dir.join(format!("{name}.py")),
        dir.join(format!("{name}.json")),
    );
    disk::write_small(&s, script.as_bytes())?;
    disk::write_small(&j, &serde_json::to_vec(job)?)?;
    let mut c = Command::new(py);
    c.arg(&s)
        .arg(&j)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window.
        c.creation_flags(0x0800_0000);
    }
    let mut child = c.spawn().context("Couldn't start Resolve's Python")?;
    let mut errors = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = errors.read_to_string(&mut s);
        s
    });
    let mut last = None;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Stopped");
        }
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(n) = v["now"].as_str() {
            now(n);
        } else {
            last = Some(v);
        }
    }
    child.wait()?;
    let errors = errors.join().unwrap_or_default();
    let v = last.with_context(|| {
        format!(
            "Resolve's script stopped: {}",
            errors.trim().lines().last().unwrap_or("no reason given")
        )
    })?;
    match v["error"].as_str() {
        Some("closed") => bail!("Resolve isn't answering. {HOW_TO_CONNECT}"),
        Some("busy") => bail!(
            "\"{}\" is open in Resolve. Save it, open a new empty project, then try again. DITTO never closes a project you're working on.",
            v["project"].as_str().unwrap_or("A project")
        ),
        Some("import") => bail!("Resolve couldn't import that project file"),
        Some(e) => bail!("{e}"),
        None => Ok(v),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exported {
    pub library: String,
    /// Holds one folder per project library.
    pub folder: PathBuf,
    pub exported: u64,
    pub unchanged: u64,
    pub failed: Vec<String>,
}

/// Exports every project in the library that's open in Resolve. Projects that haven't changed
/// since the last export are skipped.
pub fn export_all(now: &mut dyn FnMut(&str), cancel: &AtomicBool) -> Result<Exported> {
    let to = crate::util::data_dir().join(FOLDER);
    let v = run(
        EXPORT,
        "resolve_export",
        &json!({ "to": to, "index": crate::util::data_dir().join("resolve_index") }),
        now,
        cancel,
    )?;
    Ok(Exported {
        library: v["library"].as_str().unwrap_or_default().into(),
        folder: to,
        exported: v["exported"].as_u64().unwrap_or(0),
        unchanged: v["unchanged"].as_u64().unwrap_or(0),
        failed: strings(&v["failed"]),
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Relinked {
    pub project: String,
    pub clips: u64,
    pub offline: Vec<String>,
    /// Online, but not from the reorganized folder.
    pub elsewhere: Vec<String>,
}

/// Imports a copy of a project and points its clips at the reorganized folder. `moves` are paths
/// inside the project; `root` is the project's folder now.
pub fn relink(
    drp: &Path,
    project: &str,
    root: &Path,
    moves: &[(String, String)],
    now: &mut dyn FnMut(&str),
    cancel: &AtomicBool,
) -> Result<Relinked> {
    let v = run(
        RELINK,
        "resolve_relink",
        &json!({ "drp": drp, "project": project, "root": root, "moves": moves }),
        now,
        cancel,
    )?;
    Ok(Relinked {
        project: v["project"].as_str().unwrap_or_default().into(),
        clips: v["clips"].as_u64().unwrap_or(0),
        offline: strings(&v["offline"]),
        elsewhere: strings(&v["elsewhere"]),
    })
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}
