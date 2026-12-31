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
        Some("library") => bail!(
            "Resolve now has the library \"{}\" open. Press Add Resolve projects again to see its projects",
            v["library"].as_str().unwrap_or_default()
        ),
        Some("import") => bail!("Resolve couldn't import that project file"),
        Some(e) => bail!("{e}"),
        None => Ok(v),
    }
}

/// A project in the library that's open in Resolve.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Project {
    /// Its folders and name, which is what tells it apart.
    pub key: String,
    pub name: String,
    pub folder: String,
    /// When it was last saved, or 0 if Resolve doesn't say.
    pub changed: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    pub name: String,
    pub projects: Vec<Project>,
    /// Folders that couldn't be opened.
    pub failed: Vec<String>,
}

/// Lists the projects in the library that's open in Resolve. Nothing is opened or exported.
pub fn list(cancel: &AtomicBool) -> Result<Library> {
    let v = run(
        EXPORT,
        "resolve_list",
        &json!({ "to": "", "index": "" }),
        &mut |_| {},
        cancel,
    )?;
    Ok(Library {
        name: v["library"].as_str().unwrap_or_default().into(),
        failed: strings(&v["failed"]),
        projects: v["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| Project {
                key: p["key"].as_str().unwrap_or_default().into(),
                name: p["name"].as_str().unwrap_or_default().into(),
                folder: p["folder"].as_str().unwrap_or_default().into(),
                changed: p["changed"].as_i64().unwrap_or(0),
            })
            .collect(),
    })
}

/// A project to export, and the project folder it belongs in. Without one it goes in the shared
/// `resolve_projects` folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub key: String,
    pub into: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exported {
    pub library: String,
    /// What to back up: the shared folder, and project folders that got a project file.
    pub sources: Vec<PathBuf>,
    pub exported: u64,
    pub unchanged: u64,
    pub failed: Vec<String>,
}

/// The shared folder holds only the projects chosen for the next backup.
pub fn shared_folder() -> PathBuf {
    crate::util::data_dir().join("resolve_chosen").join(FOLDER)
}

/// Exports the chosen projects as .drp files and puts each one where it belongs. Projects that
/// haven't changed since they were last exported aren't exported again. With `add`, projects
/// chosen earlier stay in the shared folder.
pub fn export(
    library: &str,
    picks: &[Pick],
    add: bool,
    now: &mut dyn FnMut(&str),
    cancel: &AtomicBool,
) -> Result<Exported> {
    let data = crate::util::data_dir();
    let kept = data.join(FOLDER);
    let only: Vec<&str> = picks.iter().map(|p| p.key.as_str()).collect();
    let v = run(
        EXPORT,
        "resolve_export",
        &json!({ "to": kept, "index": data.join("resolve_index"), "library": library,
            "only": only }),
        now,
        cancel,
    )?;
    let mut out = Exported {
        library: v["library"].as_str().unwrap_or_default().into(),
        exported: v["exported"].as_u64().unwrap_or(0),
        unchanged: v["unchanged"].as_u64().unwrap_or(0),
        failed: strings(&v["failed"]),
        sources: vec![],
    };
    let shared = shared_folder();
    if !add && shared.exists() {
        // DITTO's own copies of project files, made for an earlier backup.
        std::fs::remove_dir_all(&shared)?;
    }
    for p in picks {
        let Some(file) = v["files"][&p.key].as_str().map(PathBuf::from) else {
            continue;
        };
        let (dir, source) = match &p.into {
            Some(f) => (f.join("05_resolve"), f.clone()),
            None => {
                let rel = file.strip_prefix(&kept).context("Exported somewhere odd")?;
                (
                    shared.join(rel.parent().unwrap_or(Path::new(""))),
                    shared.clone(),
                )
            }
        };
        match place(&file, &dir, p.into.is_none()) {
            Ok(_) => {
                if !out.sources.contains(&source) {
                    out.sources.push(source);
                }
            }
            Err(e) => out.failed.push(format!("{} ({e:#})", p.key)),
        }
    }
    Ok(out)
}

/// Copies a project file into a folder and compares it. In a project folder nothing is ever
/// replaced: if a different file has that name, the new one gets the date added to its name.
fn place(file: &Path, dir: &Path, replace: bool) -> Result<PathBuf> {
    let data = std::fs::read(file)?;
    std::fs::create_dir_all(dir).with_context(|| format!("Can't create {}", dir.display()))?;
    let name = file.file_name().context("No name")?;
    let mut to = dir.join(name);
    if replace {
        let _ = std::fs::remove_file(&to);
    }
    let stem = file
        .file_stem()
        .context("No name")?
        .to_string_lossy()
        .into_owned();
    let stamp = chrono::Local::now().format("%Y-%m-%d").to_string();
    let mut n = 1;
    while let Ok(m) = std::fs::symlink_metadata(&to) {
        if m.is_file() && std::fs::read(&to)? == data {
            return Ok(to);
        }
        to = dir.join(if n == 1 {
            format!("{stem}_{stamp}.drp")
        } else {
            format!("{stem}_{stamp}_{n}.drp")
        });
        n += 1;
    }
    // Fails if something took the name meanwhile, and then there's nothing of ours to clean up.
    let mut f = disk::create_new(&to)?;
    let r = (|| -> Result<()> {
        use std::io::Write;
        f.write_all(&data)?;
        // The same date as the export, so an unchanged project isn't copied again.
        f.set_modified(std::fs::metadata(file)?.modified()?)?;
        f.sync_all()?;
        if std::fs::read(&to)? != data {
            bail!("The copy didn't match");
        }
        Ok(())
    })();
    drop(f);
    if let Err(e) = r {
        let _ = std::fs::remove_file(&to);
        return Err(e);
    }
    Ok(to)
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
