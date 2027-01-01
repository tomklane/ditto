//! The screens that change files: Back up, Delete and Reorganize.

use super::*;
use anyhow::Context;
use ditto::backup::{self, Backup, Lane, Report, Run, Target};
use ditto::delete::{self, Erased, Held};
use ditto::jobs::Work;
use ditto::mcp::{self, Suggestion};
use ditto::pair;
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
    pub report: Option<Report>,
    pub runs: Vec<Run>,
    /// Sources that came with a hash list, and how checking it went.
    pub mhl: HashMap<PathBuf, Option<ditto::mhl::Checked>>,
    pub slots: pages::Slots,
    pub space: pages::Space,
    pub resolve: pages::ResolvePage,
    /// Copies that weren't read back yet: (drive, bytes).
    pub unread: Vec<(i64, u64)>,
    /// Rows picked on the Reorganize page.
    pub picked: HashSet<usize>,
    pub picked_last: Option<usize>,
    pub holds: Vec<Held>,
    pub suggestions: Vec<Suggestion>,
    pub reorg: Option<Reorg>,
    pub disks: super::format::Disks,
    pub format: Option<super::format::Window>,
}

/// How to sort the copy of one source.
#[derive(Clone)]
pub(super) struct SortPlan {
    /// The small index the plan was made with.
    pub db: PathBuf,
    drive: i64,
    plan: Plan,
}

pub(super) struct Reorg {
    id: String,
    drive: i64,
    /// The index the plan is about: DITTO's own, or a small one made for a copy.
    pub db: PathBuf,
    /// Only the copy of this folder is sorted.
    pub copying: Option<PathBuf>,
    /// This folder itself is sorted, where it is.
    pub here: Option<PathBuf>,
    pub plan: Plan,
    pub moves: Result<Vec<(String, String)>, String>,
    /// Each drive with this project: (drive, name, state).
    pub drives: Vec<(i64, String, Stand)>,
    pub started: bool,
    /// Counts refreshes, so a slow old answer never replaces a newer one.
    no: u64,
    pub looking: bool,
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
    /// Compare a source with the hash list it came with.
    CheckMhl(PathBuf),
    CloseReorg,
    /// Put this drive in slot A or B.
    PickSlot(usize, PathBuf),
    /// Open the window that formats a drive, for slot A or B.
    Format(super::format::Want, Option<usize>, Option<String>),
    Eject(Volume),
    /// Show only what's on these drives on the Index page: (name of the set, drives).
    OnlySet(Option<(String, Vec<i64>)>),
    /// Open the window for the online index.
    Online,
    CheckHealth(Volume),
    /// What to do about a drive with errors.
    Fix(i64),
    CompareTwo(i64, i64),
    /// Read these files on a drive.
    CheckSome(i64, Vec<String>),
    /// Keep this project off it, or show it again.
    HideOnline(String),
    /// Compare the two drives by name, size and date.
    Compare,
    /// Copy what only this drive has to the other one: (from, to).
    CopyAcross(i64, i64),
    /// Look at what can be deleted from these.
    MakeSpace(Vec<PathBuf>),
    DropSpace(usize),
    ChooseSpace,
    /// Compare this folder with both backup drives, and copy what's missing.
    CompareSpace(PathBuf),
    /// Delete what's archived, or what a compare found on both drives.
    Clear(bool),
    ChooseLink((String, String)),
    Link((String, String), String),
    Archive((String, String)),
    Footage((String, String)),
    PutBack(String),
    Erase(Vec<String>),
    Use(Suggestion),
    Dismiss(String),
    Reorganize(i64, String),
    Changed,
    Split(usize),
    /// One drive after the other.
    Apply(Vec<i64>),
    Undo(i64),
    Relink(i64),
}

/// Small indexes made while sorting copies. DITTO's own, and cleared when it starts.
pub(super) fn sorting_dir() -> PathBuf {
    util::data_dir().join("sorting")
}

pub(super) fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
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

pub(super) fn title(ui: &mut Ui, t: &str, about: &str) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.heading(t);
        ui.add(egui::Label::new(RichText::new(about).color(DIM)).truncate());
    });
    ui.add_space(8.0);
}

pub(super) fn strong(t: impl Into<String>) -> RichText {
    RichText::new(t).family(theme::strong())
}

/// The list of chosen files and folders, each with a way to take it off.
pub(super) fn chosen(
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
                        p.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| p.display().to_string())
                    };
                    ui.add(egui::Label::new(strong(t)).truncate())
                        .on_hover_text(p.display().to_string());
                    if let Some(up) = p.parent().filter(|_| *p != resolve::shared_folder()) {
                        let up = RichText::new(format!("in {}", up.display()))
                            .small()
                            .color(DIM);
                        ui.add(egui::Label::new(up).truncate());
                    }
                });
            });
        });
    }
    gone
}

/// Problems, the first few in full.
pub(super) fn problems(ui: &mut Ui, v: &[(String, String)], c: Color32) {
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

    pub(super) fn running(&self, k: Kind) -> bool {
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
        self.work.resolve.known = self.cat.resolve_projects().unwrap_or_default();
        self.work.unread = self
            .drives
            .iter()
            .map(|d| {
                let v = self.cat.unread(d.id).unwrap_or_default();
                (d.id, v.iter().map(|t| t.size).sum())
            })
            .filter(|(_, n)| *n > 0)
            .collect();
        self.work.suggestions = mcp::suggestions(self.cat.path());
        self.refresh_reorg(true);
    }

    pub(super) fn begin(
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
                    if p.is_dir() && ditto::mhl::has_any(&p) {
                        self.work.mhl.entry(p.clone()).or_default();
                    }
                    self.look_up_source(&p);
                    self.work.sources.push(p);
                }
            }
            Do::RemoveSource(i) => {
                let p = self.work.sources.remove(i);
                self.work.sorted.remove(&p);
                self.archive.already.remove(&p);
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
                self.close_reorg();
                self.view = View::Reorganize;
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
            Do::CheckMhl(p) => {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let on = self.mounts_of(&p);
                self.begin(Kind::Mhl, name, on, vec![], move |w| {
                    let c = ditto::mhl::check(&p, &w.progress, &w.total, &w.cancel)?;
                    Ok(Outcome::MhlChecked(p, c))
                });
            }
            Do::CloseReorg => self.close_reorg(),
            Do::Format(w, slot, name) => self.open_format(w, slot, name),
            Do::OnlySet(s) => {
                self.index.only = s;
                self.index.stale();
                self.query.clear();
                self.show(View::Index);
            }
            Do::Online => self.open_online(),
            Do::CheckHealth(v) => self.check_health(v),
            Do::Fix(d) => self.open_fix(d),
            Do::CompareTwo(a, b) => self.compare_two(a, b),
            Do::CheckSome(d, paths) => {
                let Some((_, v)) = self.plugged().into_iter().find(|(x, _)| *x == d) else {
                    self.say(format!("Plug in {} first", self.drive_name(d)));
                    return;
                };
                let (db, name) = (self.cat.path().to_owned(), self.drive_name(d));
                self.begin(Kind::Check, name, vec![v.mount.clone()], vec![], move |w| {
                    ditto::jobs::run_some(&db, d, &v, &paths, &w.progress, &w.total, &w.cancel)
                });
            }
            Do::HideOnline(n) => self.hide_online(&n),
            Do::Eject(v) => {
                if self.busy(&v.mount) {
                    self.say("This drive is busy. Wait for it to finish first");
                    return;
                }
                let name = v.label.clone();
                self.begin(
                    Kind::Eject,
                    name,
                    vec![v.mount.clone()],
                    vec![],
                    move |_| {
                        ditto::format::eject(&v)?;
                        Ok(Outcome::Ejected)
                    },
                );
            }
            Do::PickSlot(i, p) => {
                let v = &mut self.work.slots.picked;
                // Choosing the drive that's in the other slot swaps them.
                if v[1 - i].as_ref() == Some(&p) {
                    v[1 - i] = v[i].take();
                }
                v[i] = Some(p);
                self.work.slots.compared = None;
            }
            Do::Compare => {
                let v = self.slot_drives();
                let [(a, av), (b, bv)] = v.as_slice() else {
                    self.say("Plug in two backup drives first");
                    return;
                };
                let name = format!("{} with {}", a.name, b.name);
                let (a, b) = ((a.id, av.clone()), (b.id, bv.clone()));
                let cat = self.cat.path().to_owned();
                let on = vec![a.1.mount.clone(), b.1.mount.clone()];
                self.begin(Kind::Compare, name, on, vec![], move |w| {
                    Ok(Outcome::Compared(pair::compare(
                        &cat,
                        &a,
                        &b,
                        &w.progress,
                        &w.cancel,
                    )?))
                });
            }
            Do::CopyAcross(from, to) => {
                let Some(c) = self.work.slots.compared.clone() else {
                    return;
                };
                let items = if c.a == from { c.only_a } else { c.only_b };
                let Some(v) = self.plugged().into_iter().find(|(d, _)| *d == from) else {
                    return;
                };
                let list = pair::to_copy(&v.1.mount, &items, |p| p.to_string());
                let name = format!("what {} doesn't have", self.drive_name(to));
                self.start_backup(name, vec![], list, HashMap::new(), vec![to]);
            }
            Do::MakeSpace(items) => {
                self.view = View::Space;
                self.work.space = pages::Space {
                    reread: self.work.space.reread,
                    items: items.clone(),
                    ..Default::default()
                };
                if items.is_empty() {
                    return;
                }
                let (mounted, cat) = (self.plugged(), self.cat.path().to_owned());
                let mounts = items.iter().flat_map(|i| self.mounts_of(i)).collect();
                let name = plural(items.len() as u64, "item", "items");
                self.begin(Kind::Review, name, mounts, vec![], move |w| {
                    Ok(Outcome::Reviewed(delete::archived(
                        &cat,
                        &items,
                        &mounted,
                        &w.progress,
                        &w.cancel,
                    )?))
                });
            }
            Do::DropSpace(i) => {
                let mut v = self.work.space.items.clone();
                v.remove(i);
                self.do_work(Do::MakeSpace(v));
            }
            Do::ChooseSpace => {
                if let Some(v) = rfd::FileDialog::new()
                    .set_title("Choose working folders to make space in")
                    .pick_folders()
                {
                    let mut all = self.work.space.items.clone();
                    all.extend(v);
                    self.do_work(Do::MakeSpace(all));
                }
            }
            Do::CompareSpace(folder) => {
                let targets = self.slot_targets();
                let (mounted, cat) = (self.plugged(), self.cat.path().to_owned());
                let mut on = self.mounts_of(&folder);
                on.extend(targets.iter().map(|t| t.vol.mount.clone()));
                let name = folder.display().to_string();
                self.begin(Kind::Finish, name, on, vec![], move |w| {
                    let look = || {
                        delete::compare(&cat, &folder, &targets, &mounted, &w.progress, &w.cancel)
                    };
                    let first = look()?;
                    if first.complete() || !first.stuck.is_empty() {
                        return Ok(Outcome::Against(first, false));
                    }
                    // Not read back: this way of deleting goes by names, sizes and dates.
                    pair::finish(&first, &targets, |placed, t| Backup {
                        placed,
                        verify: false,
                        catalog: &cat,
                        name: "what was missing".into(),
                        sources: vec![],
                        sorted: HashMap::new(),
                        targets: vec![t],
                        mounted: mounted.clone(),
                        lanes: vec![Arc::default()],
                        progress: &w.progress,
                        cancel: w.cancel.clone(),
                        fault: None,
                    })?;
                    Ok(Outcome::Against(look()?, true))
                });
            }
            Do::Clear(compared) => {
                let (mounted, cat) = (self.plugged(), self.cat.path().to_owned());
                let s = &self.work.space;
                let (items, reread) = (s.items.clone(), s.reread);
                let mut on: Vec<PathBuf> = items.iter().flat_map(|i| self.mounts_of(i)).collect();
                let targets = self.slot_targets();
                if compared {
                    on.extend(targets.iter().map(|t| t.vol.mount.clone()));
                }
                let name = items
                    .first()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                self.begin(Kind::Delete, name, on, vec![], move |w| {
                    Ok(Outcome::Cleared(if compared {
                        let p = items.first().context("Choose a folder first")?;
                        delete::clear_compared(&cat, p, &targets, &mounted, &w.progress, &w.cancel)?
                    } else {
                        delete::clear(
                            &cat,
                            &items,
                            &mounted,
                            reread,
                            &w.progress,
                            &w.total,
                            &w.cancel,
                        )?
                    }))
                });
            }
            Do::ChooseLink(id) => {
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Choose the project folder it belongs to")
                    .pick_folder()
                {
                    self.do_work(Do::Link(id, p.display().to_string()));
                }
            }
            Do::Link((library, key), folder) => {
                if let Err(e) = self.cat.resolve_link(&library, &key, &folder) {
                    self.fail(e);
                }
                self.work.resolve.footage = None;
                self.work.resolve.known = self.cat.resolve_projects().unwrap_or_default();
            }
            Do::Footage(id) => {
                let Some(k) = self.resolve_known(&id) else {
                    return;
                };
                self.begin(
                    Kind::ListResolve,
                    "its clips".into(),
                    vec![],
                    vec![],
                    move |w| {
                        let f = resolve::footage(&k.name, k.folder.as_ref(), &w.cancel)?;
                        Ok(Outcome::Footage((k.library, k.key), f))
                    },
                );
            }
            Do::Archive(id) => {
                let Some(k) = self.resolve_known(&id) else {
                    return;
                };
                if !Path::new(&k.folder).is_dir() {
                    self.say(format!(
                        "{} can't be reached. Plug in its drive first",
                        k.folder
                    ));
                    return;
                }
                let pick = resolve::Pick {
                    key: k.key.clone(),
                    into: Some(k.folder.clone().into()),
                };
                let library = k.library.clone();
                self.work.resolve.going.retain(|g| g.key != k.key);
                self.work.resolve.going.push(k);
                self.do_work(Do::Export(library, vec![pick]));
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
                let mut space = Vec::new();
                for (drive, path) in &s.items {
                    let at = self
                        .drives
                        .iter()
                        .find(|d| d.name.eq_ignore_ascii_case(drive))
                        .and_then(|d| plugged.iter().find(|(i, _)| *i == d.id))
                        .map(|(_, v)| v.mount.join(path));
                    match at {
                        Some(p) if s.purpose == "delete" => space.push(p),
                        Some(p) => self.do_work(Do::AddSource(p)),
                        None if !away.contains(drive) => away.push(drive.clone()),
                        None => {}
                    }
                }
                if !space.is_empty() {
                    self.do_work(Do::MakeSpace(space));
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
            Do::Apply(drives) => {
                let Some(r) = &self.work.reorg else { return };
                let (id, plan) = (r.id.clone(), r.plan.clone());
                let plugged = self.plugged();
                let go: Vec<(i64, Volume)> = drives
                    .iter()
                    .filter_map(|d| plugged.iter().find(|(i, _)| i == d).cloned())
                    .collect();
                let names: Vec<String> = go.iter().map(|(d, _)| self.drive_name(*d)).collect();
                let name = format!("{} on {}", plan.project, names.join(" and "));
                let cat = self.cat.path().to_owned();
                let on = go.iter().map(|(_, v)| v.mount.clone()).collect();
                self.begin(Kind::Reorganize, name, on, vec![], move |w| {
                    let mut all = reorg::Moved::default();
                    for (d, v) in &go {
                        let m = reorg::apply(
                            &cat,
                            &id,
                            &plan,
                            *d,
                            v,
                            &w.progress,
                            &w.total,
                            &w.cancel,
                        )?;
                        all.checked += m.checked;
                        all.moved += m.moved;
                        all.cut_short = m.cut_short;
                        all.damaged = m.damaged;
                        // The other drive is only touched when this one is all right.
                        if all.cut_short || !all.damaged.is_empty() {
                            break;
                        }
                    }
                    Ok(Outcome::Moved(all))
                });
            }
            Do::Undo(drive) => {
                let Some(r) = &self.work.reorg else { return };
                let (id, plan) = (r.id.clone(), r.plan.clone());
                let Some((_, vol)) = self.plugged().into_iter().find(|(d, _)| *d == drive) else {
                    self.say("Plug in that drive first");
                    return;
                };
                let cat = self.cat.path().to_owned();
                let name = format!("{} on {}", plan.project, self.drive_name(drive));
                self.begin(
                    Kind::Undo,
                    name,
                    vec![vol.mount.clone()],
                    vec![],
                    move |w| {
                        Ok(Outcome::Moved(reorg::undo(
                            &cat,
                            &id,
                            drive,
                            &vol,
                            &w.progress,
                            &w.total,
                            &w.cancel,
                        )?))
                    },
                );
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
        if matches!(kind, Kind::LookDisk | Kind::Format) {
            return self.format_done(kind, o);
        }
        if kind == Kind::Health {
            return self.health_done(o);
        }
        if kind == Kind::Repair {
            return self.repair_done(o);
        }
        if kind == Kind::Online {
            return self.online_done(o);
        }
        Some(match o {
            Outcome::Tidied(n, back) => (
                format!(
                    "{name}: {} {}",
                    plural(*n, "move", "moves"),
                    if *back { "put back" } else { "made" }
                ),
                GOOD,
            ),
            Outcome::Ejected => (format!("{name} can be unplugged now"), GOOD),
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
                    let two = good >= 2;
                    for k in std::mem::take(&mut self.work.resolve.going) {
                        let in_it = self.work.sources.iter().any(|s| *s == Path::new(&k.folder));
                        if two && in_it {
                            if let Err(e) = self.cat.resolve_archived(&k, r.verified) {
                                self.fail(e);
                            }
                        }
                    }
                    self.work.resolve.known = self.cat.resolve_projects().unwrap_or_default();
                    self.work.slots.compared = None;
                    self.work.sources.clear();
                    self.work.sorted.clear();
                    (
                        format!(
                            "{} {} {}",
                            r.name,
                            if r.verified {
                                "backed up and verified on"
                            } else {
                                "copied, but not verified yet, to"
                            },
                            plural(good as u64, "drive", "drives")
                        ),
                        if r.verified { GOOD } else { WARN },
                    )
                } else {
                    (
                        "The backup isn't complete. See what happened below.".into(),
                        BAD,
                    )
                }
            }
            Outcome::Reviewed(v) => {
                self.work.space.verdicts = v.clone();
                return None;
            }
            Outcome::Compared(c) => {
                self.work.slots.compared = Some(c.clone());
                if c.identical() {
                    (format!("{name}: identical"), GOOD)
                } else {
                    (format!("{name}: not identical. See below"), WARN)
                }
            }
            Outcome::Against(a, copied) => {
                self.work.space.copied = *copied;
                self.work.space.against = Some(a.clone());
                if a.complete() {
                    ("Everything is on both backup drives".into(), GOOD)
                } else {
                    ("Not everything is on both backup drives yet".into(), BAD)
                }
            }
            Outcome::Cleared(c) => {
                let t = format!(
                    "Deleted {}, freeing {}",
                    plural(c.files, "file", "files"),
                    size(c.size)
                );
                let left: Vec<PathBuf> = self
                    .work
                    .space
                    .items
                    .iter()
                    .filter(|p| p.exists())
                    .cloned()
                    .collect();
                self.work.space.verdicts.clear();
                self.work.space.against = None;
                if left.is_empty() {
                    self.work.space.items.clear();
                } else {
                    self.do_work(Do::MakeSpace(left));
                }
                if c.kept.is_empty() {
                    (t, GOOD)
                } else {
                    (
                        format!(
                            "{t}. {} stayed",
                            plural(c.kept.len() as u64, "item", "items")
                        ),
                        WARN,
                    )
                }
            }
            Outcome::MhlChecked(p, c) => {
                let t = if c.bad.is_empty() {
                    (format!("{name}: all {} match the MHL", count(c.good)), GOOD)
                } else {
                    (
                        format!("{name}: {} don't match the MHL", count(c.bad.len() as u64)),
                        BAD,
                    )
                };
                self.work.mhl.insert(p.clone(), Some(c.clone()));
                t
            }
            Outcome::Footage(id, f) => {
                self.work.resolve.footage = Some((id.clone(), f.clone()));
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
            Outcome::Sorted(p) => {
                self.work.reorg = None;
                self.view = View::Reorganize;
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
                            "{name}: {}, and all {} verified",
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
                if let Err(e) = self.cat.resolve_seen(l) {
                    return Some((e.to_string(), BAD));
                }
                self.work.resolve.known = self.cat.resolve_projects().unwrap_or_default();
                let mut t = format!(
                    "{} in {}",
                    plural(l.projects.len() as u64, "project", "projects"),
                    l.name
                );
                if !l.failed.is_empty() {
                    t += &format!(". Couldn't open {}", l.failed.join(", "));
                }
                (t, if l.failed.is_empty() { GOOD } else { WARN })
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
                    self.work.resolve.going.clear();
                } else if !self.work.resolve.going.is_empty() && self.slot_drives().len() == 2 {
                    // Archiving was asked for, and both drives are here.
                    self.do_work(Do::BackUp);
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

    /// The drives in the slots, to copy to.
    pub(super) fn slot_targets(&self) -> Vec<Target> {
        self.slot_drives()
            .into_iter()
            .map(|(d, v)| Target {
                drive: d.id,
                vol: v,
            })
            .collect()
    }

    fn resolve_known(&self, id: &(String, String)) -> Option<resolve::Known> {
        self.work
            .resolve
            .known
            .iter()
            .find(|k| k.library == id.0 && k.key == id.1)
            .cloned()
    }

    fn back_up(&mut self) {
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
        // Folders that are mostly backed up already: only what isn't.
        let mut placed = Vec::new();
        let sources = sources
            .into_iter()
            .filter(|p| {
                let Some(a) = self
                    .archive
                    .already
                    .get(p)
                    .filter(|s| s.only_rest)
                    .and_then(|s| s.get())
                else {
                    return true;
                };
                let s = sorted.remove(p);
                placed.extend(a.rest.into_iter().map(|(f, to)| {
                    let to = s.as_ref().map_or(to.clone(), |s| s.place(&to));
                    (f, to)
                }));
                false
            })
            .collect();
        let to = self.slot_drives().into_iter().map(|(d, _)| d.id).collect();
        self.start_backup(name, sources, placed, sorted, to);
    }

    fn start_backup(
        &mut self,
        name: String,
        sources: Vec<PathBuf>,
        placed: Vec<(PathBuf, String)>,
        sorted: HashMap<PathBuf, reorg::Sorted>,
        to: Vec<i64>,
    ) {
        let plugged = self.plugged();
        let targets: Vec<Target> = plugged
            .iter()
            .filter(|(d, _)| to.contains(d))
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
        let mut mounts: Vec<PathBuf> = targets.iter().map(|t| t.vol.mount.clone()).collect();
        for p in sources.iter().chain(placed.first().map(|p| &p.0)) {
            for m in self.mounts_of(p) {
                if !mounts.contains(&m) {
                    mounts.push(m);
                }
            }
        }
        self.work.report = None;
        let verify = !self.work.slots.later;
        let cat = self.cat.path().to_owned();
        self.begin(Kind::Backup, name.clone(), mounts, lanes, move |w| {
            let mut sorted = sorted;
            {
                let index = Catalog::open(&cat)?;
                let to: Vec<i64> = targets.iter().map(|t| t.drive).collect();
                for s in &sources {
                    if !sorted.contains_key(s) {
                        if let Some(x) = pair::same_place(&index, s, &to, &w.cancel)? {
                            sorted.insert(s.clone(), x);
                        }
                    }
                }
            }
            Ok(Outcome::BackedUp(backup::run(Backup {
                placed,
                verify,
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

    pub(super) fn suggested(&self, ui: &mut Ui, purpose: &str, todo: &mut Vec<Todo>) {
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

    pub(super) fn source_rows(&self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        let busy = self.running(Kind::Backup);
        let looking = self.running(Kind::Look);
        let sorted = &self.work.sorted;
        let gone = chosen(ui, &self.work.sources, !busy, |ui, p| {
            if !p.is_dir() || *p == resolve::shared_folder() {
                return;
            }
            match self.work.mhl.get(p) {
                Some(None) => {
                    if ui
                        .add_enabled(
                            !self.running(Kind::Mhl),
                            egui::Button::new("Check MHL").small(),
                        )
                        .on_hover_text(
                            "This came with a hash list. Reads every file and compares it with \
                             the list, so you know nothing was damaged on its way to you.",
                        )
                        .clicked()
                    {
                        todo.push(Todo::Work(Do::CheckMhl(p.clone())));
                    }
                }
                Some(Some(c)) if c.bad.is_empty() => {
                    ui.label(RichText::new("Matches its MHL").small().color(GOOD));
                }
                Some(Some(c)) => {
                    let n = c.bad.len() as u64;
                    let list: Vec<String> = c
                        .bad
                        .iter()
                        .take(12)
                        .map(|(p, w)| format!("{p}: {w}"))
                        .collect();
                    ui.label(
                        RichText::new(format!("{} don't match its MHL", count(n)))
                            .small()
                            .color(BAD),
                    )
                    .on_hover_text(list.join("\n"));
                }
                None => {}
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
    }

    pub(super) fn run_table(&self, ui: &mut Ui) {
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

    pub(super) fn held(&self, ui: &mut Ui, busy: bool, todo: &mut Vec<Todo>) {
        ui.label(strong("Ready to delete, from an earlier version"));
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
        self.say(format!("This disk is now labelled {}", name.trim()));
        Ok(())
    }
}

pub(super) fn progress(ui: &mut Ui, j: &Job) {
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

pub(super) fn report(ui: &mut Ui, r: &Report) {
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
            (None, true) if r.verified => "complete, every file verified".to_string(),
            (None, true) => "complete, not verified yet".to_string(),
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
            ui.label(RichText::new(t).color(match (done, r.verified) {
                (true, true) => GOOD,
                (true, false) => WARN,
                _ => BAD,
            }));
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
