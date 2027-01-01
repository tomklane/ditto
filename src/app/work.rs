//! The screens that change files: Back up, Delete and Reorganize.

use super::*;
use ditto::backup::{self, Backup, Lane, Report, Run, Target};
use ditto::delete::{self, Erased, Held, Verdict};
use ditto::jobs::Work;
use ditto::mcp::{self, Suggestion};
use ditto::reorg::{self, Plan};
use ditto::sort::{self, Around, Sorted};
use ditto::{resolve, safety};
use std::collections::{HashMap, HashSet};

/// What the three screens are showing.
#[derive(Default)]
pub(super) struct State {
    pub sources: Vec<PathBuf>,
    /// Sources whose copy gets a new layout.
    pub sorted: HashMap<PathBuf, SortPlan>,
    /// Folders sorted where they are, which can be undone.
    pub in_place: Vec<Sorted>,
    pub targets: HashSet<i64>,
    pub report: Option<Report>,
    pub runs: Vec<Run>,
    pub chosen: Vec<PathBuf>,
    pub verdicts: Vec<Verdict>,
    /// The verdicts are about exactly these items.
    pub judged: Vec<PathBuf>,
    pub holds: Vec<Held>,
    pub suggestions: Vec<Suggestion>,
    pub reorg: Option<Reorg>,
}

/// How to sort the copy of one source.
#[derive(Clone)]
pub(super) struct SortPlan {
    /// The small index the plan was made with.
    db: PathBuf,
    drive: i64,
    plan: Plan,
}

pub(super) struct Reorg {
    id: String,
    drive: i64,
    /// The index the plan is about: DITTO's own, or a small one made for a copy.
    db: PathBuf,
    /// Only the copy of this folder is sorted.
    copying: Option<PathBuf>,
    /// This folder itself is sorted, where it is.
    here: Option<PathBuf>,
    pub plan: Plan,
    moves: Result<Vec<(String, String)>, String>,
    /// Each drive with this project: (drive, name, state).
    drives: Vec<(i64, String, Stand)>,
    started: bool,
    /// Counts refreshes, so a slow old answer never replaces a newer one.
    no: u64,
    looking: bool,
}

/// What a background look at a reorganization found.
pub(super) struct Look {
    no: u64,
    moves: Result<Vec<(String, String)>, String>,
    /// Left out when only the plan changed.
    drives: Option<(bool, Vec<(i64, String, Stand)>)>,
}

pub(super) enum Stand {
    Ready,
    Blocked(String),
    Done,
}

pub(super) enum Do {
    AddSource(PathBuf),
    RemoveSource(usize),
    ChooseSource,
    ResolveProjects,
    /// Export these from this library.
    Export(String, Vec<resolve::Pick>),
    BackUp,
    /// Sort the copy of a source.
    Sort(PathBuf),
    UseSort,
    /// Copy it with the folders it has.
    KeepLayout(PathBuf),
    ChooseSort,
    /// Suggest how to sort this folder where it is.
    SortHere(PathBuf),
    MoveHere,
    UndoSort(String),
    ForgetSort(String),
    AddItem(PathBuf),
    RemoveItem(usize),
    ChooseItems(bool),
    Review,
    Instead(usize),
    Hold,
    PutBack(String),
    Erase(Vec<String>),
    Use(Suggestion),
    Dismiss(String),
    Reorganize(i64, String),
    Changed,
    Split(usize),
    Apply(i64),
    Undo(i64),
    Relink(i64),
}

/// Small indexes made while sorting copies. DITTO's own, and cleared when it starts.
pub(super) fn sorting_dir() -> PathBuf {
    util::data_dir().join("sorting")
}

fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(PANEL)
        .corner_radius(6)
        .inner_margin(14)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
    ui.add_space(8.0);
}

fn title(ui: &mut Ui, t: &str, about: &str) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.heading(t);
        ui.add(egui::Label::new(RichText::new(about).color(DIM)).truncate());
    });
    ui.add_space(8.0);
}

fn strong(t: impl Into<String>) -> RichText {
    RichText::new(t).family(theme::strong())
}

/// The list of chosen files and folders, each with a way to take it off.
fn chosen(
    ui: &mut Ui,
    v: &[PathBuf],
    on: bool,
    mut more: impl FnMut(&mut Ui, &PathBuf),
) -> Option<usize> {
    let mut gone = None;
    for (i, p) in v.iter().enumerate() {
        ui.horizontal(|ui| {
            icon(ui, if p.is_dir() { DIR } else { FILE }, ACCENT);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(on, egui::Button::new("Remove").small())
                    .clicked()
                {
                    gone = Some(i);
                }
                more(ui, p);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let t = if *p == resolve::shared_folder() {
                        let n = walkdir::WalkDir::new(p)
                            .into_iter()
                            .flatten()
                            .filter(|e| e.file_type().is_file())
                            .count();
                        format!(
                            "Resolve projects ({})",
                            plural(n as u64, ".drp file", ".drp files")
                        )
                    } else {
                        p.display().to_string()
                    };
                    ui.add(egui::Label::new(t).truncate());
                });
            });
        });
    }
    gone
}

/// Problems, the first few in full.
fn problems(ui: &mut Ui, v: &[(String, String)], c: Color32) {
    for (p, why) in v.iter().take(40) {
        let t = if p.is_empty() {
            why.clone()
        } else {
            format!("{p}: {why}")
        };
        wrap(ui, &t, c);
    }
    if v.len() > 40 {
        ui.label(RichText::new(format!("and {} more", count(v.len() as u64 - 40))).color(DIM));
    }
}

impl App {
    /// Something is already changing files.
    pub(super) fn changing(&self) -> bool {
        self.jobs.iter().any(|j| j.kind.changes_files())
    }

    fn running(&self, k: Kind) -> bool {
        self.jobs.iter().any(|j| j.kind == k)
    }

    /// Indexed drives that are plugged in, each with its volume.
    pub(super) fn plugged(&self) -> Vec<(i64, Volume)> {
        let m = self.mounted();
        self.drives
            .iter()
            .filter_map(|d| Some((d.id, self.volume_of(d, &m)?.clone())))
            .collect()
    }

    pub(super) fn reload_work(&mut self) {
        self.work.runs = self.cat.runs(30).unwrap_or_default();
        self.work.in_place = sort::list(self.cat.path());
        self.work.holds = self.cat.holds().unwrap_or_default();
        self.work.suggestions = mcp::suggestions(self.cat.path());
        self.refresh_reorg(true);
    }

    fn begin(
        &mut self,
        kind: Kind,
        name: String,
        mounts: Vec<PathBuf>,
        lanes: Vec<Arc<Lane>>,
        work: impl FnOnce(&Work) -> Result<Outcome> + Send + 'static,
    ) {
        if kind.changes_files() && self.changing() {
            self.say("Wait for the job that's running to finish first");
            return;
        }
        if self.jobs.iter().any(|j| {
            j.mounts
                .iter()
                .any(|m| mounts.contains(m) && (kind.changes_files() || j.kind.changes_files()))
        }) {
            self.say("One of those drives is busy. Wait for it to finish first");
            return;
        }
        let ctx = self.ctx.clone();
        self.jobs.push(jobs::start(
            kind,
            name,
            0,
            mounts,
            lanes,
            move || ctx.request_repaint(),
            work,
        ));
    }

    pub(super) fn do_work(&mut self, d: Do) {
        match d {
            Do::AddSource(p) => {
                self.view = View::Backup;
                self.work.report = None;
                if !self.work.sources.contains(&p) {
                    self.work.sources.push(p);
                }
            }
            Do::RemoveSource(i) => {
                let p = self.work.sources.remove(i);
                self.work.sorted.remove(&p);
                self.work.report = None;
            }
            Do::ChooseSource => {
                if let Some(v) = rfd::FileDialog::new()
                    .set_title("Choose project folders to back up")
                    .pick_folders()
                {
                    for p in v {
                        self.do_work(Do::AddSource(p));
                    }
                }
            }
            Do::ResolveProjects => self.begin(
                Kind::ListResolve,
                "its projects".into(),
                vec![],
                vec![],
                |w| Ok(Outcome::Listed(resolve::list(&w.cancel)?)),
            ),
            Do::Export(library, picks) => {
                // Projects chosen earlier and not backed up yet stay on the list.
                let add = self.work.sources.contains(&resolve::shared_folder());
                self.begin(
                    Kind::ExportResolve,
                    plural(picks.len() as u64, "Resolve project", "Resolve projects"),
                    vec![],
                    vec![],
                    move |w| {
                        let mut now = |n: &str| *w.progress.now.lock().unwrap() = n.into();
                        Ok(Outcome::Exported(resolve::export(
                            &library, &picks, add, &mut now, &w.cancel,
                        )?))
                    },
                );
            }
            Do::BackUp => self.back_up(),
            Do::Sort(source) => {
                if let Some(s) = self.work.sorted.get(&source).cloned() {
                    self.show_sort(source, s, false);
                    return;
                }
                let db = sorting_dir().join(format!("{}.db", ditto::disk::new_id()));
                let name = source.display().to_string();
                self.begin(Kind::Look, name, vec![], vec![], move |w| {
                    if let Some(d) = db.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    let (drive, plan) = reorg::look(&source, &db, &w.cancel)?;
                    Ok(Outcome::Looked(source, db, drive, plan, false))
                });
            }
            Do::ChooseSort => {
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Choose the folder to sort")
                    .pick_folder()
                {
                    self.do_work(Do::SortHere(p));
                }
            }
            Do::SortHere(source) => {
                self.view = View::Sort;
                let db = sorting_dir().join(format!("{}.db", ditto::disk::new_id()));
                let name = source.display().to_string();
                let (cat, drives, mounts) = self.around();
                let on = self.mounts_of(&source);
                self.begin(Kind::Look, name, on, vec![], move |w| {
                    let home = sort::home();
                    let around = Around {
                        drives: &drives,
                        mounts: &mounts,
                        home: home.as_deref(),
                    };
                    if let Some(why) = sort::refused(&cat, &source, &around)? {
                        anyhow::bail!("{why}");
                    }
                    if let Some(d) = db.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    let (drive, plan) = reorg::look(&source, &db, &w.cancel)?;
                    Ok(Outcome::Looked(source, db, drive, plan, true))
                });
            }
            Do::MoveHere => {
                let Some(r) = &self.work.reorg else { return };
                let Some(source) = r.here.clone() else { return };
                let (db, drive, plan) = (r.db.clone(), r.drive, r.plan.clone());
                let (cat, drives, mounts) = self.around();
                let on = self.mounts_of(&source);
                self.begin(Kind::Sort, plan.project.clone(), on, vec![], move |w| {
                    let home = sort::home();
                    let around = Around {
                        drives: &drives,
                        mounts: &mounts,
                        home: home.as_deref(),
                    };
                    let s = sort::apply(&cat, &source, &db, drive, &plan, &around, &w.progress)?;
                    Ok(Outcome::Sorted(s.folder()))
                });
            }
            Do::UndoSort(id) => {
                let Some(s) = self.work.in_place.iter().find(|s| s.id == id) else {
                    return;
                };
                let (name, on) = (s.plan.new_name.clone(), self.mounts_of(&s.folder()));
                let (cat, drives, _) = self.around();
                self.begin(Kind::Sort, name, on, vec![], move |w| {
                    let p = sort::undo(&cat, &id, &drives, &w.progress)?;
                    Ok(Outcome::Unsorted(p))
                });
            }
            Do::ForgetSort(id) => {
                sort::forget(self.cat.path(), &id);
                self.work.in_place = sort::list(self.cat.path());
            }
            Do::UseSort => {
                if let Some(r) = self.work.reorg.take() {
                    if let Some(source) = r.copying {
                        self.work.sorted.insert(
                            source,
                            SortPlan {
                                db: r.db,
                                drive: r.drive,
                                plan: r.plan,
                            },
                        );
                    }
                }
                self.view = View::Backup;
            }
            Do::KeepLayout(source) => {
                self.work.sorted.remove(&source);
                self.work.reorg = None;
                self.view = View::Backup;
            }
            Do::AddItem(p) => {
                self.view = View::Delete;
                if !self.work.chosen.contains(&p) {
                    self.work.chosen.push(p);
                }
            }
            Do::RemoveItem(i) => {
                self.work.chosen.remove(i);
            }
            Do::ChooseItems(files) => {
                let d = rfd::FileDialog::new();
                let v = if files {
                    d.set_title("Choose files to look at").pick_files()
                } else {
                    d.set_title("Choose folders to look at").pick_folders()
                };
                for p in v.into_iter().flatten() {
                    self.do_work(Do::AddItem(p));
                }
            }
            Do::Review | Do::Hold => {
                let kind = if matches!(d, Do::Hold) {
                    Kind::Hold
                } else {
                    Kind::Review
                };
                let (items, mounted, cat) = (
                    self.work.chosen.clone(),
                    self.plugged(),
                    self.cat.path().to_owned(),
                );
                let mounts = mounted
                    .iter()
                    .filter(|(_, v)| items.iter().any(|i| i.starts_with(&v.mount)))
                    .map(|(_, v)| v.mount.clone())
                    .collect();
                self.work.judged = items.clone();
                let name = plural(items.len() as u64, "item", "items");
                self.begin(kind, name, mounts, vec![], move |w| {
                    Ok(if kind == Kind::Hold {
                        Outcome::Held(delete::hold(
                            &cat,
                            &items,
                            &mounted,
                            &w.progress,
                            &w.cancel,
                        )?)
                    } else {
                        Outcome::Reviewed(delete::review(
                            &cat,
                            &items,
                            &mounted,
                            &w.progress,
                            &w.cancel,
                        )?)
                    })
                });
            }
            Do::Instead(i) => {
                let v = self.work.verdicts[i].clone();
                self.work.chosen.retain(|p| *p != v.path);
                self.work.chosen.extend(v.safe_inside);
                self.do_work(Do::Review);
            }
            Do::PutBack(id) => {
                let (mounted, cat) = (self.plugged(), self.cat.path().to_owned());
                let name = self
                    .work
                    .holds
                    .iter()
                    .find(|h| h.id == id)
                    .map(|h| h.name.clone())
                    .unwrap_or_default();
                self.begin(Kind::PutBack, name, vec![], vec![], move |_| {
                    Ok(Outcome::PutBack(delete::put_back(&cat, &id, &mounted)?))
                });
            }
            Do::Erase(ids) => {
                let (mounted, cat) = (self.plugged(), self.cat.path().to_owned());
                let name = plural(ids.len() as u64, "item", "items");
                let mounts = mounted.iter().map(|(_, v)| v.mount.clone()).collect();
                self.begin(Kind::Erase, name, mounts, vec![], move |w| {
                    Ok(Outcome::Erased(delete::erase(
                        &cat,
                        &ids,
                        &mounted,
                        &w.progress,
                        &w.total,
                        &w.cancel,
                    )?))
                });
            }
            Do::Use(s) => {
                let plugged = self.plugged();
                let mut away = Vec::new();
                for (drive, path) in &s.items {
                    let at = self
                        .drives
                        .iter()
                        .find(|d| d.name.eq_ignore_ascii_case(drive))
                        .and_then(|d| plugged.iter().find(|(i, _)| *i == d.id))
                        .map(|(_, v)| v.mount.join(path));
                    match at {
                        Some(p) if s.purpose == "delete" => self.do_work(Do::AddItem(p)),
                        Some(p) => self.do_work(Do::AddSource(p)),
                        None if !away.contains(drive) => away.push(drive.clone()),
                        None => {}
                    }
                }
                if away.is_empty() {
                    self.do_work(Do::Dismiss(s.id));
                } else {
                    self.say(format!(
                        "Plug in {} to use the whole list",
                        away.join(" and ")
                    ));
                }
            }
            Do::Dismiss(id) => {
                mcp::dismiss(self.cat.path(), &id);
                self.work.suggestions = mcp::suggestions(self.cat.path());
            }
            Do::Reorganize(drive, project) => self.open_reorg(drive, &project),
            Do::Changed => self.refresh_reorg(false),
            Do::Split(i) => {
                if let Some(r) = &mut self.work.reorg {
                    let e = Catalog::open(&r.db)
                        .and_then(|c| reorg::split(&c, r.drive, &mut r.plan, i))
                        .err();
                    if let Some(e) = e {
                        self.fail(e);
                    }
                }
                self.refresh_reorg(false);
            }
            Do::Apply(drive) | Do::Undo(drive) => {
                let undo = matches!(d, Do::Undo(_));
                let Some(r) = &self.work.reorg else { return };
                let (id, plan) = (r.id.clone(), r.plan.clone());
                let Some((_, vol)) = self.plugged().into_iter().find(|(d, _)| *d == drive) else {
                    self.say("Plug in that drive first");
                    return;
                };
                let cat = self.cat.path().to_owned();
                let on = self.drive_name(drive);
                let kind = if undo { Kind::Undo } else { Kind::Reorganize };
                let name = format!("{} on {on}", plan.project);
                self.begin(kind, name, vec![vol.mount.clone()], vec![], move |w| {
                    Ok(Outcome::Moved(if undo {
                        reorg::undo(&cat, &id, drive, &vol, &w.progress, &w.total, &w.cancel)?
                    } else {
                        reorg::apply(
                            &cat,
                            &id,
                            &plan,
                            drive,
                            &vol,
                            &w.progress,
                            &w.total,
                            &w.cancel,
                        )?
                    }))
                });
            }
            Do::Relink(drive) => {
                let Some(r) = &self.work.reorg else { return };
                let Some((_, vol)) = self.plugged().into_iter().find(|(d, _)| *d == drive) else {
                    self.say("Plug in that drive first");
                    return;
                };
                let (old, new) = (r.plan.project.clone(), r.plan.new_name.clone());
                let moves: Vec<(String, String)> = self
                    .cat
                    .moves_of(&r.id, drive)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|(a, b)| {
                        Some((
                            a.strip_prefix(&format!("{old}/"))?.to_string(),
                            b.strip_prefix(&format!("{new}/"))?.to_string(),
                        ))
                    })
                    .collect();
                let root = vol.mount.join(&new);
                let Some(drp) = rfd::FileDialog::new()
                    .set_title("Choose the project's .drp file")
                    .add_filter("Resolve project", &["drp"])
                    .set_directory(&root)
                    .pick_file()
                else {
                    return;
                };
                self.begin(
                    Kind::Relink,
                    format!("a copy of {old} in Resolve"),
                    vec![],
                    vec![],
                    move |w| {
                        Ok(Outcome::Relinked(resolve::relink(
                            &drp,
                            &old,
                            &root,
                            &moves,
                            &mut |n| *w.progress.now.lock().unwrap() = n.into(),
                            &w.cancel,
                        )?))
                    },
                );
            }
        }
    }

    /// What a job needs to tell which folders are off limits.
    #[allow(clippy::type_complexity)]
    fn around(&self) -> (PathBuf, Vec<(i64, Volume)>, Vec<PathBuf>) {
        let mounts = self.mounted().into_iter().map(|v| v.mount).collect();
        (self.cat.path().to_owned(), self.plugged(), mounts)
    }

    /// The drive a folder is on, so nothing else changes it at the same time.
    fn mounts_of(&self, p: &Path) -> Vec<PathBuf> {
        self.mounted()
            .into_iter()
            .map(|v| v.mount)
            .filter(|m| p.starts_with(m))
            .max_by_key(|m| m.components().count())
            .into_iter()
            .collect()
    }

    pub(super) fn drive_name(&self, id: i64) -> String {
        self.drives
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.name.clone())
            .unwrap_or_default()
    }

    /// Shows what a finished job did. Returns the note for the bottom bar.
    pub(super) fn finished(
        &mut self,
        kind: Kind,
        name: &str,
        o: &Outcome,
    ) -> Option<(String, Color32)> {
        Some(match o {
            Outcome::BackedUp(r) => {
                let good = r.drives.iter().filter(|d| r.complete(d)).count();
                self.work.report = Some(r.clone());
                if r.cancelled {
                    (
                        "Stopped. Finished copies are kept, and it carries on from there next time."
                            .into(),
                        WARN,
                    )
                } else if good == r.drives.len() {
                    self.work.sources.clear();
                    self.work.sorted.clear();
                    (
                        format!(
                            "{} backed up and checked on {}",
                            r.name,
                            plural(good as u64, "drive", "drives")
                        ),
                        GOOD,
                    )
                } else {
                    (
                        "The backup isn't complete. See what happened below.".into(),
                        BAD,
                    )
                }
            }
            Outcome::Reviewed(v) => {
                self.work.verdicts = v.clone();
                return None;
            }
            Outcome::Looked(source, db, drive, plan, here) => {
                let s = SortPlan {
                    db: db.clone(),
                    drive: *drive,
                    plan: plan.clone(),
                };
                self.show_sort(source.clone(), s, *here);
                return None;
            }
            Outcome::Held(v) => {
                self.work.chosen.clear();
                self.work.verdicts.clear();
                (
                    format!(
                        "{} moved to Ready to delete. Nothing has been erased.",
                        plural(v.len() as u64, "item", "items")
                    ),
                    GOOD,
                )
            }
            Outcome::Sorted(p) => {
                self.work.reorg = None;
                self.view = View::Sort;
                (format!("Sorted. It's now at {}", p.display()), GOOD)
            }
            Outcome::Unsorted(p) => (format!("Back as it was, at {}", p.display()), GOOD),
            Outcome::PutBack(p) => (format!("Put back at {}", p.display()), GOOD),
            Outcome::Erased(Erased {
                files,
                size: s,
                problems,
                ..
            }) => {
                if let Some((p, why)) = problems.first() {
                    (
                        format!(
                            "{} couldn't be erased. {p}: {why}",
                            plural(problems.len() as u64, "file", "files")
                        ),
                        WARN,
                    )
                } else {
                    (
                        format!(
                            "Erased {}, freeing {}",
                            plural(*files, "file", "files"),
                            size(*s)
                        ),
                        GOOD,
                    )
                }
            }
            Outcome::Moved(m) => {
                if let Some(p) = m.damaged.first() {
                    (
                        format!(
                            "{} didn't match after the move, starting with {p}. Leave the other \
                             drive as it is, and check this one.",
                            plural(m.damaged.len() as u64, "file", "files")
                        ),
                        BAD,
                    )
                } else if m.cut_short {
                    (
                        "The move is done, but the check was stopped. Check the drive before you \
                         do the other one."
                            .into(),
                        WARN,
                    )
                } else {
                    (
                        format!(
                            "{name}: {}, and all {} checked",
                            if kind == Kind::Undo {
                                "back as it was"
                            } else {
                                "reorganized"
                            },
                            plural(m.checked, "file", "files")
                        ),
                        GOOD,
                    )
                }
            }
            Outcome::Listed(l) => {
                if l.projects.is_empty() {
                    return Some((
                        format!("The Resolve library \"{}\" has no projects", l.name),
                        WARN,
                    ));
                }
                let mut rows: Vec<PickRow> = l
                    .projects
                    .iter()
                    .map(|p| PickRow {
                        project: p.clone(),
                        on: false,
                        into: None,
                    })
                    .collect();
                // The one you worked on last is probably the one you want.
                rows.sort_by_key(|r| std::cmp::Reverse(r.project.changed));
                self.dialog = Some(Dialog::Pick {
                    library: l.name.clone(),
                    rows,
                    filter: String::new(),
                    failed: l.failed.clone(),
                });
                return None;
            }
            Outcome::Exported(e) => {
                for s in &e.sources {
                    self.do_work(Do::AddSource(s.clone()));
                }
                let n = e.exported + e.unchanged;
                let mut t = if n > 0 {
                    format!(
                        "{} ready to back up",
                        plural(n, "Resolve project", "Resolve projects")
                    )
                } else {
                    "No Resolve projects were exported".into()
                };
                if !e.failed.is_empty() {
                    t += &format!(". Couldn't export {}", e.failed.join(", "));
                }
                (t, if e.failed.is_empty() { GOOD } else { WARN })
            }
            Outcome::Relinked(r) => {
                self.dialog = Some(Dialog::Relinked(r.clone()));
                return None;
            }
            _ => return None,
        })
    }

    // ----- back up --------------------------------------------------------------------------

    fn back_up(&mut self) {
        let plugged = self.plugged();
        let targets: Vec<Target> = plugged
            .iter()
            .filter(|(d, _)| self.work.targets.contains(d))
            .map(|(d, v)| Target {
                drive: *d,
                vol: v.clone(),
            })
            .collect();
        if let Err(e) = backup::check_targets(&self.cat, &targets) {
            self.fail(e);
            return;
        }
        let lanes: Vec<Arc<Lane>> = targets
            .iter()
            .map(|t| {
                Arc::new(Lane {
                    name: self.drive_name(t.drive),
                    ..Default::default()
                })
            })
            .collect();
        let sources = self.work.sources.clone();
        let mut sorted = HashMap::new();
        for (p, s) in &self.work.sorted {
            match Catalog::open(&s.db).and_then(|c| reorg::sorted(&c, s.drive, &s.plan)) {
                Ok(x) => {
                    sorted.insert(p.clone(), x);
                }
                Err(e) => {
                    self.fail(format!("{}: {e:#}", p.display()));
                    return;
                }
            }
        }
        let mut name = sources
            .first()
            .and_then(|p| match sorted.get(p) {
                Some(s) => Some(s.new_name.clone()),
                None => p.file_name().map(|n| n.to_string_lossy().into_owned()),
            })
            .unwrap_or_else(|| "Backup".into());
        if sources.len() > 1 {
            name += &format!(" and {} more", sources.len() - 1);
        }
        let mut mounts: Vec<PathBuf> = targets.iter().map(|t| t.vol.mount.clone()).collect();
        for (_, v) in &plugged {
            if sources.iter().any(|s| s.starts_with(&v.mount)) && !mounts.contains(&v.mount) {
                mounts.push(v.mount.clone());
            }
        }
        self.work.report = None;
        let cat = self.cat.path().to_owned();
        self.begin(Kind::Backup, name.clone(), mounts, lanes, move |w| {
            Ok(Outcome::BackedUp(backup::run(Backup {
                placed: vec![],
                verify: true,
                catalog: &cat,
                name,
                sources,
                sorted,
                targets,
                mounted: plugged,
                lanes: w.lanes.clone(),
                progress: &w.progress,
                cancel: w.cancel.clone(),
                fault: None,
            })?))
        });
    }

    fn suggested(&self, ui: &mut Ui, purpose: &str, todo: &mut Vec<Todo>) {
        for s in self
            .work
            .suggestions
            .iter()
            .filter(|s| s.purpose == purpose)
        {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(strong(format!("Claude suggests: {}", s.title)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Dismiss").clicked() {
                            todo.push(Todo::Work(Do::Dismiss(s.id.clone())));
                        }
                        if ui.button("Look at this list").clicked() {
                            todo.push(Todo::Work(Do::Use(s.clone())));
                        }
                    });
                });
                if !s.note.is_empty() {
                    wrap(ui, &s.note, DIM);
                }
                for (d, p) in s.items.iter().take(8) {
                    ui.label(RichText::new(format!("{d}: {p}")).small());
                }
                if s.items.len() > 8 {
                    ui.label(
                        RichText::new(format!("and {} more", s.items.len() - 8))
                            .small()
                            .color(DIM),
                    );
                }
            });
        }
    }

    pub(super) fn sort_view(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        title(
            ui,
            "Sort",
            "Tidies a messy folder where it is, before you back it up",
        );
        let busy = self.changing() || self.running(Kind::Look);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card(ui, |ui| {
                    wrap(
                        ui,
                        "Choose a download or any other messy project folder. DITTO suggests \
                         where everything goes, and nothing moves until you say so. No file is \
                         renamed or deleted.",
                        DIM,
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if primary(ui, "Choose a folder…", !busy).clicked() {
                            todo.push(Todo::Work(Do::ChooseSort));
                        }
                        if self.running(Kind::Look) || self.running(Kind::Sort) {
                            ui.spinner();
                        }
                    });
                });
                if self.work.in_place.is_empty() {
                    return;
                }
                card(ui, |ui| {
                    ui.label(strong("Sorted folders"));
                    ui.add_space(4.0);
                    for s in &self.work.in_place {
                        let folder = s.folder();
                        let here = folder.is_dir();
                        ui.horizontal(|ui| {
                            icon(ui, DIR, ACCENT);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .small_button("Hide")
                                    .on_hover_text(
                                        "Takes it off this list. The folder stays sorted, and \
                                         can't be undone after this.",
                                    )
                                    .clicked()
                                {
                                    todo.push(Todo::Work(Do::ForgetSort(s.id.clone())));
                                }
                                let on = here && !busy;
                                if ui
                                    .add_enabled(on, egui::Button::new("Undo").small())
                                    .clicked()
                                {
                                    todo.push(Todo::Work(Do::UndoSort(s.id.clone())));
                                }
                                if ui
                                    .add_enabled(on, egui::Button::new("Back up").small())
                                    .clicked()
                                {
                                    todo.push(Todo::Work(Do::AddSource(folder.clone())));
                                }
                                if !here {
                                    ui.label(RichText::new("Not found").small().color(DIM));
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(folder.display().to_string()).truncate(),
                                    );
                                });
                            });
                        });
                    }
                });
            });
    }

    pub(super) fn backup_view(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        title(
            ui,
            "Back up",
            "Copies to both drives at once, then reads every copy back before it counts",
        );
        let busy = self.running(Kind::Backup);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.suggested(ui, "backup", todo);
                if let Some(j) = self.jobs.iter().find(|j| j.kind == Kind::Backup) {
                    card(ui, |ui| progress(ui, j));
                }
                if let Some(r) = &self.work.report {
                    card(ui, |ui| report(ui, r));
                }
                ui.add_enabled_ui(!busy, |ui| {
                    card(ui, |ui| {
                        ui.label(strong("What to back up"));
                        ui.add_space(4.0);
                        if self.work.sources.is_empty() {
                            ui.label(
                                RichText::new("Choose a project folder, wherever it is now.")
                                    .color(DIM),
                            );
                        }
                        let looking = self.running(Kind::Look);
                        let sorted = &self.work.sorted;
                        let gone = chosen(ui, &self.work.sources, !busy, |ui, p| {
                            if !p.is_dir() || *p == resolve::shared_folder() {
                                return;
                            }
                            let s = sorted.get(p);
                            let t = if s.is_some() {
                                "Change…"
                            } else {
                                "Sort the copy…"
                            };
                            if ui
                                .add_enabled(!looking, egui::Button::new(t).small())
                                .on_hover_text(
                                    "Puts the copy in the standard folders. The original isn't \
                                     changed.",
                                )
                                .clicked()
                            {
                                todo.push(Todo::Work(Do::Sort(p.clone())));
                            }
                            if let Some(s) = s {
                                ui.label(
                                    RichText::new(format!("sorted into {}", s.plan.new_name))
                                        .small()
                                        .color(ACCENT),
                                );
                            }
                        });
                        if let Some(i) = gone {
                            todo.push(Todo::Work(Do::RemoveSource(i)));
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if ui.button("Add a folder…").clicked() {
                                todo.push(Todo::Work(Do::ChooseSource));
                            }
                            let exporting = self.running(Kind::ExportResolve)
                                || self.running(Kind::ListResolve);
                            if ui
                                .add_enabled(!exporting, egui::Button::new("Add Resolve projects…"))
                                .on_hover_text(
                                    "Shows the projects in the library that's open in Resolve, so \
                                     you can choose. Each one is saved as a .drp file, with its \
                                     stills and LUTs but without footage. Resolve has to be \
                                     running.",
                                )
                                .clicked()
                            {
                                todo.push(Todo::Work(Do::ResolveProjects));
                            }
                        });
                    });
                    card(ui, |ui| self.pick_targets(ui, todo));
                });
                self.start_backup(ui, busy, todo);
                self.run_table(ui);
            });
    }

    fn start_backup(&self, ui: &mut Ui, busy: bool, todo: &mut Vec<Todo>) {
        let plugged = self.plugged();
        let mut names: Vec<String> = plugged
            .iter()
            .filter(|(d, _)| self.work.targets.contains(d))
            .map(|(d, _)| self.drive_name(*d))
            .collect();
        names.sort_by_cached_key(|n| ditto::catalog::natural(n));
        ui.horizontal(|ui| {
            let ready = !busy && !names.is_empty() && !self.work.sources.is_empty();
            let t = if names.is_empty() {
                "Back up".to_string()
            } else {
                format!("Back up to {}", names.join(" and "))
            };
            if primary(ui, &t, ready).clicked() {
                todo.push(Todo::Work(Do::BackUp));
            }
            if names.len() == 1 && !busy {
                ui.label(
                    RichText::new(
                        "One drive is only one copy. Nothing can be deleted until it's on a second.",
                    )
                    .color(WARN),
                );
            }
        });
        ui.add_space(18.0);
    }

    fn pick_targets(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        ui.label(strong("Where to"));
        ui.add_space(4.0);
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
        let mounted = self.mounted();
        let mut any = false;
        for v in mounted
            .iter()
            .filter(|v| !v.system && !v.id.starts_with("folder:"))
        {
            any = true;
            let known = self.drives.iter().find(|d| d.matches(v)).cloned();
            ui.horizontal(|ui| {
                let free = format!("{} free of {}", size(v.free), size(v.total));
                match known {
                    Some(d) if !d.label_id.is_empty() && d.role == Role::Backup => {
                        let mut on = self.work.targets.contains(&d.id);
                        if ui.checkbox(&mut on, strong(&d.name)).changed() {
                            if on {
                                self.work.targets.insert(d.id);
                            } else {
                                self.work.targets.remove(&d.id);
                            }
                        }
                        ui.label(RichText::new(free).color(DIM));
                    }
                    Some(d) if d.role != Role::Backup => {
                        ui.add_space(24.0);
                        ui.label(strong(&d.name));
                        ui.label(
                            RichText::new(format!("Set up for: {}", d.role.label())).color(DIM),
                        );
                    }
                    d => {
                        ui.add_space(24.0);
                        ui.label(strong(d.as_ref().map(|d| &d.name).unwrap_or(&v.label)));
                        ui.label(RichText::new(free).color(DIM));
                        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::NONE;
                        if ui
                            .button("Label this disk…")
                            .on_hover_text(
                                "A backup drive needs a label, so DITTO always knows which disk \
                                 is which.",
                            )
                            .clicked()
                        {
                            todo.push(Todo::Label(v.clone(), d.map(|d| d.name)));
                        }
                    }
                }
            });
        }
        if !any {
            ui.label(RichText::new("Plug in your backup drives and they appear here.").color(DIM));
        }
    }

    fn run_table(&self, ui: &mut Ui) {
        if self.work.runs.is_empty() {
            return;
        }
        ui.label(strong("Earlier backups"));
        ui.add_space(4.0);
        egui::Grid::new("runs")
            .num_columns(5)
            .spacing([22.0, 7.0])
            .striped(true)
            .show(ui, |ui| {
                for r in &self.work.runs {
                    ui.label(RichText::new(date_time(r.at)).color(DIM));
                    ui.label(&r.name).on_hover_text(&r.source);
                    ui.label(if r.drives.is_empty() {
                        "No drive"
                    } else {
                        &r.drives
                    });
                    ui.label(
                        RichText::new(format!(
                            "{}, {}",
                            plural(r.files, "file", "files"),
                            size(r.size)
                        ))
                        .color(DIM),
                    );
                    if r.problems == 0 {
                        ui.label(RichText::new("Complete").color(GOOD));
                    } else {
                        ui.label(
                            RichText::new(plural(r.problems, "problem", "problems")).color(WARN),
                        );
                    }
                    ui.end_row();
                }
            });
    }

    // ----- delete ---------------------------------------------------------------------------

    pub(super) fn delete_view(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        title(
            ui,
            "Delete",
            "Only what has two checked copies on two backup drives, and only when you say so",
        );
        let busy = self.changing() || self.running(Kind::Review);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.suggested(ui, "delete", todo);
                card(ui, |ui| {
                    ui.label(strong("1. Choose, and see if it's safe"));
                    ui.add_space(4.0);
                    if let Some(i) = chosen(ui, &self.work.chosen, !busy, |_, _| {}) {
                        todo.push(Todo::Work(Do::RemoveItem(i)));
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        for (t, files) in [("Add folders…", false), ("Add files…", true)] {
                            if ui.add_enabled(!busy, egui::Button::new(t)).clicked() {
                                todo.push(Todo::Work(Do::ChooseItems(files)));
                            }
                        }
                        let some = !self.work.chosen.is_empty();
                        let fresh = some
                            && self.work.judged == self.work.chosen
                            && !self.work.verdicts.is_empty();
                        if some && !fresh && primary(ui, "Check if it's safe", !busy).clicked() {
                            todo.push(Todo::Work(Do::Review));
                        }
                        if fresh
                            && ui
                                .add_enabled(!busy, egui::Button::new("Check again"))
                                .clicked()
                        {
                            todo.push(Todo::Work(Do::Review));
                        }
                        if self.running(Kind::Review) {
                            ui.spinner();
                            ui.label(RichText::new("Comparing with your backups").color(DIM));
                        }
                    });
                });
                if !self.work.verdicts.is_empty() && self.work.judged == self.work.chosen {
                    for (i, v) in self.work.verdicts.iter().enumerate() {
                        card(ui, |ui| verdict(ui, i, v, busy, todo));
                    }
                    let safe = self.work.verdicts.iter().all(Verdict::safe);
                    ui.horizontal(|ui| {
                        if primary(ui, "Move to Ready to delete", safe && !busy).clicked() {
                            todo.push(Todo::Work(Do::Hold));
                        }
                        ui.label(
                            RichText::new(if safe {
                                "Nothing is erased yet, and you can put it back."
                            } else {
                                "Take the locked items off the list to go on."
                            })
                            .color(DIM),
                        );
                    });
                    ui.add_space(14.0);
                }
                card(ui, |ui| self.held(ui, busy, todo));
            });
    }

    fn held(&self, ui: &mut Ui, busy: bool, todo: &mut Vec<Todo>) {
        ui.label(strong("2. Ready to delete"));
        ui.add_space(4.0);
        if self.work.holds.is_empty() {
            ui.label(
                RichText::new(
                    "Nothing is waiting. Items stay here until you erase them or put them back. \
                     DITTO never empties this by itself.",
                )
                .color(DIM),
            );
            return;
        }
        let plugged = self.plugged();
        let mut here = Vec::new();
        for h in &self.work.holds {
            let there = h.folder(&plugged).is_some();
            if there {
                here.push(h.id.clone());
            }
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if there {
                        if ui.add_enabled(!busy, egui::Button::new("Erase…")).clicked() {
                            todo.push(Todo::Dialog(Dialog::Erase(vec![h.id.clone()])));
                        }
                        if ui
                            .add_enabled(!busy, egui::Button::new("Put back"))
                            .clicked()
                        {
                            todo.push(Todo::Work(Do::PutBack(h.id.clone())));
                        }
                    } else {
                        ui.label(RichText::new("Its drive isn't plugged in").color(DIM));
                    }
                    ui.label(
                        RichText::new(format!(
                            "{}, {}",
                            plural(h.files, "file", "files"),
                            size(h.size)
                        ))
                        .color(DIM),
                    );
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.label(strong(&h.name));
                        let from = if h.drive == 0 {
                            h.original.clone()
                        } else {
                            format!("{}: {}", self.drive_name(h.drive), h.original)
                        };
                        ui.add(egui::Label::new(RichText::new(from).small().color(DIM)).truncate());
                    });
                });
            });
        }
        if here.len() > 1 {
            ui.add_space(6.0);
            if ui
                .add_enabled(!busy, egui::Button::new("Erase all…"))
                .clicked()
            {
                todo.push(Todo::Dialog(Dialog::Erase(here)));
            }
        }
    }

    /// The question before anything is erased for good.
    pub(super) fn erase_dialog(&self, ui: &mut Ui, ids: &[String], todo: &mut Vec<Todo>) -> bool {
        let v: Vec<&Held> = self
            .work
            .holds
            .iter()
            .filter(|h| ids.contains(&h.id))
            .collect();
        let (files, bytes) = v.iter().fold((0, 0), |a, h| (a.0 + h.files, a.1 + h.size));
        ui.heading(format!(
            "Erase {} for good?",
            plural(files, "file", "files")
        ));
        for h in v.iter().take(8) {
            ui.label(&h.name);
        }
        if v.len() > 8 {
            ui.label(RichText::new(format!("and {} more", v.len() - 8)).color(DIM));
        }
        wrap(
            ui,
            &format!(
                "This frees {} and can't be undone. First DITTO reads every one of these files and \
                 a backup copy of it from start to end, which takes about {}. If one file is \
                 wrong, nothing is erased.",
                size(bytes),
                util::duration(bytes as f64 * 2.0 / 150e6)
            ),
            theme::TEXT,
        );
        let mut keep = true;
        ui.horizontal(|ui| {
            let b =
                egui::Button::new(strong("Check, then erase for good").color(theme::BG)).fill(BAD);
            if ui.add(b).clicked() {
                todo.push(Todo::Work(Do::Erase(ids.to_vec())));
                keep = false;
            }
            if ui.button("Cancel").clicked() {
                keep = false;
            }
        });
        keep
    }

    // ----- reorganize -----------------------------------------------------------------------

    fn open_reorg(&mut self, drive: i64, project: &str) {
        let done = self.cat.reorgs().unwrap_or_default().into_iter().find(|r| {
            r.plan.new_name == project && r.drives.contains(&drive)
                || r.plan.project == project && !r.drives.contains(&drive)
        });
        let plan = match done {
            Some(r) => Ok((r.id, r.drives[0], r.plan, true)),
            None => reorg::propose(&self.cat, drive, project)
                .map(|p| (ditto::disk::new_id(), drive, p, false)),
        };
        match plan {
            Ok((id, drive, plan, started)) => {
                self.work.reorg = Some(Reorg {
                    id,
                    drive,
                    db: self.cat.path().to_owned(),
                    copying: None,
                    here: None,
                    plan,
                    started,
                    moves: Ok(vec![]),
                    drives: vec![],
                    no: 0,
                    looking: true,
                });
                self.view = View::Reorganize;
                self.refresh_reorg(true);
            }
            Err(e) => self.fail(e),
        }
    }

    fn show_sort(&mut self, source: PathBuf, s: SortPlan, here: bool) {
        self.work.reorg = Some(Reorg {
            id: ditto::disk::new_id(),
            drive: s.drive,
            db: s.db,
            copying: (!here).then(|| source.clone()),
            here: here.then_some(source),
            plan: s.plan,
            started: false,
            moves: Ok(vec![]),
            drives: vec![],
            no: 0,
            looking: true,
        });
        self.view = View::Reorganize;
        self.refresh_reorg(true);
    }

    /// Works the plan out again in the background. `all` also asks how every drive stands, which
    /// means looking at every file in the project.
    fn refresh_reorg(&mut self, all: bool) {
        let Some(r) = &mut self.work.reorg else {
            return;
        };
        r.no += 1;
        r.looking = true;
        // A copy has no drives to look at.
        let all = all && r.copying.is_none() && r.here.is_none();
        let (no, id, drive, plan) = (r.no, r.id.clone(), r.drive, r.plan.clone());
        let (tx, ctx, path) = (self.tx.clone(), self.ctx.clone(), r.db.clone());
        std::thread::spawn(move || {
            let look = (|| -> Result<Look> {
                let cat = Catalog::open(&path)?;
                let done: Vec<i64> = cat
                    .reorgs()?
                    .into_iter()
                    .find(|x| x.id == id)
                    .map(|x| x.drives)
                    .unwrap_or_default();
                let moves = match done.first() {
                    Some(d) => cat.moves_of(&id, *d),
                    None => reorg::moves(&cat, drive, &plan),
                }
                .map_err(|e| e.to_string());
                let mut drives = Vec::new();
                for d in cat.drives()?.iter().filter(|d| all && d.is_scanned()) {
                    let s = if done.contains(&d.id) {
                        Stand::Done
                    } else if cat.entry_at(d.id, &plan.project)?.is_some() {
                        match reorg::blocked(&cat, d.id, &plan.project)? {
                            None => Stand::Ready,
                            Some(w) => Stand::Blocked(w),
                        }
                    } else {
                        continue;
                    };
                    drives.push((d.id, d.name.clone(), s));
                }
                Ok(Look {
                    no,
                    moves,
                    drives: all.then_some((!done.is_empty(), drives)),
                })
            })()
            .unwrap_or_else(|e| Look {
                no,
                moves: Err(e.to_string()),
                drives: None,
            });
            let _ = tx.send(Msg::Reorg(look));
            ctx.request_repaint();
        });
    }

    pub(super) fn looked(&mut self, l: Look) {
        let Some(r) = self.work.reorg.as_mut().filter(|r| r.no == l.no) else {
            return;
        };
        r.looking = false;
        r.moves = l.moves;
        if let Some((started, drives)) = l.drives {
            r.started = started;
            r.drives = drives;
        }
    }

    pub(super) fn reorg_view(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        let busy = self.changing();
        let plugged: HashSet<i64> = self.plugged().into_iter().map(|(d, _)| d).collect();
        let Some(r) = &mut self.work.reorg else {
            empty(ui, "Nothing to reorganize", "Choose a project first.");
            return;
        };
        if r.copying.is_some() {
            title(
                ui,
                "Sort the copy",
                "The backup goes in the standard folders. The original isn't changed",
            );
        } else if r.here.is_some() {
            title(
                ui,
                "Sort",
                "Moves everything into the standard folders. File names never change",
            );
        } else {
            title(
                ui,
                "Reorganize",
                "Sorts an older project into the standard folders. File names never change",
            );
        }
        let open = !r.started && !busy;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(strong(&r.plan.project));
                        ui.label(RichText::new("becomes").color(DIM));
                        let e = ui.add_enabled(
                            open,
                            egui::TextEdit::singleline(&mut r.plan.new_name)
                                .margin(egui::Margin::symmetric(9, 5))
                                .desired_width(340.0),
                        );
                        if e.changed() {
                            todo.push(Todo::Work(Do::Changed));
                        }
                    });
                });
                if let Some(source) = r.copying.clone() {
                    ui.horizontal(|ui| {
                        let ok = !r.looking && r.moves.is_ok();
                        if primary(ui, "Use this for the backup", ok).clicked() {
                            todo.push(Todo::Work(Do::UseSort));
                        }
                        if ui.button("Copy it as it is").clicked() {
                            todo.push(Todo::Work(Do::KeepLayout(source)));
                        }
                    });
                    ui.add_space(10.0);
                } else if r.here.is_some() {
                    ui.horizontal(|ui| {
                        let ok =
                            open && !r.looking && r.moves.as_ref().is_ok_and(|m| !m.is_empty());
                        if primary(ui, "Move the files", ok).clicked() {
                            todo.push(Todo::Work(Do::MoveHere));
                        }
                        ui.label(
                            RichText::new(
                                "You can undo this. If a Resolve project already uses these \
                                 files, you'll have to relink it.",
                            )
                            .color(DIM),
                        );
                    });
                    ui.add_space(10.0);
                } else {
                    card(ui, |ui| {
                        ui.label(strong("One drive at a time"));
                        ui.label(
                        RichText::new(
                            "The first drive is moved and read again in full before the second one \
                             can start, so an untouched copy always exists.",
                        )
                        .color(DIM),
                    );
                        ui.add_space(4.0);
                        let fits = !r.looking && r.moves.as_ref().is_ok_and(|m| !m.is_empty());
                        if r.drives.is_empty() && r.looking {
                            ui.spinner();
                        }
                        for (id, name, s) in &r.drives {
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    [130.0, 24.0],
                                    egui::Label::new(strong(name)).truncate(),
                                );
                                let here = plugged.contains(id);
                                match s {
                                    Stand::Done => {
                                        ui.label(RichText::new("Reorganized").color(GOOD));
                                        if ui
                                            .add_enabled(here && !busy, egui::Button::new("Undo"))
                                            .clicked()
                                        {
                                            todo.push(Todo::Work(Do::Undo(*id)));
                                        }
                                        if ui
                                        .add_enabled(
                                            here && !busy,
                                            egui::Button::new("Relink in Resolve…"),
                                        )
                                        .on_hover_text(
                                            "Imports a copy of the Resolve project and points it \
                                             at the new folders. Your own project isn't changed.",
                                        )
                                        .clicked()
                                    {
                                        todo.push(Todo::Work(Do::Relink(*id)));
                                    }
                                    }
                                    Stand::Ready => {
                                        if ui
                                            .add_enabled(
                                                here && !busy && fits,
                                                egui::Button::new("Reorganize this drive"),
                                            )
                                            .clicked()
                                        {
                                            todo.push(Todo::Work(Do::Apply(*id)));
                                        }
                                    }
                                    Stand::Blocked(w) => {
                                        ui.add(
                                            egui::Label::new(RichText::new(w).color(WARN)).wrap(),
                                        );
                                    }
                                }
                                if !here && !matches!(s, Stand::Blocked(_)) {
                                    ui.label(RichText::new("Not plugged in").color(DIM));
                                }
                            });
                        }
                    });
                }
                if let Err(e) = &r.moves {
                    wrap(ui, e, WARN);
                    ui.add_space(8.0);
                }
                let left = r.plan.units.iter().filter(|u| u.to.is_none()).count();
                if left > 1 && open {
                    ui.horizontal(|ui| {
                        ui.label(format!("Put all {left} undecided in"));
                        egui::ComboBox::from_id_salt("rest")
                            .width(160.0)
                            .selected_text("Choose…")
                            .show_ui(ui, |ui| {
                                for f in reorg::FOLDERS {
                                    if ui.selectable_label(false, *f).clicked() {
                                        for u in r.plan.units.iter_mut().filter(|u| u.to.is_none())
                                        {
                                            u.to = Some(f.to_string());
                                        }
                                        todo.push(Todo::Work(Do::Changed));
                                    }
                                }
                            });
                    });
                    ui.add_space(8.0);
                }
                let new = r.plan.new_name.clone();
                let project = r.plan.project.clone();
                let moves = r.moves.as_ref().ok().cloned().unwrap_or_default();
                egui::Grid::new("units")
                    .num_columns(5)
                    .spacing([18.0, 7.0])
                    .striped(true)
                    .show(ui, |ui| {
                        for t in ["Now", "Size", "Goes in", "", "Becomes"] {
                            ui.label(RichText::new(t).small().color(DIM));
                        }
                        ui.end_row();
                        for (i, u) in r.plan.units.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                icon(ui, if u.is_dir { DIR } else { FILE }, ACCENT);
                                ui.label(&u.from);
                            });
                            ui.label(RichText::new(size(u.size)).color(DIM));
                            let shown = u.to.clone().unwrap_or_else(|| "Choose…".into());
                            let c = if u.to.is_some() { theme::TEXT } else { WARN };
                            ui.add_enabled_ui(open, |ui| {
                                egui::ComboBox::from_id_salt(("to", i))
                                    .width(160.0)
                                    .selected_text(RichText::new(shown).color(c))
                                    .show_ui(ui, |ui| {
                                        for f in reorg::FOLDERS {
                                            if ui
                                                .selectable_label(u.to.as_deref() == Some(*f), *f)
                                                .clicked()
                                            {
                                                u.to = Some(f.to_string());
                                                todo.push(Todo::Work(Do::Changed));
                                            }
                                        }
                                    });
                            });
                            if u.is_dir && open {
                                if ui
                                    .button("Split")
                                    .on_hover_text("Sort what's inside this folder one by one")
                                    .clicked()
                                {
                                    todo.push(Todo::Work(Do::Split(i)));
                                }
                            } else {
                                ui.label("");
                            }
                            let old = join(&project, &u.from);
                            let to = reorg::follow(&moves, &old).unwrap_or_else(|| old.clone());
                            let to = to
                                .strip_prefix(&format!("{new}/"))
                                .map(String::from)
                                .unwrap_or_default();
                            ui.label(RichText::new(to).color(DIM));
                            ui.end_row();
                        }
                    });
            });
    }

    /// Choosing which Resolve projects to export.
    pub(super) fn pick_dialog(
        &self,
        ui: &mut Ui,
        library: &str,
        rows: &mut [PickRow],
        filter: &mut String,
        failed: &[String],
        todo: &mut Vec<Todo>,
    ) -> bool {
        let mut keep = true;
        ui.heading("Choose Resolve projects");
        wrap(
            ui,
            &format!(
                "From the library \"{library}\". Each one is saved as a .drp file, with its stills \
                 and LUTs. Footage isn't included. Save the project you have open in Resolve first."
            ),
            DIM,
        );
        let words = filter.to_lowercase();
        let shown = |r: &PickRow| r.project.key.to_lowercase().contains(&words);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(filter)
                    .hint_text("Filter")
                    .margin(egui::Margin::symmetric(9, 5))
                    .desired_width(220.0),
            );
            let all = rows.iter().filter(|r| shown(r)).all(|r| r.on);
            if ui
                .button(if all { "Untick all" } else { "Tick all" })
                .clicked()
            {
                for r in rows.iter_mut().filter(|r| shown(r)) {
                    r.on = !all;
                }
            }
        });
        egui::ScrollArea::vertical()
            .max_height(340.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for r in rows.iter_mut().filter(|r| shown(r)) {
                    pick_row(ui, r);
                }
            });
        if !failed.is_empty() {
            wrap(
                ui,
                &format!("These folders couldn't be opened: {}", failed.join(", ")),
                WARN,
            );
        }
        ui.horizontal(|ui| {
            let n = rows.iter().filter(|r| r.on).count() as u64;
            let t = if n == 0 {
                "Add projects".to_string()
            } else {
                format!("Add {}", plural(n, "project", "projects"))
            };
            if primary(ui, &t, n > 0).clicked() {
                let picks = rows
                    .iter()
                    .filter(|r| r.on)
                    .map(|r| resolve::Pick {
                        key: r.project.key.clone(),
                        into: r.into.clone(),
                    })
                    .collect();
                todo.push(Todo::Work(Do::Export(library.into(), picks)));
                keep = false;
            }
            if ui.button("Cancel").clicked() {
                keep = false;
            }
        });
        keep
    }

    /// Writes the label file, after the person named the disk.
    pub(super) fn label_disk(&mut self, vol: &Volume, name: &str, replace: bool) -> Result<()> {
        let id = self.cat.ensure_drive(name)?;
        safety::label_disk(&mut self.cat, id, vol, replace)?;
        let v = Volume {
            label_id: ditto::disk::read_label(&vol.mount)
                .map(|l| l.id)
                .unwrap_or_default(),
            ..vol.clone()
        };
        for x in self.volumes.lock().unwrap().iter_mut() {
            if x.mount == v.mount {
                x.label_id = v.label_id.clone();
            }
        }
        self.reload();
        let scanned = self.drives.iter().any(|d| d.id == id && d.is_scanned());
        if !scanned {
            self.start(Kind::Scan, id, v);
        }
        self.work.targets.insert(id);
        self.say(format!("This disk is now labelled {}", name.trim()));
        Ok(())
    }
}

/// One Resolve project in the list.
pub(super) struct PickRow {
    project: resolve::Project,
    on: bool,
    /// Its own project folder, instead of the shared one.
    into: Option<PathBuf>,
}

fn pick_row(ui: &mut Ui, r: &mut PickRow) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if r.on {
                let t = if r.into.is_some() {
                    "Change…"
                } else {
                    "Put in its folder…"
                };
                if ui
                    .add(egui::Button::new(t).small())
                    .on_hover_text(
                        "Saves the .drp in 05_resolve inside the project's own folder, and backs \
                         that whole folder up. Otherwise it goes in resolve_projects.",
                    )
                    .clicked()
                {
                    if let Some(p) = rfd::FileDialog::new()
                        .set_title(format!("Choose the project folder for {}", r.project.name))
                        .pick_folder()
                    {
                        r.into = Some(p);
                    }
                }
                if r.into.is_some() && ui.add(egui::Button::new("Shared").small()).clicked() {
                    r.into = None;
                }
            }
            if r.project.changed > 0 {
                ui.label(
                    RichText::new(date_time(r.project.changed))
                        .small()
                        .color(DIM),
                );
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.scope(|ui| {
                    ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
                    ui.checkbox(&mut r.on, &r.project.name);
                });
                let about = match &r.into {
                    Some(p) => format!("goes in {}", p.display()),
                    None => r.project.folder.clone(),
                };
                let c = if r.into.is_some() { ACCENT } else { DIM };
                ui.add(egui::Label::new(RichText::new(about).small().color(c)).truncate());
            });
        });
    });
}

fn progress(ui: &mut Ui, j: &Job) {
    ui.label(strong(format!("Backing up {}", j.drive_name)));
    for l in &j.lanes {
        let (b, t) = (
            l.bytes.load(Ordering::Relaxed),
            l.total.load(Ordering::Relaxed),
        );
        ui.horizontal(|ui| {
            ui.add_sized([110.0, 20.0], egui::Label::new(&l.name).truncate());
            ui.add(
                egui::ProgressBar::new(if t > 0 { b as f32 / t as f32 } else { 0.0 })
                    .desired_width(260.0)
                    .desired_height(8.0)
                    .fill(ACCENT),
            );
            let note = l.note.lock().unwrap().clone();
            let note = if note.is_empty() {
                j.progress.now.lock().unwrap().clone()
            } else {
                note
            };
            ui.add(egui::Label::new(RichText::new(note).small().color(DIM)).truncate());
        });
    }
}

fn report(ui: &mut Ui, r: &Report) {
    ui.label(strong(format!(
        "{}: {}, {}",
        r.name,
        plural(r.files, "file", "files"),
        size(r.size)
    )));
    for d in &r.drives {
        ui.add_space(4.0);
        let done = r.complete(d);
        let mut t = format!("{}: ", d.name);
        t += &match (&d.stopped, done) {
            (Some(w), _) => format!("stopped. {w}"),
            (None, true) => "complete, every file checked".to_string(),
            (None, false) => "not complete".to_string(),
        };
        let mut more = vec![format!("{} copied", count(d.copied))];
        if d.already > 0 {
            more.push(format!("{} already there", count(d.already)));
        }
        if d.replaced > 0 {
            more.push(format!(
                "{} earlier versions kept in {}",
                count(d.replaced),
                backup::OLDER
            ));
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(t).color(if done { GOOD } else { BAD }));
            ui.label(RichText::new(more.join(", ")).color(DIM));
        });
        problems(ui, &d.problems, WARN);
    }
    if !r.held.is_empty() {
        ui.add_space(6.0);
        ui.label(strong(format!(
            "{} couldn't be copied",
            plural(r.held.len() as u64, "original", "originals")
        )));
        problems(ui, &r.held, WARN);
    }
}

fn verdict(ui: &mut Ui, i: usize, v: &Verdict, busy: bool, todo: &mut Vec<Todo>) {
    let name = v
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| v.path.display().to_string());
    ui.horizontal(|ui| {
        icon(ui, if v.is_dir { DIR } else { FILE }, ACCENT);
        ui.label(strong(name));
        ui.label(
            RichText::new(format!(
                "{}, {}",
                plural(v.files, "file", "files"),
                size(v.size)
            ))
            .color(DIM),
        );
        if v.safe() {
            ui.label(
                RichText::new(format!("Safe. Kept on {}", v.kept_on.join(" and "))).color(GOOD),
            );
        } else {
            ui.label(RichText::new("Locked").color(WARN));
        }
    });
    if v.safe() {
        return;
    }
    // The same reason for many files is said once.
    let mut by: Vec<(&str, Vec<&str>)> = Vec::new();
    for (p, w) in &v.locked {
        match by.iter_mut().find(|(x, _)| x == w) {
            Some(x) => x.1.push(p),
            None => by.push((w, vec![p])),
        }
    }
    for (why, files) in by.iter().take(12) {
        let files: Vec<&str> = files.iter().copied().filter(|f| !f.is_empty()).collect();
        let t = match files.len() {
            0 => why.to_string(),
            1 => format!("{}: {why}", files[0]),
            n => format!("{why}: {} and {} more", files[0], count(n as u64 - 1)),
        };
        wrap(ui, &t, WARN);
    }
    if !v.safe_inside.is_empty() {
        ui.add_space(4.0);
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(format!(
                    "Choose only the safe parts ({})",
                    count(v.safe_inside.len() as u64)
                )),
            )
            .clicked()
        {
            todo.push(Todo::Work(Do::Instead(i)));
        }
    }
}
