//! The window.

use crate::theme::{self, ACCENT, BAD, DIM, GOOD, LINE, PANEL, SELECTED, WARN};
use anyhow::Result;
use crossbeam_channel::{unbounded, Receiver, Sender};
use ditto::catalog::{Catalog, Drive, Duplicate, Entry, Found, Project, Role};
use ditto::jobs::{self, Job, Kind, Outcome};
use ditto::scan::{join, DIR, FILE, LINK, SEQUENCE};
use ditto::sheet::{self, ListedDrive};
use ditto::standing::Standing;
use ditto::update::{self, Prefs, Release};
use ditto::util::{self, count, date, date_time, plural, size};
use ditto::volumes::{self, Volume};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Key, Layout, Modifiers, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui,
};
use egui_extras::{Column, TableBuilder};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod archive;
mod fix;
mod format;
mod health;
mod online;
mod pages;
mod reorganize;
mod work;
use work::Do;

const ROW: f32 = 26.0;
const RESULTS: usize = 1000;

#[derive(Clone, Copy, PartialEq)]
enum View {
    Backup,
    Index,
    /// One drive, folder by folder.
    Drives,
    Duplicates,
    /// Making space on a working drive.
    Space,
    Reorganize,
    Resolve,
}

type SearchHits = (Vec<Found>, Vec<(i64, String, String)>);

enum Msg {
    Search(u64, Result<SearchHits, String>),
    Projects(Result<(Vec<Project>, Standing), String>),
    Duplicates(Result<Vec<Duplicate>, String>),
    Update(Result<Option<Release>, String>, bool),
    UpdateReady(Result<PathBuf, String>),
    Reorg(work::Look),
}

enum Dialog {
    /// Name a disk before indexing it.
    Index {
        vol: Volume,
        choices: Vec<String>,
        name: String,
        shared_id: bool,
        /// Write a label on the disk first.
        label: bool,
        role: Role,
        error: String,
    },
    /// Write a label on a disk.
    Label {
        vol: Volume,
        name: String,
        /// The label it carries now, if it belongs to another drive.
        now: String,
        error: String,
    },
    Erase(Vec<String>),
    /// Really delete: (files, bytes, after a compare).
    Clear(u64, u64, bool),
    Relinked(ditto::resolve::Relinked),
    /// A new signing key: (private, public).
    Key(String, String),
    /// Closing the window would stop something.
    Quit,
    /// A disk and its clone look the same to the computer, so ask.
    Which {
        vol: Volume,
        choices: Vec<String>,
        kind: Kind,
    },
    Edit {
        id: i64,
        name: String,
        location: String,
        notes: String,
        role: Role,
        error: String,
    },
    Forget(i64, String),
    List(Vec<ListedDrive>),
    Report {
        title: String,
        changes: Vec<(String, String, u64)>,
        problems: Vec<(String, String)>,
        not_found: Vec<String>,
    },
    Update,
    Settings,
}

enum Todo {
    Open(i64, Option<i64>, Option<i64>),
    Index(Volume),
    Start(Kind, i64),
    Reveal(PathBuf),
    Copy(String),
    Dialog(Dialog),
    Report(i64),
    Work(Do),
    Show(View),
    Say(String),
    Label(Volume, Option<String>),
    ChooseFolder,
    ChooseList,
}

pub struct App {
    cat: Catalog,
    ctx: egui::Context,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    volumes: Arc<Mutex<Vec<Volume>>>,
    /// Folders added by hand this session.
    folders: Vec<Volume>,
    drives: Vec<Drive>,
    jobs: Vec<Job>,
    view: View,
    drive: Option<i64>,
    folder: Option<i64>,
    crumbs: Vec<Entry>,
    rows: Vec<Entry>,
    copies: HashMap<i64, usize>,
    listed: Vec<String>,
    selected: Option<i64>,
    elsewhere: Vec<(Found, bool)>,
    scroll_to: Option<usize>,
    query: String,
    query_at: Option<Instant>,
    query_no: u64,
    searching: bool,
    hits: SearchHits,
    projects: Option<Vec<Project>>,
    /// The projects match what's in the index now.
    fresh: bool,
    duplicates: Option<Vec<Duplicate>>,
    loading: bool,
    open_group: Option<usize>,
    dialog: Option<Dialog>,
    note: Option<(String, Color32, Instant)>,
    prefs: Prefs,
    release: Option<Release>,
    update_note: String,
    updating: Option<(Arc<Mutex<f32>>, Arc<AtomicBool>)>,
    work: work::State,
    index: pages::Index,
    /// Backup sets that show their drives in the list.
    open_sets: std::collections::HashSet<String>,
    online: online::Page,
    health: health::Watch,
    archive: archive::Archive,
    fixing: Option<fix::Fixing>,
    quitting: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Result<App> {
        theme::apply(&cc.egui_ctx);
        update::cleanup_old();
        let cat = Catalog::open(&Catalog::default_path())?;
        let (tx, rx) = unbounded();
        let volumes = Arc::new(Mutex::new(Vec::new()));
        {
            let (v, ctx) = (volumes.clone(), cc.egui_ctx.clone());
            std::thread::spawn(move || {
                let mut finder = volumes::Finder::default();
                loop {
                    let now = finder.list();
                    let mut held = v.lock().unwrap();
                    if *held != now {
                        *held = now;
                        ctx.request_repaint();
                    }
                    drop(held);
                    std::thread::sleep(Duration::from_secs(3));
                }
            });
        }
        let mut app = App {
            cat,
            ctx: cc.egui_ctx.clone(),
            tx,
            rx,
            volumes,
            folders: vec![],
            drives: vec![],
            jobs: vec![],
            view: View::Backup,
            drive: None,
            folder: None,
            crumbs: vec![],
            rows: vec![],
            copies: HashMap::new(),
            listed: vec![],
            selected: None,
            elsewhere: vec![],
            scroll_to: None,
            query: String::new(),
            query_at: None,
            query_no: 0,
            searching: false,
            hits: (vec![], vec![]),
            projects: None,
            fresh: false,
            duplicates: None,
            loading: false,
            open_group: None,
            dialog: None,
            note: None,
            prefs: Prefs::load(),
            release: None,
            update_note: String::new(),
            updating: None,
            work: {
                let _ = std::fs::remove_dir_all(work::sorting_dir());
                Default::default()
            },
            index: Default::default(),
            open_sets: Default::default(),
            online: online::Page::load(),
            health: Default::default(),
            archive: Default::default(),
            fixing: None,
            quitting: false,
        };
        app.reload();
        if let Some(d) = app.drives.first().map(|d| d.id) {
            app.open(d, None, None);
        }
        // For screenshots and tests: open on a given view.
        match std::env::var("DITTO_VIEW").as_deref() {
            Ok("index") => app.show(View::Index),
            Ok("drives") => app.show(View::Drives),
            Ok("resolve") => app.show(View::Resolve),
            Ok("duplicates") => app.show(View::Duplicates),
            Ok("reorganize") => app.show(View::Reorganize),
            Ok(p) if p.starts_with("space:") => app.do_work(Do::MakeSpace(vec![p[6..].into()])),
            Ok(p) if p.starts_with("add:") => app.do_work(Do::AddSource(p[4..].into())),
            Ok(p) if p.starts_with("sort:") => app.do_work(Do::SortHere(p[5..].into())),
            Ok("backup") => app.show(View::Backup),
            Ok("settings") => app.dialog = Some(Dialog::Settings),
            Ok(q) if q.starts_with("reorganize:") => {
                if let Some(d) = app.drives.first().map(|d| d.id) {
                    app.do_work(Do::Reorganize(d, q[11..].into()));
                }
            }
            Ok(q) if q.starts_with("search:") => {
                app.query = q[7..].into();
                app.search();
            }
            Ok(q) if q.starts_with("list:") => match sheet::read(q[5..].as_ref()) {
                Ok(l) => app.dialog = Some(Dialog::List(l)),
                Err(e) => app.fail(format!("{e:#}")),
            },
            Ok(q) if q.starts_with("index:") => app.ask_index(volumes::folder(q[6..].as_ref())),
            Ok("which") => {
                app.dialog = Some(Dialog::Which {
                    vol: volumes::folder("/".as_ref()),
                    choices: vec!["Backup01 A".into(), "Backup01 B".into()],
                    kind: Kind::Fingerprint,
                })
            }
            Ok("update") => app.dialog = Some(Dialog::Update),
            _ => {}
        }
        if app.prefs.auto_check {
            app.check_update(false);
        }
        Ok(app)
    }

    // ----- data -----------------------------------------------------------------------------

    fn fail(&mut self, e: impl std::fmt::Display) {
        self.note = Some((e.to_string(), BAD, Instant::now()));
    }

    fn say(&mut self, s: impl Into<String>) {
        self.note = Some((s.into(), theme::TEXT, Instant::now()));
    }

    /// Re-reads everything shown, after the index changed.
    fn reload(&mut self) {
        match self.cat.drives() {
            Ok(d) => self.drives = d,
            Err(e) => self.fail(e),
        }
        // The old rows stay until the new ones are ready.
        self.fresh = false;
        self.duplicates = None;
        self.open_group = None;
        self.reload_work();
        if let Some(d) = self.drive {
            // Entry ids change with every scan, so go back to the top of the drive.
            let keep = self.folder.filter(
                |f| matches!(self.cat.entry(*f), Ok(Some(e)) if e.drive == d && e.kind == DIR),
            );
            self.open(d, keep, None);
        }
        let v = self.view;
        if !self.query.trim().is_empty() {
            self.search();
        }
        self.show(v);
    }

    fn open(&mut self, drive: i64, folder: Option<i64>, select: Option<i64>) {
        let r = (|| -> Result<()> {
            self.rows = self.cat.children(drive, folder)?;
            self.copies = self.cat.copies_of(&self.rows)?;
            self.crumbs = match folder {
                Some(f) => {
                    let mut c = self.cat.ancestors(f)?;
                    c.extend(self.cat.entry(f)?);
                    c
                }
                None => vec![],
            };
            self.listed = self.cat.listed(drive)?;
            Ok(())
        })();
        if let Err(e) = r {
            self.fail(e);
        }
        self.drive = Some(drive);
        self.folder = folder;
        self.select(select);
        self.scroll_to = select.and_then(|s| self.rows.iter().position(|e| e.id == s));
    }

    fn select(&mut self, id: Option<i64>) {
        self.selected = id;
        self.elsewhere = self
            .rows
            .iter()
            .find(|e| Some(e.id) == id)
            .and_then(|e| self.cat.elsewhere(e).ok())
            .unwrap_or_default();
    }

    fn show(&mut self, v: View) {
        self.view = v;
        if v == View::Drives && self.drive.is_none() {
            if let Some(d) = self.drives.first().map(|d| d.id) {
                self.open(d, None, None);
            }
        }
        let need = match v {
            View::Index | View::Reorganize | View::Resolve => !self.fresh,
            View::Duplicates => self.duplicates.is_none(),
            _ => false,
        };
        if !need || self.loading {
            return;
        }
        self.loading = true;
        let (tx, ctx, path) = (
            self.tx.clone(),
            self.ctx.clone(),
            self.cat.path().to_owned(),
        );
        std::thread::spawn(move || {
            let cat = Catalog::open(&path).map_err(|e| e.to_string());
            let _ = tx.send(if v != View::Duplicates {
                Msg::Projects(cat.and_then(|c| {
                    c.projects()
                        .and_then(|p| Ok((p, ditto::standing::all(&c)?)))
                        .map_err(|e| e.to_string())
                }))
            } else {
                Msg::Duplicates(cat.and_then(|c| c.duplicates().map_err(|e| e.to_string())))
            });
            ctx.request_repaint();
        });
    }

    fn search(&mut self) {
        self.query_at = None;
        self.query_no += 1;
        if self.query.trim().is_empty() {
            self.searching = false;
            self.hits = (vec![], vec![]);
            self.index.stale();
            return;
        }
        self.view = View::Index;
        self.searching = true;
        let (no, q) = (self.query_no, self.query.clone());
        let (tx, ctx, path) = (
            self.tx.clone(),
            self.ctx.clone(),
            self.cat.path().to_owned(),
        );
        std::thread::spawn(move || {
            let r = Catalog::open(&path)
                .and_then(|c| c.search(&q, RESULTS))
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Search(no, r));
            ctx.request_repaint();
        });
    }

    // ----- drives and jobs ------------------------------------------------------------------

    fn mounted(&self) -> Vec<Volume> {
        let mut v = self.volumes.lock().unwrap().clone();
        v.extend(self.folders.iter().cloned());
        // Folders indexed before are "plugged in" whenever they can be reached.
        for d in &self.drives {
            for id in &d.ids {
                if let Some(p) = id.strip_prefix("folder:") {
                    let p = Path::new(p);
                    if !v.iter().any(|x| x.id == *id) && p.is_dir() {
                        v.push(volumes::folder(p));
                    }
                }
            }
        }
        v
    }

    fn known(&self, v: &Volume) -> Vec<&Drive> {
        self.drives.iter().filter(|d| d.matches(v)).collect()
    }

    fn volume_of<'a>(&self, d: &Drive, mounted: &'a [Volume]) -> Option<&'a Volume> {
        mounted.iter().find(|v| d.matches(v))
    }

    fn busy(&self, mount: &Path) -> bool {
        self.jobs
            .iter()
            .any(|j| j.mounts.iter().any(|m| m == mount))
    }

    fn ask_index(&mut self, vol: Volume) {
        let choices = self.could_be(&vol);
        let shared_id = !choices.is_empty() && !vol.id.starts_with("folder:");
        let on_disk = ditto::disk::read_label(&vol.mount).map(|l| l.name);
        let name = if let (true, Some(l)) = (choices.is_empty(), on_disk) {
            // Labelled on another computer, or before the index was lost.
            l
        } else if choices.is_empty() {
            // A drive from the imported list with the same name is the likely match.
            let key = util::name_key(&vol.label);
            self.drives
                .iter()
                .find(|d| {
                    !d.is_scanned()
                        && !key.is_empty()
                        && (util::name_key(&d.name) == key
                            || util::name_key(&util::pair_key(&d.name)) == key
                            || util::name_key(&sheet::drive_name(&vol.label).0)
                                == util::name_key(&d.name))
                })
                .map(|d| d.name.clone())
                .unwrap_or_else(|| vol.label.clone())
        } else {
            choices[0].clone()
        };
        // Named like a backup, or on the old list: a backup drive. Anything else is probably where
        // the work is, and mustn't count as a copy.
        let known = self.drives.iter().find(|d| d.name == name);
        let role = match known {
            Some(d) => d.role,
            None if name.to_lowercase().contains("backup")
                || util::other_of_pair(&name).is_some() =>
            {
                Role::Backup
            }
            None => Role::Work,
        };
        self.dialog = Some(Dialog::Index {
            role,
            vol,
            choices,
            name,
            shared_id,
            label: false,
            error: String::new(),
        });
    }

    fn start(&mut self, kind: Kind, drive: i64, vol: Volume) {
        if self.busy(&vol.mount) {
            self.say("That drive is already being read");
            return;
        }
        let name = self
            .drives
            .iter()
            .find(|d| d.id == drive)
            .map(|d| d.name.clone())
            .unwrap_or_default();
        let ctx = self.ctx.clone();
        self.jobs.push(jobs::start_drive(
            kind,
            self.cat.path().to_owned(),
            drive,
            name,
            vol,
            move || ctx.request_repaint(),
        ));
    }

    fn request(&mut self, kind: Kind, drive: i64) {
        let mounted = self.mounted();
        let Some(d) = self.drives.iter().find(|d| d.id == drive).cloned() else {
            return;
        };
        let Some(v) = self.volume_of(&d, &mounted).cloned() else {
            self.say(format!("Plug in {} first", d.name));
            return;
        };
        let choices = self.could_be(&v);
        if choices.len() > 1 {
            self.dialog = Some(Dialog::Which {
                vol: v,
                choices,
                kind,
            });
        } else {
            self.start(kind, drive, v);
        }
    }

    /// Every drive this disk could be. A clone has the same ID as its original, so a disk that
    /// matches "Backup07 A" might really be "Backup07 B", even if B was never indexed.
    fn could_be(&self, v: &Volume) -> Vec<String> {
        let known = self.known(v);
        let mut names: Vec<String> = known.iter().map(|d| d.name.clone()).collect();
        if known.iter().any(|d| !d.label_id.is_empty()) {
            // Its label says which one it is.
            return names;
        }
        if v.label_id.is_empty() && !v.id.is_empty() {
            // It's the clone of a labelled disk, and has no label of its own yet.
            for d in &self.drives {
                if !d.label_id.is_empty() && d.ids.contains(&v.id) {
                    names.extend(util::other_of_pair(&d.name));
                }
            }
        }
        if !v.id.starts_with("folder:") {
            for other in names.clone().iter().filter_map(|n| util::other_of_pair(n)) {
                if !names.iter().any(|n| n.eq_ignore_ascii_case(&other)) {
                    names.push(other);
                }
            }
        }
        names.sort();
        names
    }

    /// The person said which disk this is.
    fn start_named(&mut self, kind: Kind, name: &str, vol: Volume) {
        match self.cat.ensure_drive(name) {
            Ok(id) => {
                self.drives = self.cat.drives().unwrap_or_default();
                let scanned = self.drives.iter().any(|d| d.id == id && d.is_scanned());
                // Fingerprints need an index first.
                self.start(if scanned { kind } else { Kind::Scan }, id, vol);
                self.open(id, None, None);
            }
            Err(e) => self.fail(e),
        }
    }

    fn finish_jobs(&mut self) {
        let mut done = Vec::new();
        self.jobs
            .retain(|j| match j.outcome.lock().unwrap().take() {
                Some(o) => {
                    done.push((j.kind, j.drive, j.drive_name.clone(), o));
                    false
                }
                None => true,
            });
        if done.is_empty() {
            return;
        }
        if done.iter().any(|d| d.0 != Kind::Online) {
            self.reload();
            self.online.changed();
            self.archive.stale();
            self.look_up_again();
            self.look_at_fix_again();
        }
        for (kind, drive, name, o) in done {
            if let Some((t, c)) = self.finished(kind, &name, &o) {
                self.note = Some((t, c, Instant::now()));
                continue;
            }
            match o {
                Outcome::Scanned {
                    files,
                    size: s,
                    changes,
                    problems,
                    first,
                } => {
                    let mut t = format!(
                        "{name} indexed: {}, {}",
                        plural(files, "file", "files"),
                        size(s)
                    );
                    if !first {
                        t += &format!(
                            ". {} added, {} missing, {} changed",
                            count(changes.added),
                            count(changes.removed),
                            count(changes.changed)
                        );
                    }
                    if problems > 0 {
                        t += &format!(". {} couldn't be read", count(problems as u64));
                    }
                    let c = if problems > 0 || changes.removed > 0 {
                        WARN
                    } else {
                        GOOD
                    };
                    self.note = Some((t, c, Instant::now()));
                    if self.view == View::Drives {
                        self.open(drive, None, None);
                    }
                }
                Outcome::Fingerprinted { files, problems } => {
                    let t = format!(
                        "{name}: {} fingerprinted{}",
                        plural(files, "file", "files"),
                        if problems > 0 {
                            format!(". {} couldn't be read", count(problems as u64))
                        } else {
                            String::new()
                        }
                    );
                    self.note = Some((t, if problems > 0 { WARN } else { GOOD }, Instant::now()));
                }
                Outcome::Checked {
                    files,
                    damaged,
                    problems,
                    counts,
                } => {
                    let (t, c) = if damaged > 0 {
                        (
                            format!(
                                "{name}: {} may be damaged. Open Report to see which",
                                plural(damaged, "file", "files")
                            ),
                            BAD,
                        )
                    } else if problems > 0 {
                        (
                            format!("{name}: {} couldn't be read", count(problems as u64)),
                            WARN,
                        )
                    } else {
                        (
                            format!(
                                "{name}: all {} verified{}",
                                plural(files, "file", "files"),
                                if counts {
                                    ""
                                } else {
                                    ". Label this disk so its copies count"
                                }
                            ),
                            GOOD,
                        )
                    };
                    self.note = Some((t, c, Instant::now()));
                }
                Outcome::Stopped => self.say(match kind {
                    Kind::Scan => format!("Stopped. The last index of {name} was kept."),
                    Kind::Fingerprint => {
                        format!("Stopped. Finished files on {name} keep their fingerprints.")
                    }
                    Kind::Check => {
                        format!("Stopped. The check of {name} carries on from here next time.")
                    }
                    Kind::Erase => "Stopped. Nothing was erased.".into(),
                    _ => "Stopped".into(),
                }),
                Outcome::Failed(e) => self.fail(format!("{name}: {e}")),
                _ => {}
            }
        }
    }

    // ----- updates --------------------------------------------------------------------------

    fn check_update(&mut self, asked: bool) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        if asked {
            self.update_note = "Checking…".into();
        }
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Update(
                update::check().map_err(|e| e.to_string()),
                asked,
            ));
            ctx.request_repaint();
        });
    }

    fn install_update(&mut self) {
        let Some(asset) = self.release.as_ref().and_then(|r| r.asset.clone()) else {
            return;
        };
        if let Err(e) = self.cat.backup() {
            self.update_note = format!("Couldn't back up the catalog first: {e}");
            return;
        }
        let p = Arc::new(Mutex::new(0.0));
        let c = Arc::new(AtomicBool::new(false));
        self.updating = Some((p.clone(), c.clone()));
        self.update_note.clear();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let r = update::download(
                &asset,
                &mut |x| {
                    *p.lock().unwrap() = x;
                    ctx.request_repaint();
                },
                &c,
            )
            .and_then(|z| update::install(&z))
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::UpdateReady(r));
            ctx.request_repaint();
        });
    }

    fn receive(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Search(no, r) if no == self.query_no => {
                    self.searching = false;
                    match r {
                        Ok(h) => {
                            self.hits = h;
                            self.index.stale();
                        }
                        Err(e) => self.fail(e),
                    }
                }
                Msg::Search(..) => {}
                Msg::Projects(r) => {
                    self.loading = false;
                    match r {
                        Ok((p, s)) => {
                            self.projects = Some(p);
                            self.index.standing = s;
                            self.index.loose = self.cat.loose().unwrap_or_default();
                            self.fresh = true;
                            self.index.stale();
                        }
                        Err(e) => {
                            self.projects = Some(vec![]);
                            self.fresh = true;
                            self.fail(e)
                        }
                    }
                    self.show(self.view);
                }
                Msg::Duplicates(r) => {
                    self.loading = false;
                    match r {
                        Ok(d) => self.duplicates = Some(d),
                        Err(e) => {
                            self.duplicates = Some(vec![]);
                            self.fail(e)
                        }
                    }
                    self.show(self.view);
                }
                Msg::Update(r, asked) => match r {
                    Ok(Some(rel)) => {
                        let skip = self.prefs.skipped_version.as_deref() == Some(&rel.version);
                        self.update_note = format!("Version {} is available", rel.version);
                        if asked || !skip || important(&rel) {
                            self.release = Some(rel);
                        }
                        if asked {
                            self.dialog = Some(Dialog::Update);
                        }
                    }
                    Ok(None) if asked => self.update_note = "You have the latest version".into(),
                    Err(e) if asked => self.update_note = e,
                    _ => {}
                },
                Msg::Reorg(l) => self.looked(l),
                Msg::UpdateReady(r) => {
                    self.updating = None;
                    match r.and_then(|t| update::relaunch(&t).map_err(|e| e.to_string())) {
                        Ok(()) => self.ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => self.update_note = e,
                    }
                }
            }
        }
    }

    // ----- top and bottom bars --------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut Ui) {
        ui.add_space(9.0);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.label(
                RichText::new("DITTO")
                    .font(FontId::new(19.0, theme::strong()))
                    .extra_letter_spacing(2.0),
            );
            ui.add_space(18.0);
            for (v, t) in [
                (View::Backup, "Backup"),
                (View::Index, "Index"),
                (View::Reorganize, "Reorganize"),
                (View::Resolve, "Resolve"),
            ] {
                let on = self.view == v
                    || v == View::Index
                        && matches!(self.view, View::Drives | View::Duplicates | View::Space);
                if tab(ui, t, on).clicked() {
                    self.show(v);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(4.0);
                if ui.button("Settings").clicked() {
                    self.dialog = Some(Dialog::Settings);
                }
                if let Some(r) = &self.release {
                    let b = egui::Button::new(
                        RichText::new(format!("Update to {}", r.version)).color(theme::BG),
                    )
                    .fill(ACCENT);
                    if ui.add(b).clicked() {
                        self.dialog = Some(Dialog::Update);
                    }
                }
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text("Search every drive")
                        .margin(egui::Margin::symmetric(9, 5))
                        .desired_width(300.0),
                );
                if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
                    r.request_focus();
                }
                if r.changed() {
                    self.query_at = Some(Instant::now());
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    self.search();
                }
                if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                    self.query.clear();
                    self.search();
                }
            });
        });
        ui.add_space(8.0);
        if let Some(t) = self.query_at {
            let wait = Duration::from_millis(250);
            if t.elapsed() >= wait {
                self.search();
            } else {
                ui.ctx().request_repaint_after(wait - t.elapsed());
            }
        }
    }

    fn bottom_bar(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        let mut quit = false;
        for j in &self.jobs {
            ui.horizontal(|ui| {
                let files = j.progress.files.load(Ordering::Relaxed);
                let (bytes, total) = j.bytes();
                let what = j.kind.doing();
                ui.label(RichText::new(format!("{what} {}", j.drive_name)).family(theme::strong()));
                if j.kind != Kind::Scan && total > 0 {
                    let f = (bytes as f64 / total as f64).min(1.0) as f32;
                    ui.add(
                        egui::ProgressBar::new(f)
                            .desired_width(180.0)
                            .desired_height(8.0)
                            .fill(ACCENT),
                    );
                    let secs = j.started.elapsed().as_secs_f64();
                    let mut t = format!("{} of {}", size(bytes), size(total));
                    if secs > 5.0 && bytes > 0 {
                        let rate = bytes as f64 / secs;
                        t += &format!(
                            ", {}/s, about {} left",
                            size(rate as u64),
                            util::duration((total.saturating_sub(bytes)) as f64 / rate)
                        );
                    }
                    ui.label(t);
                } else {
                    ui.spinner();
                    if j.kind == Kind::Scan {
                        ui.label(format!(
                            "{}, {}",
                            plural(files, "file", "files"),
                            size(bytes)
                        ));
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if j.stopping() {
                        let long = j.stopping_for() >= 10;
                        if long && self.jobs.iter().all(|j| j.can_leave() && j.stopping()) {
                            quit |= ui
                                .button("Close DITTO now")
                                .on_hover_text(
                                    "Safe to do. Originals are only read, finished copies stay, \
                                     and a half-made copy has a temporary name and is replaced \
                                     next time. Eject the drives before you unplug them.",
                                )
                                .clicked();
                        }
                        let t = if long {
                            "Stopping. Waiting for a drive to answer. Don't unplug it"
                        } else {
                            "Stopping…"
                        };
                        ui.label(RichText::new(t).color(if long { WARN } else { DIM }));
                    } else if j.kind != Kind::Format && ui.button("Stop").clicked() {
                        j.stop();
                    }
                    let now = j.progress.now.lock().unwrap().clone();
                    ui.add(egui::Label::new(RichText::new(now).small().color(DIM)).truncate());
                });
            });
        }
        if quit {
            // The job can't be reached while the drive keeps it waiting, so don't wait for it.
            std::process::exit(0);
        }
        if !self.jobs.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        ui.horizontal(|ui| {
            let note = self.note.as_ref().filter(|n| n.2.elapsed().as_secs() < 60);
            if let Some((t, c, _)) = note {
                ui.add(egui::Label::new(RichText::new(t).color(*c)).truncate());
            } else {
                let scanned = self.drives.iter().filter(|d| d.is_scanned());
                let (n, files, bytes) =
                    scanned.fold((0u64, 0, 0), |a, d| (a.0 + 1, a.1 + d.files, a.2 + d.size));
                let waiting = self.drives.len() as u64 - n;
                let mut t = format!(
                    "{} indexed, {}, {}",
                    plural(n, "drive", "drives"),
                    plural(files, "file", "files"),
                    size(bytes)
                );
                if waiting > 0 {
                    t += &format!(". {} not scanned yet", plural(waiting, "drive", "drives"));
                }
                ui.label(RichText::new(t).small().color(DIM));
            }
        });
        ui.add_space(5.0);
    }

    // ----- drives ---------------------------------------------------------------------------

    fn drive_list(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        let mounted = self.mounted();
        ui.add_space(10.0);
        egui::Panel::bottom("drive_buttons")
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(2, 10)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button("Add a folder…")
                        .on_hover_text("Index a folder or network share like a drive")
                        .clicked()
                    {
                        todo.push(Todo::ChooseFolder);
                    }
                    if ui
                        .button("Import a list…")
                        .on_hover_text("Bring in a spreadsheet with one column per drive")
                        .clicked()
                    {
                        todo.push(Todo::ChooseList);
                    }
                });
            });
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let new: Vec<&Volume> = mounted
                    .iter()
                    .filter(|v| !v.system && self.known(v).is_empty())
                    .collect();
                if !new.is_empty() {
                    ui.label(RichText::new("Plugged in, not indexed").small().color(DIM));
                    for v in new {
                        ui.horizontal(|ui| {
                            dot(ui, ACCENT);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add_space(6.0);
                                if self.busy(&v.mount) {
                                    ui.label(RichText::new("Indexing").small().color(DIM));
                                } else {
                                    if !v.id.starts_with("folder:") {
                                        let (r, _) = ui.allocate_exact_size(
                                            egui::vec2(26.0, 22.0),
                                            Sense::hover(),
                                        );
                                        let id = egui::Id::unique(("eject", &v.mount));
                                        if eject_button(ui, r.center(), id) {
                                            todo.push(Todo::Work(Do::Eject(v.clone())));
                                        }
                                    }
                                    if ui.button("Index").clicked() {
                                        todo.push(Todo::Index(v.clone()));
                                    }
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let t = if v.total > 0 {
                                        format!("{}  ({})", v.label, size(v.total))
                                    } else {
                                        v.label.clone()
                                    };
                                    ui.add(egui::Label::new(t).truncate())
                                        .on_hover_text(v.mount.display().to_string());
                                });
                            });
                        });
                    }
                    ui.add_space(12.0);
                }
                if !self.drives.is_empty() {
                    ui.label(RichText::new("Your drives").small().color(DIM));
                }
                ui.spacing_mut().item_spacing.y = 2.0;
                let whole = self.view == View::Index && self.index.only.is_none();
                if !self.drives.is_empty()
                    && ui
                        .selectable_label(whole, "Everything, on every drive")
                        .clicked()
                {
                    todo.push(Todo::Work(Do::OnlySet(None)));
                }
                // Backup drives of one set share a row. A working drive is always on its own.
                let one = |ui: &mut Ui, d: &Drive, deep: bool, todo: &mut Vec<Todo>| {
                    let vol = self.volume_of(d, &mounted);
                    let on = self.view == View::Drives && self.drive == Some(d.id);
                    let free = vol.map(|v| !v.id.starts_with("folder:") && !v.system);
                    let ill = d.problems > 0 && self.cat.is_sick(d.id).unwrap_or(false);
                    let note = vol.and_then(|v| self.health.trouble(&v.mount));
                    let (r, out) = drive_row(
                        ui,
                        d,
                        vol.is_some(),
                        on,
                        deep,
                        free == Some(true),
                        ill,
                        note,
                    );
                    match vol {
                        Some(v) if out => todo.push(Todo::Work(Do::Eject(v.clone()))),
                        _ if r.clicked() => todo.push(Todo::Open(d.id, None, None)),
                        _ => {}
                    }
                    r.context_menu(|ui| self.drive_menu(ui, d, vol, todo));
                };
                let (backup, work): (Vec<&Drive>, Vec<&Drive>) =
                    self.drives.iter().partition(|d| d.role == Role::Backup);
                for d in work {
                    one(ui, d, false, todo);
                }
                let mut flip = None;
                let sets = util::sets(backup.into_iter().map(|d| (d.name.clone(), d)).collect());
                for (set, v) in sets {
                    let Some(set) = set else {
                        one(ui, v[0].1, false, todo);
                        continue;
                    };
                    let open = self.open_sets.contains(&set);
                    let ids: Vec<i64> = v.iter().map(|d| d.1.id).collect();
                    let on = self.view == View::Index
                        && self.index.only.as_ref().is_some_and(|o| o.0 == set);
                    let plugged = v
                        .iter()
                        .filter(|d| self.volume_of(d.1, &mounted).is_some())
                        .count();
                    let drives: Vec<&Drive> = v.iter().map(|d| d.1).collect();
                    let ill = drives
                        .iter()
                        .any(|d| d.problems > 0 && self.cat.is_sick(d.id).unwrap_or(false));
                    let (r, arrow) = set_row(ui, &set, &drives, plugged, open, on, ill);
                    if arrow || r.double_clicked() {
                        flip = Some(set.clone());
                    } else if r.clicked() {
                        todo.push(Todo::Work(Do::OnlySet(Some((set.clone(), ids)))));
                    }
                    if open {
                        for d in drives {
                            one(ui, d, true, todo);
                        }
                    }
                }
                if let Some(s) = flip {
                    if !self.open_sets.remove(&s) {
                        self.open_sets.insert(s);
                    }
                }
            });
    }

    fn drive_menu(&self, ui: &mut Ui, d: &Drive, vol: Option<&Volume>, todo: &mut Vec<Todo>) {
        ui.set_min_width(210.0);
        let idle = vol.is_some_and(|v| !self.busy(&v.mount));
        if ui
            .add_enabled(idle, egui::Button::new("Scan again"))
            .clicked()
        {
            todo.push(Todo::Start(Kind::Scan, d.id));
            ui.close();
        }
        if ui
            .add_enabled(idle && d.is_scanned(), egui::Button::new("Full verify"))
            .on_hover_text("Reads every file and compares it with its hash")
            .clicked()
        {
            todo.push(Todo::Start(Kind::Check, d.id));
            ui.close();
        }
        if d.problems > 0
            && self.cat.is_sick(d.id).unwrap_or(false)
            && ui.button("Fix it…").clicked()
        {
            todo.push(Todo::Work(Do::Fix(d.id)));
            ui.close();
        }
        if let Some(v) = vol.filter(|v| !v.id.starts_with("folder:") && !v.system) {
            if ui.add_enabled(idle, egui::Button::new("Eject")).clicked() {
                todo.push(Todo::Work(Do::Eject(v.clone())));
                ui.close();
            }
            if ui
                .add_enabled(idle, egui::Button::new("Check health…"))
                .clicked()
            {
                todo.push(Todo::Work(Do::CheckHealth(v.clone())));
                ui.close();
            }
            if ui.add_enabled(idle, egui::Button::new("Format…")).clicked() {
                let w = format::Want::Mount(v.mount.clone());
                todo.push(Todo::Work(Do::Format(w, None, Some(d.name.clone()))));
                ui.close();
            }
        }
        if ui.button("Report").clicked() {
            todo.push(Todo::Report(d.id));
            ui.close();
        }
        if ui.button("Details…").clicked() {
            todo.push(Todo::Dialog(Dialog::Edit {
                id: d.id,
                name: d.name.clone(),
                location: d.location.clone(),
                notes: d.notes.clone(),
                role: d.role,
                error: String::new(),
            }));
            ui.close();
        }
        ui.separator();
        if ui.button("Remove from the index…").clicked() {
            todo.push(Todo::Dialog(Dialog::Forget(d.id, d.name.clone())));
            ui.close();
        }
    }

    fn drives_view(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        let Some(d) = self
            .drive
            .and_then(|id| self.drives.iter().find(|d| d.id == id))
            .cloned()
        else {
            empty(
                ui,
                "No drives yet",
                "Plug in a backup drive and press Index. DITTO only reads it. After that you can \
                 browse and search it here without plugging it in.",
            );
            return;
        };
        let mounted = self.mounted();
        let vol = self.volume_of(&d, &mounted).cloned();
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.heading(&d.name);
            ui.add_space(4.0);
            let shared = vol
                .as_ref()
                .map(|v| self.could_be(v).len() > 1)
                .unwrap_or(false);
            let (t, c) = match (&vol, shared) {
                (Some(_), true) => ("This disk or its pair is plugged in", ACCENT),
                (Some(_), false) => ("Plugged in", ACCENT),
                (None, _) => ("Not plugged in", DIM),
            };
            ui.label(RichText::new(t).color(c));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Edit").clicked() {
                    todo.push(Todo::Dialog(Dialog::Edit {
                        id: d.id,
                        name: d.name.clone(),
                        location: d.location.clone(),
                        notes: d.notes.clone(),
                        role: d.role,
                        error: String::new(),
                    }));
                }
                if let Some(v) = &vol {
                    let idle = !self.busy(&v.mount);
                    let labelled = !d.label_id.is_empty();
                    if labelled && d.is_scanned() && d.size > 0 {
                        let half = d.check_from > 0 && self.half_checked(&d);
                        if ui
                            .add_enabled(
                                idle,
                                egui::Button::new(if half {
                                    "Carry on verifying"
                                } else {
                                    "Full verify"
                                }),
                            )
                            .on_hover_text(format!(
                                "Reads every file again and compares it with its fingerprint, to \
                                 find damage. All {} takes a spinning disk roughly {}. You can \
                                 stop and carry on later.",
                                size(d.size),
                                util::duration(d.size as f64 / 150e6)
                            ))
                            .clicked()
                        {
                            todo.push(Todo::Start(Kind::Check, d.id));
                        }
                    }
                    if !labelled
                        && d.role == Role::Backup
                        && !v.disk.is_empty()
                        && ui
                            .add_enabled(idle, egui::Button::new("Label this disk…"))
                            .on_hover_text(
                                "Writes a small file on the disk that says which one it is. Its \
                                 copies only count towards a delete once it has one.",
                            )
                            .clicked()
                    {
                        todo.push(Todo::Label(v.clone(), Some(d.name.clone())));
                    }
                    if !labelled && d.is_scanned() && d.hashed < d.size {
                        let left = d.size - d.hashed;
                        if ui
                            .add_enabled(idle, egui::Button::new("Hash every file"))
                            .on_hover_text(format!(
                                "Reads all {} to record exactly what each file contains. A \
                                 spinning disk needs roughly {} for this. You can stop and carry \
                                 on later.",
                                size(left),
                                util::duration(left as f64 / 150e6)
                            ))
                            .clicked()
                        {
                            todo.push(Todo::Start(Kind::Fingerprint, d.id));
                        }
                    }
                    if ui
                        .add_enabled(
                            idle,
                            egui::Button::new(if d.is_scanned() {
                                "Scan again"
                            } else {
                                "Index"
                            }),
                        )
                        .clicked()
                    {
                        todo.push(Todo::Start(Kind::Scan, d.id));
                    }
                }
                if d.problems > 0
                    && self.cat.is_sick(d.id).unwrap_or(false)
                    && ui.button(RichText::new("Fix it…").color(BAD)).clicked()
                {
                    todo.push(Todo::Work(Do::Fix(d.id)));
                }
                if d.is_scanned() && ui.button("Report").clicked() {
                    todo.push(Todo::Report(d.id));
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let mut parts: Vec<(String, Color32)> = Vec::new();
            if d.is_scanned() {
                parts.push((size(d.size), theme::TEXT));
                parts.push((plural(d.files, "file", "files"), theme::TEXT));
                if d.total > 0 {
                    parts.push((format!("{} free of {}", size(d.free), size(d.total)), DIM));
                }
                parts.push((format!("scanned {}", date_time(d.scanned)), DIM));
                if d.role != Role::Backup {
                    parts.push((d.role.label().to_lowercase(), DIM));
                }
                if !d.label_id.is_empty() && d.size > 0 {
                    let f = d.checked as f64 / d.size as f64;
                    parts.push(if f >= 1.0 {
                        ("all verified".into(), GOOD)
                    } else {
                        (format!("{:.0}% verified", (f * 100.0).min(99.0)), DIM)
                    });
                }
                parts.push(match d.fingerprinted() {
                    f if !d.label_id.is_empty() && f >= 1.0 => (String::new(), DIM),
                    f if d.size > 0 && f >= 1.0 => ("all fingerprinted".into(), GOOD),
                    f if f > 0.0 => (format!("{:.0}% fingerprinted", (f * 100.0).min(99.0)), DIM),
                    _ => ("not fingerprinted".into(), DIM),
                });
                if d.problems > 0 {
                    parts.push((plural(d.problems, "problem", "problems"), WARN));
                }
            } else {
                parts.push(("Not scanned".into(), WARN));
                parts.push((
                    format!("{} from your list", plural(d.listed, "folder", "folders")),
                    DIM,
                ));
            }
            if !d.location.is_empty() {
                parts.push((format!("kept in: {}", d.location), DIM));
            }
            parts.retain(|(t, _)| !t.is_empty());
            for (i, (t, c)) in parts.into_iter().enumerate() {
                if i > 0 {
                    ui.label(RichText::new(",  ").color(DIM));
                }
                ui.label(RichText::new(t).color(c));
            }
        });
        if !d.notes.is_empty() {
            ui.label(RichText::new(&d.notes).color(DIM));
        }
        ui.add_space(8.0);

        if !d.is_scanned() {
            ui.separator();
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Only folder names are known. Plug in this drive and press Index to see what's \
                     inside them.",
                )
                .color(DIM),
            );
            ui.add_space(6.0);
            let names = self.listed.clone();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show_rows(ui, ROW, names.len(), |ui, range| {
                    for i in range {
                        ui.horizontal(|ui| {
                            ui.set_height(ROW - 6.0);
                            icon(ui, DIR, DIM);
                            ui.label(&names[i]);
                        });
                    }
                });
            return;
        }

        // Where we are.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui
                .add(egui::Link::new(RichText::new(&d.name).color(
                    if self.crumbs.is_empty() {
                        theme::TEXT
                    } else {
                        ACCENT
                    },
                )))
                .clicked()
            {
                todo.push(Todo::Open(d.id, None, None));
            }
            let last = self.crumbs.len();
            for (i, c) in self.crumbs.iter().enumerate() {
                ui.label(RichText::new("/").color(DIM));
                let here = i + 1 == last;
                let t = RichText::new(&c.name).color(if here { theme::TEXT } else { ACCENT });
                if ui.add(egui::Link::new(t)).clicked() && !here {
                    todo.push(Todo::Open(d.id, Some(c.id), None));
                }
            }
        });
        ui.add_space(4.0);

        let picked = self
            .rows
            .iter()
            .find(|e| Some(e.id) == self.selected)
            .cloned();
        if let Some(e) = &picked {
            egui::Panel::right("details")
                .default_size(300.0)
                .size_range(240.0..=460.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin {
                    left: 14,
                    right: 4,
                    top: 6,
                    bottom: 6,
                }))
                .show(ui, |ui| self.details(ui, &d, e, vol.as_ref(), todo));
        }
        self.entry_table(ui, &d, todo);
        self.keys(ui, &d, todo);
    }

    /// A check that was stopped part way.
    fn half_checked(&self, d: &Drive) -> bool {
        d.checked > 0
            && self
                .cat
                .checked_since(d.id, d.check_from)
                .is_ok_and(|(some, all)| some && !all)
    }

    fn keys(&mut self, ui: &mut Ui, d: &Drive, todo: &mut Vec<Todo>) {
        if ui.ctx().memory(|m| m.focused().is_some()) || self.dialog.is_some() {
            return;
        }
        let at = self
            .selected
            .and_then(|s| self.rows.iter().position(|e| e.id == s));
        let (up, down, enter, back) = ui.input(|i| {
            (
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::Enter) || i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::Backspace) || i.key_pressed(Key::ArrowLeft),
            )
        });
        if (up || down) && !self.rows.is_empty() {
            let n = match at {
                Some(a) if down => (a + 1).min(self.rows.len() - 1),
                Some(a) => a.saturating_sub(1),
                None => 0,
            };
            let id = self.rows[n].id;
            self.select(Some(id));
            self.scroll_to = Some(n);
        }
        if enter {
            if let Some(e) = at.map(|a| &self.rows[a]).filter(|e| e.kind == DIR) {
                todo.push(Todo::Open(d.id, Some(e.id), None));
            }
        }
        if back {
            if let Some(here) = self.crumbs.last() {
                todo.push(Todo::Open(d.id, here.parent, Some(here.id)));
            }
        }
    }

    fn entry_table(&mut self, ui: &mut Ui, d: &Drive, todo: &mut Vec<Todo>) {
        if self.rows.is_empty() {
            empty(ui, "This folder is empty", "");
            return;
        }
        let mut pick = None;
        let mut tb = TableBuilder::new(ui)
            .id_salt("entries")
            .striped(true)
            .sense(Sense::click())
            .auto_shrink([false, false])
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::remainder().at_least(220.0).clip(true))
            .column(Column::exact(96.0))
            .column(Column::exact(96.0))
            .column(Column::exact(100.0))
            .column(Column::exact(114.0));
        if let Some(r) = self.scroll_to.take() {
            tb = tb.scroll_to_row(r, None);
        }
        tb.header(26.0, |mut h| {
            h.col(|ui| head(ui, "Name", false));
            h.col(|ui| head(ui, "Size", true));
            h.col(|ui| head(ui, "Files", true));
            h.col(|ui| head(ui, "Newest file", true));
            h.col(|ui| {
                ui.set_max_width(ui.available_width() - 10.0);
                head(ui, "Copies", true)
            });
        })
        .body(|body| {
            body.rows(ROW, self.rows.len(), |mut row| {
                let e = &self.rows[row.index()];
                row.set_selected(self.selected == Some(e.id));
                row.col(|ui| {
                    ui.add_space(4.0);
                    icon(ui, e.kind, if e.incomplete { WARN } else { ACCENT });
                    ui.add(egui::Label::new(&e.name).truncate());
                });
                row.col(|ui| {
                    right(
                        ui,
                        &if e.kind == LINK {
                            String::new()
                        } else {
                            size(e.size)
                        },
                        theme::TEXT,
                    )
                });
                row.col(|ui| {
                    let t = match e.kind {
                        DIR | SEQUENCE => count(e.files),
                        _ => String::new(),
                    };
                    right(ui, &t, DIM)
                });
                row.col(|ui| right(ui, &date(e.mtime), DIM));
                row.col(|ui| {
                    let (t, c) = match self.copies.get(&e.id) {
                        Some(0) => ("Not backed up".into(), DIM),
                        Some(1) => ("1 copy".into(), theme::TEXT),
                        Some(n) => (format!("{n} copies"), GOOD),
                        None if e.size == 0 => (String::new(), DIM),
                        None => ("Not verified".into(), DIM),
                    };
                    ui.set_max_width(ui.available_width() - 10.0);
                    right(ui, &t, c)
                });
                let r = row.response();
                if r.double_clicked() && e.kind == DIR {
                    todo.push(Todo::Open(d.id, Some(e.id), None));
                } else if r.clicked() {
                    pick = Some(e.id);
                }
            });
        });
        if let Some(id) = pick {
            self.select(Some(id));
        }
    }

    fn details(
        &self,
        ui: &mut Ui,
        d: &Drive,
        e: &Entry,
        vol: Option<&Volume>,
        todo: &mut Vec<Todo>,
    ) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(&e.name).font(FontId::new(16.0, theme::strong())),
                    )
                    .wrap(),
                );
                let what = match e.kind {
                    DIR => "Folder".to_string(),
                    SEQUENCE => {
                        let mut t =
                            format!("Image sequence, {}", plural(e.files, "frame", "frames"));
                        if let Some(s) = &e.seq {
                            let missing = (s.last - s.first + 1).saturating_sub(e.files);
                            if missing > 0 {
                                t += &format!(", {} missing", count(missing));
                            }
                        }
                        t
                    }
                    LINK => "Shortcut".into(),
                    _ => "File".into(),
                };
                ui.label(RichText::new(what).color(DIM));
                ui.add_space(8.0);
                egui::Grid::new("facts")
                    .num_columns(2)
                    .spacing([14.0, 5.0])
                    .show(ui, |ui| {
                        let mut row = |k: &str, v: String| {
                            ui.label(RichText::new(k).color(DIM));
                            ui.add(egui::Label::new(v).wrap());
                            ui.end_row();
                        };
                        row("Size", size(e.size));
                        if e.kind == DIR {
                            row("Files", count(e.files));
                        }
                        row(
                            if e.kind == DIR {
                                "Newest file"
                            } else {
                                "Modified"
                            },
                            date_time(e.mtime),
                        );
                        row("Drive", d.name.clone());
                        if e.checked > 0 {
                            row("Last verified", date_time(e.checked));
                        }
                        if let Some(h) = e.hash.filter(|_| e.size > 0) {
                            let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
                            row("Hash", format!("{}…", &hex[..12]));
                        }
                    });
                if e.incomplete {
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Part of this folder couldn't be read, so its size may be short.",
                            )
                            .color(WARN),
                        )
                        .wrap(),
                    );
                }
                ui.add_space(8.0);
                let rel = join(
                    &self
                        .crumbs
                        .iter()
                        .map(|c| c.name.as_str())
                        .collect::<Vec<_>>()
                        .join("/"),
                    &e.name,
                );
                ui.horizontal_wrapped(|ui| {
                    if e.kind == DIR && ui.button("Open").clicked() {
                        todo.push(Todo::Open(d.id, Some(e.id), None));
                    }
                    if ui.button("Copy path").clicked() {
                        todo.push(Todo::Copy(match vol {
                            Some(v) => v.mount.join(&rel).display().to_string(),
                            None => format!("{}/{rel}", d.name),
                        }));
                    }
                    if let Some(v) = vol.filter(|_| e.kind != LINK && e.kind != SEQUENCE) {
                        if ui
                            .button("Back up…")
                            .on_hover_text("Copy this to other backup drives")
                            .clicked()
                        {
                            todo.push(Todo::Work(Do::AddSource(v.mount.join(&rel))));
                        }
                        if ui
                            .button("Delete…")
                            .on_hover_text("See whether this can safely be deleted")
                            .clicked()
                        {
                            todo.push(Todo::Work(Do::MakeSpace(vec![v.mount.join(&rel)])));
                        }
                    }
                    if let Some(v) = vol {
                        let t = if cfg!(target_os = "macos") {
                            "Show in Finder"
                        } else {
                            "Show in File Explorer"
                        };
                        if ui.button(t).clicked() {
                            let mut p = v.mount.join(&rel);
                            if let (SEQUENCE, Some(s)) = (e.kind, &e.seq) {
                                if let Some(n) = s.frame_name(&e.name, s.first) {
                                    p.set_file_name(n);
                                }
                            }
                            todo.push(Todo::Reveal(p));
                        }
                    }
                });
                ui.add_space(14.0);
                ui.label(RichText::new("Also on").family(theme::strong()));
                if self.elsewhere.is_empty() {
                    ui.label(
                        RichText::new(if e.size == 0 {
                            "Nothing to compare"
                        } else {
                            "Nowhere else in the index"
                        })
                        .color(DIM),
                    );
                }
                for (f, sure) in &self.elsewhere {
                    ui.add_space(4.0);
                    place(ui, f, *sure, todo);
                }
            });
    }

    // ----- duplicates -----------------------------------------------------------------------

    fn duplicates_view(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        ui.add_space(12.0);
        let Some(all) = &self.duplicates else {
            working(ui, "Comparing files on every drive");
            return;
        };
        let sum = |sure: bool| -> (u64, u64) {
            all.iter()
                .filter(|d| d.confirmed == sure)
                .fold((0, 0), |a, d| (a.0 + 1, a.1 + d.wasted))
        };
        let (n1, b1) = sum(true);
        let (n2, b2) = sum(false);
        ui.horizontal(|ui| {
            ui.heading("Duplicates");
            ui.label(
                RichText::new(format!(
                    "{} confirmed, using {} extra.  {} likely, using {}.",
                    count(n1),
                    size(b1),
                    count(n2),
                    size(b2)
                ))
                .color(DIM),
            );
        });
        ui.label(
            RichText::new(
                "The A and B disks of a pair are a backup, so they aren't listed. Likely means the \
                 name and size match but the contents haven't been compared: fingerprint both \
                 drives to be sure. Files under 1 MB are left out.",
            )
            .small()
            .color(DIM),
        );
        ui.add_space(8.0);
        if all.is_empty() {
            empty(ui, "No duplicates found", "");
            return;
        }
        let mut toggle = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (i, d) in all.iter().enumerate().take(2000) {
                    let open = self.open_group == Some(i);
                    if duplicate_row(ui, d, open).clicked() {
                        toggle = Some(if open { None } else { Some(i) });
                    }
                    if open {
                        egui::Frame::new()
                            .inner_margin(egui::Margin {
                                left: 34,
                                right: 8,
                                top: 4,
                                bottom: 10,
                            })
                            .show(ui, |ui| {
                                for f in &d.places {
                                    place(ui, f, true, todo);
                                }
                            });
                    }
                }
            });
        if let Some(t) = toggle {
            self.open_group = t;
        }
    }

    // ----- search ---------------------------------------------------------------------------

    // ----- dialogs --------------------------------------------------------------------------

    fn dialogs(&mut self, ctx: &egui::Context, todo: &mut Vec<Todo>) {
        let Some(mut dlg) = self.dialog.take() else {
            return;
        };
        let mut keep = true;
        let r = egui::Modal::new(egui::Id::unique("dialog"))
            .frame(egui::Frame::popup(&ctx.global_style()).inner_margin(18))
            .show(ctx, |ui| {
            ui.set_width(match dlg {
                Dialog::Report { .. } | Dialog::List(_) => 640.0,
                _ => 440.0,
            });
            ui.spacing_mut().item_spacing.y = 8.0;
            match &mut dlg {
                Dialog::Index {
                    vol,
                    choices,
                    name,
                    shared_id,
                    label,
                    role,
                    error,
                } => {
                    ui.heading("Index this drive");
                    ui.label(
                        RichText::new(if vol.total > 0 {
                            format!("{}, {}, {}", vol.label, size(vol.total), vol.mount.display())
                        } else {
                            vol.mount.display().to_string()
                        })
                        .color(DIM),
                    );
                    if *shared_id {
                        wrap(
                            ui,
                            "This disk was indexed before. A clone looks identical to the computer, \
                             so check the label on the disk and choose which one this is.",
                            theme::TEXT,
                        );
                        for c in choices.iter() {
                            ui.radio_value(name, c.clone(), c);
                        }
                    } else {
                        wrap(ui, "Use the name written on the disk. End it with A or B if it's one of a pair.", theme::TEXT);
                    }
                    ui.add(
                        egui::TextEdit::singleline(name)
                            .margin(egui::Margin::symmetric(9, 6))
                            .desired_width(f32::INFINITY),
                    );
                    if !vol.id.starts_with("folder:") && !vol.system {
                        ui.horizontal(|ui| {
                            ui.label("This drive is for");
                            pick_role(ui, role);
                        });
                    }
                    if *role == Role::Backup && vol.label_id.is_empty() && !vol.disk.is_empty() {
                        ui.checkbox(label, "Also label this disk").on_hover_text(
                            "DITTO needs a label on every backup drive before its copies count \
                             towards a delete. You can do this later.",
                        );
                    }
                    wrap(
                        ui,
                        if *label {
                            "DITTO writes one small file, in a folder called _ditto. Nothing else \
                             on the drive is changed."
                        } else {
                            "DITTO only reads the drive. Nothing on it is changed."
                        },
                        DIM,
                    );
                    if !error.is_empty() {
                        wrap(ui, error, BAD);
                    }
                    ui.horizontal(|ui| {
                        if primary(ui, "Start indexing", !name.trim().is_empty()).clicked() {
                            // Set first, so nothing on a work drive ever counts as a copy.
                            if let Ok(id) = self.cat.ensure_drive(name) {
                                let _ = self.cat.set_role(id, *role);
                            }
                            let done = if *label && *role == Role::Backup {
                                self.label_disk(vol, name, false)
                            } else {
                                self.start_named(Kind::Scan, name, vol.clone());
                                Ok(())
                            };
                            match done {
                                Ok(()) => keep = false,
                                Err(e) => *error = format!("{e:#}"),
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Label {
                    vol,
                    name,
                    now,
                    error,
                } => {
                    ui.heading("Label this disk");
                    ui.label(
                        RichText::new(format!(
                            "{}, {}, {}",
                            vol.label,
                            size(vol.total),
                            vol.mount.display()
                        ))
                        .color(DIM),
                    );
                    wrap(
                        ui,
                        "Use the name written on the disk itself, ending in A or B for a pair. \
                         DITTO saves it in one small file, in a folder called _ditto. Nothing else \
                         on the disk is changed.",
                        theme::TEXT,
                    );
                    if !now.is_empty() {
                        wrap(
                            ui,
                            &format!(
                                "This disk is already labelled {now}. Only change it if this is \
                                 really another disk, such as a clone. The checks made on {now} \
                                 are then cleared, and it has to be checked again."
                            ),
                            WARN,
                        );
                    }
                    ui.add(
                        egui::TextEdit::singleline(name)
                            .hint_text("Backup19 A")
                            .margin(egui::Margin::symmetric(9, 6))
                            .desired_width(f32::INFINITY),
                    );
                    if !error.is_empty() {
                        wrap(ui, error, BAD);
                    }
                    ui.horizontal(|ui| {
                        let t = if now.is_empty() {
                            "Save label"
                        } else {
                            "Replace label"
                        };
                        if primary(ui, t, !name.trim().is_empty()).clicked() {
                            match self.label_disk(vol, name, !now.is_empty()) {
                                Ok(()) => keep = false,
                                Err(e) => *error = format!("{e:#}"),
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Erase(ids) => keep = self.erase_dialog(ui, ids, todo),
                Dialog::Clear(files, bytes, compared) => {
                    keep = self.clear_dialog(ui, *files, *bytes, *compared, todo)
                }
                Dialog::Relinked(r) => {
                    let bad = r.offline.len() + r.elsewhere.len();
                    ui.heading(if bad == 0 {
                        "Every clip is online"
                    } else {
                        "Some clips need a look"
                    });
                    wrap(
                        ui,
                        &format!(
                            "\"{}\" is open in Resolve now. It's a copy, and your own project \
                             wasn't changed. {} looked at.",
                            r.project,
                            plural(r.clips, "clip", "clips")
                        ),
                        theme::TEXT,
                    );
                    egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        for (t, v) in [
                            ("Offline", &r.offline),
                            ("Online, but from another folder", &r.elsewhere),
                        ] {
                            if !v.is_empty() {
                                section(ui, t, v.len());
                                for p in v.iter().take(200) {
                                    wrap(ui, p, WARN);
                                }
                            }
                        }
                    });
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                }
                Dialog::Key(private, public) => {
                    ui.heading("Your signing key");
                    wrap(
                        ui,
                        "Two steps, once. DITTO doesn't keep this key, so do both before you close \
                         this window.",
                        theme::TEXT,
                    );
                    wrap(
                        ui,
                        "1. Copy the private key and paste it into GitHub as a secret called \
                         DITTO_SIGNING_KEY. Never send it to anyone, and don't paste it in a chat.",
                        theme::TEXT,
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Copy the private key").clicked() {
                            ui.ctx().copy_text(private.clone());
                        }
                        if ui.button("Open GitHub's secrets page").clicked() {
                            let _ = open::that(format!(
                                "https://github.com/{}/settings/secrets/actions/new",
                                update::REPO
                            ));
                        }
                    });
                    wrap(
                        ui,
                        "2. Copy the public key and give it to Claude to build into the next \
                         version. This one is safe to share.",
                        theme::TEXT,
                    );
                    if ui.button("Copy the public key").clicked() {
                        ui.ctx().copy_text(public.clone());
                    }
                    ui.add_space(6.0);
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                }
                Dialog::Quit => {
                    ui.heading("Something is still running");
                    wrap(
                        ui,
                        "Closing DITTO stops it. Finished files are kept, and nothing half-copied \
                         is left behind.",
                        theme::TEXT,
                    );
                    ui.horizontal(|ui| {
                        if primary(ui, "Keep it running", true).clicked() {
                            keep = false;
                        }
                        if ui.button("Stop and close").clicked() {
                            for j in &self.jobs {
                                j.stop();
                            }
                            self.quitting = true;
                            keep = false;
                        }
                    });
                }
                Dialog::Which { vol, choices, kind } => {
                    ui.heading("Which disk is plugged in?");
                    wrap(
                        ui,
                        "These disks look identical to the computer, because one is a clone of the \
                         other. Check the label on the disk.",
                        theme::TEXT,
                    );
                    for n in choices.iter() {
                        if ui.button(n).clicked() {
                            self.start_named(*kind, n, vol.clone());
                            keep = false;
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                }
                Dialog::Edit {
                    id,
                    name,
                    location,
                    notes,
                    role,
                    error,
                } => {
                    ui.heading("Edit drive");
                    for (label, v, hint) in [
                        ("Name", &mut *name, ""),
                        ("Where it's kept", &mut *location, "For example: office shelf 2"),
                        ("Notes", &mut *notes, ""),
                    ] {
                        ui.label(RichText::new(label).color(DIM));
                        ui.add(
                            egui::TextEdit::singleline(v)
                                .hint_text(hint)
                                .margin(egui::Margin::symmetric(9, 6))
                                .desired_width(f32::INFINITY),
                        );
                    }
                    ui.label(RichText::new("What it's for").color(DIM));
                    pick_role(ui, role);
                    ui.label(
                        RichText::new("Only backup drives count towards 2 copies.")
                            .small()
                            .color(DIM),
                    );
                    let vol = self.plugged().into_iter().find(|(d, _)| d == id);
                    if let Some((_, v)) = vol.filter(|(_, v)| !v.disk.is_empty()) {
                        if ui.button("Label this disk…").clicked() {
                            todo.push(Todo::Label(v, None));
                            keep = false;
                        }
                    }
                    if !error.is_empty() {
                        wrap(ui, error, BAD);
                    }
                    ui.horizontal(|ui| {
                        if primary(ui, "Save", true).clicked() {
                            let r = self
                                .cat
                                .edit_drive(*id, name, location, notes)
                                .and_then(|_| self.cat.set_role(*id, *role));
                            match r {
                                Ok(()) => {
                                    keep = false;
                                    self.reload();
                                }
                                Err(e) => *error = e.to_string(),
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let busy = self.jobs.iter().any(|j| j.drive == *id);
                            if ui
                                .add_enabled(!busy, egui::Button::new("Remove from index…"))
                                .clicked()
                            {
                                todo.push(Todo::Dialog(Dialog::Forget(*id, name.clone())));
                                keep = false;
                            }
                        });
                    });
                }
                Dialog::Forget(id, name) => {
                    ui.heading(format!("Remove {name} from the index?"));
                    wrap(
                        ui,
                        "DITTO forgets what's on this drive, including its fingerprints. The disk \
                         itself isn't touched, and you can index it again.",
                        theme::TEXT,
                    );
                    ui.horizontal(|ui| {
                        if ui.button(RichText::new("Remove from index").color(BAD)).clicked() {
                            if let Err(e) = self.cat.forget_drive(*id) {
                                self.fail(e);
                            }
                            self.drive = None;
                            self.reload();
                            if let Some(d) = self.drives.first().map(|d| d.id) {
                                self.open(d, None, None);
                            }
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::List(list) => {
                    ui.heading("Import this list?");
                    let total: usize = list.iter().map(|d| d.folders.len()).sum();
                    wrap(
                        ui,
                        &format!(
                            "{} and {}. They're searchable straight away and show as Not scanned \
                             until you index each drive.",
                            plural(list.len() as u64, "drive", "drives"),
                            plural(total as u64, "folder name", "folder names")
                        ),
                        theme::TEXT,
                    );
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        egui::Grid::new("list")
                            .num_columns(3)
                            .spacing([24.0, 6.0])
                            .striped(true)
                            .show(ui, |ui| {
                                for t in ["In your list", "Name in DITTO", "Folders"] {
                                    ui.label(RichText::new(t).small().color(DIM));
                                }
                                ui.end_row();
                                for d in list.iter_mut() {
                                    ui.label(&d.heading);
                                    ui.add_sized([240.0, 26.0], egui::TextEdit::singleline(&mut d.name));
                                    ui.label(count(d.folders.len() as u64));
                                    ui.end_row();
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        if primary(ui, "Import", true).clicked() {
                            match self.cat.import_list(list) {
                                Ok(()) => {
                                    self.reload();
                                    if self.drive.is_none() {
                                        if let Some(d) = self.drives.first().map(|d| d.id) {
                                            self.open(d, None, None);
                                        }
                                    }
                                    self.say(format!(
                                        "Imported {} folder names",
                                        count(total as u64)
                                    ));
                                }
                                Err(e) => self.fail(e),
                            }
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Report {
                    title,
                    changes,
                    problems,
                    not_found,
                } => {
                    ui.heading(title.as_str());
                    egui::ScrollArea::vertical()
                        .max_height(460.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            section(ui, "Couldn't be read", problems.len());
                            for (p, m) in problems.iter() {
                                wrap(ui, &format!("{p}: {m}"), WARN);
                            }
                            section(ui, "On your old list, but not found on the drive", not_found.len());
                            for n in not_found.iter() {
                                wrap(ui, n, theme::TEXT);
                            }
                            section(ui, "Changes since the scan before", changes.len());
                            for (what, p, s) in changes.iter() {
                                let c = match what.as_str() {
                                    "missing" => BAD,
                                    "changed" => WARN,
                                    _ => GOOD,
                                };
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [62.0, 18.0],
                                        egui::Label::new(RichText::new(what.as_str()).color(c)),
                                    );
                                    ui.add(egui::Label::new(format!("{p}  ({})", size(*s))).truncate());
                                });
                            }
                        });
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                }
                Dialog::Update => {
                    let Some(rel) = self.release.clone() else {
                        keep = false;
                        return;
                    };
                    ui.heading(format!("DITTO {}", rel.version));
                    ui.label(
                        RichText::new(format!("You have {}", update::CURRENT_VERSION)).color(DIM),
                    );
                    if important(&rel) {
                        wrap(ui, "This is an important update.", WARN);
                    }
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        wrap(ui, rel.notes.replace("[important]", "").replace("**", "").trim(), theme::TEXT);
                    });
                    if !self.update_note.is_empty() {
                        wrap(ui, &self.update_note, DIM);
                    }
                    if let Some((p, _)) = &self.updating {
                        ui.add(egui::ProgressBar::new(*p.lock().unwrap()).fill(ACCENT));
                    } else if !self.jobs.is_empty() {
                        wrap(
                            ui,
                            "A drive is being read. You can update when that finishes.",
                            WARN,
                        );
                    }
                    let ready = self.updating.is_none() && self.jobs.is_empty();
                    ui.horizontal(|ui| {
                        if rel.asset.is_some() {
                            if primary(ui, "Install and restart", ready).clicked() {
                                self.install_update();
                            }
                        } else if ui.button("Open the download page").clicked() {
                            let _ = open::that(&rel.page);
                        }
                        if !important(&rel) && ui.button("Skip this version").clicked() {
                            self.prefs.skipped_version = Some(rel.version.clone());
                            self.prefs.save();
                            self.release = None;
                            keep = false;
                        }
                        if ui.button("Later").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Settings => {
                    ui.heading("Settings");
                    ui.label(format!("DITTO {}", update::CURRENT_VERSION));
                    ui.horizontal(|ui| {
                        if ui.button("Check for updates").clicked() {
                            self.check_update(true);
                        }
                        ui.label(RichText::new(&self.update_note).color(DIM));
                    });
                    if ui
                        .checkbox(&mut self.prefs.auto_check, "Check for updates when DITTO opens")
                        .changed()
                    {
                        self.prefs.save();
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new("Your index is stored here").color(DIM));
                    wrap(ui, &self.cat.path().display().to_string(), theme::TEXT);
                    ui.horizontal(|ui| {
                        if ui.button("Show the folder").clicked() {
                            if let Some(d) = self.cat.path().parent() {
                                let _ = open::that(d);
                            }
                        }
                        if ui.button("Back up the index now").clicked() {
                            match self.cat.backup() {
                                Ok(p) => self.say(format!("Saved {}", p.display())),
                                Err(e) => self.fail(e),
                            }
                            keep = false;
                        }
                    });
                    ui.add_space(8.0);
                    ui.label(RichText::new("Claude").family(theme::strong()));
                    wrap(
                        ui,
                        "Lets the Claude desktop app search this index, explain why something is \
                         locked and suggest lists. It can't copy, move or delete anything.",
                        DIM,
                    );
                    ui.horizontal(|ui| {
                        if let Some(c) = ditto::mcp::claude_config() {
                            if ui.button("Add DITTO to Claude").clicked() {
                                match ditto::mcp::add_to(&c) {
                                    Ok(()) => self.say(
                                        "Added. Quit Claude completely and open it again to use it.",
                                    ),
                                    Err(e) => self.fail(format!("{e:#}")),
                                }
                                keep = false;
                            }
                        }
                        if ui.button("Copy the setup").clicked() {
                            ui.ctx().copy_text(ditto::mcp::setup_text());
                            self.say("Copied. Paste it into Claude's configuration file.");
                        }
                    });
                    ui.add_space(8.0);
                    ui.label(RichText::new("Signed updates").family(theme::strong()));
                    if ditto::signing::TRUSTED.trim().is_empty() {
                        wrap(
                            ui,
                            "Updates are checked for damage, but not signed yet. A signing key \
                             makes DITTO refuse any update you didn't make.",
                            DIM,
                        );
                        if ui.button("Make a signing key…").clicked() {
                            let (a, b) = ditto::signing::new_pair();
                            todo.push(Todo::Dialog(Dialog::Key(a, b)));
                            keep = false;
                        }
                    } else {
                        wrap(ui, "On. DITTO only installs updates signed with your key.", DIM);
                    }
                    ui.add_space(6.0);
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                }
            }
        });
        if r.should_close() && self.updating.is_none() {
            keep = false;
        }
        if keep && self.dialog.is_none() {
            self.dialog = Some(dlg);
        }
    }

    fn act(&mut self, todo: Vec<Todo>) {
        for t in todo {
            match t {
                Todo::Open(d, f, s) => {
                    self.view = View::Drives;
                    self.open(d, f, s);
                }
                Todo::Index(v) => self.ask_index(v),
                Todo::Start(k, d) => {
                    // A drive that shares its ID with a clone needs its label checked.
                    self.request(k, d)
                }
                Todo::Copy(s) => {
                    self.ctx.copy_text(s);
                    self.say("Path copied");
                }
                Todo::Reveal(p) => reveal(&p),
                Todo::Dialog(d) => self.dialog = Some(d),
                Todo::Report(d) => {
                    let name = self
                        .drives
                        .iter()
                        .find(|x| x.id == d)
                        .map(|x| x.name.clone())
                        .unwrap_or_default();
                    self.dialog = Some(Dialog::Report {
                        title: format!("Report for {name}"),
                        changes: self.cat.last_changes(d).unwrap_or_default(),
                        problems: self.cat.problems(d).unwrap_or_default(),
                        not_found: self.cat.listed_not_found(d).unwrap_or_default(),
                    });
                }
                Todo::Work(d) => self.do_work(d),
                Todo::Show(v) => self.show(v),
                Todo::Say(t) => self.say(t),
                Todo::Label(vol, name) => {
                    let on = ditto::disk::read_label(&vol.mount);
                    let guess = name.or_else(|| self.could_be(&vol).into_iter().next());
                    let now = on.map(|l| l.name).unwrap_or_default();
                    self.dialog = Some(Dialog::Label {
                        name: guess
                            .filter(|_| now.is_empty())
                            .or_else(|| util::other_of_pair(&now))
                            .unwrap_or_else(|| vol.label.clone()),
                        vol,
                        now,
                        error: String::new(),
                    });
                }
                Todo::ChooseFolder => {
                    if let Some(p) = rfd::FileDialog::new()
                        .set_title("Choose a folder to index")
                        .pick_folder()
                    {
                        let v = self
                            .mounted()
                            .into_iter()
                            .find(|v| v.mount == p)
                            .unwrap_or_else(|| volumes::folder(&p));
                        self.ask_index(v);
                    }
                }
                Todo::ChooseList => {
                    if let Some(p) = rfd::FileDialog::new()
                        .set_title("Choose your backup list")
                        .add_filter("Spreadsheets", &["csv", "tsv", "xlsx", "xls", "ods"])
                        .pick_file()
                    {
                        match sheet::read(&p) {
                            Ok(l) => self.dialog = Some(Dialog::List(l)),
                            Err(e) => self.fail(format!("{e:#}")),
                        }
                    }
                }
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.receive();
        self.finish_jobs();
        let mut todo = Vec::new();
        let bar = egui::Frame::new()
            .fill(PANEL)
            .inner_margin(egui::Margin::symmetric(12, 0));
        egui::Panel::top("top")
            .frame(bar)
            .show(ui, |ui| self.top_bar(ui));
        if let Some(r) = self.release.clone().filter(important) {
            egui::Panel::top("important")
                .frame(
                    egui::Frame::new()
                        .fill(Color32::from_rgb(70, 52, 24))
                        .inner_margin(8),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(format!(
                            "Important update: DITTO {} is ready to install.",
                            r.version
                        ));
                        if ui.button("See what's new").clicked() {
                            self.dialog = Some(Dialog::Update);
                        }
                    });
                });
        }
        egui::Panel::bottom("bottom")
            .frame(bar)
            .show(ui, |ui| self.bottom_bar(ui));
        if matches!(self.view, View::Drives | View::Index) {
            egui::Panel::left("drives")
                .default_size(272.0)
                .size_range(210.0..=440.0)
                .frame(
                    egui::Frame::new()
                        .fill(PANEL)
                        .inner_margin(egui::Margin::symmetric(10, 0)),
                )
                .show(ui, |ui| self.drive_list(ui, &mut todo));
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::symmetric(18, 0)),
            )
            .show(ui, |ui| match self.view {
                View::Backup => self.backup_page(ui, &mut todo),
                View::Index => self.index_page(ui, &mut todo),
                View::Drives => self.drives_view(ui, &mut todo),
                View::Duplicates => self.duplicates_view(ui, &mut todo),
                View::Space => self.space_page(ui, &mut todo),
                View::Reorganize => self.reorganize_page(ui, &mut todo),
                View::Resolve => self.resolve_page(ui, &mut todo),
            });
        if self.quitting && self.jobs.is_empty() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        } else if !self.jobs.is_empty() && ui.input(|i| i.viewport().close_requested()) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.quitting {
                self.dialog = Some(Dialog::Quit);
            }
        }
        if self.dialog.is_none() {
            self.dropped(ui, &mut todo);
        }
        let ctx = ui.ctx().clone();
        self.drop_hint(&ctx);
        self.dialogs(&ctx, &mut todo);
        self.format_window(&ctx);
        self.online_window(&ctx);
        self.health_window(&ctx);
        self.fix_window(&ctx, &mut todo);
        self.watch_health();
        self.keep_online();
        self.act(todo);
    }
}

// ----- pieces ---------------------------------------------------------------------------------

fn important(r: &Release) -> bool {
    r.notes.to_lowercase().contains("[important]")
}

fn reveal(p: &Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(p).spawn();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", p.display()))
            .spawn();
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    if let Some(d) = p.parent() {
        let _ = open::that(d);
    }
}

fn tab(ui: &mut Ui, text: &str, on: bool) -> egui::Response {
    let font = FontId::new(
        14.5,
        if on {
            theme::strong()
        } else {
            egui::FontFamily::Proportional
        },
    );
    let g = ui
        .painter()
        .layout_no_wrap(text.into(), font, if on { theme::TEXT } else { DIM });
    let (r, resp) = ui.allocate_exact_size(egui::vec2(g.size().x + 20.0, 30.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() && !on {
        ui.painter().rect_filled(r, 4.0, theme::RAISED);
    }
    if on {
        ui.painter().line_segment(
            [
                r.left_bottom() + egui::vec2(10.0, -1.0),
                r.right_bottom() + egui::vec2(-10.0, -1.0),
            ],
            Stroke::new(2.0, ACCENT),
        );
    }
    let at = r.center() - g.size() / 2.0;
    ui.painter().galley(at, g, theme::TEXT);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, text));
    resp
}

fn dot(ui: &mut Ui, c: Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 14.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.0, c);
}

/// Eject: a triangle on a line. True when it's pressed.
fn eject_button(ui: &mut Ui, at: egui::Pos2, id: egui::Id) -> bool {
    let r = Rect::from_center_size(at, egui::vec2(26.0, 22.0));
    let resp = ui
        .interact(r, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Eject, so it's safe to unplug");
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Eject"));
    let c = if resp.hovered() {
        ui.painter().rect_filled(r, 4.0, theme::HOVER);
        theme::TEXT
    } else {
        DIM
    };
    let v = |x: f32, y: f32| at + egui::vec2(x, y);
    ui.painter().add(egui::Shape::convex_polygon(
        vec![v(-5.5, 1.0), v(0.0, -5.5), v(5.5, 1.0)],
        c,
        Stroke::NONE,
    ));
    ui.painter()
        .line_segment([v(-5.5, 4.5), v(5.5, 4.5)], Stroke::new(1.8, c));
    resp.clicked()
}

/// One row for all drives of a backup set. The second answer: the arrow was pressed.
fn set_row(
    ui: &mut Ui,
    name: &str,
    drives: &[&Drive],
    plugged: usize,
    open: bool,
    on: bool,
    ill: bool,
) -> (egui::Response, bool) {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), Sense::click());
    if on {
        ui.painter().rect_filled(r, 4.0, SELECTED);
    } else if resp.hovered() {
        ui.painter().rect_filled(r, 4.0, theme::RAISED);
    }
    let tip = Rect::from_min_size(r.min, egui::vec2(25.0, r.height()));
    let arrow = ui
        .interact(tip, resp.id.with("arrow"), Sense::click())
        .on_hover_text("Show the drives in this set");
    pages::triangle(
        ui,
        Rect::from_center_size(
            egui::pos2(r.left() + 13.0, r.top() + 15.0),
            egui::vec2(12.0, 12.0),
        ),
        open,
    );
    let p = ui.painter().with_clip_rect(r.shrink2(egui::vec2(8.0, 0.0)));
    p.text(
        egui::pos2(r.left() + 26.0, r.top() + 15.0),
        Align2::LEFT_CENTER,
        name,
        FontId::new(14.5, theme::strong()),
        theme::TEXT,
    );
    let small = FontId::new(12.5, egui::FontFamily::Proportional);
    let n = plural(drives.len() as u64, "drive", "drives");
    p.text(
        egui::pos2(r.left() + 26.0, r.top() + 33.0),
        Align2::LEFT_CENTER,
        match plugged {
            0 => n,
            k => format!("{n}, {k} plugged in"),
        },
        small.clone(),
        if plugged > 0 { ACCENT } else { DIM },
    );
    let bad: u64 = drives.iter().map(|d| d.problems).sum();
    if bad > 0 {
        p.text(
            egui::pos2(r.right() - 10.0, r.top() + 15.0),
            Align2::RIGHT_CENTER,
            plural(bad, "problem", "problems"),
            small,
            if ill { BAD } else { WARN },
        );
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    let all: Vec<&str> = drives.iter().map(|d| d.name.as_str()).collect();
    let resp = resp.on_hover_text(format!(
        "{}\nClick to see what's on them together",
        all.join("\n")
    ));
    (resp, arrow.clicked())
}

/// The second answer: Eject was pressed. `ill`: its copies can't be relied on.
#[allow(clippy::too_many_arguments)]
fn drive_row(
    ui: &mut Ui,
    d: &Drive,
    plugged: bool,
    on: bool,
    deep: bool,
    eject: bool,
    ill: bool,
    note: Option<&str>,
) -> (egui::Response, bool) {
    let (mut r, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), Sense::click());
    if deep {
        r.min.x += 18.0;
    }
    let p = ui.painter();
    if on {
        p.rect_filled(r, 4.0, SELECTED);
    } else if resp.hovered() {
        p.rect_filled(r, 4.0, theme::RAISED);
    }
    let c = egui::pos2(r.left() + 13.0, r.top() + 15.0);
    if plugged {
        p.circle_filled(c, 4.0, ACCENT);
    } else {
        p.circle_stroke(c, 3.5, Stroke::new(1.2, DIM));
    }
    let clip = r.shrink2(egui::vec2(8.0, 0.0));
    let p = ui.painter().with_clip_rect(clip);
    p.text(
        egui::pos2(r.left() + 26.0, r.top() + 15.0),
        Align2::LEFT_CENTER,
        &d.name,
        FontId::new(14.5, theme::strong()),
        theme::TEXT,
    );
    let small = FontId::new(12.5, egui::FontFamily::Proportional);
    let sub = if d.is_scanned() {
        format!("{}, {}", size(d.size), plural(d.files, "file", "files"))
    } else {
        format!(
            "Not scanned, {} listed",
            plural(d.listed, "folder", "folders")
        )
    };
    p.text(
        egui::pos2(r.left() + 26.0, r.top() + 33.0),
        Align2::LEFT_CENTER,
        sub,
        small.clone(),
        DIM,
    );
    if d.problems > 0 {
        p.text(
            egui::pos2(r.right() - 10.0, r.top() + 15.0),
            Align2::RIGHT_CENTER,
            plural(d.problems, "problem", "problems"),
            small,
            if ill { BAD } else { WARN },
        );
    } else if d.is_scanned() && d.total > 0 {
        let bar = Rect::from_min_size(
            egui::pos2(r.right() - 58.0, r.top() + 13.0),
            egui::vec2(48.0, 4.0),
        );
        let used = 1.0 - (d.free as f32 / d.total as f32).clamp(0.0, 1.0);
        p.rect_filled(bar, 2.0, LINE);
        let mut b = bar;
        b.set_width(bar.width() * used);
        p.rect_filled(b, 2.0, if used > 0.95 { WARN } else { DIM });
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &d.name));
    let mut tip = if plugged {
        "Plugged in".to_string()
    } else {
        "Gray circle: not plugged in".to_string()
    };
    if let Some(n) = note {
        tip += &format!("\n{n}");
    } else if d.problems > 0 {
        tip +=
            "\nYellow: DITTO couldn't read some of it. Click the drive, then Report, to see what";
    } else if d.total > 0 && d.free as f32 / (d.total as f32) < 0.05 {
        tip += "\nYellow bar: almost full";
    }
    let out = eject
        && eject_button(
            ui,
            egui::pos2(r.right() - 20.0, r.top() + 32.0),
            resp.id.with("eject"),
        );
    (resp.on_hover_text(tip), out)
}

fn duplicate_row(ui: &mut Ui, d: &Duplicate, open: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), Sense::click());
    let fill = if open {
        SELECTED
    } else if resp.hovered() {
        theme::RAISED
    } else {
        PANEL
    };
    ui.painter().rect_filled(r, 4.0, fill);
    let mut c = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(r.shrink2(egui::vec2(10.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    icon(&mut c, d.kind, ACCENT);
    c.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let (t, col) = if d.confirmed {
            ("Confirmed", GOOD)
        } else {
            ("Likely", WARN)
        };
        ui.add_sized([74.0, 20.0], egui::Label::new(RichText::new(t).color(col)));
        ui.add_sized(
            [120.0, 20.0],
            egui::Label::new(format!("{} extra", size(d.wasted))),
        );
        ui.add_sized(
            [80.0, 20.0],
            egui::Label::new(
                RichText::new(plural(d.places.len() as u64, "place", "places")).color(DIM),
            ),
        );
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add(egui::Label::new(&d.name).truncate());
        });
    });
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, &d.name));
    resp
}

/// One location of a file: the drive, then a link to it.
fn place(ui: &mut Ui, f: &Found, sure: bool, todo: &mut Vec<Todo>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(&f.drive_name).family(theme::strong()));
        if !sure {
            ui.label(
                RichText::new("same name and size, not compared")
                    .small()
                    .color(WARN),
            );
        }
    });
    let p = join(&f.folder, &f.entry.name);
    if ui
        .add(
            egui::Label::new(RichText::new(p).color(ACCENT))
                .wrap()
                .sense(Sense::click()),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        todo.push(Todo::Open(f.entry.drive, f.entry.parent, Some(f.entry.id)));
    }
}

fn icon(ui: &mut Ui, kind: u8, c: Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 14.0), Sense::hover());
    let p = ui.painter();
    let s = Stroke::new(1.2, if kind == FILE || kind == LINK { DIM } else { c });
    match kind {
        DIR => {
            let b = Rect::from_min_max(r.min + egui::vec2(1.0, 3.0), r.max - egui::vec2(1.0, 1.0));
            p.rect_filled(b, 2.0, c.gamma_multiply(0.75));
            let t = Rect::from_min_size(r.min + egui::vec2(1.0, 1.0), egui::vec2(6.0, 4.0));
            p.rect_filled(t, 1.5, c.gamma_multiply(0.75));
        }
        SEQUENCE => {
            for i in 0..3 {
                let o = i as f32 * 3.0;
                let b = Rect::from_min_size(
                    r.min + egui::vec2(1.0 + o, 1.0 + o * 0.6),
                    egui::vec2(8.0, 8.0),
                );
                p.rect(b, 1.0, theme::BG, s, StrokeKind::Inside);
            }
        }
        _ => {
            let b = Rect::from_min_size(r.min + egui::vec2(3.0, 0.5), egui::vec2(10.0, 13.0));
            p.rect_stroke(b, 1.5, s, StrokeKind::Inside);
        }
    }
}

fn pick_role(ui: &mut Ui, role: &mut Role) {
    egui::ComboBox::from_id_salt("role")
        .width(180.0)
        .selected_text(role.label())
        .show_ui(ui, |ui| {
            for r in Role::ALL {
                ui.selectable_value(role, r, r.label());
            }
        });
}

fn head(ui: &mut Ui, t: &str, to_right: bool) {
    let t = RichText::new(t).small().color(DIM);
    if to_right {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(t));
    } else {
        ui.add_space(4.0);
        ui.label(t);
    }
}

fn right(ui: &mut Ui, t: &str, c: Color32) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.label(RichText::new(t).color(c))
    });
}

fn wrap(ui: &mut Ui, t: &str, c: Color32) {
    ui.add(egui::Label::new(RichText::new(t).color(c)).wrap());
}

fn section(ui: &mut Ui, t: &str, n: usize) {
    ui.add_space(8.0);
    ui.label(RichText::new(t).family(theme::strong()));
    if n == 0 {
        ui.label(RichText::new("None").color(DIM));
    }
}

fn primary(ui: &mut Ui, t: &str, on: bool) -> egui::Response {
    ui.add_enabled(
        on,
        egui::Button::new(RichText::new(t).color(theme::BG).family(theme::strong())).fill(ACCENT),
    )
}

fn empty(ui: &mut Ui, title: &str, body: &str) {
    ui.add_space(ui.available_height() * 0.3);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(title).font(FontId::new(18.0, theme::strong())));
        if !body.is_empty() {
            ui.set_max_width(440.0);
            ui.add(egui::Label::new(RichText::new(body).color(DIM)).wrap());
        }
    });
}

fn working(ui: &mut Ui, t: &str) {
    ui.add_space(ui.available_height() * 0.3);
    ui.vertical_centered(|ui| {
        ui.spinner();
        ui.label(RichText::new(t).color(DIM));
    });
}
