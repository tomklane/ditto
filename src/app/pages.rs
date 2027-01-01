//! The Backup, Index and Resolve pages, and the screen for making space.

use super::format::Want;
use super::work::{card, problems, report, strong, title, Do};
use super::*;
use ditto::delete::Verdict;
use ditto::format::Disk;
use ditto::pair::{Against, Compared};
use ditto::resolve::{self, Footage, Known};
use ditto::standing::{self, Standing, Status};
use std::collections::HashSet;

const TALL: f32 = 34.0;

pub(super) fn color(s: Status) -> Color32 {
    match s {
        Status::Both => GOOD,
        Status::Partly => theme::PART,
        Status::Archive => ACCENT,
        Status::One => WARN,
        Status::Waiting => Color32::from_rgb(214, 205, 130),
        Status::Unread | Status::Empty | Status::Listed => DIM,
        Status::Nothing => BAD,
    }
}

// ----- state ----------------------------------------------------------------------------------

/// One row of the index.
#[derive(Clone)]
pub(super) struct Line {
    entry: Entry,
    drive: i64,
    /// From the top of its drive.
    path: String,
    depth: usize,
    status: Status,
    place: String,
    /// The project this row stands for, when it's a project.
    project: Option<usize>,
    /// Found by another name: what it was called.
    was: String,
    /// The same thing on other drives, which may hold more than this one.
    more: standing::Spots,
}

#[derive(Default)]
pub(super) struct Index {
    pub standing: Standing,
    lines: Vec<Line>,
    /// (query, number of results) the lines were made for.
    made: Option<(String, Option<Status>, usize)>,
    open: HashSet<i64>,
    pub filter: Option<Status>,
    /// Files at the top of a drive, in no folder: (drive, its name, files, bytes).
    pub loose: Vec<(i64, String, u64, u64)>,
    /// Only what's on the drives of this backup set.
    pub only: Option<(String, Vec<i64>)>,
    picked: HashSet<i64>,
    last: Option<i64>,
    /// Copies of the row that was clicked last: (drive, path, checked).
    copies: Vec<(i64, String, i64)>,
}

impl Index {
    /// The rows have to be made again.
    pub fn stale(&mut self) {
        self.made = None;
    }
}

/// Making space on a working drive.
#[derive(Default)]
pub(super) struct Space {
    pub items: Vec<PathBuf>,
    pub verdicts: Vec<Verdict>,
    pub against: Option<Against>,
    pub copied: bool,
    pub reread: bool,
}

/// The two places on the Backup page.
#[derive(Default)]
pub(super) struct Slots {
    /// Chosen by hand, by where it's mounted.
    pub picked: [Option<PathBuf>; 2],
    pub later: bool,
    pub compared: Option<Compared>,
}

#[derive(Default)]
pub(super) struct ResolvePage {
    pub known: Vec<Known>,
    pub at: Option<(String, String)>,
    pub footage: Option<((String, String), Footage)>,
    /// Being archived: the project, as it was when it was saved.
    pub going: Vec<Known>,
}

enum Slot {
    Empty,
    /// Never labelled: it needs a name first.
    New(Volume, Option<String>),
    /// Just out of the box: no computer can open it yet.
    Blank(Disk),
    Ready(Drive, Volume),
}

pub(super) fn mac_or_windows(ui: &mut Ui, fs: &str) {
    let f = fs.to_lowercase();
    let (mac, win) = match () {
        _ if f.contains("apfs") || f.contains("hfs") => (true, false),
        _ if f.contains("ntfs") => (false, true),
        _ if f.contains("fat") || f.contains("msdos") => (true, true),
        _ => return,
    };
    for (on, t, laptop) in [(mac, "Mac", true), (win, "Windows", false)] {
        if !on {
            continue;
        }
        let (r, _) = ui.allocate_exact_size(egui::vec2(18.0, 16.0), Sense::hover());
        let s = Stroke::new(1.5, DIM);
        let p = ui.painter();
        let c = r.center();
        if laptop {
            let screen = Rect::from_center_size(c - egui::vec2(0.0, 2.0), egui::vec2(12.0, 9.0));
            p.rect_stroke(screen, 1.0, s, StrokeKind::Middle);
            p.line_segment([c + egui::vec2(-9.0, 5.5), c + egui::vec2(9.0, 5.5)], s);
        } else {
            let screen = Rect::from_center_size(c - egui::vec2(0.0, 2.0), egui::vec2(15.0, 9.0));
            p.rect_stroke(screen, 1.0, s, StrokeKind::Middle);
            p.line_segment([c + egui::vec2(0.0, 2.5), c + egui::vec2(0.0, 6.0)], s);
            p.line_segment([c + egui::vec2(-4.0, 6.5), c + egui::vec2(4.0, 6.5)], s);
        }
        ui.label(RichText::new(t).color(DIM));
    }
}

/// A disk, drawn.
pub(super) fn disk_picture(ui: &mut Ui, c: Color32, w: f32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(w, w * 1.26), Sense::hover());
    let p = ui.painter();
    let r = r.shrink(1.5);
    p.rect(
        r,
        w * 0.14,
        theme::RAISED,
        Stroke::new(2.0, c),
        StrokeKind::Middle,
    );
    let m = r.center() - egui::vec2(0.0, w * 0.12);
    p.circle_stroke(m, w * 0.28, Stroke::new(1.6, DIM));
    p.circle_filled(m, w * 0.06, DIM);
    resp
}

fn chip(ui: &mut Ui, t: &str, n: usize, c: Option<Color32>, on: bool) -> egui::Response {
    let b = egui::Button::new(
        RichText::new(format!(
            "{}{t}  {}",
            if c.is_some() { "      " } else { "" },
            count(n as u64)
        ))
        .color(theme::TEXT),
    )
    .fill(if on { SELECTED } else { PANEL })
    .stroke(Stroke::new(1.0, if on { ACCENT } else { LINE }))
    .min_size(egui::vec2(0.0, 34.0));
    let r = ui.add(b);
    if let Some(c) = c {
        let at = r.rect.left_center() + egui::vec2(18.0, 0.0);
        ui.painter()
            .rect_filled(Rect::from_center_size(at, egui::vec2(11.0, 11.0)), 3.0, c);
    }
    r
}

fn mark(ui: &mut Ui, s: Status) {
    let (r, dot) = ui.allocate_exact_size(egui::vec2(11.0, 11.0), Sense::hover());
    ui.painter().rect_filled(r, 3.0, color(s));
    dot.on_hover_text(s.about());
    ui.add(egui::Label::new(s.label()).truncate())
        .on_hover_text(s.about());
}

fn show_in() -> &'static str {
    if cfg!(target_os = "macos") {
        "Show in Finder"
    } else {
        "Show in File Explorer"
    }
}

impl App {
    // ----- backup ---------------------------------------------------------------------------

    /// Drives that could go in a slot, backups first.
    fn candidates(&self) -> Vec<(Volume, Option<Drive>)> {
        let mut v: Vec<(Volume, Option<Drive>)> = self
            .mounted()
            .into_iter()
            .filter(|v| !v.system && !v.id.starts_with("folder:"))
            .map(|v| {
                let d = self.drives.iter().find(|d| d.matches(&v)).cloned();
                (v, d)
            })
            .filter(|(_, d)| d.as_ref().is_none_or(|d| d.role == Role::Backup))
            .collect();
        v.sort_by_cached_key(|(v, d)| {
            let n = d.as_ref().map(|d| &d.name).unwrap_or(&v.label);
            (d.is_none(), ditto::catalog::natural(n))
        });
        v
    }

    fn slots(&self) -> [Slot; 2] {
        let mut left = self.candidates();
        let take = |want: &Option<PathBuf>, left: &mut Vec<(Volume, Option<Drive>)>| {
            let i = match want {
                Some(w) => left.iter().position(|(v, _)| v.mount == *w),
                None => None,
            };
            i.map(|i| left.remove(i))
        };
        let p = &self.work.slots.picked;
        let (a, b) = (take(&p[0], &mut left), take(&p[1], &mut left));
        let mut next = |x: Option<(Volume, Option<Drive>)>| {
            x.or_else(|| (!left.is_empty()).then(|| left.remove(0)))
        };
        let (a, b) = (next(a), next(b));
        let mut blank = self.work.disks.blank().into_iter();
        [a, b].map(|x| match x {
            None => blank.next().map_or(Slot::Empty, Slot::Blank),
            Some((v, Some(d))) if !d.label_id.is_empty() => Slot::Ready(d, v),
            Some((v, d)) => Slot::New(v, d.map(|d| d.name)),
        })
    }

    /// The slot a new drive goes in: one without a backup drive, if there is one.
    pub(super) fn free_slot(&self) -> usize {
        let s = self.slots();
        let free = |want: fn(&Slot) -> bool| s.iter().position(want);
        free(|s| matches!(s, Slot::Empty | Slot::Blank(_)))
            .or_else(|| free(|s| !matches!(s, Slot::Ready(..))))
            .unwrap_or(1)
    }

    /// The labelled drives in the slots.
    pub(super) fn slot_drives(&self) -> Vec<(Drive, Volume)> {
        self.slots()
            .into_iter()
            .filter_map(|s| match s {
                Slot::Ready(d, v) => Some((d, v)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn backup_page(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        let slots = self.slots();
        if slots
            .iter()
            .any(|s| matches!(s, Slot::Empty | Slot::Blank(_)))
            && !self.running(Kind::Format)
        {
            let ctx = ui.ctx().clone();
            self.work.disks.keep_fresh(&ctx);
        }
        let ready: Vec<&Drive> = slots
            .iter()
            .filter_map(|s| match s {
                Slot::Ready(d, _) => Some(d),
                _ => None,
            })
            .collect();
        let full = ready.iter().filter(|d| d.files > 0).count();
        let (t, about) = match (ready.len(), full, self.work.sources.is_empty()) {
            (0, _, _) => (
                "Backup",
                "Plug in two drives. DITTO copies to both at the same time",
            ),
            (2, 2, true) => (
                "Two archived drives",
                "Compare them, or add something to back up to both",
            ),
            (2, 1, true) => (
                "One archive and one empty drive",
                "Make them identical, or add something to back up to both",
            ),
            (1, _, _) => (
                "Backup",
                "One drive is only one copy. Plug in a second one for a full backup",
            ),
            _ => (
                "Backup",
                "Everything on the left is copied to both drives on the right",
            ),
        };
        title(ui, t, about);
        let busy = self.running(Kind::Backup);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.suggested(ui, "backup", todo);
                if let Some(j) = self.jobs.iter().find(|j| j.kind == Kind::Backup) {
                    card(ui, |ui| work::progress(ui, j));
                }
                if let Some(r) = &self.work.report {
                    card(ui, |ui| report(ui, r));
                }
                let w = ui.available_width();
                let arrow = 64.0;
                let side = ((w - arrow) / 2.0).max(320.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let left = ui.vertical(|ui| {
                        ui.set_width(side);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.add_enabled_ui(!busy, |ui| self.sources_card(ui, todo));
                    });
                    let (r, _) = ui.allocate_exact_size(
                        egui::vec2(arrow, left.response.rect.height().max(300.0)),
                        Sense::hover(),
                    );
                    fork(ui, r);
                    ui.vertical(|ui| {
                        ui.set_width(side);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        for (i, s) in slots.iter().enumerate() {
                            ui.add_enabled_ui(!busy, |ui| self.slot_card(ui, i, s, todo));
                        }
                        ui.add_enabled_ui(!busy, |ui| {
                            if ui
                                .button("Format another drive…")
                                .on_hover_text("Shows every drive that's plugged in")
                                .clicked()
                            {
                                todo.push(Todo::Work(Do::Format(Want::Any, None, None)));
                            }
                        });
                    });
                });
                self.backup_bar(ui, &slots, busy, todo);
                if let [Slot::Ready(a, av), Slot::Ready(b, bv)] = &slots {
                    if self.work.sources.is_empty() && !busy {
                        self.pair_card(ui, (a, av), (b, bv), todo);
                    }
                }
                self.run_table(ui);
            });
    }

    fn sources_card(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        card(ui, |ui| {
            ui.label(strong("What to back up").size(17.0));
            ui.add_space(4.0);
            self.source_rows(ui, todo);
            self.already_rows(ui);
            let h = if self.work.sources.is_empty() {
                170.0
            } else {
                96.0
            };
            let over = ui.input(|i| !i.raw.hovered_files.is_empty());
            let (r, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::hover());
            dashed(ui, r, if over { ACCENT } else { LINE });
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(r.shrink(10.0))
                    .layout(Layout::top_down(Align::Center)),
                |ui| {
                    ui.add_space((h - 20.0 - 62.0).max(0.0) / 2.0);
                    ui.label(strong("Drop folders or files here"));
                    ui.horizontal(|ui| {
                        // Two buttons in the middle.
                        ui.add_space((ui.available_width() - 330.0).max(0.0) / 2.0);
                        if ui.button("Choose folders…").clicked() {
                            todo.push(Todo::Work(Do::ChooseSource));
                        }
                        if ui.button("Add Resolve projects…").clicked() {
                            todo.push(Todo::Show(View::Resolve));
                        }
                    });
                },
            );
        });
    }

    fn slot_card(&self, ui: &mut Ui, i: usize, s: &Slot, todo: &mut Vec<Todo>) {
        let letter = ["A", "B"][i];
        let choose = |ui: &mut Ui, todo: &mut Vec<Todo>| {
            let all = self.candidates();
            if all.len() < 2 {
                return;
            }
            egui::ComboBox::from_id_salt(("slot", i))
                .selected_text("Change")
                .width(90.0)
                .show_ui(ui, |ui| {
                    for (v, d) in &all {
                        let n = d
                            .as_ref()
                            .map(|d| d.name.clone())
                            .unwrap_or(v.label.clone());
                        if ui.selectable_label(false, n).clicked() {
                            todo.push(Todo::Work(Do::PickSlot(i, v.mount.clone())));
                        }
                    }
                });
        };
        let shown = ui.scope(|ui| {
            card(ui, |ui| match s {
                Slot::Empty => {
                    ui.horizontal(|ui| {
                        disk_picture(ui, LINE, 46.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("Drive {letter}")).color(DIM));
                            ui.label(strong("Nothing plugged in").size(17.0));
                            ui.label(
                                RichText::new("Plug in a drive and it appears here").color(DIM),
                            );
                        });
                    });
                }
                Slot::Blank(d) => {
                    ui.horizontal(|ui| {
                        disk_picture(ui, WARN, 46.0)
                            .on_hover_text("Yellow: this isn't one of your backup drives yet");
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("Drive {letter}")).color(DIM));
                            ui.label(strong("New drive, not formatted").size(17.0));
                            ui.label(
                                RichText::new(format!("{} {}", size(d.size), d.name)).color(DIM),
                            );
                        });
                    });
                    ui.add_space(4.0);
                    if primary(ui, "Name and format…", true).clicked() {
                        let w = Want::Disk(d.serial.clone());
                        todo.push(Todo::Work(Do::Format(w, Some(i), None)));
                    }
                }
                Slot::New(v, name) => {
                    ui.horizontal(|ui| {
                        disk_picture(ui, WARN, 46.0)
                            .on_hover_text("Yellow: this isn't one of your backup drives yet");
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("Drive {letter}")).color(DIM));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    choose(ui, todo)
                                });
                            });
                            ui.label(strong(name.as_ref().unwrap_or(&v.label)).size(17.0));
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} free of {}",
                                        size(v.free),
                                        size(v.total)
                                    ))
                                    .color(DIM),
                                );
                                mac_or_windows(ui, &v.fs);
                            });
                        });
                    });
                    ui.add_space(4.0);
                    wrap(
                        ui,
                        "DITTO doesn't know this drive as a backup yet. Give it a name so it can \
                     always be told apart. Nothing on it changes.",
                        WARN,
                    );
                    let idle = !self.busy(&v.mount);
                    ui.horizontal(|ui| {
                        if primary(ui, "Name this drive…", idle).clicked() {
                            todo.push(Todo::Label(v.clone(), name.clone()));
                        }
                        if ui
                            .add_enabled(idle, egui::Button::new("Name and format…"))
                            .on_hover_text("For a drive you want to start fresh with")
                            .clicked()
                        {
                            let w = Want::Mount(v.mount.clone());
                            todo.push(Todo::Work(Do::Format(w, Some(i), name.clone())));
                        }
                    });
                }
                Slot::Ready(d, v) => {
                    let sick = d.problems > 0 && self.cat.is_sick(d.id).unwrap_or(false);
                    let note = self.health.trouble(&v.mount).map(String::from);
                    ui.horizontal(|ui| {
                        disk_picture(ui, if sick { BAD } else { ACCENT }, 46.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("Drive {letter}")).color(DIM));
                                let (t, c) = match (sick, d.files) {
                                    (true, _) => ("Had errors", BAD),
                                    (_, 0) => ("Empty, ready", GOOD),
                                    _ => ("Archived", ACCENT),
                                };
                                ui.label(RichText::new(t).color(c));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    choose(ui, todo)
                                });
                            });
                            ui.label(strong(&d.name).size(17.0));
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} free of {}",
                                        size(v.free),
                                        size(v.total)
                                    ))
                                    .color(DIM),
                                );
                                mac_or_windows(ui, &v.fs);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                    .add_enabled(!self.busy(&v.mount), egui::Button::new("Eject"))
                                    .on_hover_text(
                                        "Always eject before you unplug. exFAT drives can lose \
                                         files when they're pulled out while something is open.",
                                    )
                                    .clicked()
                                {
                                    todo.push(Todo::Work(Do::Eject(v.clone())));
                                }
                                });
                            });
                        });
                    });
                    if v.total > 0 {
                        let used = 1.0 - v.free as f32 / v.total as f32;
                        ui.add(
                            egui::ProgressBar::new(used)
                                .desired_height(8.0)
                                .fill(if used > 0.95 { WARN } else { ACCENT }),
                        );
                    }
                    if let Some(n) = &note {
                        wrap(ui, n, if sick { BAD } else { WARN });
                        let on = !self.busy(&v.mount);
                        if sick {
                            if primary(ui, "Fix it…", true).clicked() {
                                todo.push(Todo::Work(Do::Fix(d.id)));
                            }
                        } else if ui
                            .add_enabled(on, egui::Button::new("Check health…"))
                            .clicked()
                        {
                            todo.push(Todo::Work(Do::CheckHealth(v.clone())));
                        }
                    } else if sick {
                        wrap(
                            ui,
                            "This drive has shown errors, and its copies don't count until it's \
                             fixed.",
                            BAD,
                        );
                        if primary(ui, "Fix it…", true).clicked() {
                            todo.push(Todo::Work(Do::Fix(d.id)));
                        }
                    }
                    let waiting: u64 = self
                        .work
                        .unread
                        .iter()
                        .find(|u| u.0 == d.id)
                        .map(|u| u.1)
                        .unwrap_or(0);
                    if waiting > 0 {
                        ui.horizontal(|ui| {
                            let on = !self.busy(&v.mount);
                            if ui
                                .add_enabled(on, egui::Button::new("Verify now"))
                                .clicked()
                            {
                                todo.push(Todo::Start(Kind::Verify, d.id));
                            }
                            ui.label(
                                RichText::new(format!("{} waiting to be verified", size(waiting)))
                                    .color(WARN),
                            );
                        });
                    }
                }
            })
        });
        let Slot::Ready(d, v) = s else { return };
        // Under the buttons, so they still get their own clicks.
        let r = ui.interact(
            shown.response.rect,
            ui.scope_id().with(("slot menu", i)),
            Sense::hover(),
        );
        let hit = ui.input(|x| x.pointer.secondary_clicked()) && r.contains_pointer();
        egui::Popup::menu(&r)
            .open_memory(hit.then_some(egui::SetOpenCommand::Bool(true)))
            .at_pointer_fixed()
            .show(|ui| {
                ui.set_min_width(200.0);
                let idle = !self.busy(&v.mount);
                if ui.button(show_in()).clicked() {
                    todo.push(Todo::Reveal(v.mount.clone()));
                }
                if ui.add_enabled(idle, egui::Button::new("Eject")).clicked() {
                    todo.push(Todo::Work(Do::Eject(v.clone())));
                }
                if ui
                    .add_enabled(idle, egui::Button::new("Check health…"))
                    .clicked()
                {
                    todo.push(Todo::Work(Do::CheckHealth(v.clone())));
                }
                ui.separator();
                if ui.add_enabled(idle, egui::Button::new("Format…")).clicked() {
                    let w = Want::Mount(v.mount.clone());
                    todo.push(Todo::Work(Do::Format(w, Some(i), Some(d.name.clone()))));
                }
            });
    }

    fn backup_bar(&mut self, ui: &mut Ui, slots: &[Slot; 2], busy: bool, todo: &mut Vec<Todo>) {
        let ready = slots
            .iter()
            .filter(|s| matches!(s, Slot::Ready(..)))
            .count();
        let new = slots.iter().any(|s| matches!(s, Slot::New(..)));
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
                let later = &mut self.work.slots.later;
                ui.label("Verify");
                ui.radio_value(later, false, "now").on_hover_text(
                    "Reads every copy back right away and compares it. Takes about twice as long \
                     as copying.",
                );
                ui.radio_value(later, true, "later").on_hover_text(
                    "Only copies, in about half the time. Nothing counts as backed up until you \
                     verify the drives. That doesn't need the originals, so it can run overnight.",
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let on = !busy && ready > 0 && !self.work.sources.is_empty();
                    let t = match ready {
                        2 => "Back up to both",
                        _ => "Back up",
                    };
                    if primary(ui, t, on).clicked() {
                        todo.push(Todo::Work(Do::BackUp));
                    }
                    let why = match () {
                        _ if busy => "",
                        _ if ready == 0 && new => "Name a drive to continue",
                        _ if ready == 0 => "Plug in a backup drive",
                        _ if self.work.sources.is_empty() => "Add something to back up",
                        _ if ready == 1 && new => "Name the other drive, or you'll have one copy",
                        _ if ready == 1 => "This makes only one copy",
                        _ => "",
                    };
                    ui.label(RichText::new(why).color(WARN));
                });
            });
        });
    }

    /// Two archive drives side by side.
    fn pair_card(
        &self,
        ui: &mut Ui,
        (a, av): (&Drive, &Volume),
        (b, bv): (&Drive, &Volume),
        todo: &mut Vec<Todo>,
    ) {
        if a.files == 0 && b.files == 0 {
            return;
        }
        let idle = !self.busy(&av.mount) && !self.busy(&bv.mount);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(strong("Are they the same?").size(17.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let t = util::duration(a.size.max(b.size) as f64 / 150e6);
                    if ui
                        .add_enabled(idle, egui::Button::new("Full verify"))
                        .on_hover_text(format!(
                            "Reads every file on both drives and matches the hashes, which also \
                             finds damage. Takes about {t}. You can stop and carry on later."
                        ))
                        .clicked()
                    {
                        todo.push(Todo::Start(Kind::Check, a.id));
                        todo.push(Todo::Start(Kind::Check, b.id));
                    }
                    if primary(ui, "Quick compare", idle)
                        .on_hover_text(
                            "Compares names, sizes and dates. Finds missing and incomplete files \
                             in seconds to minutes, but can't see damage.",
                        )
                        .clicked()
                    {
                        todo.push(Todo::Work(Do::Compare));
                    }
                });
            });
            let Some(c) = self
                .work
                .slots
                .compared
                .as_ref()
                .filter(|c| (c.a, c.b) == (a.id, b.id))
            else {
                ui.label(
                    RichText::new("A quick compare takes seconds to minutes and changes nothing.")
                        .color(DIM),
                );
                return;
            };
            let bytes = |v: &[ditto::pair::Item]| v.iter().map(|i| i.size).sum::<u64>();
            let files = |v: &[ditto::pair::Item]| v.iter().map(|i| i.files).sum::<u64>();
            if c.identical() {
                ui.label(
                    strong(format!(
                        "Identical: {} on both drives",
                        plural(c.files, "file", "files")
                    ))
                    .color(GOOD),
                );
            } else {
                ui.label(strong("Not identical").color(WARN));
            }
            let v = if c.verified == 0 {
                "Compared by name, size and date. None of it has been verified on both drives."
                    .to_string()
            } else {
                format!(
                    "Compared by name, size and date. {} of {} files are also verified on both \
                     drives, the oldest on {}.",
                    count(c.verified),
                    count(c.files),
                    date(c.verified_at)
                )
            };
            wrap(ui, &v, DIM);
            for (h, d, v) in [(c.hidden[0], a, av), (c.hidden[1], b, bv)] {
                let Some(h) = h else { continue };
                ui.add_space(4.0);
                wrap(ui, &format!("{}: {}.", d.name, h.why()), WARN);
                if h.trash <= h.size / 2
                    && ui
                        .add_enabled(idle, egui::Button::new("Check health…"))
                        .clicked()
                {
                    todo.push(Todo::Work(Do::CheckHealth(v.clone())));
                }
            }
            for ((n, s), d) in [(c.pieces[0], a), (c.pieces[1], b)] {
                if n > 0 {
                    let t = format!(
                        "{} also has {}, {}, in FOUND.000. A repair left them there. They aren't \
                         your files, so they aren't copied.",
                        d.name,
                        plural(n, "recovered piece", "recovered pieces"),
                        size(s)
                    );
                    wrap(ui, &t, DIM);
                }
            }
            for (items, on, from, to, room) in [
                (&c.only_a, &a.name, a.id, b, c.free[1]),
                (&c.only_b, &b.name, b.id, a, c.free[0]),
            ] {
                if items.is_empty() {
                    continue;
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(strong(format!(
                        "Only on {on}: {}, {}",
                        plural(files(items), "file", "files"),
                        size(bytes(items))
                    )));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                idle && !self.changing() && bytes(items) < room,
                                egui::Button::new(format!("Copy them to {}", to.name)),
                            )
                            .clicked()
                        {
                            todo.push(Todo::Work(Do::CopyAcross(from, to.id)));
                        }
                    });
                });
                if bytes(items) >= room {
                    wrap(
                        ui,
                        &format!(
                            "They don't fit: {} has {} free, so it's {} short.",
                            to.name,
                            size(room),
                            size(bytes(items) - room)
                        ),
                        WARN,
                    );
                }
                let v: Vec<(String, String)> = items
                    .iter()
                    .map(|i| (i.path.clone(), size(i.size)))
                    .collect();
                problems(ui, &v[..v.len().min(12)], theme::TEXT);
                if v.len() > 12 {
                    ui.label(
                        RichText::new(format!("and {} more", count(v.len() as u64 - 12)))
                            .color(DIM),
                    );
                }
            }
            if !c.differ.is_empty() {
                ui.add_space(6.0);
                ui.label(strong(format!(
                    "On both, but not the same: {}",
                    count(c.differ.len() as u64)
                )));
                wrap(
                    ui,
                    "DITTO doesn't know which one is right, so it changes neither. A full verify \
                     shows if one of them is damaged.",
                    DIM,
                );
                let v: Vec<(String, String)> = c
                    .differ
                    .iter()
                    .map(|(x, y, w)| {
                        (
                            x.path.clone(),
                            format!("{w} ({} and {})", size(x.size), size(y.size)),
                        )
                    })
                    .collect();
                problems(ui, &v, WARN);
            }
        });
    }

    // ----- index ----------------------------------------------------------------------------

    /// Makes the rows again when something they depend on changed.
    fn index_lines(&mut self) {
        let want = (
            self.query.trim().to_lowercase(),
            self.index.filter,
            self.hits.0.len() + self.hits.1.len() + self.projects.as_ref().map_or(0, Vec::len),
        );
        if self.index.made.as_ref() == Some(&want) {
            return;
        }
        let mut out: Vec<Line> = Vec::new();
        let st = &self.index.standing;
        if !want.0.is_empty() {
            // The same thing on several drives is one row.
            let mut seen: HashMap<(Option<[u8; 16]>, String, u64), usize> = HashMap::new();
            for f in &self.hits.0 {
                let e = &f.entry;
                let t = st.get(e.id);
                let key = match e.hash.or(e.content) {
                    Some(h) => (Some(h), String::new(), e.size),
                    None => (None, e.name.to_lowercase(), e.size),
                };
                let work = self
                    .drives
                    .iter()
                    .any(|d| d.id == e.drive && d.role != Role::Backup);
                let line = Line {
                    entry: e.clone(),
                    drive: e.drive,
                    path: join(&f.folder, &e.name),
                    depth: 0,
                    status: t.status(),
                    place: standing::short(&st.names(t.on)),
                    project: None,
                    was: f.was.clone(),
                    more: vec![],
                };
                match seen.get(&key) {
                    // The one on the working drive is the one that can be acted on.
                    Some(i) if work => out[*i] = line,
                    Some(_) => {}
                    None => {
                        seen.insert(key, out.len());
                        out.push(line);
                    }
                }
            }
            for (i, (drive, on, name)) in self.hits.1.iter().enumerate() {
                out.push(listed(-1 - i as i64, *drive, name, on.clone(), None));
            }
        } else {
            for (i, p) in self.shown_projects() {
                let p = &*p;
                let Some((x, _)) = standing::main_place(p) else {
                    let names: Vec<&str> = p.places.iter().map(|x| x.drive_name.as_str()).collect();
                    out.push(listed(
                        -1 - i as i64,
                        p.places.first().map_or(0, |x| x.drive),
                        &p.title,
                        standing::short(&names),
                        Some(i),
                    ));
                    continue;
                };
                let e = x.entry.clone().unwrap();
                let t = st.get(e.id);
                let names: Vec<&str> = {
                    let mut n = st.names(t.on);
                    for q in &p.places {
                        if !n.contains(&q.drive_name.as_str()) {
                            n.push(&q.drive_name);
                        }
                    }
                    n
                };
                out.push(Line {
                    path: e.name.clone(),
                    depth: 0,
                    status: standing::project_status(p, t.status()),
                    place: standing::short(&names),
                    drive: x.drive,
                    project: Some(i),
                    was: String::new(),
                    more: vec![],
                    entry: e.clone(),
                });
                let mut spots = vec![(e.clone(), e.name.clone())];
                spots.extend(
                    p.places
                        .iter()
                        .filter_map(|q| q.entry.clone())
                        .filter(|o| o.id != e.id)
                        .map(|o| {
                            let n = o.name.clone();
                            (o, n)
                        }),
                );
                self.add_open(&mut out, &spots, 1);
            }
        }
        if let Some(f) = self.index.filter {
            // Whatever matches, with the folders around it.
            let mut keep = vec![false; out.len()];
            for i in 0..out.len() {
                if out[i].status == f {
                    let mut d = out[i].depth;
                    keep[i] = true;
                    for j in (0..i).rev() {
                        if out[j].depth < d {
                            keep[j] = true;
                            d = out[j].depth;
                        }
                        if d == 0 {
                            break;
                        }
                    }
                }
            }
            let mut i = 0;
            out.retain(|_| {
                i += 1;
                keep[i - 1]
            });
        }
        self.index.lines = out;
        self.index.made = Some(want);
    }

    /// The projects on the Index page, each with its place in the whole list.
    fn shown_projects(&self) -> Vec<(usize, std::borrow::Cow<'_, Project>)> {
        use std::borrow::Cow;
        let all = self.projects.as_deref().unwrap_or_default();
        let Some((_, on)) = &self.index.only else {
            return all.iter().map(Cow::Borrowed).enumerate().collect();
        };
        all.iter()
            .enumerate()
            .filter(|(_, p)| p.places.iter().any(|x| on.contains(&x.drive)))
            .map(|(i, p)| {
                let mut p = p.clone();
                p.places.retain(|x| on.contains(&x.drive));
                (i, Cow::Owned(p))
            })
            .collect()
    }

    /// What's in an open folder, on every drive that has it.
    fn add_open(&self, out: &mut Vec<Line>, spots: &standing::Spots, depth: usize) {
        if !self.index.open.contains(&spots[0].0.id) {
            return;
        }
        let st = &self.index.standing;
        let working: HashSet<i64> = self
            .drives
            .iter()
            .filter(|d| d.role != Role::Backup)
            .map(|d| d.id)
            .collect();
        for row in standing::inside(&self.cat, spots, &working).unwrap_or_default() {
            let (c, path) = row[0].clone();
            let t = st.get(c.id);
            let on = row
                .iter()
                .fold(t.on, |on, (e, _)| on | st.get(e.id).on | st.bit(e.drive));
            out.push(Line {
                drive: c.drive,
                path,
                depth,
                status: t.status(),
                place: standing::short(&st.names(on)),
                project: None,
                was: String::new(),
                more: row[1..].to_vec(),
                entry: c.clone(),
            });
            if c.kind == DIR {
                self.add_open(out, &row, depth + 1);
            }
        }
    }

    /// Where a row is right now, if its drive is plugged in.
    fn path_of(&self, l: &Line) -> Option<PathBuf> {
        if l.status == Status::Listed {
            return None;
        }
        self.plugged()
            .into_iter()
            .find(|(d, _)| *d == l.drive)
            .map(|(_, v)| v.mount.join(&l.path))
    }

    /// The picked rows, without those inside another picked one.
    fn picked_lines(&self) -> Vec<&Line> {
        let v: Vec<&Line> = self
            .index
            .lines
            .iter()
            .filter(|l| self.index.picked.contains(&l.entry.id))
            .collect();
        v.iter()
            .filter(|l| {
                !v.iter().any(|o| {
                    o.drive == l.drive
                        && o.entry.id != l.entry.id
                        && ditto::safety::within(&l.path, &o.path)
                })
            })
            .copied()
            .collect()
    }

    /// Does something with the picked rows that are plugged in.
    fn on_picked(&self, todo: &mut Vec<Todo>, make: impl Fn(Vec<PathBuf>) -> Vec<Do>) {
        let lines = self.picked_lines();
        let here: Vec<PathBuf> = lines.iter().filter_map(|l| self.path_of(l)).collect();
        if here.len() < lines.len() || here.is_empty() {
            let away = lines.iter().find(|l| self.path_of(l).is_none());
            let name = away.map(|l| self.drive_name(l.drive)).unwrap_or_default();
            todo.push(Todo::Say(format!("Plug in {name} first")));
            return;
        }
        todo.extend(make(here).into_iter().map(Todo::Work));
    }

    fn pick(&mut self, i: usize, m: Modifiers) {
        let id = self.index.lines[i].entry.id;
        if m.command {
            if !self.index.picked.remove(&id) {
                self.index.picked.insert(id);
            }
        } else if let (true, Some(from)) = (
            m.shift,
            self.index
                .last
                .and_then(|l| self.index.lines.iter().position(|x| x.entry.id == l)),
        ) {
            self.index.picked = self.index.lines[from.min(i)..=from.max(i)]
                .iter()
                .map(|l| l.entry.id)
                .collect();
            return;
        } else {
            self.index.picked = HashSet::from([id]);
        }
        self.index.last = Some(id);
        self.look_up(i);
    }

    /// Every copy of a row.
    fn look_up(&mut self, i: usize) {
        let l = self.index.lines[i].clone();
        let mut v: Vec<(i64, String, i64)> = Vec::new();
        match l.project.and_then(|p| self.projects.as_ref()?.get(p)) {
            Some(p) => {
                for x in &p.places {
                    let at = x.entry.as_ref().map_or(0, |e| self.oldest(e));
                    v.push((x.drive, x.name.clone(), at));
                }
            }
            None => {
                v.push((l.drive, l.path.clone(), self.oldest(&l.entry)));
                for (f, sure) in self.cat.elsewhere(&l.entry).unwrap_or_default() {
                    if sure {
                        v.push((
                            f.entry.drive,
                            join(&f.folder, &f.entry.name),
                            self.oldest(&f.entry),
                        ));
                    }
                }
                for (e, path) in &l.more {
                    if !v.iter().any(|x| x.0 == e.drive && x.1 == *path) {
                        v.push((e.drive, path.clone(), self.oldest(e)));
                    }
                }
            }
        }
        v.sort_by_cached_key(|x| {
            let d = self.drives.iter().find(|d| d.id == x.0);
            (
                d.is_some_and(|d| d.role == Role::Backup),
                ditto::catalog::natural(&self.drive_name(x.0)),
            )
        });
        self.index.copies = v;
    }

    /// When the file, or the one checked longest ago in a folder, was verified. 0 = not all of it.
    fn oldest(&self, e: &Entry) -> i64 {
        if e.kind != DIR {
            return e.checked.max(0);
        }
        self.cat.oldest_check(e).unwrap_or(0)
    }

    pub(super) fn index_page(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        ui.add_space(12.0);
        if self.projects.is_none() {
            working(ui, "Reading the index");
            return;
        }
        if let (Some((name, on)), true) = (self.index.only.clone(), self.query.trim().is_empty()) {
            let names: Vec<String> = on.iter().map(|d| self.drive_name(*d)).collect();
            ui.horizontal(|ui| {
                ui.label(strong(&name).size(20.0));
                ui.label(RichText::new(names.join(", ")).color(DIM));
                if ui.button("Show every drive").clicked() {
                    todo.push(Todo::Work(Do::OnlySet(None)));
                }
            });
            ui.add_space(6.0);
        }
        ui.horizontal_wrapped(|ui| {
            let all = self.shown_projects();
            let mut n: HashMap<Status, usize> = HashMap::new();
            for (_, p) in &all {
                let s = standing::of_project(p, &self.index.standing);
                *n.entry(s).or_default() += 1;
            }
            if chip(
                ui,
                "Everything",
                all.len(),
                None,
                self.index.filter.is_none(),
            )
            .clicked()
            {
                self.index.filter = None;
            }
            for s in Status::ALL {
                let k = n.get(&s).copied().unwrap_or(0);
                // The two in between only show up when there is something in them.
                if k == 0 && matches!(s, Status::Waiting | Status::Unread | Status::Listed) {
                    continue;
                }
                let on = self.index.filter == Some(s);
                if chip(ui, s.label(), k, Some(color(s)), on)
                    .on_hover_text(s.about())
                    .clicked()
                {
                    self.index.filter = (!on).then_some(s);
                }
            }
            if ui
                .button("Duplicates…")
                .on_hover_text("Files that take up space more than once")
                .clicked()
            {
                todo.push(Todo::Show(View::Duplicates));
            }
            let (t, tip) = match () {
                _ if !self.online.trouble.is_empty() => (
                    RichText::new("Online: not updated").color(WARN),
                    self.online.trouble.clone(),
                ),
                _ if self.online.cfg.on() => (
                    RichText::new("Online"),
                    format!("Updated {}", date_time(self.online.cfg.sent)),
                ),
                _ => (
                    RichText::new("Put it online…"),
                    "See and search this from your phone or any computer".into(),
                ),
            };
            if ui.button(t).on_hover_text(tip).clicked() {
                todo.push(Todo::Work(Do::Online));
            }
        });
        self.loose_files(ui, todo);
        ui.add_space(8.0);
        self.index_lines();
        if self.index.lines.is_empty() {
            if self.searching {
                working(ui, "Searching");
            } else if !self.query.trim().is_empty() {
                empty(ui, "Nothing found", "Try fewer letters, or another word.");
            } else if self.drives.is_empty() {
                empty(
                    ui,
                    "No drives yet",
                    "Plug in a drive and press Index on the left. DITTO only reads it. After that \
                     you can search it here, plugged in or not.",
                );
            } else {
                empty(ui, "Nothing here", "No project has this status.");
            }
            return;
        }
        egui::Panel::bottom("picked")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(SELECTED)
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(14, 9))
                    .outer_margin(egui::Margin::symmetric(0, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let n = self.index.picked.len();
                    let key = if cfg!(target_os = "macos") {
                        "Cmd"
                    } else {
                        "Ctrl"
                    };
                    ui.label(strong(format!("{n} selected")));
                    ui.add(
                        egui::Label::new(format!(
                            "{key} or Shift to select more, right-click for options"
                        ))
                        .truncate(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.actions(ui, n, todo);
                    });
                });
            });
        egui::Panel::right("copies")
            .default_size(300.0)
            .size_range(240.0..=520.0)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .corner_radius(8)
                    .inner_margin(14)
                    .outer_margin(egui::Margin {
                        left: 10,
                        ..Default::default()
                    }),
            )
            .show(ui, |ui| self.copies_panel(ui));
        self.index_table(ui, todo);
    }

    /// The list is made of folders, so it says where there are files outside of them.
    fn loose_files(&self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        if self.index.filter.is_some() || !self.query.trim().is_empty() {
            return;
        }
        let only = self.index.only.as_ref().map(|o| &o.1);
        // Every drive of a set holds the same, so one of them will do.
        let mut sets: Vec<String> = Vec::new();
        let v: Vec<_> = self
            .index
            .loose
            .iter()
            .filter(|l| only.is_none_or(|o| o.contains(&l.0)))
            .filter(|l| {
                let Some((key, ..)) = util::set_of(&l.1) else {
                    return true;
                };
                let new = !sets.contains(&key);
                sets.push(key);
                new
            })
            .collect();
        if v.is_empty() {
            return;
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Files in no folder:").color(DIM));
            for (d, name, n, s) in v {
                let t = format!("{} on {name}, {}", count(*n), size(*s));
                if ui.link(t).clicked() {
                    todo.push(Todo::Open(*d, None, None));
                }
                ui.add_space(8.0);
            }
        });
    }

    fn actions(&self, ui: &mut Ui, n: usize, todo: &mut Vec<Todo>) {
        let on = n > 0;
        if ui
            .add_enabled(on, egui::Button::new("Delete what's archived…"))
            .clicked()
        {
            self.on_picked(todo, |v| vec![Do::MakeSpace(v)]);
        }
        if ui
            .add_enabled(n == 1, egui::Button::new("Reorganize…"))
            .clicked()
        {
            self.reorganize_picked(todo);
        }
        if ui.add_enabled(on, egui::Button::new("Back up…")).clicked() {
            self.on_picked(todo, |v| v.into_iter().map(Do::AddSource).collect());
        }
    }

    fn reorganize_picked(&self, todo: &mut Vec<Todo>) {
        let Some(l) = self.picked_lines().into_iter().next() else {
            return;
        };
        let backup = self
            .drives
            .iter()
            .any(|d| d.id == l.drive && d.role == Role::Backup);
        if backup && !l.path.contains('/') {
            todo.push(Todo::Work(Do::Reorganize(l.drive, l.path.clone())));
        } else if backup {
            todo.push(Todo::Say(
                "Choose the whole project to reorganize it".into(),
            ));
        } else {
            self.on_picked(todo, |v| v.into_iter().take(1).map(Do::SortHere).collect());
        }
    }

    fn index_table(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        let w = ui.available_width();
        let mut click: Option<(usize, bool)> = None;
        let mut fold: Option<i64> = None;
        let mods = ui.input(|i| i.modifiers);
        TableBuilder::new(ui)
            .id_salt("index")
            .sense(Sense::click())
            .auto_shrink([false, false])
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::exact((w * 0.34).max(190.0)).clip(true))
            .column(Column::exact(184.0).clip(true))
            .column(Column::remainder().at_least(120.0).clip(true))
            .column(Column::exact(96.0))
            .header(30.0, |mut h| {
                h.col(|ui| head(ui, "Name", false));
                h.col(|ui| head(ui, "Status", false));
                h.col(|ui| head(ui, "Where it is", false));
                h.col(|ui| head(ui, "Size", true));
            })
            .body(|b| {
                b.rows(TALL, self.index.lines.len(), |mut row| {
                    let i = row.index();
                    let l = &self.index.lines[i];
                    row.set_selected(self.index.picked.contains(&l.entry.id));
                    row.col(|ui| {
                        ui.add_space(4.0 + l.depth as f32 * 20.0);
                        if l.entry.kind == DIR
                            && l.status != Status::Listed
                            && self.query.trim().is_empty()
                        {
                            let open = self.index.open.contains(&l.entry.id);
                            let (r, resp) =
                                ui.allocate_exact_size(egui::vec2(20.0, TALL), Sense::click());
                            triangle(ui, r, open);
                            if resp.clicked() {
                                fold = Some(l.entry.id);
                            }
                        } else {
                            ui.add_space(28.0);
                        }
                        icon(ui, l.entry.kind, ACCENT);
                        ui.add(egui::Label::new(&l.entry.name).truncate());
                        if !l.was.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("was {}", l.was)).small().color(DIM),
                                )
                                .truncate(),
                            );
                        }
                    });
                    row.col(|ui| mark(ui, l.status));
                    row.col(|ui| {
                        ui.add(egui::Label::new(RichText::new(&l.place).color(DIM)).truncate());
                    });
                    row.col(|ui| {
                        if l.status != Status::Listed {
                            right(ui, &size(l.entry.size), theme::TEXT)
                        }
                    });
                    let r = row.response();
                    if r.clicked() {
                        click = Some((i, false));
                    }
                    if r.double_clicked() && l.entry.kind == DIR {
                        fold = Some(l.entry.id);
                    }
                    if r.secondary_clicked() && !self.index.picked.contains(&l.entry.id) {
                        click = Some((i, true));
                    }
                    r.context_menu(|ui| {
                        ui.set_min_width(230.0);
                        let here = self.path_of(l);
                        let n = self.index.picked.len().max(1);
                        if ui
                            .add_enabled(here.is_some(), egui::Button::new(show_in()))
                            .clicked()
                        {
                            todo.push(Todo::Reveal(here.clone().unwrap()));
                            ui.close();
                        }
                        if let (Some(_), true) = (l.project, self.online.cfg.on()) {
                            let t = if self.is_hidden_online(&l.entry.name) {
                                "Show on the online index"
                            } else {
                                "Keep off the online index"
                            };
                            if ui.button(t).clicked() {
                                todo.push(Todo::Work(Do::HideOnline(l.entry.name.clone())));
                                ui.close();
                            }
                        }
                        if ui.button("Copy path").clicked() {
                            todo.push(Todo::Copy(match &here {
                                Some(p) => p.display().to_string(),
                                None => format!("{}/{}", self.drive_name(l.drive), l.path),
                            }));
                            ui.close();
                        }
                        if ui
                            .button(format!("Browse {}", self.drive_name(l.drive)))
                            .clicked()
                        {
                            let at = (l.status != Status::Listed).then_some(l.entry.id);
                            todo.push(Todo::Open(l.drive, l.entry.parent, at));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Back up…").clicked() {
                            self.on_picked(todo, |v| v.into_iter().map(Do::AddSource).collect());
                            ui.close();
                        }
                        if ui
                            .add_enabled(n == 1, egui::Button::new("Reorganize…"))
                            .clicked()
                        {
                            self.reorganize_picked(todo);
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .button(RichText::new("Delete what's archived…").color(BAD))
                            .clicked()
                        {
                            self.on_picked(todo, |v| vec![Do::MakeSpace(v)]);
                            ui.close();
                        }
                    });
                });
            });
        if let Some(id) = fold {
            if !self.index.open.remove(&id) {
                self.index.open.insert(id);
            }
            self.index.stale();
        } else if let Some((i, second)) = click {
            self.pick(i, if second { Modifiers::NONE } else { mods });
        }
    }

    fn copies_panel(&mut self, ui: &mut Ui) {
        let Some(l) = self
            .index
            .last
            .and_then(|id| self.index.lines.iter().find(|l| l.entry.id == id))
        else {
            ui.label(RichText::new("Click something to see every copy of it").color(DIM));
            return;
        };
        let on: HashSet<i64> = self.plugged().into_iter().map(|(d, _)| d).collect();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(egui::Label::new(strong(&l.entry.name).size(18.0)).wrap());
                if l.status != Status::Listed {
                    ui.label(
                        RichText::new(format!(
                            "{}, {}",
                            size(l.entry.size),
                            plural(l.entry.files, "file", "files")
                        ))
                        .color(DIM),
                    );
                }
                ui.add_space(6.0);
                egui::Frame::new()
                    .fill(color(l.status).gamma_multiply(0.22))
                    .corner_radius(7)
                    .inner_margin(10)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| mark(ui, l.status));
                        wrap(ui, l.status.about(), theme::TEXT);
                    });
                ui.add_space(8.0);
                ui.label(strong("Every copy"));
                for (d, path, checked) in &self.index.copies {
                    let Some(drive) = self.drives.iter().find(|x| x.id == *d) else {
                        continue;
                    };
                    egui::Frame::new()
                        .fill(theme::RAISED)
                        .corner_radius(7)
                        .inner_margin(9)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let backup = drive.role == Role::Backup;
                                disk_picture(ui, if backup { ACCENT } else { DIM }, 26.0);
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.add(egui::Label::new(strong(&drive.name)).truncate());
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                let up = on.contains(d);
                                                ui.label(
                                                    RichText::new(if up {
                                                        "Online"
                                                    } else {
                                                        "Offline"
                                                    })
                                                    .small()
                                                    .color(if up { GOOD } else { DIM }),
                                                );
                                                ring(ui, up);
                                            },
                                        );
                                    });
                                    let t = match (backup, *checked) {
                                        (false, _) => "Working drive".to_string(),
                                        _ if l.status == Status::Listed => {
                                            "From your list, not scanned yet".to_string()
                                        }
                                        (_, 0) => "Not verified".to_string(),
                                        (_, c) => format!("Verified {}", date(c)),
                                    };
                                    ui.label(RichText::new(t).small().color(DIM));
                                    ui.add(
                                        egui::Label::new(RichText::new(path).small().color(DIM))
                                            .truncate(),
                                    )
                                    .on_hover_text(path);
                                });
                            });
                        });
                }
            });
    }

    // ----- making space ---------------------------------------------------------------------

    pub(super) fn space_page(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        ui.add_space(8.0);
        if ui.link("Back to Index").clicked() {
            todo.push(Todo::Show(View::Index));
        }
        let looking = self.running(Kind::Review) || self.running(Kind::Compare);
        let busy = self.changing() || looking;
        let s = &self.work.space;
        let (mut gone, mut gone_size, mut kept_size) = (0, 0, 0);
        for v in &s.verdicts {
            let whole = v.locked.iter().any(|(p, _)| p.is_empty());
            let z: u64 = v.parts.iter().map(|p| p.size).sum();
            if whole {
                kept_size += v.size;
            } else {
                gone += v.parts.iter().map(|p| p.files).sum::<u64>();
                gone_size += z;
                kept_size += v.size.saturating_sub(z);
            }
        }
        title(
            ui,
            "Make space",
            "Deletes only what has two verified backups. The rest stays",
        );
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.suggested(ui, "delete", todo);
                card(ui, |ui| {
                    let s = &self.work.space;
                    if let Some(i) = work::chosen(ui, &s.items, !busy, |_, _| {}) {
                        todo.push(Todo::Work(Do::DropSpace(i)));
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Add folders…"))
                            .clicked()
                        {
                            todo.push(Todo::Work(Do::ChooseSpace));
                        }
                        if looking {
                            ui.spinner();
                            ui.label(RichText::new("Looking for the backups").color(DIM));
                        }
                    });
                });
                if self.work.space.verdicts.is_empty() {
                    if !looking {
                        ui.label(
                            RichText::new("Choose a folder on a working drive, or drop one here.")
                                .color(DIM),
                        );
                    }
                    self.waiting_card(ui, busy, todo);
                    return;
                }
                share(ui, gone_size, kept_size);
                ui.add_space(8.0);
                ui.columns(2, |c| {
                    card(&mut c[0], |ui| left(ui, |ui| self.goes_list(ui, gone)));
                    card(&mut c[1], |ui| left(ui, |ui| self.stays_list(ui, todo)));
                });
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
                        ui.checkbox(
                            &mut self.work.space.reread,
                            "Read everything again first",
                        )
                        .on_hover_text(
                            "Compares every file with its hash before anything goes. Without it, \
                             DITTO makes sure the size and date haven't changed since the backup.",
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let t = format!("Delete {}", plural(gone, "file", "files"));
                            if danger(ui, &t, !busy && gone > 0).clicked() {
                                todo.push(Todo::Dialog(Dialog::Clear(gone, gone_size, false)));
                            }
                            ui.label(
                                RichText::new("The backup drives don't have to be plugged in")
                                    .color(DIM),
                            );
                        });
                    });
                });
                if kept_size > 0 {
                    self.compare_card(ui, busy, todo);
                }
                self.waiting_card(ui, busy, todo);
            });
    }

    /// Things moved to "Ready to delete" by an earlier version.
    fn waiting_card(&self, ui: &mut Ui, busy: bool, todo: &mut Vec<Todo>) {
        if !self.work.holds.is_empty() {
            card(ui, |ui| self.held(ui, busy, todo));
        }
    }

    fn goes_list(&self, ui: &mut Ui, n: u64) {
        ui.label(strong(format!("Will be deleted: {}", plural(n, "file", "files"))).color(GOOD));
        // By folder, as they'd be looked for.
        let mut by: Vec<(String, u64, u64, String)> = Vec::new();
        for v in &self.work.space.verdicts {
            if v.locked.iter().any(|(p, _)| p.is_empty()) {
                continue;
            }
            let top = v
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            for p in &v.parts {
                let n = match p.path.split_once('/') {
                    Some((d, _)) => format!("{top}/{d}"),
                    None if p.path.is_empty() => top.clone(),
                    None => format!("{top}/{}", p.path),
                };
                match by.iter_mut().find(|b| b.0 == n) {
                    Some(b) => {
                        b.1 += p.files;
                        b.2 += p.size;
                    }
                    None => {
                        let on: Vec<&str> = v.kept_on.iter().map(String::as_str).collect();
                        by.push((n, p.files, p.size, standing::short(&on)));
                    }
                }
            }
        }
        for (n, f, z, on) in by.iter().take(30) {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(size(*z));
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(n).truncate())
                            .on_hover_text(format!("{}, on {on}", plural(*f, "file", "files")));
                    });
                });
            });
        }
        if by.len() > 30 {
            ui.label(RichText::new(format!("and {} more", by.len() - 30)).color(DIM));
        }
        let mut on: Vec<&str> = self
            .work
            .space
            .verdicts
            .iter()
            .flat_map(|v| v.kept_on.iter().map(String::as_str))
            .collect();
        on.sort();
        on.dedup();
        if !on.is_empty() {
            ui.add_space(4.0);
            let last = self
                .drives
                .iter()
                .filter(|d| on.contains(&d.name.as_str()))
                .filter_map(|d| self.cat.oldest_on(d.id).ok().filter(|c| *c > 0))
                .min();
            let mut t = format!("Backed up on {}.", standing::short(&on));
            if let Some(c) = last {
                t += &format!(" Last verified {}.", date(c));
            }
            wrap(ui, &t, DIM);
        }
    }

    fn stays_list(&self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        let all: Vec<(String, String)> = self
            .work
            .space
            .verdicts
            .iter()
            .flat_map(|v| {
                let top = v
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                v.locked.iter().map(move |(p, w)| {
                    (
                        if p.is_empty() {
                            top.clone()
                        } else {
                            format!("{top}/{p}")
                        },
                        w.clone(),
                    )
                })
            })
            .collect();
        ui.label(
            strong(format!(
                "Stays: {}",
                plural(all.len() as u64, "item", "items")
            ))
            .color(WARN),
        );
        if all.is_empty() {
            ui.label(RichText::new("Nothing. All of it is archived.").color(DIM));
            return;
        }
        // The same reason for many files is said once.
        let mut by: Vec<(&str, Vec<&str>)> = Vec::new();
        for (p, w) in &all {
            match by.iter_mut().find(|x| x.0 == w) {
                Some(x) => x.1.push(p),
                None => by.push((w, vec![p])),
            }
        }
        for (why, files) in by.iter().take(12) {
            ui.add_space(2.0);
            wrap(ui, why, WARN);
            for f in files.iter().take(8) {
                ui.add(egui::Label::new(*f).truncate()).on_hover_text(*f);
            }
            if files.len() > 8 {
                let n = files.len() as u64 - 8;
                ui.label(RichText::new(format!("and {} more", count(n))).color(DIM));
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Back these up…").clicked() {
                for p in &self.work.space.items {
                    todo.push(Todo::Work(Do::AddSource(p.clone())));
                }
            }
        });
    }

    /// The way around the hashes: a compare with two drives that are plugged in.
    fn compare_card(&self, ui: &mut Ui, busy: bool, todo: &mut Vec<Todo>) {
        let drives = self.slot_drives();
        let one = match self.work.space.items.as_slice() {
            [p] if p.is_dir() => Some(p.clone()),
            _ => None,
        };
        card(ui, |ui| {
            ui.label(strong("Compare and delete").size(17.0));
            wrap(
                ui,
                "For a folder that's on two backup drives but was never verified. DITTO compares \
                 every name, size and date, copies whatever is missing, and compares again. If \
                 everything is there, you can delete the folder. This can't see a backup that is \
                 damaged on the inside.",
                DIM,
            );
            ui.horizontal(|ui| {
                let on = one.is_some() && drives.len() == 2 && !busy;
                if ui
                    .add_enabled(on, egui::Button::new("Compare, and copy what's missing"))
                    .clicked()
                {
                    todo.push(Todo::Work(Do::CompareSpace(one.clone().unwrap())));
                }
                let t = match (&one, drives.len()) {
                    (None, _) => "Choose one folder for this".to_string(),
                    (_, 2) => format!("with {} and {}", drives[0].0.name, drives[1].0.name),
                    _ => "Plug in both backup drives for this".to_string(),
                };
                ui.label(RichText::new(t).color(DIM));
            });
            let Some(a) = self
                .work
                .space
                .against
                .as_ref()
                .filter(|a| Some(&a.folder) == one.as_ref())
            else {
                return;
            };
            ui.add_space(6.0);
            for s in &a.sides {
                let n = s.missing.len() + s.differ.len();
                if n == 0 {
                    ui.label(
                        RichText::new(format!(
                            "{}: all {} are there",
                            s.name,
                            plural(a.files, "file", "files")
                        ))
                        .color(GOOD),
                    );
                } else {
                    let first = s
                        .missing
                        .first()
                        .map(|i| format!("{} is missing", i.path))
                        .or(s.differ.first().map(|(p, w)| format!("{p}: {w}")))
                        .unwrap_or_default();
                    wrap(
                        ui,
                        &format!("{}: {} still not right. {first}", s.name, count(n as u64)),
                        BAD,
                    );
                }
            }
            problems(ui, &a.stuck, BAD);
            if self.work.space.copied {
                ui.label(RichText::new("What was missing has been copied.").color(DIM));
            }
            if a.complete() {
                let t = format!("Delete all {}", plural(a.files, "file", "files"));
                if danger(ui, &t, !busy).clicked() {
                    todo.push(Todo::Dialog(Dialog::Clear(a.files, a.size, true)));
                }
            }
        });
    }

    pub(super) fn clear_dialog(
        &self,
        ui: &mut Ui,
        files: u64,
        bytes: u64,
        compared: bool,
        todo: &mut Vec<Todo>,
    ) -> bool {
        ui.heading(format!("Delete {}?", plural(files, "file", "files")));
        for p in self.work.space.items.iter().take(6) {
            ui.label(p.display().to_string());
        }
        let t = if compared {
            format!(
                "This frees {} and can't be undone. The backups were compared by name, size and \
                 date only, so a copy that's damaged on the inside wouldn't be noticed. DITTO \
                 compares once more right before it deletes.",
                size(bytes)
            )
        } else {
            format!(
                "This frees {} and can't be undone. Your backups stay as they are, and so does \
                 everything that isn't archived.",
                size(bytes)
            )
        };
        wrap(ui, &t, theme::TEXT);
        let mut keep = true;
        ui.horizontal(|ui| {
            if danger(ui, &format!("Delete, and free {}", size(bytes)), true).clicked() {
                todo.push(Todo::Work(Do::Clear(compared)));
                keep = false;
            }
            if ui.button("Cancel").clicked() {
                keep = false;
            }
        });
        keep
    }

    // ----- Resolve --------------------------------------------------------------------------

    fn resolve_status(&self, k: &Known) -> (&'static str, Color32) {
        let waiting = !self.work.unread.is_empty();
        match () {
            _ if k.archived == 0 => ("Not archived", BAD),
            _ if k.archived < k.changed => ("Changed since archive", WARN),
            _ if !k.verified && waiting => ("Waiting to be verified", color(Status::Waiting)),
            _ => ("Archived", GOOD),
        }
    }

    pub(super) fn resolve_page(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        title(
            ui,
            "Resolve",
            "Link each project to its folder, then archive them together",
        );
        let busy = self.running(Kind::ListResolve) || self.running(Kind::ExportResolve);
        ui.horizontal(|ui| {
            let t = if self.work.resolve.known.is_empty() {
                "Show my Resolve projects"
            } else {
                "Refresh"
            };
            if primary(ui, t, !busy).clicked() {
                todo.push(Todo::Work(Do::ResolveProjects));
            }
            if busy {
                ui.spinner();
            }
            ui.label(
                RichText::new(
                    "Lists the library that's open in Resolve. Resolve has to be running.",
                )
                .color(DIM),
            );
        });
        ui.add_space(8.0);
        if self.work.resolve.known.is_empty() {
            empty(
                ui,
                "No Resolve projects yet",
                "Open DaVinci Resolve Studio, then press the button above. In Resolve, \
                 Preferences > System > General > External scripting using has to be set to Local.",
            );
            return;
        }
        let w = ui.available_width();
        egui::Panel::right("resolve_side")
            .exact_size((w * 0.36).clamp(320.0, 460.0))
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .corner_radius(8)
                    .inner_margin(16)
                    .outer_margin(egui::Margin {
                        left: 10,
                        bottom: 10,
                        ..Default::default()
                    }),
            )
            .show(ui, |ui| self.resolve_side(ui, busy, todo));
        let mut click = None;
        TableBuilder::new(ui)
            .id_salt("resolve")
            .sense(Sense::click())
            .auto_shrink([false, false])
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::remainder().at_least(160.0).clip(true))
            .column(Column::exact(190.0).clip(true))
            .column(Column::exact(190.0).clip(true))
            .column(Column::exact(110.0))
            .header(30.0, |mut h| {
                h.col(|ui| head(ui, "Resolve project", false));
                h.col(|ui| head(ui, "Project folder", false));
                h.col(|ui| head(ui, "Archive", false));
                h.col(|ui| head(ui, "Changed", true));
            })
            .body(|b| {
                let v = &self.work.resolve.known;
                b.rows(TALL, v.len(), |mut row| {
                    let k = &v[row.index()];
                    let id = (k.library.clone(), k.key.clone());
                    row.set_selected(self.work.resolve.at.as_ref() == Some(&id));
                    row.col(|ui| {
                        ui.add_space(6.0);
                        ui.add(egui::Label::new(strong(&k.name)).truncate())
                            .on_hover_text(format!("{} in {}", k.key, k.library));
                    });
                    row.col(|ui| {
                        let (t, c) = match Path::new(&k.folder).file_name() {
                            Some(n) => (n.to_string_lossy().into_owned(), theme::TEXT),
                            None => ("Not linked".into(), WARN),
                        };
                        ui.add(egui::Label::new(RichText::new(t).color(c)).truncate());
                    });
                    row.col(|ui| {
                        let (t, c) = self.resolve_status(k);
                        let (r, _) = ui.allocate_exact_size(egui::vec2(11.0, 11.0), Sense::hover());
                        ui.painter().rect_filled(r, 3.0, c);
                        ui.label(t);
                    });
                    row.col(|ui| {
                        if k.changed > 0 {
                            right(ui, &date(k.changed), DIM)
                        }
                    });
                    let r = row.response();
                    if r.clicked() || r.secondary_clicked() {
                        click = Some(id.clone());
                    }
                    r.context_menu(|ui| {
                        if ui.button("Link to a folder…").clicked() {
                            todo.push(Todo::Work(Do::ChooseLink(id.clone())));
                            ui.close();
                        }
                        let linked = !k.folder.is_empty();
                        if ui
                            .add_enabled(linked, egui::Button::new("Archive project"))
                            .clicked()
                        {
                            todo.push(Todo::Work(Do::Archive(id.clone())));
                            ui.close();
                        }
                        if ui
                            .add_enabled(linked, egui::Button::new(show_in()))
                            .clicked()
                        {
                            todo.push(Todo::Reveal(k.folder.clone().into()));
                            ui.close();
                        }
                        if ui
                            .add_enabled(linked, egui::Button::new("Unlink"))
                            .clicked()
                        {
                            todo.push(Todo::Work(Do::Link(id.clone(), String::new())));
                            ui.close();
                        }
                    });
                });
            });
        if let Some(id) = click {
            self.work.resolve.at = Some(id);
        }
    }

    /// Working folders a Resolve project could belong to: (name, where it is).
    fn folders_for(&self) -> Vec<(String, PathBuf)> {
        let here = self.plugged();
        self.projects
            .iter()
            .flatten()
            .flat_map(|p| &p.places)
            .filter(|x| x.role != Role::Backup && x.entry.is_some())
            .filter_map(|x| {
                let (_, v) = here.iter().find(|(d, _)| *d == x.drive)?;
                Some((x.name.clone(), v.mount.join(&x.name)))
            })
            .collect()
    }

    fn resolve_side(&self, ui: &mut Ui, busy: bool, todo: &mut Vec<Todo>) {
        let page = &self.work.resolve;
        let Some(k) = page
            .at
            .as_ref()
            .and_then(|(l, key)| page.known.iter().find(|k| k.library == *l && k.key == *key))
        else {
            ui.label(RichText::new("Click a project to link or archive it").color(DIM));
            return;
        };
        let id = (k.library.clone(), k.key.clone());
        ui.label(RichText::new("Resolve project").color(DIM));
        ui.add(egui::Label::new(strong(&k.name).size(18.0)).wrap());
        let linked = !k.folder.is_empty();
        let c = if linked { GOOD } else { WARN };
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 34.0), Sense::hover());
            let (a, b) = (r.center_top(), r.center_bottom());
            if linked {
                ui.painter().line_segment([a, b], Stroke::new(3.0, c));
            } else {
                ui.painter().extend(egui::Shape::dashed_line(
                    &[a, b],
                    Stroke::new(3.0, c),
                    5.0,
                    5.0,
                ));
            }
            ui.label(RichText::new(if linked { "Linked" } else { "Not linked yet" }).color(c));
        });
        let folders = self.folders_for();
        let names: Vec<&str> = folders.iter().map(|f| f.0.as_str()).collect();
        let guess = resolve::guess(&k.name, &names)
            .and_then(|n| folders.iter().find(|f| f.0 == n))
            .filter(|_| !linked);
        egui::Frame::new()
            .stroke(Stroke::new(1.5, c))
            .corner_radius(8)
            .inner_margin(12)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (kind, name, path) = match (linked, guess) {
                    (true, _) => (
                        "Linked folder",
                        Path::new(&k.folder)
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                        k.folder.clone(),
                    ),
                    (_, Some(g)) => ("Likely match", g.0.clone(), g.1.display().to_string()),
                    _ => ("Project folder", "Drop a folder here".into(), String::new()),
                };
                ui.label(RichText::new(kind).color(DIM));
                ui.add(egui::Label::new(strong(name).size(17.0)).wrap());
                if !path.is_empty() {
                    ui.add(egui::Label::new(RichText::new(path).small().color(DIM)).truncate());
                }
                ui.horizontal_wrapped(|ui| {
                    if let Some(g) = guess {
                        if primary(ui, "Link this folder", true).clicked() {
                            let p = g.1.display().to_string();
                            todo.push(Todo::Work(Do::Link(id.clone(), p)));
                        }
                    }
                    if ui.button("Choose a folder…").clicked() {
                        todo.push(Todo::Work(Do::ChooseLink(id.clone())));
                    }
                    if linked && ui.button("Unlink").clicked() {
                        todo.push(Todo::Work(Do::Link(id.clone(), String::new())));
                    }
                });
            });
        if !linked {
            ui.add_space(8.0);
            if ui
                .add_enabled(!busy, egui::Button::new("Back it up without a folder"))
                .on_hover_text("Saves only the .drp file, its stills and LUTs on the backup drives")
                .clicked()
            {
                let pick = resolve::Pick {
                    key: k.key.clone(),
                    into: None,
                };
                todo.push(Todo::Work(Do::Export(k.library.clone(), vec![pick])));
            }
            return;
        }
        ui.add_space(8.0);
        match page.footage.as_ref().filter(|f| f.0 == id) {
            Some((_, f)) if f.outside.is_empty() && f.offline.is_empty() => {
                ui.label(
                    RichText::new(format!(
                        "All {} are in this folder",
                        plural(f.clips, "file it uses", "files it uses")
                    ))
                    .color(GOOD),
                );
            }
            Some((_, f)) => {
                if !f.outside.is_empty() {
                    ui.label(
                        strong(format!(
                            "{} outside this folder",
                            plural(f.outside.len() as u64, "file is", "files are")
                        ))
                        .color(WARN),
                    );
                    wrap(
                        ui,
                        "They won't be archived with it unless you move them in.",
                        DIM,
                    );
                    for p in f.outside.iter().take(6) {
                        ui.add(egui::Label::new(RichText::new(p).small()).truncate())
                            .on_hover_text(p);
                    }
                }
                if !f.offline.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "{} offline in Resolve",
                            plural(f.offline.len() as u64, "file is", "files are")
                        ))
                        .color(WARN),
                    );
                }
            }
            None => {
                if ui
                    .add_enabled(!busy, egui::Button::new("Check where its footage is"))
                    .on_hover_text("The project has to be open in Resolve")
                    .clicked()
                {
                    todo.push(Todo::Work(Do::Footage(id.clone())));
                }
            }
        }
        ui.add_space(10.0);
        wrap(
            ui,
            "Saves the .drp file with its stills and LUTs in 05_resolve, then backs up the whole \
             folder to both drives.",
            DIM,
        );
        if primary(ui, "Archive project", !busy && !self.changing()).clicked() {
            todo.push(Todo::Work(Do::Archive(id)));
        }
    }

    // ----- dropped files --------------------------------------------------------------------

    /// Folders and files dragged in from Explorer or Finder.
    pub(super) fn dropped(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        let v: Vec<PathBuf> = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if v.is_empty() {
            return;
        }
        let folder = v.iter().find(|p| p.is_dir()).cloned();
        match self.view {
            View::Backup => todo.extend(v.into_iter().map(|p| Todo::Work(Do::AddSource(p)))),
            View::Space => {
                let mut all = self.work.space.items.clone();
                all.extend(v);
                todo.push(Todo::Work(Do::MakeSpace(all)));
            }
            View::Index | View::Drives | View::Duplicates => {
                todo.push(Todo::Work(Do::MakeSpace(v)))
            }
            View::Reorganize => match folder {
                Some(p) => todo.push(Todo::Work(Do::SortHere(p))),
                None => self.say("Drop a folder to reorganize it"),
            },
            View::Resolve => match (folder, self.work.resolve.at.clone()) {
                (Some(p), Some(id)) => todo.push(Todo::Work(Do::Link(id, p.display().to_string()))),
                (None, _) => self.say("Drop a project folder to link it"),
                _ => self.say("Click a Resolve project first, then drop its folder"),
            },
        }
    }

    /// Says what letting go would do.
    pub(super) fn drop_hint(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.raw.hovered_files.is_empty()) {
            return;
        }
        let t = match self.view {
            View::Backup => "Drop to add it to this backup",
            View::Space => "Drop to add it to the list",
            View::Index | View::Drives | View::Duplicates => "Drop to see what's backed up",
            View::Reorganize => "Drop a folder to reorganize it",
            View::Resolve => "Drop a folder to link it",
        };
        let p = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("drop"),
        ));
        let r = ctx.content_rect();
        p.rect_stroke(
            r.shrink(4.0),
            8.0,
            Stroke::new(3.0, ACCENT),
            StrokeKind::Inside,
        );
        let at = Rect::from_center_size(
            r.center_bottom() - egui::vec2(0.0, 70.0),
            egui::vec2(420.0, 48.0),
        );
        p.rect_filled(at, 10.0, ACCENT);
        p.text(
            at.center(),
            Align2::CENTER_CENTER,
            t,
            FontId::new(17.0, theme::strong()),
            theme::BG,
        );
    }
}

// ----- pieces ---------------------------------------------------------------------------------

/// A row for something that's only on an imported list.
fn listed(id: i64, drive: i64, name: &str, place: String, project: Option<usize>) -> Line {
    Line {
        entry: Entry {
            id,
            drive,
            parent: None,
            name: name.into(),
            kind: DIR,
            size: 0,
            mtime: 0,
            files: 0,
            seq: None,
            incomplete: false,
            sig: None,
            hash: None,
            checked: 0,
            content: None,
        },
        drive,
        path: name.into(),
        depth: 0,
        status: Status::Listed,
        place,
        project,
        was: String::new(),
        more: vec![],
    }
}

pub(super) fn danger(ui: &mut Ui, t: &str, on: bool) -> egui::Response {
    let b = egui::Button::new(strong(t).color(theme::BG))
        .fill(BAD)
        .min_size(egui::vec2(0.0, 36.0));
    ui.add_enabled(on, b)
}

/// Columns stretch what's in them; text reads better without.
fn left(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.with_layout(Layout::top_down(Align::Min), add);
}

fn ring(ui: &mut Ui, on: bool) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
    if on {
        ui.painter().circle_filled(r.center(), 4.5, GOOD);
    } else {
        ui.painter()
            .circle_stroke(r.center(), 4.0, Stroke::new(1.5, DIM));
    }
}

pub(super) fn triangle(ui: &mut Ui, r: Rect, open: bool) {
    let c = r.center();
    let p = if open {
        [(-5.0, -2.5), (5.0, -2.5), (0.0, 4.0)]
    } else {
        [(-2.5, -5.0), (4.0, 0.0), (-2.5, 5.0)]
    };
    ui.painter().add(egui::Shape::convex_polygon(
        p.iter().map(|(x, y)| c + egui::vec2(*x, *y)).collect(),
        DIM,
        Stroke::NONE,
    ));
}

fn dashed(ui: &mut Ui, r: Rect, c: Color32) {
    let p = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
        r.left_top(),
    ];
    ui.painter()
        .extend(egui::Shape::dashed_line(&p, Stroke::new(1.5, c), 7.0, 5.0));
}

/// One line that splits in two: the same files go to both drives.
fn fork(ui: &mut Ui, r: Rect) {
    let s = Stroke::new(2.5, ACCENT);
    let (x0, x1, x2) = (r.left() + 10.0, r.center().x - 4.0, r.right() - 10.0);
    let y = r.top() + r.height().min(420.0) / 2.0;
    let up = r.height().min(420.0) * 0.25;
    let p = ui.painter();
    p.line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], s);
    for to in [y - up, y + up] {
        let (a, b) = (egui::pos2(x1, y), egui::pos2(x2, to));
        let m = (x1 + x2) / 2.0;
        p.add(egui::epaint::CubicBezierShape::from_points_stroke(
            [a, egui::pos2(m, y), egui::pos2(x1, to), b],
            false,
            Color32::TRANSPARENT,
            s,
        ));
        p.line_segment([b, b + egui::vec2(-8.0, -6.0)], s);
        p.line_segment([b, b + egui::vec2(-8.0, 6.0)], s);
    }
}

/// How much goes and how much stays, drawn to scale.
fn share(ui: &mut Ui, gone: u64, kept: u64) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), Sense::hover());
    let all = (gone + kept).max(1) as f32;
    let least = 150.0;
    let mut w = r.width() * gone as f32 / all;
    if gone > 0 && kept > 0 {
        w = w.clamp(least, (r.width() - least).max(least));
    }
    let (a, b) = r.split_left_right_at_x(r.left() + w);
    let p = ui.painter();
    for (x, c, t, on) in [
        (a, GOOD, format!("{} goes", size(gone)), gone > 0),
        (b, BAD, format!("{} stays", size(kept)), kept > 0),
    ] {
        if on {
            p.rect_filled(x.shrink2(egui::vec2(1.5, 0.0)), 7.0, c);
            p.text(
                x.left_center() + egui::vec2(14.0, 0.0),
                Align2::LEFT_CENTER,
                t,
                FontId::new(15.0, theme::strong()),
                theme::BG,
            );
        }
    }
}
