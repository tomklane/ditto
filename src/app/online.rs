//! The window for the online index, and keeping it up to date.

use super::work::strong;
use super::*;
use ditto::online::{self, Cloud, Ended, Online};
use ditto::util::name_key;

/// Something changed this long ago: enough time for the next thing in a row to start.
const QUIET: Duration = Duration::from_secs(60);
const AGAIN: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub(super) struct Page {
    pub cfg: Online,
    window: Option<Window>,
    /// The index changed and the page doesn't show it yet.
    changed: Option<Instant>,
    tried: Option<Instant>,
    /// Why the last update didn't work.
    pub trouble: String,
}

impl Page {
    pub fn load() -> Page {
        Page {
            cfg: Online::load(),
            changed: Some(Instant::now()),
            ..Default::default()
        }
    }
    pub fn changed(&mut self) {
        self.changed = Some(Instant::now());
    }
}

#[derive(Default)]
struct Window {
    token: String,
    emails: String,
    hidden: String,
    auto: bool,
    /// More than one to choose from: (id, name).
    accounts: Vec<(String, String)>,
    account: String,
    error: String,
    /// Another computer sent what's online now.
    other: bool,
    /// Asked to take it offline, and not sure yet.
    sure: bool,
}

fn lines(t: &str) -> Vec<String> {
    t.split(['\n', ',', ';'])
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

impl App {
    pub(super) fn open_online(&mut self) {
        let c = &self.online.cfg;
        self.online.window = Some(Window {
            emails: c.emails.join("\n"),
            hidden: c.hidden.join("\n"),
            auto: c.auto || !c.on(),
            ..Default::default()
        });
    }

    /// Adds a project to the ones that stay off the page, or takes it out again.
    pub(super) fn hide_online(&mut self, name: &str) {
        let k = name_key(name);
        let h = &mut self.online.cfg.hidden;
        let n = h.len();
        h.retain(|x| name_key(x) != k);
        let hidden = h.len() == n;
        if hidden {
            h.push(name.into());
        }
        if let Err(e) = self.online.cfg.save() {
            self.fail(e);
            return;
        }
        if self.online.cfg.on() {
            self.send_online(false);
        }
        self.say(if hidden {
            format!("{name} stays off the online index")
        } else {
            format!("{name} shows on the online index")
        });
    }

    pub(super) fn is_hidden_online(&self, name: &str) -> bool {
        let k = name_key(name);
        self.online.cfg.hidden.iter().any(|h| name_key(h) == k)
    }

    fn online_busy(&self) -> bool {
        self.running(Kind::Online)
    }

    fn online_job(
        &mut self,
        name: &str,
        work: impl FnOnce() -> anyhow::Result<Ended> + Send + 'static,
    ) {
        self.online.tried = Some(Instant::now());
        self.begin(Kind::Online, name.into(), vec![], vec![], move |_| {
            Ok(Outcome::Online(Box::new(work()?)))
        });
    }

    fn send_online(&mut self, replace: bool) {
        if self.online_busy() {
            self.online.changed();
            return;
        }
        self.online.changed = None;
        let (mut cfg, db) = (self.online.cfg.clone(), self.cat.path().to_owned());
        self.online_job("the online index", move || {
            let c = Cloud::new(&online::token::load()?);
            let s = online::send(&c, &Catalog::open(&db)?, &mut cfg, replace)?;
            Ok(Ended::Up(Box::new(cfg), Some(s)))
        });
    }

    /// Sends changes when it's quiet.
    pub(super) fn keep_online(&mut self) {
        if !self.online.cfg.on() || !self.online.cfg.auto || !self.jobs.is_empty() {
            return;
        }
        let Some(t) = self.online.changed else { return };
        if t.elapsed() < QUIET || self.online.tried.is_some_and(|t| t.elapsed() < AGAIN) {
            // Nothing else may wake the window up by then.
            self.ctx.request_repaint_after(QUIET);
            return;
        }
        self.send_online(false);
    }

    fn put_online(&mut self) {
        let Some(w) = &self.online.window else { return };
        let (token, emails, account) = (
            w.token.trim().to_string(),
            lines(&w.emails),
            w.account.clone(),
        );
        let old = Online {
            hidden: lines(&w.hidden),
            auto: w.auto,
            ..self.online.cfg.clone()
        };
        let db = self.cat.path().to_owned();
        self.online_job("the online index", move || {
            let known = token.is_empty();
            let token = if known { online::token::load()? } else { token };
            let c = Cloud::new(&token);
            let account = match account.as_str() {
                "" if !old.account.is_empty() => old.account.clone(),
                "" => {
                    let v = c.accounts()?;
                    if v.len() > 1 {
                        return Ok(Ended::Choose(v));
                    }
                    v[0].0.clone()
                }
                a => a.to_string(),
            };
            let mut cfg = online::set_up(&c, &account, &emails, &old)?;
            // Nothing is uploaded to a page that lets strangers in.
            if online::is_private(&cfg.url) == Some(false) {
                let _ = online::take_down(&c, &cfg);
                anyhow::bail!(
                    "The page opened without a sign-in, so DITTO took it down again. Nothing was \
                     uploaded"
                );
            }
            if !known {
                online::token::save(&token)?;
            }
            cfg.save()?;
            let s = online::send(&c, &Catalog::open(&db)?, &mut cfg, false);
            match s {
                Ok(s) => Ok(Ended::Up(Box::new(cfg), Some(s))),
                Err(e) if e.to_string().contains(online::OTHER) => {
                    Ok(Ended::Up(Box::new(cfg), None))
                }
                Err(e) => Err(e),
            }
        });
    }

    fn take_offline(&mut self) {
        let cfg = self.online.cfg.clone();
        self.online_job("the online index", move || {
            online::take_down(&Cloud::new(&online::token::load()?), &cfg)?;
            online::token::forget();
            Ok(Ended::Down)
        });
    }

    pub(super) fn online_done(&mut self, o: &Outcome) -> Option<(String, Color32)> {
        // A setup that stopped half way may have saved where the page is.
        let saved = Online::load();
        if saved.on() && !self.online.cfg.on() {
            self.online.cfg = saved;
        }
        let w = self.online.window.as_mut();
        match o {
            Outcome::Online(e) => match &**e {
                Ended::Choose(v) => {
                    if let Some(w) = w {
                        w.accounts = v.clone();
                    }
                    None
                }
                Ended::Up(cfg, sent) => {
                    let first = !self.online.cfg.on() || self.online.cfg.sent == 0;
                    // What was hidden while it was being sent still counts.
                    let hidden = if w.is_some() {
                        cfg.hidden.clone()
                    } else {
                        self.online.cfg.hidden.clone()
                    };
                    if hidden != cfg.hidden {
                        self.online.changed = Some(Instant::now());
                    }
                    self.online.cfg = Online {
                        hidden,
                        ..(**cfg).clone()
                    };
                    self.online.trouble.clear();
                    if let Some(w) = w {
                        w.error.clear();
                        w.token.clear();
                        w.accounts.clear();
                        w.other = sent.is_none();
                        w.emails = cfg.emails.join("\n");
                    }
                    if let Err(e) = self.online.cfg.save() {
                        return Some((format!("{e:#}"), BAD));
                    }
                    (sent.is_some() && first).then(|| ("Your index is online".into(), GOOD))
                }
                Ended::Down => {
                    let c = &mut self.online.cfg;
                    *c = Online {
                        hidden: std::mem::take(&mut c.hidden),
                        emails: std::mem::take(&mut c.emails),
                        ..Default::default()
                    };
                    let _ = c.save();
                    self.online.window = None;
                    Some((
                        "The online index is gone. Your files weren't touched".into(),
                        GOOD,
                    ))
                }
            },
            Outcome::Failed(e) => {
                match w {
                    Some(w) => {
                        w.other = e.contains(online::OTHER);
                        w.error = e.clone();
                    }
                    None => self.online.trouble = e.clone(),
                }
                None
            }
            _ => None,
        }
    }

    pub(super) fn online_window(&mut self, ctx: &egui::Context) {
        let Some(mut w) = self.online.window.take() else {
            return;
        };
        let busy = self.online_busy();
        let cfg = self.online.cfg.clone();
        let (mut keep, mut go, mut now, mut down) = (true, false, None, false);
        let r = egui::Modal::new(egui::Id::unique("online"))
            .frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20))
            .show(ctx, |ui| {
                ui.set_width(560.0);
                ui.spacing_mut().item_spacing.y = 7.0;
                ui.heading("Online index");
                egui::ScrollArea::vertical()
                    .max_height(ctx.content_rect().height() - 190.0)
                    .show(ui, |ui| {
                        // Room for the scroll bar.
                        ui.set_max_width(ui.available_width() - 12.0);
                        ui.add_enabled_ui(!busy, |ui| {
                            if cfg.on() {
                                self.online_facts(ui, &mut w, &cfg, &mut now);
                            } else {
                                steps(ui, &mut w);
                            }
                            self.online_choices(ui, &mut w);
                        });
                    });
                if !w.error.is_empty() && !busy {
                    wrap(ui, &w.error, BAD);
                    if w.error.contains(online::NO_ZERO_TRUST)
                        && ui.button("Open Zero Trust").clicked()
                    {
                        let _ = open::that(online::ZERO_TRUST);
                    }
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                    if cfg.on() && !busy {
                        if w.sure {
                            ui.label(RichText::new("Remove the page for everyone?").color(WARN));
                            if ui.button("Yes, take it offline").clicked() {
                                down = true;
                            }
                        } else if ui.button("Take it offline…").clicked() {
                            w.sure = true;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if busy {
                            ui.label("Working on it");
                            ui.spinner();
                            return;
                        }
                        let people = lines(&w.emails);
                        let good =
                            !people.is_empty() && people.iter().all(|e| online::good_email(e));
                        let chosen = w.accounts.is_empty() || !w.account.is_empty();
                        let changed = people != cfg.emails
                            || lines(&w.hidden) != cfg.hidden
                            || w.auto != cfg.auto;
                        if cfg.on() {
                            go = primary(ui, "Save", good && changed).clicked();
                        } else {
                            let on = good && chosen && !w.token.trim().is_empty();
                            go = primary(ui, "Put it online", on).clicked();
                        }
                    });
                });
            });
        if r.should_close() {
            keep = false;
        }
        if keep {
            self.online.window = Some(w);
        }
        if go {
            self.save_online();
        }
        if let Some(replace) = now {
            self.send_online(replace);
        }
        if down {
            self.take_offline();
        }
    }

    fn save_online(&mut self) {
        let Some(w) = &self.online.window else { return };
        let (hidden, auto) = (lines(&w.hidden), w.auto);
        if self.online.cfg.on() && lines(&w.emails) == self.online.cfg.emails {
            // The sign-in stays as it is. Only what's on the page changes.
            self.online.cfg.hidden = hidden;
            self.online.cfg.auto = auto;
            match self.online.cfg.save() {
                Ok(()) => self.send_online(false),
                Err(e) => self.fail(e),
            }
            return;
        }
        self.put_online();
    }

    fn online_facts(&self, ui: &mut Ui, w: &mut Window, cfg: &Online, now: &mut Option<bool>) {
        wrap(
            ui,
            "Open this on any phone or computer. Cloudflare emails a code to sign in with.",
            DIM,
        );
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(strong(&cfg.url)).selectable(true));
            if ui.button("Open").clicked() {
                let _ = open::that(&cfg.url);
            }
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(cfg.url.clone());
            }
        });
        if w.other {
            wrap(
                ui,
                "What's online now came from another computer. Replace it with this computer's \
                 index?",
                WARN,
            );
            if ui.button("Replace it").clicked() {
                *now = Some(true);
            }
            return;
        }
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if cfg.sent > 0 {
                    format!("Updated {}", date_time(cfg.sent))
                } else {
                    "Nothing was uploaded yet".into()
                })
                .color(DIM),
            );
            if ui.button("Update now").clicked() {
                *now = Some(false);
            }
        });
        if now_recent(cfg.sent) {
            wrap(
                ui,
                "A new address can take a few minutes before it opens.",
                DIM,
            );
        }
    }

    fn online_choices(&self, ui: &mut Ui, w: &mut Window) {
        ui.add_space(6.0);
        ui.label(strong("Who can see it"));
        area(ui, &mut w.emails, "One email address per line", 2);
        for e in lines(&w.emails).iter().filter(|e| !online::good_email(e)) {
            if !e.contains('@') && ui.memory(|m| m.focused().is_some()) {
                continue;
            }
            wrap(ui, &format!("{e} isn't an email address"), WARN);
        }
        ui.add_space(6.0);
        ui.label(strong("Projects to keep off it"));
        wrap(
            ui,
            "For confidential work. Nothing about these goes online. You can also right-click a \
             project on the Index page.",
            DIM,
        );
        area(ui, &mut w.hidden, "One project name per line, or none", 2);
        let all = self.projects.as_deref().unwrap_or_default();
        for h in lines(&w.hidden) {
            let k = name_key(&h);
            if !all
                .iter()
                .any(|p| p.places.iter().any(|x| name_key(&x.name) == k))
            {
                wrap(
                    ui,
                    &format!("No project is called {h}. Check the spelling"),
                    WARN,
                );
            }
        }
        ui.add_space(4.0);
        ui.scope(|ui| {
            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, DIM);
            ui.checkbox(&mut w.auto, "Update it by itself when the index changes");
        });
    }
}

fn now_recent(t: i64) -> bool {
    t > 0 && util::now() - t < 600
}

fn area(ui: &mut Ui, t: &mut String, hint: &str, rows: usize) {
    ui.add(
        egui::TextEdit::multiline(t)
            .hint_text(hint)
            .desired_rows(rows)
            .margin(egui::Margin::symmetric(9, 6))
            .desired_width(f32::INFINITY),
    );
}

/// What to do once, by hand.
fn steps(ui: &mut Ui, w: &mut Window) {
    wrap(
        ui,
        "See and search your index from your phone or any computer. It shows names, sizes, dates \
         and drives. Your files stay on your drives, and nothing can be changed from the page.",
        theme::TEXT,
    );
    ui.add_space(4.0);
    ui.label(strong("1. Get a free Cloudflare account"));
    wrap(
        ui,
        "Then open Zero Trust there, pick any team name, and choose the Free plan. It costs $0, \
         but Cloudflare asks for a payment card.",
        DIM,
    );
    ui.horizontal(|ui| {
        if ui.button("Open Cloudflare").clicked() {
            let _ = open::that("https://dash.cloudflare.com/sign-up");
        }
        if ui.button("Open Zero Trust").clicked() {
            let _ = open::that(online::ZERO_TRUST);
        }
    });
    ui.add_space(4.0);
    ui.label(strong("2. Make a key for DITTO"));
    wrap(
        ui,
        "The right boxes are already ticked. Press Continue to summary, then Create Token, and \
         copy it. Don't share it with anyone, and don't paste it in a chat.",
        DIM,
    );
    if ui.button("Make the key").clicked() {
        let _ = open::that(online::token_page());
    }
    ui.add_space(4.0);
    ui.label(strong("3. Paste it here"));
    ui.add(
        egui::TextEdit::singleline(&mut w.token)
            .password(true)
            .hint_text("Your Cloudflare token")
            .margin(egui::Margin::symmetric(9, 6))
            .desired_width(f32::INFINITY),
    );
    wrap(
        ui,
        if cfg!(target_os = "macos") {
            "It's kept in this Mac's keychain."
        } else {
            "It's kept in Windows Credential Manager."
        },
        DIM,
    );
    if !w.accounts.is_empty() {
        wrap(ui, "Which account should it go on?", WARN);
        for (id, name) in w.accounts.clone() {
            ui.radio_value(&mut w.account, id, name);
        }
    }
}
