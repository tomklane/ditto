//! The window that walks through fixing a drive that has shown errors.

use super::pages::{danger, disk_picture};
use super::work::{problems, strong};
use super::*;
use ditto::fix::{self, Fix, Repaired, Wrong};
use ditto::health;

pub(super) struct Fixing {
    drive: i64,
    look: Option<Fix>,
    /// Repair although this drive has something no other has.
    anyway: bool,
    result: Option<Result<Repaired, String>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Done,
    Now,
    Later,
}

/// One numbered step. The one to do now stands out.
fn step(ui: &mut Ui, n: usize, s: Step, t: &str, body: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), Sense::hover());
        let c = match s {
            Step::Done => GOOD,
            Step::Now => ACCENT,
            Step::Later => DIM,
        };
        let p = ui.painter();
        if s == Step::Later {
            p.circle_stroke(r.center(), 11.0, Stroke::new(1.0, c));
        } else {
            p.circle_filled(r.center(), 12.0, c);
        }
        if s == Step::Done {
            let at = r.center();
            p.line(
                vec![
                    at + egui::vec2(-4.5, 0.5),
                    at + egui::vec2(-1.5, 3.5),
                    at + egui::vec2(4.5, -3.5),
                ],
                Stroke::new(2.0, theme::BG),
            );
        } else {
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                n.to_string(),
                FontId::proportional(13.0),
                if s == Step::Now { theme::BG } else { c },
            );
        }
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            let t = strong(t);
            ui.label(if s == Step::Later { t.color(DIM) } else { t });
            body(ui);
        });
    });
    ui.add_space(6.0);
}

impl App {
    pub(super) fn open_fix(&mut self, drive: i64) {
        let look = fix::look(&self.cat, drive).unwrap_or_default();
        self.fixing = Some(Fixing {
            drive,
            look,
            anyway: false,
            result: None,
        });
    }

    /// The index changed, so the next step may be another one.
    pub(super) fn look_at_fix_again(&mut self) {
        if let Some(f) = &mut self.fixing {
            f.look = fix::look(&self.cat, f.drive).unwrap_or_default();
        }
    }

    fn start_repair(&mut self, drive: i64, v: Volume, anyway: bool) {
        let (name, cat) = (self.drive_name(drive), self.cat.path().to_owned());
        let mounts = vec![v.mount.clone()];
        self.begin(Kind::Repair, name, mounts, vec![], move |w| {
            let mend = |v: &Volume| health::repair(v);
            let r = fix::repair(&cat, drive, &v, anyway, &w.progress, &w.cancel, &mend)?;
            Ok(Outcome::Repaired(Box::new(r)))
        });
    }

    pub(super) fn repair_done(&mut self, o: &Outcome) -> Option<(String, Color32)> {
        let id = self.fixing.as_ref()?.drive;
        let r = match o {
            Outcome::Repaired(r) => {
                let mounted = self.mounted();
                let d = self.drives.iter().find(|d| d.id == id);
                let v = d.and_then(|d| self.volume_of(d, &mounted)).cloned();
                match v {
                    Some(v) => self.keep_health(&v, r.health.clone(), health::HEALTH),
                    None => self.reload(),
                }
                Ok((**r).clone())
            }
            Outcome::Failed(e) => Err(e.clone()),
            _ => return None,
        };
        if let Some(f) = &mut self.fixing {
            f.result = Some(r);
        }
        self.look_at_fix_again();
        None
    }

    pub(super) fn fix_window(&mut self, ctx: &egui::Context, todo: &mut Vec<Todo>) {
        // The health window comes first, and this one waits underneath.
        if self.health.open() {
            return;
        }
        let Some(mut f) = self.fixing.take() else {
            return;
        };
        let Some(d) = self.drives.iter().find(|d| d.id == f.drive).cloned() else {
            return;
        };
        let mounted = self.mounted();
        let vol = self.volume_of(&d, &mounted).cloned();
        let idle = vol.as_ref().is_some_and(|v| !self.busy(&v.mount));
        let repairing = self.running(Kind::Repair);
        let mut keep = true;
        let mut go = false;
        let r = egui::Modal::new(egui::Id::unique("fix"))
            .frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20))
            .show(ctx, |ui| {
                ui.set_width(600.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                let c = if f.look.is_some() { BAD } else { GOOD };
                ui.horizontal(|ui| {
                    disk_picture(ui, c, 40.0);
                    ui.vertical(|ui| {
                        ui.heading(match &f.look {
                            Some(_) => format!("Fix {}", d.name),
                            None => format!("{} has no known errors now", d.name),
                        });
                        let (t, c) = match &vol {
                            Some(_) => ("Plugged in", ACCENT),
                            None => ("Not plugged in. Plug it in to go on", WARN),
                        };
                        ui.label(RichText::new(t).color(c));
                    });
                });
                if repairing {
                    wrap(
                        ui,
                        if cfg!(windows) {
                            "Repairing. Windows asks for your permission first. Don't unplug the \
                             drive. This usually takes minutes, but can take an hour on a full \
                             drive."
                        } else {
                            "Repairing. Don't unplug the drive. It disappears from Finder until \
                             this is done."
                        },
                        theme::TEXT,
                    );
                    ui.spinner();
                    return;
                }
                egui::ScrollArea::vertical()
                    .max_height(520.0)
                    .show(ui, |ui| {
                        match &f.result {
                            Some(Err(e)) => wrap(ui, e, BAD),
                            Some(Ok(r)) => {
                                outcome(ui, r);
                                let set = |n: &str| util::set_of(n).map(|s| s.0);
                                let o = self.drives.iter().find(|x| {
                                    x.id != d.id
                                        && set(&x.name).is_some()
                                        && set(&x.name) == set(&d.name)
                                });
                                if let Some(o) = o.filter(|_| !r.lost.is_empty()) {
                                    self.compare_button(ui, o.id, d.id, todo);
                                }
                            }
                            None => {}
                        }
                        match f.look.clone() {
                            Some(l) => {
                                go = self.steps(ui, &d, vol.as_ref(), idle, &l, &mut f, todo)
                            }
                            None => {
                                wrap(
                                    ui,
                                    "Its copies count again once they're verified. Run a full \
                                     verify on both drives of the set to be sure that every file \
                                     can be read. It takes hours, and you can stop and carry on \
                                     later.",
                                    theme::TEXT,
                                );
                                self.verify_button(ui, &d, None, todo);
                            }
                        }
                    });
                ui.horizontal(|ui| {
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                });
            });
        if r.should_close() && !repairing {
            keep = false;
        }
        if go {
            if let Some(v) = vol {
                f.result = None;
                let (id, anyway) = (f.drive, f.anyway);
                self.fixing = Some(f);
                self.start_repair(id, v, anyway);
                return;
            }
        }
        if keep {
            self.fixing = Some(f);
        }
    }

    fn verify_one(&self, ui: &mut Ui, d: &Drive, todo: &mut Vec<Todo>) {
        let mounted = self.mounted();
        let on = self
            .volume_of(d, &mounted)
            .is_some_and(|v| !self.busy(&v.mount));
        let r = ui
            .add_enabled(on, egui::Button::new(format!("Full verify {}", d.name)))
            .on_disabled_hover_text("Plug it in first");
        if r.clicked() {
            todo.push(Todo::Start(Kind::Check, d.id));
        }
    }

    /// Puts both drives side by side on the Backup page and compares them.
    fn compare_button(&self, ui: &mut Ui, a: i64, b: i64, todo: &mut Vec<Todo>) {
        let mounted = self.mounted();
        let on = [a, b].iter().all(|i| {
            let d = self.drives.iter().find(|d| d.id == *i);
            d.and_then(|d| self.volume_of(d, &mounted))
                .is_some_and(|v| !self.busy(&v.mount))
        });
        let r = ui
            .add_enabled(on, egui::Button::new("Compare them"))
            .on_disabled_hover_text("Plug in both drives first");
        if r.clicked() {
            todo.push(Todo::Work(Do::CompareTwo(a, b)));
        }
    }

    pub(super) fn compare_two(&mut self, a: i64, b: i64) {
        let mounted = self.mounted();
        self.work.slots.picked = [a, b].map(|i| {
            let d = self.drives.iter().find(|d| d.id == i)?;
            self.volume_of(d, &mounted).map(|v| v.mount.clone())
        });
        self.fixing = None;
        self.view = View::Backup;
        self.do_work(Do::Compare);
    }

    /// Verifies this drive, and the other one of its set when that's plugged in too.
    fn verify_button(&self, ui: &mut Ui, d: &Drive, other: Option<i64>, todo: &mut Vec<Todo>) {
        let mounted = self.mounted();
        let free = |x: &&Drive| {
            self.volume_of(x, &mounted)
                .is_some_and(|v| !self.busy(&v.mount))
        };
        let set = |n: &str| util::set_of(n).map(|s| s.0);
        let two: Vec<&Drive> = self
            .drives
            .iter()
            .filter(|x| {
                x.id == d.id
                    || Some(x.id) == other
                    || (set(&x.name).is_some() && set(&x.name) == set(&d.name))
            })
            .filter(free)
            .collect();
        let t = match &two[..] {
            [] => "Full verify".to_string(),
            v => format!(
                "Full verify {}",
                v.iter()
                    .map(|d| d.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" and ")
            ),
        };
        if ui
            .add_enabled(!two.is_empty(), egui::Button::new(t))
            .clicked()
        {
            for x in two {
                todo.push(Todo::Start(Kind::Check, x.id));
            }
        }
    }

    /// Returns whether to start the repair.
    #[allow(clippy::too_many_arguments)]
    fn steps(
        &self,
        ui: &mut Ui,
        d: &Drive,
        vol: Option<&Volume>,
        idle: bool,
        l: &Fix,
        f: &mut Fixing,
        todo: &mut Vec<Todo>,
    ) -> bool {
        let mut go = false;
        wrap(
            ui,
            match l.wrong {
                Wrong::List => {
                    "The drive's list of files is damaged. That often happens when a drive is \
                     unplugged while something is being written. Your files may be fine, but this \
                     drive doesn't count as a safe copy until it's fixed."
                }
                Wrong::Drive => {
                    "The drive itself reports that it's failing. Repairing it doesn't help, so it \
                     has to be replaced."
                }
                Wrong::Files => {
                    "Some files on it couldn't be read, or aren't what they were when they were \
                     copied."
                }
            },
            theme::TEXT,
        );
        if l.wrong == Wrong::Files {
            problems(ui, &l.files[..l.files.len().min(6)], WARN);
            if l.files.len() > 6 {
                let more = format!("and {} more, in the drive's report", l.files.len() - 6);
                ui.label(RichText::new(more).color(DIM));
            }
        }
        ui.add_space(4.0);
        let (files, bytes) = l.only;
        let s = if l.safe() { Step::Done } else { Step::Now };
        step(
            ui,
            1,
            s,
            "Make sure everything on it is somewhere else",
            |ui| {
                match &l.other {
                    Some((_, o)) if l.safe() => wrap(
                        ui,
                        &format!(
                            "{o} has all {} too, with the same names, sizes and dates. {}",
                            plural(l.both, "file", "files"),
                            match l.verified {
                                0 => "None of them have been verified there yet.".into(),
                                n if n >= l.both => "All of them are verified there.".into(),
                                n => format!("{} of them are verified there.", count(n)),
                            }
                        ),
                        DIM,
                    ),
                    Some((other, o)) => {
                        wrap(
                            ui,
                            &format!(
                                "{}, {}: missing on {o}, or not the same there. Compare the \
                             two drives, and copy what's missing to {o}.",
                                plural(files, "file", "files"),
                                size(bytes)
                            ),
                            WARN,
                        );
                        self.compare_button(ui, *other, d.id, todo);
                    }
                    None => wrap(
                        ui,
                        &format!(
                        "No healthy drive of the same set is in the index. Back up what you need \
                         from {} to another drive first.",
                        d.name
                    ),
                        WARN,
                    ),
                }
                if let Some((n, s, at)) = l.pieces {
                    wrap(
                        ui,
                        &format!(
                        "It also has {}, {}, in FOUND.000. An earlier repair put them there on \
                         {}. They belong to none of your files.",
                        plural(n, "recovered piece", "recovered pieces"),
                        size(s),
                        date_time(at)
                    ),
                        DIM,
                    );
                }
            },
        );
        let check = |ui: &mut Ui, main: bool, todo: &mut Vec<Todo>| {
            let t = "Check health…";
            let hit = if main {
                primary(ui, t, idle).clicked()
            } else {
                ui.add_enabled(idle, egui::Button::new(t)).clicked()
            };
            if let (true, Some(v)) = (hit, vol) {
                todo.push(Todo::Work(Do::CheckHealth(v.clone())));
            }
        };
        let ready = l.safe() || f.anyway;
        match l.wrong {
            Wrong::List if l.useless() => {
                let from = l.other.as_ref().map_or("the other drive", |o| &o.1);
                let whole = l.safe() && l.verified >= l.both;
                wrap(
                    ui,
                    "It was repaired, and the check after that still found damage. Another repair \
                     is unlikely to help. Wiping the drive and copying everything back does, \
                     because that makes a new list of files.",
                    BAD,
                );
                let now = |on: bool| if on { Step::Now } else { Step::Later };
                let t = format!("Read every file on {from}");
                let s = if whole { Step::Done } else { now(l.safe()) };
                step(ui, 2, s, &t, |ui| {
                    wrap(
                        ui,
                        "A full verify shows that the good copy really is good, before this one \
                         goes.",
                        DIM,
                    );
                    if let (false, Some(o)) = (whole, &l.other) {
                        if let Some(o) = self.drives.iter().find(|x| x.id == o.0) {
                            self.verify_one(ui, o, todo);
                        }
                    }
                });
                step(
                    ui,
                    3,
                    now(whole),
                    "Make another copy on a third drive",
                    |ui| {
                        wrap(
                            ui,
                            &format!(
                                "Choose {from} and a new or spare drive on the Backup page, press \
                             Quick compare, copy what's missing, and verify it. Without that, \
                             {from} would be your only copy while this drive is wiped."
                            ),
                            DIM,
                        );
                    },
                );
                step(ui, 4, Step::Later, &format!("Wipe {}", d.name), |ui| {
                    wrap(
                        ui,
                        "Right-click it on the Backup page and press Format. DITTO only \
                         does that when two verified copies are on other drives. Then check its \
                         health again. If it has errors after that too, the drive itself is going: \
                         don't use it any more.",
                        DIM,
                    );
                });
                ui.horizontal(|ui| check(ui, false, todo));
                if let Some(at) = l.checked {
                    let t = format!("Last checked {}", date_time(at));
                    ui.label(RichText::new(t).color(DIM));
                }
            }
            Wrong::List => {
                // The error may be from before a repair that Windows did by itself.
                let first = l.repaired();
                if first {
                    step(ui, 2, Step::Now, "Check it again", |ui| {
                        wrap(
                            ui,
                            "The recovered pieces show that it has been repaired, so the error may be \
                             gone already. This only reads, and takes a few minutes.",
                            DIM,
                        );
                        check(ui, true, todo);
                    });
                }
                let s = match first {
                    false if ready => Step::Now,
                    _ => Step::Later,
                };
                let t = if first {
                    "If it's still damaged, repair it again"
                } else {
                    "Repair it"
                };
                step(ui, 2 + first as usize, s, t, |ui| {
                    wrap(
                        ui,
                        if cfg!(windows) {
                            "Windows does the repair, and DITTO compares every file's name and \
                             size with before. A file that was damaged can end up shorter or gone."
                        } else {
                            "macOS does the repair, and DITTO compares every file's name and size \
                             with before. A file that was damaged can end up shorter or gone."
                        },
                        DIM,
                    );
                    if !l.safe() {
                        ui.checkbox(
                            &mut f.anyway,
                            "Repair it although not everything on it is somewhere else",
                        );
                    }
                    ui.horizontal(|ui| {
                        let on = idle && ready && !self.changing();
                        go = if !l.safe() {
                            danger(ui, "Repair anyway", on).clicked()
                        } else if first {
                            ui.add_enabled(on, egui::Button::new("Repair now"))
                                .clicked()
                        } else {
                            primary(ui, "Repair now", on).clicked()
                        };
                        if !first {
                            check(ui, false, todo);
                        }
                    });
                    if let Some(at) = l.checked {
                        let t = format!("Last checked {}", date_time(at));
                        ui.label(RichText::new(t).color(DIM));
                    }
                });
                step(
                    ui,
                    3 + first as usize,
                    Step::Later,
                    "Read every file once",
                    |ui| {
                        wrap(
                        ui,
                        "A full verify of both drives shows that every file is whole. It takes \
                         hours, and you can stop and carry on later. If the drive is damaged \
                         again after this, replace it.",
                        DIM,
                    );
                    },
                );
            }
            Wrong::Files => {
                step(ui, 2, Step::Now, "Check the drive's health", |ui| {
                    wrap(
                        ui,
                        "This tells a drive that's going bad from a cable or a case that had a \
                         bad moment.",
                        DIM,
                    );
                    check(ui, true, todo);
                });
                step(ui, 3, Step::Now, "Read every file again", |ui| {
                    wrap(
                        ui,
                        "If everything can be read this time, the errors clear. If the same files \
                         fail again, replace the drive and copy them from the other one.",
                        DIM,
                    );
                    self.verify_button(ui, d, l.other.as_ref().map(|o| o.0), todo);
                });
            }
            Wrong::Drive => {
                let from = l.other.as_ref().map_or("the other drive", |o| &o.1);
                step(ui, 2, Step::Now, "Prepare a new drive", |ui| {
                    wrap(
                        ui,
                        "Plug in a new drive of the same size or bigger. Choose it on the Backup \
                         page and press Name and format.",
                        DIM,
                    );
                });
                step(ui, 3, Step::Later, "Copy everything to it", |ui| {
                    wrap(
                        ui,
                        &format!(
                            "Choose {from} and the new drive on the Backup page, press Quick \
                             compare, and copy what's missing. Verify both, and stop using {}.",
                            d.name
                        ),
                        DIM,
                    );
                });
                ui.horizontal(|ui| check(ui, false, todo));
            }
        }
        go
    }
}

fn outcome(ui: &mut Ui, r: &Repaired) {
    if r.lost.is_empty() {
        let t = format!(
            "The repair is done, and it cost nothing: all {} are still there, with the same \
             names, sizes and dates.",
            plural(r.kept, "file", "files")
        );
        wrap(ui, &t, if r.health.good() { GOOD } else { theme::TEXT });
    } else {
        let t = format!(
            "The repair is done, but {} gone or different now. Get them back from the other \
             drive of the set: compare the two, and copy what's missing.",
            match r.lost.len() {
                1 => "1 file is".to_string(),
                n => format!("{} files are", count(n as u64)),
            }
        );
        wrap(ui, &t, BAD);
        problems(ui, &r.lost[..r.lost.len().min(12)], WARN);
    }
    let found = health::findings(&r.health.details);
    if !r.health.good() && !found.is_empty() {
        super::health::said(ui, &found);
    }
}
