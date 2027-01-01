//! Sorts a messy folder on a work drive into the standard folders, right where it is.
//!
//! This is for things that aren't backed up yet, such as a download. Files are only moved, on the
//! same drive, by renaming: contents are never rewritten, names never change and nothing is
//! deleted or replaced. Every move is written down first, so it can be undone. Backup drives are
//! refused: they keep the two-copy rule in [`crate::reorg`].

use crate::catalog::{Catalog, Role};
use crate::disk;
use crate::reorg::{self, Frames, Plan};
use crate::safety;
use crate::scan::{Progress, FILE, SEQUENCE};
use crate::util::now;
use crate::volumes::{self, Volume};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// What's plugged in, to tell which folders are off limits.
pub struct Around<'a> {
    /// Indexed drives.
    pub drives: &'a [(i64, Volume)],
    /// Every drive, indexed or not.
    pub mounts: &'a [PathBuf],
    pub home: Option<&'a Path>,
}

/// The person's home folder.
pub fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from)
}

/// A folder that was sorted, with everything needed to put it back.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Sorted {
    pub id: String,
    pub at: i64,
    /// The folder the project is in.
    base: PathBuf,
    pub plan: Plan,
    moves: Vec<(String, String)>,
    frames: Frames,
}

impl Sorted {
    /// Where the project is now.
    pub fn folder(&self) -> PathBuf {
        self.base.join(&self.plan.new_name)
    }
    fn downloads(&self) -> PathBuf {
        self.folder().join(self.plan.shown(reorg::DOWNLOADS))
    }
    pub fn was(&self) -> PathBuf {
        self.base.join(&self.plan.project)
    }
}

fn journal(catalog: &Path) -> PathBuf {
    catalog.parent().unwrap_or(Path::new(".")).join("sorted")
}

/// Sorted folders that can still be undone, newest first.
pub fn list(catalog: &Path) -> Vec<Sorted> {
    let mut v: Vec<Sorted> = fs::read_dir(journal(catalog))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
        .collect();
    v.sort_by_key(|s| std::cmp::Reverse(s.at));
    v
}

/// Takes a sorted folder off the list. Nothing on the drive changes.
pub fn forget(catalog: &Path, id: &str) {
    if id.chars().all(|c| c.is_ascii_hexdigit()) {
        let _ = fs::remove_file(journal(catalog).join(format!("{id}.json")));
    }
}

/// Why a folder can't be sorted where it is, or `None`.
pub fn refused(catalog: &Path, source: &Path, around: &Around) -> Result<Option<String>> {
    let real =
        fs::canonicalize(source).with_context(|| format!("Can't open {}", source.display()))?;
    if !real.is_dir() || source.file_name().is_none() || real.parent().is_none() {
        return Ok(Some("Choose a folder, not a whole drive".into()));
    }
    if around
        .drives
        .iter()
        .map(|(_, v)| &v.mount)
        .chain(around.mounts)
        .any(|m| fs::canonicalize(m).is_ok_and(|m| m.starts_with(&real)))
    {
        return Ok(Some("Choose a folder, not a whole drive".into()));
    }
    let cat = Catalog::open(catalog)?;
    let on = safety::labelled_above(&cat, source)?
        .or_else(|| safety::locate(around.drives, source).map(|(d, _)| d));
    if let Some(d) = cat.drives()?.into_iter().find(|d| Some(d.id) == on) {
        if d.role == Role::Backup {
            return Ok(Some(format!(
                "{} is a backup drive. Choose the project under \"A project on your backup drives\", or use Sort the copy in a new backup",
                d.name
            )));
        }
    }
    // Folders the system or other programs expect to find where they are.
    let home = around.home.and_then(|h| fs::canonicalize(h).ok());
    if let Some(h) = &home {
        if h.starts_with(&real) || real.parent() == Some(h) {
            return Ok(Some(
                "Your computer needs this folder where it is. Choose a project folder inside it"
                    .into(),
            ));
        }
    }
    let names = |p: &Path| -> Vec<String> {
        p.components()
            .filter_map(|c| match c {
                std::path::Component::Normal(n) => Some(n.to_string_lossy().to_lowercase()),
                _ => None,
            })
            .collect()
    };
    // Only where the system keeps them: a project folder can have any of these names.
    let top: &[&str] = if cfg!(windows) {
        &[
            "windows",
            "program files",
            "program files (x86)",
            "programdata",
        ]
    } else {
        &[
            "system",
            "library",
            "applications",
            "usr",
            "etc",
            "bin",
            "opt",
        ]
    };
    let at_top = names(&real)
        .first()
        .is_some_and(|n| top.contains(&n.as_str()));
    let in_home = home
        .as_ref()
        .and_then(|h| real.strip_prefix(h).ok())
        .map(names)
        .is_some_and(|n| match n.first().map(String::as_str) {
            Some("appdata") => true,
            // Cloud drives are kept in here too, and those are the person's own.
            Some("library") => !n
                .get(1)
                .is_some_and(|x| x == "mobile documents" || x == "cloudstorage"),
            _ => false,
        });
    let inside_system = at_top || in_home;
    if inside_system || catalog.starts_with(&real) || catalog.starts_with(source) {
        return Ok(Some(
            "This folder belongs to your computer or to a program, so DITTO leaves it alone".into(),
        ));
    }
    Ok(None)
}

/// Moves everything to its new place. `db` and `drive` are from [`reorg::look`]. If one move
/// fails, all of them are put back.
pub fn apply(
    catalog: &Path,
    source: &Path,
    db: &Path,
    drive: i64,
    plan: &Plan,
    around: &Around,
    progress: &Progress,
) -> Result<Sorted> {
    if let Some(why) = refused(catalog, source, around)? {
        bail!("{why}");
    }
    let base = source
        .parent()
        .context("Choose a folder, not a whole drive")?;
    let vol = volumes::folder(base);
    let mut small = Catalog::open(db)?;
    // Exactly what was shown, or not at all.
    reorg::matches_index(&small, drive, &vol, &plan.project).map_err(|_| {
        anyhow::anyhow!("Nothing was moved. This folder changed since DITTO looked at it. Start sorting it again")
    })?;
    let moves = reorg::moves(&small, drive, plan)?;
    if moves.is_empty() {
        bail!("Everything is already where it belongs");
    }
    if plan.new_name != plan.project && fs::symlink_metadata(base.join(&plan.new_name)).is_ok() {
        let same = plan.new_name.to_lowercase() == plan.project.to_lowercase();
        if !same {
            bail!("There is already a folder called {}", plan.new_name);
        }
    }
    let frames = reorg::frames_of(&small, drive, &moves, false)?;
    let files = small.tree(drive, &plan.project)?;
    let done = Sorted {
        id: disk::new_id(),
        at: now(),
        base: base.to_path_buf(),
        plan: plan.clone(),
        moves,
        frames,
    };
    // Written down before anything moves.
    let note = journal(catalog).join(format!("{}.json", done.id));
    disk::write_small(&note, &serde_json::to_vec(&done)?)?;
    if let Err(e) = reorg::move_all(
        &mut small,
        &done.id,
        drive,
        &vol,
        &done.moves,
        &done.frames,
        progress,
    ) {
        // Kept when something couldn't be put back, so Undo can try again.
        if done
            .moves
            .iter()
            .all(|(old, _)| reorg::there(&vol, old, done.frames.get(old)))
        {
            let _ = fs::remove_file(&note);
        }
        return Err(e);
    }
    reorg::tidy(&vol, &plan.project, &done.moves);
    let _ = carry(&done.was(), &done.folder());
    // Somewhere for new files to land. Not having it does no harm.
    let _ = fs::create_dir(done.downloads());
    rescan(catalog, around.drives, base)?;
    // Every file has to be in its new place, with the size it had.
    let mut lost = Vec::new();
    for (e, p) in files
        .iter()
        .filter(|(e, _)| e.kind == FILE || e.kind == SEQUENCE)
    {
        let new = reorg::follow(&done.moves, p).unwrap_or_else(|| p.clone());
        let found = safety::files_of(base, &new, e.kind, e.seq.as_ref());
        let total: u64 = found
            .iter()
            .filter_map(|f| fs::symlink_metadata(f).ok())
            .map(|m| m.len())
            .sum();
        if total != e.size || found.len() as u64 != e.files.max(1) {
            lost.push(new);
        }
    }
    let cat = Catalog::open(catalog)?;
    cat.log(
        "Sorted",
        &format!("{} into {}", source.display(), done.folder().display()),
    )?;
    if let Some(f) = lost.first() {
        bail!(
            "{} of {} files aren't where they should be, starting with {f}. Press Undo and look at the folder",
            lost.len(),
            files.len()
        );
    }
    Ok(done)
}

/// Puts a sorted folder back the way it was. Files added since stay where they are.
pub fn undo(
    catalog: &Path,
    id: &str,
    mounted: &[(i64, Volume)],
    progress: &Progress,
) -> Result<PathBuf> {
    let s = list(catalog)
        .into_iter()
        .find(|s| s.id == id)
        .context("That was already undone")?;
    if !s.base.is_dir() {
        bail!("Plug in the drive with {} first", s.folder().display());
    }
    let vol = volumes::folder(&s.base);
    for (old, new) in &s.moves {
        let f = s.frames.get(old);
        if f.is_none()
            && reorg::there(&vol, new, None)
            && reorg::there(&vol, old, None)
            && !s
                .moves
                .iter()
                .any(|(a, _)| a != old && safety::within(old, a))
            && !s.moves.iter().any(|(_, b)| safety::within(b, old))
        {
            bail!("Nothing was moved. There is something new at {old}");
        }
    }
    let _ = carry(&s.folder(), &s.was());
    // Only if it's still empty.
    let _ = fs::remove_dir(s.downloads());
    for (old, new) in s.moves.iter().rev() {
        *progress.now.lock().unwrap() = format!("Moving {new}");
        let f = s.frames.get(old);
        if reorg::there(&vol, new, f) {
            reorg::shift(&vol, new, old, f)
                .context("One move failed. The rest can still be undone")?;
        }
    }
    reorg::remove_empty_new(&vol, &s.moves);
    forget(catalog, id);
    rescan(catalog, mounted, &s.base)?;
    Catalog::open(catalog)?.log("Undone", &format!("Sorting of {}", s.was().display()))?;
    Ok(s.was())
}

/// A list DITTO made isn't in any plan, so it's brought along.
fn carry(from: &Path, to: &Path) -> Result<()> {
    let list = from.join(crate::mhl::FOLDER);
    if from != to && crate::mhl::is_ours(&list) {
        fs::create_dir_all(to)?;
        disk::move_new(&list, &to.join(crate::mhl::FOLDER))?;
        let _ = fs::remove_dir(from);
    }
    Ok(())
}

/// If the folder is on an indexed drive, the index follows.
fn rescan(catalog: &Path, mounted: &[(i64, Volume)], at: &Path) -> Result<()> {
    if let Some((d, _)) = safety::locate(mounted, at) {
        if let Some((_, v)) = mounted.iter().find(|(i, _)| *i == d) {
            crate::backup::rescan(&mut Catalog::open(catalog)?, d, v)?;
        }
    }
    Ok(())
}
