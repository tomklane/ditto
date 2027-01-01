//! The window that names and formats a disk.

use super::pages::{disk_picture, mac_or_windows};
use super::work::strong;
use super::*;
use ditto::format::{self, Disk, Found, Fs};

/// Disks that could be formatted. Listing them takes a second or two, so it's done on the side.
#[derive(Default)]
pub(super) struct Disks {
    list: Arc<Mutex<Option<Result<Vec<Disk>, String>>>>,
    asked: Option<Instant>,
    busy: Arc<AtomicBool>,
}

impl Disks {
    fn ask(&mut self, ctx: &egui::Context) {
        if self.busy.swap(true, Ordering::Relaxed) {
            return;
        }
        self.asked = Some(Instant::now());
        let (list, busy, ctx) = (self.list.clone(), self.busy.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = format::list().map_err(|e| format!("{e:#}"));
            *list.lock().unwrap() = Some(r);
            busy.store(false, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }

    /// Looks again every now and then, while something is waiting for a disk.
    pub fn keep_fresh(&mut self, ctx: &egui::Context) {
        const EVERY: Duration = Duration::from_secs(15);
        if self.asked.is_none_or(|t| t.elapsed() > EVERY) {
            self.ask(ctx);
        }
        ctx.request_repaint_after(EVERY);
    }

    /// Disks with nothing on them that a computer could show.
    pub fn blank(&self) -> Vec<Disk> {
        match &*self.list.lock().unwrap() {
            Some(Ok(v)) => v.iter().filter(|d| d.raw).cloned().collect(),
            _ => vec![],
        }
    }
}

/// What to format.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Want {
    Any,
    /// The disk this is on.
    Mount(PathBuf),
    Disk(String),
}

enum Step {
    Choose(Want),
    Looking,
    Ready(Box<Disk>, Found),
    Formatting,
    Failed(String),
}

pub(super) struct Window {
    step: Step,
    /// Put it in this place on the Backup page afterwards.
    slot: Option<usize>,
    name: String,
    /// The name a person typed to confirm.
    typed: String,
    fs: Fs,
    extras_ok: bool,
    /// The cursor was put in the name field.
    focused: bool,
}

fn disk_name(d: &Disk) -> String {
    let n = if d.name.is_empty() {
        "Unknown drive"
    } else {
        &d.name
    };
    format!("{} {n}", size(d.size))
}

fn connected(d: &Disk) -> String {
    match d.bus.as_str() {
        "" | "Unknown" => "Plugged in".into(),
        b => format!("Connected by {b}"),
    }
}

/// The names its parts show, such as "My Passport, Extras".
fn shown(d: &Disk) -> String {
    let v: Vec<String> = d
        .parts
        .iter()
        .filter(|p| !p.reserved)
        .map(|p| match (&p.mount, p.label.is_empty()) {
            (Some(m), true) => m.display().to_string(),
            (_, false) => p.label.clone(),
            _ => "Can't be read on this computer".into(),
        })
        .collect();
    if d.raw {
        "Not formatted yet".into()
    } else if v.is_empty() {
        "Used before, nothing to show".into()
    } else {
        v.join(", ")
    }
}

impl App {
    pub(super) fn open_format(&mut self, want: Want, slot: Option<usize>, name: Option<String>) {
        let ctx = self.ctx.clone();
        *self.work.disks.list.lock().unwrap() = None;
        self.work.disks.ask(&ctx);
        self.work.format = Some(Window {
            step: Step::Choose(want),
            slot,
            name: name.unwrap_or_default(),
            typed: String::new(),
            fs: Fs::ExFat,
            extras_ok: false,
            focused: false,
        });
    }

    fn look_at(&mut self, d: Disk) {
        let mounts: Vec<PathBuf> = d.parts.iter().filter_map(|p| p.mount.clone()).collect();
        let (db, mounted) = (self.cat.path().to_owned(), self.plugged());
        let before = self.jobs.len();
        self.begin(Kind::LookDisk, disk_name(&d), mounts, vec![], move |w| {
            let f = format::look(&db, &d, &mounted, &w.progress, &w.cancel)?;
            Ok(Outcome::DiskLooked(Box::new(d), f))
        });
        let started = self.jobs.len() > before;
        if let Some(w) = &mut self.work.format {
            w.step = if started {
                Step::Looking
            } else {
                Step::Failed("DITTO is busy with this drive. Wait for it to finish first".into())
            };
        }
    }

    fn format_it(&mut self, d: Disk) {
        let Some(w) = &self.work.format else { return };
        let (fs, name, ok) = (w.fs, w.name.trim().to_string(), w.extras_ok);
        let mounts: Vec<PathBuf> = d.parts.iter().filter_map(|p| p.mount.clone()).collect();
        let (db, mounted) = (self.cat.path().to_owned(), self.plugged());
        let before = self.jobs.len();
        self.begin(Kind::Format, disk_name(&d), mounts, vec![], move |w| {
            let (id, v) = format::format(&db, &d, fs, &name, ok, &mounted, &w.progress, &w.cancel)?;
            Ok(Outcome::Formatted(id, v))
        });
        let started = self.jobs.len() > before;
        if let Some(w) = &mut self.work.format {
            w.step = if started {
                Step::Formatting
            } else {
                Step::Failed("Another job is changing files. Wait for it to finish first".into())
            };
        }
    }

    /// A job for this window ended.
    pub(super) fn format_done(&mut self, kind: Kind, o: &Outcome) -> Option<(String, Color32)> {
        let free = self.free_slot();
        let w = self.work.format.as_mut();
        match o {
            Outcome::DiskLooked(d, f) => {
                if let Some(w) = w {
                    if w.name.is_empty() {
                        w.name = f.known.first().map(|k| k.1.clone()).unwrap_or_default();
                    }
                    w.step = Step::Ready(d.clone(), f.clone());
                }
                None
            }
            Outcome::Formatted(_, v) => {
                let slot = w.and_then(|w| w.slot);
                self.work.format = None;
                self.work.slots.compared = None;
                let p = &mut self.work.slots.picked;
                let i = slot.unwrap_or(free);
                p[i] = Some(v.mount.clone());
                // Shown right away, without waiting for the next look at what's plugged in.
                let mut all = self.volumes.lock().unwrap();
                all.retain(|x| x.mount != v.mount);
                all.push(v.clone());
                let name = ditto::disk::read_label(&v.mount)
                    .map(|l| l.name)
                    .unwrap_or_default();
                Some((format!("{name} is formatted and ready for a backup"), GOOD))
            }
            Outcome::Failed(e) => {
                let t = e.clone();
                match w {
                    Some(w) => {
                        w.step = Step::Failed(t);
                        None
                    }
                    None => Some((t, BAD)),
                }
            }
            _ => {
                match w {
                    Some(w) if kind == Kind::Format => {
                        w.step = Step::Failed(
                            "It was stopped. If the drive doesn't open any more, format it again"
                                .into(),
                        )
                    }
                    _ => self.work.format = None,
                }
                None
            }
        }
    }

    pub(super) fn format_window(&mut self, ctx: &egui::Context) {
        let Some(mut w) = self.work.format.take() else {
            return;
        };
        let (mut keep, mut look, mut go) = (true, None, None);
        let all = self.work.disks.list.lock().unwrap().clone();
        // A drive that was clicked is looked at without asking again.
        if let (Step::Choose(want), Some(Ok(v))) = (&w.step, &all) {
            let hit = match want {
                Want::Any => None,
                Want::Mount(m) => v
                    .iter()
                    .find(|d| d.parts.iter().any(|p| p.mount.as_ref() == Some(m))),
                Want::Disk(s) => v.iter().find(|d| d.serial == *s),
            };
            match (hit, want) {
                (Some(d), _) => look = Some(d.clone()),
                (None, Want::Any) => {}
                (None, _) => {
                    w.step = Step::Failed(
                        "DITTO can't format this drive. It's either part of this computer, a \
                         network drive or a disk image, or it was unplugged"
                            .into(),
                    )
                }
            }
        }
        let r = egui::Modal::new(egui::Id::unique("format"))
            .frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20))
            .show(ctx, |ui| {
                ui.set_width(520.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                match &w.step {
                    Step::Choose(_) => {
                        ui.heading("Which drive do you want to format?");
                        match &all {
                            None => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Looking for drives");
                                });
                            }
                            Some(Err(e)) => wrap(ui, e, BAD),
                            Some(Ok(v)) if v.is_empty() => {
                                wrap(ui, "No drive is plugged in that can be formatted.", DIM)
                            }
                            Some(Ok(v)) => {
                                wrap(
                                    ui,
                                    "Nothing happens yet. DITTO first checks what's on it.",
                                    DIM,
                                );
                                for d in v {
                                    if disk_row(ui, d).clicked() {
                                        look = Some(d.clone());
                                    }
                                }
                            }
                        }
                        ui.add_space(4.0);
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    }
                    Step::Looking | Step::Formatting => {
                        let kind = if matches!(w.step, Step::Looking) {
                            Kind::LookDisk
                        } else {
                            Kind::Format
                        };
                        let job = self.jobs.iter().find(|j| j.kind == kind);
                        if kind == Kind::LookDisk {
                            ui.heading("Checking what's on it");
                            wrap(ui, "A full drive can take a few minutes.", DIM);
                        } else {
                            ui.heading(format!("Formatting {}", w.name.trim()));
                            wrap(
                                ui,
                                if cfg!(windows) {
                                    "Windows asks for your permission first. Leave the drive \
                                     plugged in."
                                } else {
                                    "Leave the drive plugged in."
                                },
                                DIM,
                            );
                        }
                        ui.horizontal(|ui| {
                            ui.spinner();
                            if let Some(j) = job {
                                let now = j.progress.now.lock().unwrap().clone();
                                ui.add(egui::Label::new(RichText::new(now).color(DIM)).truncate());
                            }
                        });
                        ctx.request_repaint_after(Duration::from_millis(200));
                        if kind == Kind::LookDisk && ui.button("Cancel").clicked() {
                            if let Some(j) = job {
                                j.stop();
                            }
                            keep = false;
                        }
                    }
                    Step::Failed(e) => {
                        ui.heading("This drive wasn't formatted");
                        wrap(ui, e, BAD);
                        if ui.button("Close").clicked() {
                            keep = false;
                        }
                    }
                    Step::Ready(d, f) if !f.locked.is_empty() => {
                        head(ui, d, "can't be formatted", BAD);
                        wrap(
                            ui,
                            "It has something on it that could be lost. DITTO only erases a drive \
                             when every file has two verified copies on other drives.",
                            theme::TEXT,
                        );
                        egui::ScrollArea::vertical()
                            .max_height(220.0)
                            .show(ui, |ui| {
                                for (p, why) in &f.locked {
                                    ui.label(strong(p));
                                    wrap(ui, why, WARN);
                                    ui.add_space(2.0);
                                }
                            });
                        if ui.button("Close").clicked() {
                            keep = false;
                        }
                    }
                    Step::Ready(d, f) => {
                        let d = d.clone();
                        let f = f.clone();
                        if self.format_form(ui, &mut w, &d, &f, &mut keep) {
                            go = Some(*d);
                        }
                    }
                }
            });
        let stuck = matches!(w.step, Step::Formatting | Step::Looking);
        if r.should_close() && !stuck {
            keep = false;
        }
        if keep {
            self.work.format = Some(w);
        }
        if let Some(d) = look {
            self.look_at(d);
        }
        if let Some(d) = go {
            self.format_it(d);
        }
    }

    /// True when it should be formatted now.
    fn format_form(
        &self,
        ui: &mut Ui,
        w: &mut Window,
        d: &Disk,
        f: &Found,
        keep: &mut bool,
    ) -> bool {
        head(ui, d, "Name and format", ACCENT);
        let old = f.known.first().map(|k| k.1.clone());
        let t = if f.raw {
            "This drive looks blank. DITTO reads it to make sure before it changes anything."
                .to_string()
        } else if f.empty() {
            "There are no files on this drive, so there's nothing to lose.".to_string()
        } else if f.extras.is_empty() {
            format!(
                "This erases {} on this drive. Every one of them has two verified copies on other \
                 drives.",
                plural(f.archived, "file", "files")
            )
        } else {
            let n = f.extras.len() as u64;
            format!(
                "There {} on it that DITTO has no backup of. New drives often come with the \
                 maker's own setup files. Look through the list before you erase it.",
                if n == 1 {
                    "is 1 file".to_string()
                } else {
                    format!("are {} files", count(n))
                }
            )
        };
        let c = if f.empty() {
            GOOD
        } else if f.extras.is_empty() {
            theme::TEXT
        } else {
            WARN
        };
        wrap(ui, &t, c);
        if f.trash {
            wrap(
                ui,
                if cfg!(windows) {
                    "Its recycle bin isn't empty. What's in there is erased too."
                } else {
                    "Its trash isn't empty. What's in there is erased too."
                },
                WARN,
            );
        }
        if !f.extras.is_empty() {
            egui::ScrollArea::vertical()
                .id_salt("extras")
                .max_height(130.0)
                .show(ui, |ui| {
                    for (p, z) in &f.extras {
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(size(*z)).color(DIM));
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(egui::Label::new(p.as_str()).truncate());
                                });
                            });
                        });
                    }
                });
            ui.scope(|ui| {
                ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
                ui.checkbox(
                    &mut w.extras_ok,
                    "I don't need any of these. They can be erased for good",
                );
            });
        }
        ui.add_space(4.0);
        ui.label(strong("Drive name"));
        let r = ui.add(
            egui::TextEdit::singleline(&mut w.name)
                .hint_text("For example: Backup20 A")
                .margin(egui::Margin::symmetric(9, 6))
                .desired_width(f32::INFINITY),
        );
        if !std::mem::replace(&mut w.focused, true) {
            r.request_focus();
        }
        let name = w.name.trim().to_string();
        let short = format::short_name(&name, w.fs);
        if !name.is_empty() && short != name {
            wrap(
                ui,
                &format!(
                    "{} shows it as \"{short}\", because {} only allows short, plain names. DITTO \
                     uses the whole name.",
                    if cfg!(windows) { "Windows" } else { "Finder" },
                    w.fs.label()
                ),
                DIM,
            );
        }
        ui.add_space(4.0);
        ui.label(strong("Format"));
        for fs in Fs::ALL.into_iter().filter(|f| f.here()) {
            ui.horizontal(|ui| {
                ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
                ui.radio_value(&mut w.fs, fs, strong(fs.label()));
                mac_or_windows(ui, &format!("{fs:?}"));
            });
            ui.horizontal(|ui| {
                ui.add_space(22.0);
                wrap(ui, fs.about(), DIM);
            });
        }
        wrap(
            ui,
            if cfg!(windows) {
                "Windows can't make Mac formats. To get APFS or HFS+, plug this drive into your \
                 Mac and format it there."
            } else {
                "A Mac can't make NTFS. To get that, format this drive on your Windows computer."
            },
            DIM,
        );
        // Anything that held files takes one more step.
        let must = (f.archived > 0).then(|| old.clone().unwrap_or_else(|| "ERASE".into()));
        if let Some(m) = &must {
            ui.add_space(4.0);
            ui.label(strong(format!("Type {m} to confirm")));
            ui.add(
                egui::TextEdit::singleline(&mut w.typed)
                    .margin(egui::Margin::symmetric(9, 6))
                    .desired_width(f32::INFINITY),
            );
        }
        let typed = must.is_none_or(|m| w.typed.trim().eq_ignore_ascii_case(&m));
        let on = !name.is_empty() && typed && (f.extras.is_empty() || w.extras_ok);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Cancel").clicked() {
                *keep = false;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let t = match w.fs {
                    Fs::Hfs => "Format as HFS+".to_string(),
                    f => format!("Format as {}", f.label()),
                };
                primary(ui, &t, on).clicked()
            })
            .inner
        })
        .inner
    }
}

fn head(ui: &mut Ui, d: &Disk, t: &str, c: Color32) {
    ui.horizontal(|ui| {
        disk_picture(ui, c, 40.0);
        ui.vertical(|ui| {
            ui.heading(if c == BAD {
                format!("This drive {t}")
            } else {
                t.to_string()
            });
            ui.label(RichText::new(format!("{}. {}", disk_name(d), connected(d))).color(DIM));
            ui.add(egui::Label::new(RichText::new(shown(d)).color(DIM)).truncate());
        });
    });
}

/// A disk to click.
fn disk_row(ui: &mut Ui, d: &Disk) -> egui::Response {
    let r = egui::Frame::new()
        .fill(PANEL)
        .corner_radius(6)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                disk_picture(ui, if d.raw { WARN } else { ACCENT }, 28.0);
                ui.vertical(|ui| {
                    ui.label(strong(shown(d)));
                    ui.label(
                        RichText::new(format!("{}. {}", disk_name(d), connected(d))).color(DIM),
                    );
                });
            });
        })
        .response;
    let r = ui
        .interact(r.rect, ui.scope_id().with(("disk", &d.at)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if r.hovered() {
        ui.painter().rect_stroke(
            r.rect,
            6.0,
            Stroke::new(1.5, ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    r
}
