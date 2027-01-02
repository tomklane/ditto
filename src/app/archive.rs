//! The Reorganize page: one plan for the whole archive.

use super::work::{card, strong, title, Do};
use super::*;
use ditto::arrange::{self, Already, Kind as Is, Left, Plan, Spare, Thing, Why};
use ditto::jobs::Work;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Drives,
    Duplicates,
    Folders,
    One,
}

type Made = Result<(Plan, Vec<Left>), String>;

#[derive(Default)]
pub(super) struct Archive {
    plan: Option<Arc<(Plan, Vec<Left>)>>,
    error: String,
    made: Arc<Mutex<Option<Made>>>,
    making: bool,
    /// The index or a choice changed since the plan was made.
    stale: bool,
    pub tab: Tab,
    find: String,
    small: bool,
    /// All of a long list, not just the start.
    every: bool,
    /// The groups of things that aren't duplicates, and that somebody opened.
    shown: HashSet<Why>,
    by_client: bool,
    /// Sets that show their folders.
    open: std::collections::HashSet<String>,
    edit: Option<Edit>,
    /// Ask before doing this.
    ask: Option<Ask>,
    /// Folders on the Backup page that were looked up: how much is backed up already.
    pub already: HashMap<PathBuf, Seen>,
}

pub(super) struct Seen {
    found: Arc<Mutex<Option<Result<Already, String>>>>,
    pub only_rest: bool,
}

impl Seen {
    pub fn get(&self) -> Option<Already> {
        self.found.lock().unwrap().as_ref()?.as_ref().ok().cloned()
    }
}

struct Edit {
    place: String,
    path: String,
    kind: String,
    name: String,
    client: String,
    date: String,
    inside: bool,
}

#[derive(Clone)]
enum Ask {
    Tidy(i64),
    Undo(i64),
    Clear(i64),
}

impl Archive {
    pub fn stale(&mut self) {
        self.stale = true;
    }
}

fn kind_name(k: &Is) -> String {
    match k {
        Is::Project => "Project".into(),
        Is::Archive => "Resolve archive".into(),
        Is::Personal(c) => format!("Personal, {c}"),
        Is::Resolve => "Resolve's own".into(),
        Is::Stay => "Left where it is".into(),
    }
}

impl App {
    /// Makes the plan again on the side when something it depends on changed.
    fn fresh_plan(&mut self) {
        if let Some(r) = self.archive.made.lock().unwrap().take() {
            self.archive.making = false;
            match r {
                Ok(p) => {
                    self.archive.plan = Some(Arc::new(p));
                    self.archive.error.clear();
                }
                Err(e) => self.archive.error = e,
            }
        }
        let a = &mut self.archive;
        if a.making || !(a.stale || a.plan.is_none() && a.error.is_empty()) {
            return;
        }
        a.making = true;
        a.stale = false;
        let (made, db, ctx) = (a.made.clone(), self.cat.path().to_owned(), self.ctx.clone());
        std::thread::spawn(move || {
            let r = (|| {
                let cat = Catalog::open(&db)?;
                let p = arrange::plan(&cat)?;
                let l = arrange::left(&cat, &p)?;
                anyhow::Ok((p, l))
            })();
            *made.lock().unwrap() = Some(r.map_err(|e| format!("{e:#}")));
            ctx.request_repaint();
        });
    }

    fn decide(&mut self, place: &str, path: &str, what: &str, value: &str) {
        if let Err(e) = self.cat.choose(place, path, what, value) {
            self.fail(e);
        }
        self.archive.stale = true;
    }

    pub(super) fn archive_page(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        self.fresh_plan();
        title(
            ui,
            "Reorganize",
            "One plan for all your drives. Nothing moves until you plug a drive in and start it",
        );
        let Some(made) = self.archive.plan.clone() else {
            if self.archive.error.is_empty() {
                working(ui, "Comparing every drive with every other one");
            } else {
                wrap(ui, &self.archive.error.clone(), BAD);
            }
            return;
        };
        let (plan, left) = (&made.0, &made.1);
        ui.horizontal(|ui| {
            for (t, name) in [
                (Tab::Drives, "Drives"),
                (Tab::Duplicates, "Duplicates"),
                (Tab::Folders, "Folders"),
                (Tab::One, "Sort one folder"),
            ] {
                let on = self.archive.tab == t;
                let b = egui::Button::new(RichText::new(name).color(theme::TEXT))
                    .fill(if on { SELECTED } else { PANEL })
                    .stroke(Stroke::new(1.0, if on { ACCENT } else { LINE }))
                    .min_size(egui::vec2(0.0, 34.0));
                if ui.add(b).clicked() {
                    self.archive.tab = t;
                }
            }
            if matches!(self.archive.tab, Tab::Duplicates | Tab::Folders) {
                ui.add(
                    egui::TextEdit::singleline(&mut self.archive.find)
                        .hint_text("Find a folder or client")
                        .margin(egui::Margin::symmetric(9, 7))
                        .desired_width(220.0),
                );
            }
            if self.archive.making {
                ui.spinner();
                ui.label(RichText::new("Updating the plan").color(DIM));
            }
        });
        ui.add_space(8.0);
        match self.archive.tab {
            Tab::Drives => self.drives_tab(ui, plan, left, todo),
            Tab::Duplicates => self.duplicates_tab(ui, plan, todo),
            Tab::Folders => self.folders_tab(ui, plan),
            Tab::One => self.choose_page(ui, todo),
        }
        let ctx = ui.ctx().clone();
        self.edit_window(&ctx, plan);
        self.ask_window(&ctx, plan, left);
    }

    // ----- drives ---------------------------------------------------------------------------

    fn drives_tab(&mut self, ui: &mut Ui, plan: &Plan, left: &[Left], todo: &mut Vec<Todo>) {
        let plugged: HashMap<i64, Volume> = self.plugged().into_iter().collect();
        let busy = self.changing();
        let sum = |w: Why| -> u64 {
            plan.spares
                .iter()
                .filter(|s| s.why == w && s.choice != "keep")
                .map(|s| s.size)
                .sum()
        };
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card(ui, |ui| {
                    ui.label(strong("How it works").size(17.0));
                    let chosen = plan.spares.iter().filter(|s| s.choice == "go").count() as u64;
                    let n = plan.things.iter().filter(|t| t.to != t.path).count() as u64;
                    for (k, t, tab) in [
                        (
                            "1",
                            format!(
                                "Choose which duplicates can go. {} chosen so far",
                                count(chosen)
                            ),
                            Tab::Duplicates,
                        ),
                        (
                            "2",
                            if n == 0 {
                                "Every folder is where the plan puts it".into()
                            } else {
                                format!(
                                    "Look over where {} would go, and fix names, dates and \
                                     clients",
                                    plural(n, "folder", "folders")
                                )
                            },
                            Tab::Folders,
                        ),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(strong(k).color(ACCENT));
                            if ui.link(t).clicked() {
                                self.archive.tab = tab;
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.label(strong("3").color(ACCENT));
                        ui.label("Plug in drives in any order. Each one shows its next step below");
                    });
                });
                ui.add_space(2.0);
                let mut place = usize::MAX;
                for l in left {
                    let p = &plan.places[l.place];
                    if l.place != place {
                        place = l.place;
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.label(strong(&p.name).size(17.0));
                            ui.label(
                                RichText::new(format!(
                                    "{}, {}",
                                    if p.backup {
                                        "backup set"
                                    } else {
                                        "working drive, only checked for duplicates"
                                    },
                                    size(p.size)
                                ))
                                .color(DIM),
                            );
                        });
                    }
                    let d = p.drives.iter().find(|d| d.id == l.drive).unwrap();
                    let on = plugged.get(&l.drive);
                    let free = on.is_some_and(|v| !self.busy(&v.mount)) && !busy;
                    egui::Frame::new()
                        .fill(PANEL)
                        .corner_radius(6)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let (r, _) =
                                    ui.allocate_exact_size(egui::vec2(12.0, 14.0), Sense::hover());
                                if on.is_some() {
                                    ui.painter().circle_filled(r.center(), 4.0, ACCENT);
                                } else {
                                    ui.painter().circle_stroke(
                                        r.center(),
                                        3.5,
                                        Stroke::new(1.2, DIM),
                                    );
                                }
                                ui.add(egui::Label::new(strong(&d.name)).truncate());
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    self.next_step(ui, l, d, free, on.is_some(), todo);
                                });
                            });
                        });
                    ui.add_space(3.0);
                }
                ui.add_space(8.0);
                wrap(
                    ui,
                    &format!(
                        "{} on your backup drives are duplicates. {} on your working drives are \
                         backed up, so they could go if you need the space. {} are in two places \
                         on working drives, but on no backup drive yet.",
                        size(sum(Why::Backups)),
                        size(sum(Why::Archived)),
                        size(sum(Why::Working)),
                    ),
                    DIM,
                );
            });
    }

    /// What to do on one drive now, with the button first because it's drawn from the right.
    fn next_step(
        &mut self,
        ui: &mut Ui,
        l: &Left,
        d: &Drive,
        free: bool,
        plugged: bool,
        todo: &mut Vec<Todo>,
    ) {
        let say = |ui: &mut Ui, t: String, c: Color32| {
            ui.add(egui::Label::new(RichText::new(&t).color(c)).truncate())
                .on_hover_text(t);
        };
        let plug = if plugged { "" } else { ". Plug it in" };
        if l.moves > 0 {
            if primary(ui, "Tidy this drive…", free).clicked() {
                self.archive.ask = Some(Ask::Tidy(d.id));
            }
            say(
                ui,
                format!("{} to make{plug}", plural(l.moves as u64, "move", "moves")),
                theme::TEXT,
            );
        } else if let Some(w) = l.wait.as_ref().filter(|_| !l.undo) {
            say(ui, w.clone(), WARN);
        } else if l.spare > 0 && l.ready > 0 && l.read.is_empty() && l.wait.is_none() {
            if ui
                .add_enabled(
                    free,
                    egui::Button::new(format!("Delete {}…", size(l.ready))),
                )
                .clicked()
            {
                self.archive.ask = Some(Ask::Clear(d.id));
            }
            say(ui, format!("The chosen duplicates are proven{plug}"), GOOD);
        } else if !l.read.is_empty() {
            if ui
                .add_enabled(free, egui::Button::new("Check these files"))
                .on_hover_text("Reads them in full. You can stop and carry on later")
                .clicked()
            {
                todo.push(Todo::Work(Do::CheckSome(d.id, l.read.clone())));
            }
            say(
                ui,
                format!(
                    "{}, {} to read before duplicates can go{plug}",
                    plural(l.read.len() as u64, "file", "files"),
                    size(l.read_size)
                ),
                theme::TEXT,
            );
        } else if l.differ > 0 {
            say(
                ui,
                format!(
                    "{} of the chosen duplicates turned out not to be the same. They stay",
                    size(l.differ)
                ),
                WARN,
            );
        } else if l.spare > 0 {
            say(
                ui,
                "Waiting until the copies that stay are checked on their drives".into(),
                DIM,
            );
        } else if let Some(w) = &l.wait {
            say(ui, w.clone(), ACCENT);
        } else {
            say(ui, "Nothing to do".into(), GOOD);
        }
        if l.undo
            && ui
                .add_enabled(free, egui::Button::new("Put back…"))
                .clicked()
        {
            self.archive.ask = Some(Ask::Undo(d.id));
        }
    }

    // ----- duplicates -----------------------------------------------------------------------

    fn duplicates_tab(&mut self, ui: &mut Ui, plan: &Plan, todo: &mut Vec<Todo>) {
        let find = self.archive.find.trim().to_lowercase();
        let hit = |s: &Spare| {
            find.is_empty()
                || s.folder.to_lowercase().contains(&find)
                || plan.places[s.place].name.to_lowercase().contains(&find)
                || s.with.iter().any(|w| {
                    w.1.to_lowercase().contains(&find)
                        || plan.places[w.0].name.to_lowercase().contains(&find)
                })
        };
        let main = |s: &Spare| s.whole && s.size >= 100_000_000;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let real = plan.spares.iter().any(|s| s.why == Why::Backups && hit(s));
                if !real {
                    card(ui, |ui| {
                        ui.label(strong("No duplicates").size(17.0));
                        wrap(
                            ui,
                            if find.is_empty() {
                                "Nothing is on your backup drives more often than it has to be."
                            } else {
                                "None that match your search."
                            },
                            DIM,
                        );
                    });
                }
                for (why, head, about) in [
                    (
                        Why::Backups,
                        "Duplicates on your backup drives",
                        "These are on more than one backup set. The A and B drive of one set are \
                         a copy and its backup, so they don't count as duplicates. Without these, \
                         two good backup copies of each file still stay. Resolve archives always \
                         stay whole.",
                    ),
                    (
                        Why::Archived,
                        "Working copies that are backed up",
                        "Not duplicates: a working copy and its two backups, the way it should \
                         be. Only let these go when you need the space on a working drive.",
                    ),
                    (
                        Why::Needed,
                        "Copies you still need",
                        "These are somewhere else too, but without them there wouldn't be two \
                         good backup copies. That happens when a set has only one drive in the \
                         index, when its drives aren't the same, or when one has errors.",
                    ),
                    (
                        Why::Working,
                        "Not on any backup drive",
                        "These are only on working drives, in two places. Don't delete either \
                         one. Back one of them up first.",
                    ),
                ] {
                    let all: Vec<&Spare> = plan
                        .spares
                        .iter()
                        .filter(|s| s.why == why && hit(s))
                        .collect();
                    if all.is_empty() {
                        continue;
                    }
                    let (big, small): (Vec<&Spare>, Vec<&Spare>) =
                        all.iter().partition(|s| main(s));
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(strong(head).size(17.0));
                            ui.label(
                                RichText::new(size(all.iter().map(|s| s.size).sum())).color(DIM),
                            );
                            let open: Vec<&&Spare> =
                                big.iter().filter(|s| s.choice.is_empty()).collect();
                            if why != Why::Backups {
                                let on = self.archive.shown.contains(&why) || !find.is_empty();
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let t = if on { "Hide" } else { "Show" };
                                    if ui.button(t).clicked() && !self.archive.shown.remove(&why) {
                                        self.archive.shown.insert(why);
                                    }
                                });
                            } else if open.len() > 1 {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .button(format!("Choose all {}", open.len()))
                                        .on_hover_text(
                                            "Marks them to go. Nothing is deleted before DITTO \
                                             has proven each file and you start it yourself",
                                        )
                                        .clicked()
                                    {
                                        for s in &open {
                                            let k = plan.places[s.place].key.clone();
                                            self.decide(&k, &s.folder, arrange::SPARE, "go");
                                        }
                                    }
                                });
                            }
                        });
                        wrap(ui, about, DIM);
                        let shown = why == Why::Backups
                            || self.archive.shown.contains(&why)
                            || !find.is_empty();
                        if !shown {
                            return;
                        }
                        const FIRST: usize = 25;
                        let every = self.archive.every || big.len() <= FIRST + 5;
                        for s in big.iter().take(if every { usize::MAX } else { FIRST }) {
                            self.spare_row(ui, plan, s, todo);
                        }
                        if big.len() > FIRST + 5 {
                            ui.add_space(4.0);
                            let t = if every {
                                format!("Show only the biggest {FIRST}")
                            } else {
                                format!("Show all {}", count(big.len() as u64))
                            };
                            if ui.link(t).clicked() {
                                self.archive.every = !self.archive.every;
                            }
                        }
                        if small.is_empty() {
                            return;
                        }
                        ui.add_space(4.0);
                        let t = format!(
                            "{} {} smaller or only partly the same, {}",
                            if self.archive.small { "Hide" } else { "Show" },
                            count(small.len() as u64),
                            size(small.iter().map(|s| s.size).sum())
                        );
                        if ui.link(t).clicked() {
                            self.archive.small = !self.archive.small;
                        }
                        if self.archive.small {
                            for s in small.iter().take(300) {
                                self.spare_row(ui, plan, s, todo);
                            }
                            if small.len() > 300 {
                                wrap(ui, "Search to see the rest.", DIM);
                            }
                        }
                    });
                }
                wrap(
                    ui,
                    &format!(
                        "Not listed: {} repeated inside single projects, which may need every \
                         copy, and {} repeated inside Resolve archives.",
                        size(plan.inside_projects),
                        size(plan.inside_archives)
                    ),
                    DIM,
                );
            });
    }

    fn spare_row(&mut self, ui: &mut Ui, plan: &Plan, s: &Spare, todo: &mut Vec<Todo>) {
        let p = &plan.places[s.place];
        ui.separator();
        let mut set: Option<&str> = None;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if s.why == Why::Working {
                    let at = self
                        .plugged()
                        .into_iter()
                        .find(|(d, _)| *d == p.drives[0].id)
                        .map(|(_, v)| v.mount.join(&s.folder));
                    if ui
                        .add_enabled(
                            at.is_some() && !s.folder.is_empty(),
                            egui::Button::new("Back it up…"),
                        )
                        .clicked()
                    {
                        todo.push(Todo::Work(Do::AddSource(at.unwrap())));
                    }
                    return;
                }
                let extra = s.why.extra();
                if s.why == Why::Backups
                    && s.whole
                    && ui
                        .button("Keep this one instead")
                        .on_hover_text(format!("Then the one on {} can go", {
                            let w = s.with.first().map_or(s.place, |w| w.0);
                            &plan.places[w].name
                        }))
                        .clicked()
                {
                    set = Some("swap");
                }
                let can = [("keep", "Keep both"), ("go", "This one can go")];
                for (v, t) in can.into_iter().filter(|_| extra) {
                    let on = s.choice == v;
                    let b = egui::Button::new(RichText::new(t).color(theme::TEXT))
                        .fill(if on { SELECTED } else { theme::RAISED })
                        .stroke(Stroke::new(1.0, if on { ACCENT } else { theme::RAISED }));
                    if ui.add(b).clicked() {
                        // Pressed again: undecided.
                        set = Some(if on { "" } else { v });
                    }
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(size(s.size)).color(theme::TEXT));
                        let f = if s.folder.is_empty() {
                            "Loose files at the top"
                        } else {
                            s.folder.as_str()
                        };
                        ui.add(egui::Label::new(strong(format!("{}: {f}", p.name))).truncate())
                            .on_hover_text(f);
                    });
                    let also = s
                        .with
                        .iter()
                        .take(3)
                        .map(|(w, f, _)| {
                            let p = &plan.places[*w];
                            let two = if p.backup && p.drives.len() == 2 {
                                " A and B"
                            } else {
                                ""
                            };
                            let f = if f.is_empty() { "top" } else { f };
                            format!("{}{two}: {f}", p.name)
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    let part = if s.whole {
                        String::new()
                    } else {
                        format!("{} of its files. ", count(s.count))
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{part}{} {also}",
                                if extra { "Stays on" } else { "Also on" }
                            ))
                            .color(DIM),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&also);
                    let (t, c) = match () {
                        _ if s.proven >= s.size => ("Proven: both were read and match", GOOD),
                        _ if s.dated as f64 >= s.size as f64 * 0.99 => {
                            ("Same names, sizes and dates. Not read yet", DIM)
                        }
                        _ => ("Same names and sizes, but other dates. Not read yet", WARN),
                    };
                    ui.label(RichText::new(t).small().color(c));
                });
            });
        });
        let Some(v) = set else { return };
        self.decide(&p.key, &s.folder, arrange::SPARE, v);
        if v == "swap" {
            // The other one was preferred before, and can't be both.
            for (w, f, _) in &s.with {
                let k = plan.places[*w].key.clone();
                self.decide(&k, f, arrange::SPARE, "");
            }
        }
        // Shown right away; the plan itself follows.
        if let Some(a) = &mut self.archive.plan {
            let a = Arc::make_mut(a);
            if let Some(x) =
                a.0.spares
                    .iter_mut()
                    .find(|x| x.place == s.place && x.folder == s.folder && x.whole == s.whole)
            {
                x.choice = if v == "swap" { String::new() } else { v.into() };
            }
        }
    }

    // ----- folders --------------------------------------------------------------------------

    fn folders_tab(&mut self, ui: &mut Ui, plan: &Plan) {
        let find = self.archive.find.trim().to_lowercase();
        let choices = self.cat.choices().ok();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Order by").color(DIM));
            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
            ui.radio_value(&mut self.archive.by_client, false, "date");
            ui.radio_value(&mut self.archive.by_client, true, "client");
            ui.add_space(12.0);
            ui.label(
                RichText::new("Click a folder to change its name, date, client or what it is")
                    .color(DIM),
            );
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, p) in plan.places.iter().enumerate().filter(|(_, p)| p.backup) {
                    let mut v: Vec<&Thing> = plan
                        .things
                        .iter()
                        .filter(|t| t.place == i)
                        .filter(|t| {
                            find.is_empty()
                                || t.path.to_lowercase().contains(&find)
                                || t.to.to_lowercase().contains(&find)
                                || t.client.contains(&find)
                        })
                        .collect();
                    if v.is_empty() {
                        continue;
                    }
                    let by_client = self.archive.by_client;
                    v.sort_by_cached_key(|t| {
                        let odd = !matches!(t.kind, Is::Project | Is::Archive);
                        let c = if by_client { t.client.as_str() } else { "" };
                        (
                            odd,
                            by_client && c.is_empty(),
                            c.to_string(),
                            t.date.clone(),
                            t.name.clone(),
                        )
                    });
                    let open = !find.is_empty() || self.archive.open.contains(&p.key);
                    let n = v.iter().filter(|t| t.to != t.path).count() as u64;
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (r, resp) =
                                ui.allocate_exact_size(egui::vec2(20.0, 24.0), Sense::click());
                            pages::triangle(ui, r, open);
                            let name = ui.add(
                                egui::Label::new(strong(&p.name).size(17.0)).sense(Sense::click()),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{}, {} to move",
                                    plural(v.len() as u64, "folder", "folders"),
                                    count(n)
                                ))
                                .color(DIM),
                            );
                            if (resp.clicked() || name.clicked())
                                && !self.archive.open.remove(&p.key)
                            {
                                self.archive.open.insert(p.key.clone());
                            }
                            let off = choices
                                .as_ref()
                                .is_some_and(|c| c.get(&p.key, "", arrange::KIND) == Some("stay"));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let mut leave = off;
                                ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
                                if ui.checkbox(&mut leave, "Leave this set as it is").changed() {
                                    self.decide(
                                        &p.key,
                                        "",
                                        arrange::KIND,
                                        if leave { "stay" } else { "" },
                                    );
                                }
                            });
                        });
                        if !open {
                            return;
                        }
                        for t in &v {
                            self.thing_row(ui, p, t);
                        }
                    });
                }
            });
    }

    fn thing_row(&mut self, ui: &mut Ui, p: &arrange::Place, t: &Thing) {
        let (r, resp) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 4.0, theme::RAISED);
        }
        let inner = r.shrink2(egui::vec2(8.0, 3.0));
        let cols = [0.42, 0.42, 0.16];
        let mut x = inner.left();
        let same = t.to == t.path;
        for (i, w) in cols.iter().enumerate() {
            let w = inner.width() * w;
            let cell = Rect::from_min_size(
                egui::pos2(x, inner.top()),
                egui::vec2(w - 10.0, inner.height()),
            );
            x += w;
            let mut ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(cell)
                    .layout(Layout::top_down(Align::Min)),
            );
            ui.spacing_mut().item_spacing.y = 0.0;
            match i {
                0 => {
                    ui.add(
                        egui::Label::new(t.path.as_str())
                            .truncate()
                            .selectable(false),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{}, {}",
                            size(t.size),
                            plural(t.files, "file", "files")
                        ))
                        .small()
                        .color(DIM),
                    );
                }
                1 => {
                    let txt = if same {
                        RichText::new("Stays here").color(DIM)
                    } else {
                        strong(&t.to)
                    };
                    ui.add(egui::Label::new(txt).truncate().selectable(false));
                    let n = t.moves.len().saturating_sub(1);
                    if n > 0 {
                        ui.label(
                            RichText::new(format!(
                                "{} inside it {} sorted",
                                plural(n as u64, "folder or file", "folders and files"),
                                if n == 1 { "is" } else { "are" }
                            ))
                            .small()
                            .color(DIM),
                        );
                    }
                }
                _ => {
                    ui.add(
                        egui::Label::new(RichText::new(kind_name(&t.kind)).color(DIM))
                            .truncate()
                            .selectable(false),
                    );
                }
            }
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            self.archive.edit = Some(Edit {
                place: p.key.clone(),
                path: t.path.clone(),
                kind: t.kind.key(),
                name: t.name.clone(),
                client: t.client.clone(),
                date: t.date.clone(),
                inside: self
                    .cat
                    .choices()
                    .ok()
                    .and_then(|c| c.get(&p.key, &t.path, arrange::INSIDE).map(String::from))
                    .as_deref()
                    != Some("keep"),
            });
        }
        resp.on_hover_text(if same {
            t.path.clone()
        } else {
            format!("{}\n→ {}", t.path, t.to)
        });
    }

    fn edit_window(&mut self, ctx: &egui::Context, plan: &Plan) {
        let Some(mut e) = self.archive.edit.take() else {
            return;
        };
        let thing = plan
            .things
            .iter()
            .find(|t| plan.places[t.place].key == e.place && t.path == e.path);
        let (mut keep, mut save) = (true, false);
        let r = egui::Modal::new(egui::Id::unique("arrange"))
            .frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20))
            .show(ctx, |ui| {
                ui.set_width(540.0);
                ui.spacing_mut().item_spacing.y = 7.0;
                ui.heading("What is this?");
                wrap(ui, &e.path, DIM);
                ui.horizontal(|ui| {
                    ui.label("It's");
                    let kinds = [
                        ("project", "a project"),
                        ("holds", "a folder of several projects"),
                        ("personal:music", "personal: music"),
                        ("personal:pictures", "personal: pictures"),
                        ("personal:movies", "personal: movies"),
                        ("personal:documents", "personal: documents"),
                        ("personal:other", "personal: something else"),
                        ("resolve", "Resolve's own folders, or LUTs"),
                        ("archive", "a Resolve archive (.dra)"),
                        ("stay", "something to leave where it is"),
                    ];
                    let now = kinds.iter().find(|k| k.0 == e.kind).map_or("", |k| k.1);
                    egui::ComboBox::from_id_salt("arrange kind")
                        .selected_text(now)
                        .width(290.0)
                        .show_ui(ui, |ui| {
                            for (k, t) in kinds {
                                // Resolve decides what its archives are.
                                if (k == "archive") != (e.kind == "archive") && e.kind == "archive"
                                    || (k == "archive" && e.kind != "archive")
                                {
                                    continue;
                                }
                                ui.selectable_value(&mut e.kind, k.to_string(), t);
                            }
                        });
                });
                if matches!(e.kind.as_str(), "project" | "archive") {
                    egui::Grid::new("arrange names")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            for (t, v, hint) in [
                                ("Date", &mut e.date, "2019-01, or only a year"),
                                ("Client", &mut e.client, "Leave empty if there isn't one"),
                                ("Project", &mut e.name, ""),
                            ] {
                                ui.label(RichText::new(t).color(DIM));
                                ui.add(
                                    egui::TextEdit::singleline(v)
                                        .hint_text(hint)
                                        .margin(egui::Margin::symmetric(9, 6))
                                        .desired_width(400.0),
                                );
                                ui.end_row();
                            }
                        });
                    let t = Thing {
                        place: 0,
                        path: String::new(),
                        kind: Is::Project,
                        date: e.date.trim().into(),
                        client: ditto::reorg::clean_name(&e.client),
                        name: ditto::reorg::clean_name(&e.name),
                        size: 0,
                        files: 0,
                        to: String::new(),
                        moves: vec![],
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("It'll be called").color(DIM));
                        ui.label(strong(t.full_name()));
                    });
                    if !good_date(&e.date) {
                        wrap(ui, "Write the date as 2019-01, 2019-01-24 or 2019", WARN);
                    }
                    if e.kind == "project" {
                        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
                        ui.checkbox(
                            &mut e.inside,
                            "Sort what's inside into the standard folders",
                        );
                        wrap(
                            ui,
                            "Premiere, Resolve and others may ask where the files went when you \
                             open an old project. Turn this off to keep its inside as it is.",
                            DIM,
                        );
                        if let Some(t) = thing.filter(|t| e.inside && t.moves.len() > 1) {
                            egui::ScrollArea::vertical()
                                .max_height(150.0)
                                .show(ui, |ui| {
                                    for m in t.moves.iter().filter(|m| m.from != t.path) {
                                        let cut = |p: &str| {
                                            p.strip_prefix(&t.to)
                                                .unwrap_or(p)
                                                .trim_start_matches('/')
                                                .to_string()
                                        };
                                        ui.add(
                                            egui::Label::new(format!(
                                                "{}  →  {}",
                                                cut(&m.from),
                                                cut(&m.to)
                                            ))
                                            .truncate(),
                                        );
                                    }
                                });
                        }
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    if ui
                        .button("Use DITTO's suggestion")
                        .on_hover_text("Forgets what you changed here")
                        .clicked()
                    {
                        for w in [
                            arrange::KIND,
                            arrange::NAME,
                            arrange::CLIENT,
                            arrange::DATE,
                            arrange::INSIDE,
                        ] {
                            self.decide(&e.place, &e.path, w, "");
                        }
                        keep = false;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let named = !matches!(e.kind.as_str(), "project" | "archive")
                            || (!ditto::reorg::clean_name(&e.name).is_empty()
                                || !ditto::reorg::clean_name(&e.client).is_empty())
                                && good_date(&e.date);
                        save = primary(ui, "Save", named).clicked();
                    });
                });
            });
        if r.should_close() {
            keep = false;
        }
        if save {
            let t = thing.cloned();
            let mut put = |what: &str, v: &str, was: Option<String>| {
                if was.as_deref() != Some(v) {
                    // An empty client is a choice too.
                    let v = if v.is_empty() { " " } else { v };
                    self.decide(&e.place, &e.path, what, v);
                }
            };
            put(arrange::KIND, &e.kind, t.as_ref().map(|t| t.kind.key()));
            if matches!(e.kind.as_str(), "project" | "archive") {
                put(
                    arrange::NAME,
                    e.name.trim(),
                    t.as_ref().map(|t| t.name.clone()),
                );
                put(
                    arrange::CLIENT,
                    e.client.trim(),
                    t.as_ref().map(|t| t.client.clone()),
                );
                put(
                    arrange::DATE,
                    e.date.trim(),
                    t.as_ref().map(|t| t.date.clone()),
                );
            }
            self.decide(
                &e.place,
                &e.path,
                arrange::INSIDE,
                if e.inside { "" } else { "keep" },
            );
            return;
        }
        if keep {
            self.archive.edit = Some(e);
        }
    }

    // ----- asking first -----------------------------------------------------------------------

    fn ask_window(&mut self, ctx: &egui::Context, plan: &Plan, left: &[Left]) {
        let Some(a) = self.archive.ask.clone() else {
            return;
        };
        let id = match a {
            Ask::Tidy(d) | Ask::Undo(d) | Ask::Clear(d) => d,
        };
        let Some(l) = left.iter().find(|l| l.drive == id) else {
            self.archive.ask = None;
            return;
        };
        let p = &plan.places[l.place];
        let name = self.drive_name(id);
        let other = p
            .drives
            .iter()
            .filter(|d| d.id != id)
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>()
            .join(" and ");
        let (mut keep, mut go) = (true, false);
        let r = egui::Modal::new(egui::Id::unique("arrange ask"))
            .frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20))
            .show(ctx, |ui| {
                ui.set_width(560.0);
                ui.spacing_mut().item_spacing.y = 7.0;
                let button = match &a {
                    Ask::Tidy(_) => {
                        ui.heading(format!("Tidy {name}?"));
                                                // The first drive of a set decides the moves, and the others follow.
                        let second = left.iter().any(|x| x.place == l.place && x.undo) && !l.undo;
                        let next = match () {
                            _ if other.is_empty() => String::new(),
                            _ if second => format!("These are the same moves as on {other}. "),
                            _ => format!("Do {other} after this one, so they stay the same. "),
                        };
                        wrap(
                            ui,
                            &format!(
                                "Folders are renamed and moved on this drive. No file is copied, \
                                 changed or deleted, so it only takes a few minutes. {next}You \
                                 can put everything back."
                            ),
                            theme::TEXT,
                        );
                        egui::ScrollArea::vertical()
                            .max_height(300.0)
                            .show(ui, |ui| {
                                for t in plan
                                    .things
                                    .iter()
                                    .filter(|t| t.place == l.place && t.to != t.path)
                                {
                                    ui.add(
                                        egui::Label::new(RichText::new(&t.path).color(DIM))
                                            .truncate(),
                                    );
                                    ui.add(egui::Label::new(format!("    →  {}", t.to)).truncate());
                                }
                            });
                        format!("Make {}", plural(l.moves as u64, "move", "moves"))
                    }
                    Ask::Undo(_) => {
                        ui.heading(format!("Put {name} back the way it was?"));
                        wrap(
                            ui,
                            "Every folder goes back to where it was before the last time this \
                             drive was tidied. Deleted duplicates don't come back.",
                            theme::TEXT,
                        );
                        "Put it back".into()
                    }
                    Ask::Clear(_) => {
                        ui.heading(format!("Delete {} from {name}?", size(l.ready)));
                        wrap(
                            ui,
                            "Each of these files was read in full, and two backup drives each keep \
                             another copy that is exactly the same. DITTO checks that again for every file as \
                             it goes, and leaves anything it can't prove. This can't be undone.",
                            theme::TEXT,
                        );
                        egui::ScrollArea::vertical()
                            .max_height(280.0)
                            .show(ui, |ui| {
                                for s in plan
                                    .spares
                                    .iter()
                                    .filter(|s| s.place == l.place && s.choice == "go")
                                {
                                    ui.add(
                                        egui::Label::new(format!(
                                            "{}  {}",
                                            size(s.size),
                                            if s.folder.is_empty() {
                                                "Loose files at the top"
                                            } else {
                                                &s.folder
                                            }
                                        ))
                                        .truncate(),
                                    );
                                    if let Some((w, f, _)) = s.with.first() {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!(
                                                    "    stays on {}: {f}",
                                                    plan.places[*w].name
                                                ))
                                                .color(DIM),
                                            )
                                            .truncate(),
                                        );
                                    }
                                }
                            });
                        format!("Delete {}", size(l.ready))
                    }
                };
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                let on = !self.changing();
                        go = match a {
                            Ask::Clear(_) => pages::danger(ui, &button, on),
                            _ => primary(ui, &button, on),
                        }
                        .clicked();
                    });
                });
            });
        if r.should_close() || !keep {
            self.archive.ask = None;
        }
        if go {
            self.archive.ask = None;
            self.carry_out(a, id, p.key.clone(), name);
        }
    }

    fn carry_out(&mut self, a: Ask, id: i64, place: String, name: String) {
        let mounted = self.plugged();
        let Some((_, vol)) = mounted.iter().find(|(d, _)| *d == id).cloned() else {
            self.say(format!("Plug in {name} first"));
            return;
        };
        let (db, on) = (self.cat.path().to_owned(), vec![vol.mount.clone()]);
        let kind = match a {
            Ask::Clear(_) => Kind::Delete,
            _ => Kind::Tidy,
        };
        self.begin(kind, name, on, vec![], move |w: &Work| {
            Ok(match a {
                Ask::Tidy(_) => Outcome::Tidied(
                    arrange::apply(&db, &place, id, &vol, &w.progress, &w.cancel)?,
                    false,
                ),
                Ask::Undo(_) => {
                    Outcome::Tidied(arrange::undo(&db, &place, id, &vol, &w.progress)?, true)
                }
                Ask::Clear(_) => {
                    Outcome::Cleared(arrange::clear(&db, id, &mounted, &w.progress, &w.cancel)?)
                }
            })
        });
    }

    // ----- before a backup --------------------------------------------------------------------

    /// The drives changed, so what was found about the chosen folders may be different.
    pub(super) fn look_up_again(&mut self) {
        let old = std::mem::take(&mut self.archive.already);
        for p in self.work.sources.clone() {
            self.look_up_source(&p);
            if let (Some(o), Some(n)) = (old.get(&p), self.archive.already.get_mut(&p)) {
                n.only_rest = o.only_rest;
            }
        }
    }

    /// Looks up how much of a folder is backed up already.
    pub(super) fn look_up_source(&mut self, p: &Path) {
        if self.archive.already.contains_key(p) {
            return;
        }
        let found = Arc::new(Mutex::new(None));
        self.archive.already.insert(
            p.to_path_buf(),
            Seen {
                found: found.clone(),
                only_rest: false,
            },
        );
        let (db, p, ctx) = (
            self.cat.path().to_owned(),
            p.to_path_buf(),
            self.ctx.clone(),
        );
        std::thread::spawn(move || {
            let r = arrange::already(&db, &p, &AtomicBool::new(false));
            *found.lock().unwrap() = Some(r.map_err(|e| format!("{e:#}")));
            ctx.request_repaint();
        });
    }

    /// Says so when a folder on the Backup page is on a backup set already.
    pub(super) fn already_rows(&mut self, ui: &mut Ui) {
        let all: Vec<PathBuf> = self.work.sources.clone();
        for p in all {
            let Some(s) = self.archive.already.get_mut(&p) else {
                continue;
            };
            let Some(a) = s.get().filter(|a| a.found > 0) else {
                continue;
            };
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            let on =
                a.on.iter()
                    .take(3)
                    .map(|o| o.0.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
            egui::Frame::new()
                .fill(theme::RAISED)
                .corner_radius(6)
                .inner_margin(10)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let all = a.found == a.files;
                    wrap(
                        ui,
                        &if all {
                            format!("All of {name} looks backed up already, on {on}.")
                        } else {
                            format!(
                                "{} of {} files in {name} ({}) look backed up already, on {on}.",
                                count(a.found),
                                count(a.files),
                                size(a.found_size)
                            )
                        },
                        WARN,
                    );
                    wrap(
                        ui,
                        "They have the same names, sizes and dates. Verify that set to be sure.",
                        DIM,
                    );
                    if !all {
                        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
                        ui.checkbox(&mut s.only_rest, "Only copy what isn't there yet");
                    }
                });
            ui.add_space(4.0);
        }
    }
}

fn good_date(d: &str) -> bool {
    let form: String = d
        .trim()
        .chars()
        .map(|c| if c.is_ascii_digit() { '0' } else { c })
        .collect();
    ["", "0000", "0000-00", "0000-00-00"].contains(&form.as_str())
}
