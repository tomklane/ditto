//! What to do about a drive that has shown errors, one step at a time.
//!
//! The index knows most of it: whether the other drive of the set has everything, and whether a
//! repair was done already. Nothing here starts by itself.

use crate::catalog::Catalog;
use crate::health::{self, Health, FAILING, HEALTH, MESSY, STATUS, WORN};
use crate::pair::{items_of, matchup, Item};
use crate::scan::{self, Progress};
use crate::util::{plural, set_of};
use crate::volumes::Volume;
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// The drive itself is going. Nothing repairs that.
    Drive,
    /// Its list of files is damaged, which the system can repair.
    List,
    /// Files on it couldn't be read, or weren't what they were.
    Files,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    pub wrong: Wrong,
    /// The files it's about, when it's about files: (path, why).
    pub files: Vec<(String, String)>,
    /// The other drive of the set, by name.
    pub other: Option<(i64, String)>,
    /// How many files the other one has as well, and how many of those were verified there.
    pub both: u64,
    pub verified: u64,
    /// Files the other drive doesn't have, or has differently: how many, and how big.
    pub only: (u64, u64),
    /// Pieces that an earlier repair left behind: how many, how big, and from when.
    pub pieces: Option<(u64, u64, i64)>,
    /// When DITTO last checked the drive's health, if it kept that.
    pub checked: Option<i64>,
    /// When DITTO last had it repaired.
    pub mended: Option<i64>,
}

impl Fix {
    /// Would anything be at risk if this drive lost files?
    pub fn safe(&self) -> bool {
        self.other.is_some() && self.only.0 == 0
    }
    /// It was repaired, and the check after that still found damage. Another repair won't help.
    pub fn useless(&self) -> bool {
        self.wrong == Wrong::List
            && self
                .mended
                .is_some_and(|m| self.checked.is_some_and(|c| c >= m))
    }
    /// It was repaired after it was last checked, so the error may be gone already.
    pub fn repaired(&self) -> bool {
        self.pieces
            .is_some_and(|p| self.checked.is_none_or(|c| p.2 > c))
    }
}

/// None when nothing serious is known about the drive.
pub fn look(cat: &Catalog, drive: i64) -> Result<Option<Fix>> {
    if !cat.is_sick(drive)? {
        return Ok(None);
    }
    let mut said = cat.problems_of(drive, HEALTH)?;
    said.extend(cat.problems_of(drive, STATUS)?);
    let has = |t: &str| said.iter().any(|p| p.1 == t);
    let wrong = match () {
        _ if has(FAILING) || has(WORN) => Wrong::Drive,
        _ if has(MESSY) => Wrong::List,
        _ => Wrong::Files,
    };
    let drives = cat.drives()?;
    let me = drives
        .iter()
        .find(|d| d.id == drive)
        .context("This drive isn't in the index any more")?;
    let all = items_of(cat, drive)?;
    let (pieces, mine): (Vec<Item>, Vec<Item>) =
        all.into_iter().partition(|i| health::is_piece(&i.path));
    let mut fix = Fix {
        wrong,
        files: cat.problems_of(drive, "check")?,
        other: None,
        both: 0,
        verified: 0,
        only: total(mine.iter()),
        pieces: pieces.iter().map(|i| i.mtime).max().map(|at| {
            let (n, s) = total(pieces.iter());
            (n, s, at)
        }),
        checked: cat.last_log("Checked health", &format!("{}: ", me.name))?,
        mended: cat.last_log("Repaired", &format!("{}: done", me.name))?,
    };
    let Some(set) = set_of(&me.name).map(|s| s.0) else {
        return Ok(Some(fix));
    };
    for d in &drives {
        if d.id == drive || !d.is_scanned() || set_of(&d.name).is_none_or(|s| s.0 != set) {
            continue;
        }
        if cat.is_sick(d.id)? {
            continue;
        }
        let theirs = items_of(cat, d.id)?;
        let m = matchup(&mine, &theirs);
        let alone = m.missing.iter().chain(m.differ.iter().map(|x| &x.0));
        let only = total(alone.map(|i| &mine[*i]));
        if fix.other.is_some() && only >= fix.only {
            continue;
        }
        fix.only = only;
        fix.other = Some((d.id, d.name.clone()));
        fix.both = m.same.iter().map(|(i, _)| mine[*i].files).sum();
        fix.verified = m
            .same
            .iter()
            .filter(|(_, j)| theirs[*j].checked > 0)
            .map(|(i, _)| mine[*i].files)
            .sum();
    }
    Ok(Some(fix))
}

fn total<'a>(v: impl Iterator<Item = &'a Item>) -> (u64, u64) {
    v.fold((0, 0), |t, i| (t.0 + i.files, t.1 + i.size))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Repaired {
    pub health: Health,
    /// Files that were there before and are gone or different now: (path, why).
    pub lost: Vec<(String, String)>,
    /// Files that are the same as before.
    pub kept: u64,
}

/// Has the system repair the drive, checks it again, and compares what's on it with before.
/// `anyway`: a person said to go on although the other drive doesn't have everything.
pub fn repair(
    catalog: &Path,
    drive: i64,
    vol: &Volume,
    anyway: bool,
    progress: &Progress,
    cancel: &AtomicBool,
    mend: &dyn Fn(&Volume) -> Result<Health>,
) -> Result<Repaired> {
    let mut cat = Catalog::open(catalog)?;
    let me = cat.drives()?.into_iter().find(|d| d.id == drive);
    let me = me.context("This drive isn't in the index any more")?;
    crate::reorg::right_disk(&me, vol)?;
    // As it is now. A damaged drive may not be readable from end to end, and then the index has
    // to do.
    if let Ok(s) = scan::scan(&vol.mount, progress, cancel) {
        if s.problems.is_empty() {
            cat.save_scan(drive, vol, &s)?;
        }
    }
    let f = look(&cat, drive)?.context("This drive has no errors any more")?;
    if f.wrong == Wrong::Drive {
        bail!("The drive itself is failing. A repair doesn't help that, and it could do harm");
    }
    if !f.safe() && !anyway {
        bail!(
            "Nothing was changed. {} on it would be at risk, because no other drive has the same",
            plural(f.only.0, "file", "files")
        );
    }
    let before = items_of(&cat, drive)?;
    let name = me.name;
    let health = mend(vol);
    cat.log(
        "Repaired",
        &format!("{name}: {}", if health.is_ok() { "done" } else { "failed" }),
    )?;
    let health = health?;
    let s = scan::scan(&vol.mount, progress, &AtomicBool::new(false))
        .context("The drive was repaired, but it can't be read now")?;
    cat.save_scan(drive, vol, &s)?;
    let after = items_of(&cat, drive)?;
    let m = matchup(&before, &after);
    let mut lost: Vec<(String, String)> = m
        .missing
        .iter()
        .map(|i| (before[*i].path.clone(), "It's gone".into()))
        .collect();
    lost.extend(
        m.differ
            .iter()
            .map(|(i, _, why)| (before[*i].path.clone(), why.to_string())),
    );
    Ok(Repaired {
        health,
        lost,
        kept: m.same.iter().map(|(i, _)| before[*i].files).sum(),
    })
}
