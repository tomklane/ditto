//! What the system says about a drive when it's plugged in, and the window for a full check.

use super::pages::disk_picture;
use super::*;
use ditto::health::{self, Health, Smart};

type News = Arc<Mutex<Vec<(Volume, Health)>>>;

#[derive(Default)]
pub(super) struct Watch {
    /// Drives that were looked at since they were plugged in.
    asked: Vec<Volume>,
    news: News,
    pub now: HashMap<PathBuf, Health>,
    window: Option<Window>,
}

struct Window {
    vol: Volume,
    name: String,
    result: Option<Result<Health, String>>,
}

fn same(a: &Volume, b: &Volume) -> bool {
    a.mount == b.mount && a.id == b.id && a.disk == b.disk
}

impl Watch {
    pub fn open(&self) -> bool {
        self.window.is_some()
    }
    pub fn trouble(&self, mount: &Path) -> Option<&str> {
        self.now.get(mount)?.trouble.first().map(String::as_str)
    }
}

impl App {
    /// Asks the system once about every drive that's plugged in.
    pub(super) fn watch_health(&mut self) {
        let here: Vec<Volume> = self
            .mounted()
            .into_iter()
            .filter(|v| !v.system && !v.id.starts_with("folder:") && !v.disk.is_empty())
            .collect();
        let w = &mut self.health;
        w.asked.retain(|a| here.iter().any(|v| same(a, v)));
        let asked = &w.asked;
        w.now.retain(|m, _| asked.iter().any(|a| a.mount == *m));
        let new: Vec<Volume> = here
            .into_iter()
            .filter(|v| !w.asked.iter().any(|a| same(a, v)))
            .collect();
        if !new.is_empty() {
            w.asked.extend(new.iter().cloned());
            let (news, ctx) = (w.news.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                let mounts: Vec<PathBuf> = new.iter().map(|v| v.mount.clone()).collect();
                let Ok(all) = health::quick(&mounts) else {
                    return;
                };
                let mut n = news.lock().unwrap();
                for (m, h) in all {
                    if let Some(v) = new.iter().find(|v| v.mount == m) {
                        n.push((v.clone(), h));
                    }
                }
                ctx.request_repaint();
            });
        }
        let news = std::mem::take(&mut *self.health.news.lock().unwrap());
        for (v, h) in news {
            if self.health.asked.iter().any(|a| same(a, &v)) {
                self.keep_health(&v, h, health::STATUS);
            }
        }
    }

    /// Remembers it, so the drive shows it when it's unplugged too.
    pub(super) fn keep_health(&mut self, v: &Volume, h: Health, kind: &str) {
        let known = self.drives.iter().find(|d| d.matches(v)).map(|d| d.id);
        if let Some(d) = known {
            let now: Vec<(String, String)> = h
                .trouble
                .iter()
                .map(|t| (String::new(), t.clone()))
                .collect();
            let full = kind == health::HEALTH;
            let mut now = now;
            if !full {
                let said = self.cat.problems_of(d, health::HEALTH).unwrap_or_default();
                now.retain(|n| !said.contains(n));
            }
            let r = (|| -> Result<bool> {
                let mut new = self.cat.problems_of(d, kind)? != now;
                if new {
                    self.cat.set_problems(d, kind, &now)?;
                }
                if full {
                    let name = self.drive_name(d);
                    let t = if h.good() { "in order" } else { "has errors" };
                    self.cat.log("Checked health", &format!("{name}: {t}"))?;
                    if !h.details.is_empty() {
                        let when = date_time(util::now());
                        let dir = util::data_dir().join("health reports");
                        health::keep_text(&dir, &name, &when, &h)?;
                    }
                }
                // A full check knows more than a quick look.
                if full && !self.cat.problems_of(d, health::STATUS)?.is_empty() {
                    self.cat.set_problems(d, health::STATUS, &[])?;
                    new = true;
                }
                Ok(new)
            })();
            match r {
                Ok(true) => self.reload(),
                Ok(false) => {}
                Err(e) => self.fail(e),
            }
        }
        self.health.now.insert(v.mount.clone(), h);
    }

    pub(super) fn check_health(&mut self, v: Volume) {
        if self.busy(&v.mount) {
            self.say("This drive is busy. Wait for it to finish first");
            return;
        }
        let name = self
            .drives
            .iter()
            .find(|d| d.matches(&v))
            .map_or(v.label.clone(), |d| d.name.clone());
        self.health.window = Some(Window {
            vol: v.clone(),
            name: name.clone(),
            result: None,
        });
        self.begin(
            Kind::Health,
            name,
            vec![v.mount.clone()],
            vec![],
            move |_| Ok(Outcome::Health(Box::new(health::check(&v)?))),
        );
    }

    pub(super) fn health_done(&mut self, o: &Outcome) -> Option<(String, Color32)> {
        let Some(w) = self.health.window.as_mut() else {
            return None;
        };
        match o {
            Outcome::Health(h) => {
                let v = w.vol.clone();
                w.result = Some(Ok((**h).clone()));
                self.keep_health(&v, (**h).clone(), health::HEALTH);
            }
            Outcome::Failed(e) => w.result = Some(Err(e.clone())),
            _ => self.health.window = None,
        }
        self.look_at_fix_again();
        None
    }

    pub(super) fn health_window(&mut self, ctx: &egui::Context) {
        let Some(w) = self.health.window.take() else {
            return;
        };
        let busy = self.running(Kind::Health);
        let (mut keep, mut again, mut fix) = (true, false, false);
        let known = self.drives.iter().find(|d| d.matches(&w.vol)).map(|d| d.id);
        let r = egui::Modal::new(egui::Id::unique("health"))
            .frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20))
            .show(ctx, |ui| {
                ui.set_width(520.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                let c = match &w.result {
                    Some(Ok(h)) if h.good() => GOOD,
                    Some(_) => BAD,
                    None => ACCENT,
                };
                ui.horizontal(|ui| {
                    disk_picture(ui, c, 40.0);
                    ui.vertical(|ui| {
                        ui.heading(format!("Health of {}", w.name));
                        ui.label(
                            RichText::new(format!("{}, {}", size(w.vol.total), w.vol.fs))
                                .color(DIM),
                        );
                    });
                });
                match &w.result {
                    None => {
                        wrap(
                            ui,
                            if cfg!(windows) {
                                "Checking. Windows asks for your permission first. This only reads, \
                                 and can take a few minutes on a full drive."
                            } else {
                                "Checking. This only reads. The drive closes for a moment, so it \
                                 may disappear from Finder until it's done."
                            },
                            theme::TEXT,
                        );
                        ui.spinner();
                    }
                    Some(Err(e)) => wrap(ui, e, BAD),
                    Some(Ok(h)) => result(ui, h),
                }
                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                    if matches!(&w.result, Some(Ok(h)) if !h.good())
                        && known.is_some()
                        && super::primary(ui, "What to do next…", !busy).clicked()
                    {
                        (keep, fix) = (false, true);
                    }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Close"))
                        .clicked()
                    {
                        keep = false;
                    }
                    if !busy && w.result.is_some() && ui.button("Check again").clicked() {
                        again = true;
                    }
                });
            });
        if r.should_close() && !busy {
            keep = false;
        }
        if let (true, Some(d)) = (fix, known) {
            self.open_fix(d);
        } else if again {
            self.check_health(w.vol);
        } else if keep {
            self.health.window = Some(w);
        }
    }
}

fn result(ui: &mut Ui, h: &Health) {
    let line = |ui: &mut Ui, t: &str, v: &str, c: Color32| {
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(150.0, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(150.0);
                    ui.label(RichText::new(t).color(DIM));
                },
            );
            wrap(ui, v, c);
        });
    };
    match h.smart {
        Smart::Fine => line(ui, "The drive itself", "Reports no problems", GOOD),
        Smart::Failing => line(ui, "The drive itself", "Reports that it's failing", BAD),
        Smart::Unknown => line(
            ui,
            "The drive itself",
            "Doesn't say. Many USB cases don't pass this on, so this isn't a good or a bad sign",
            DIM,
        ),
    }
    match h.files {
        Some(true) => line(ui, "List of files", "In order", GOOD),
        Some(false) => line(ui, "List of files", "Damaged", BAD),
        None => line(ui, "List of files", "Not checked", DIM),
    }
    for (k, v) in &h.facts {
        line(ui, k, v, theme::TEXT);
    }
    for t in &h.trouble {
        wrap(ui, t, BAD);
    }

    if h.good() {
        wrap(
            ui,
            "This doesn't read your files. Only Full verify finds a damaged one.",
            DIM,
        );
    }
    let found = health::findings(&h.details);
    if h.files == Some(false) && !found.is_empty() {
        said(ui, &found);
    }
    if !h.details.is_empty() {
        egui::CollapsingHeader::new("What the system said").show(ui, |ui| {
            if ui.button("Copy this text").clicked() {
                ui.ctx().copy_text(h.details.clone());
            }
            egui::ScrollArea::vertical()
                .max_height(170.0)
                .show(ui, |ui| wrap(ui, &h.details, DIM));
        });
    }
}

/// What the system names as wrong, in its own words.
pub(super) fn said(ui: &mut Ui, found: &[String]) {
    let who = if cfg!(windows) { "Windows" } else { "macOS" };
    ui.label(RichText::new(format!("{who} found:")).color(DIM));
    for l in found.iter().take(6) {
        wrap(ui, l, WARN);
    }
    if found.len() > 6 {
        let t = format!("and {} more lines", found.len() - 6);
        ui.label(RichText::new(t).color(DIM));
    }
}
