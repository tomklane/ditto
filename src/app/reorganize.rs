//! The Reorganize page: what a project looks like now, and what it will look like.

use super::work::{card, sorting_dir, strong, title, Do, Stand};
use super::*;
use ditto::reorg;
use std::collections::HashSet;

/// Rows picked on the left, by their place in the plan.
type Picked = Vec<usize>;

/// Something to do after the page is drawn.
enum Act {
    Pick(usize, Modifiers),
    Put(Picked, String),
    Rename(String, String),
    AddFolder,
    Open(usize),
    Undecided,
}

impl App {
    pub(super) fn reorganize_page(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        if self.work.reorg.is_none() {
            self.choose_page(ui, todo);
            return;
        }
        let busy = self.changing();
        let plugged: HashSet<i64> = self.plugged().into_iter().map(|(d, _)| d).collect();
        let mut act: Option<Act> = None;
        let r = self.work.reorg.as_ref().unwrap();
        let open = !r.started && !busy;
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.link("Choose another").clicked() {
                todo.push(Todo::Work(Do::CloseReorg));
            }
        });
        title(
            ui,
            &r.plan.project,
            match () {
                _ if r.copying.is_some() => {
                    "Only the backup goes in these folders. The original isn't changed"
                }
                _ if r.here.is_some() => "Sorted where it is. It doesn't need a backup first",
                _ => "One backup drive at a time, so an untouched copy always exists",
            },
        );
        // The bar at the bottom first, so the lists get what's left.
        egui::Panel::bottom("reorg_bar")
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 8)))
            .show(ui, |ui| self.reorg_bar(ui, open, busy, &plugged, todo));
        let w = ui.available_width();
        egui::Panel::left("now")
            .exact_size((w * 0.36).clamp(300.0, 520.0))
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .corner_radius(8)
                    .inner_margin(12)
                    .outer_margin(egui::Margin {
                        right: 10,
                        ..Default::default()
                    }),
            )
            .show(ui, |ui| self.now_list(ui, open, &mut act));
        egui::Frame::new()
            .fill(PANEL)
            .corner_radius(8)
            .inner_margin(12)
            .show(ui, |ui| self.after_grid(ui, open, &mut act, todo));
        let Some(a) = act else { return };
        let picked = &mut self.work.picked;
        let r = self.work.reorg.as_mut().unwrap();
        match a {
            Act::Pick(i, m) => {
                if m.command {
                    if !picked.remove(&i) {
                        picked.insert(i);
                    }
                } else if let (true, Some(from)) = (m.shift, self.work.picked_last) {
                    *picked = (from.min(i)..=from.max(i)).collect();
                    return;
                } else {
                    *picked = HashSet::from([i]);
                }
                self.work.picked_last = Some(i);
            }
            Act::Put(v, key) => {
                for i in v {
                    if let Some(u) = r.plan.units.get_mut(i) {
                        u.to = Some(key.clone());
                    }
                }
                picked.clear();
                todo.push(Todo::Work(Do::Changed));
            }
            Act::Rename(key, name) => {
                if name == key.rsplit('/').next().unwrap_or_default() {
                    r.plan.names.remove(&key);
                } else {
                    r.plan.names.insert(key, name);
                }
                todo.push(Todo::Work(Do::Changed));
            }
            Act::AddFolder => {
                let key = r.plan.add_folder();
                r.plan.names.insert(key.clone(), key);
                todo.push(Todo::Work(Do::Changed));
            }
            Act::Open(i) => {
                picked.clear();
                todo.push(Todo::Work(Do::Split(i)));
            }
            Act::Undecided => {
                *picked = (0..r.plan.units.len())
                    .filter(|i| r.plan.units[*i].to.is_none())
                    .collect();
            }
        }
    }

    /// Nothing chosen yet.
    fn choose_page(&mut self, ui: &mut Ui, todo: &mut Vec<Todo>) {
        title(
            ui,
            "Reorganize",
            "See a project in the standard folders before anything moves",
        );
        let looking = self.running(Kind::Look);
        let busy = self.changing() || looking;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card(ui, |ui| {
                    ui.label(strong("One folder").size(17.0));
                    wrap(
                        ui,
                        "For a download or a messy project on a working drive. It doesn't need a \
                         backup first, and you can undo it. You can also drop the folder here.",
                        DIM,
                    );
                    ui.horizontal(|ui| {
                        if primary(ui, "Choose a folder…", !busy).clicked() {
                            todo.push(Todo::Work(Do::ChooseSort));
                        }
                        if looking {
                            ui.spinner();
                        }
                    });
                });
                if !self.work.in_place.is_empty() {
                    card(ui, |ui| self.sorted_list(ui, busy, todo));
                }
                card(ui, |ui| {
                    ui.label(strong("A project on your backup drives").size(17.0));
                    wrap(
                        ui,
                        "Every file needs two verified copies first. One drive is done and \
                         verified before the other one starts.",
                        DIM,
                    );
                    let Some(all) = &self.projects else {
                        ui.spinner();
                        return;
                    };
                    let mut any = false;
                    for p in all {
                        let on: Vec<(i64, &str)> = p
                            .places
                            .iter()
                            .filter(|x| x.role == Role::Backup && x.entry.is_some())
                            .map(|x| (x.drive, x.drive_name.as_str()))
                            .collect();
                        let Some(first) = p
                            .places
                            .iter()
                            .find(|x| x.role == Role::Backup && x.entry.is_some())
                        else {
                            continue;
                        };
                        if on.len() < 2 {
                            continue;
                        }
                        any = true;
                        ui.horizontal(|ui| {
                            icon(ui, DIR, ACCENT);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Preview…"))
                                    .clicked()
                                {
                                    todo.push(Todo::Work(Do::Reorganize(
                                        first.drive,
                                        first.name.clone(),
                                    )));
                                }
                                let names: Vec<&str> = on.iter().map(|o| o.1).collect();
                                ui.label(RichText::new(ditto::standing::short(&names)).color(DIM));
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(egui::Label::new(&first.name).truncate());
                                });
                            });
                        });
                    }
                    if !any {
                        ui.label(
                            RichText::new("No project is on two indexed backup drives yet.")
                                .color(DIM),
                        );
                    }
                });
            });
    }

    fn now_list(&self, ui: &mut Ui, open: bool, act: &mut Option<Act>) {
        let r = self.work.reorg.as_ref().unwrap();
        let plan = &r.plan;
        let left = plan.units.iter().filter(|u| u.to.is_none()).count();
        ui.horizontal(|ui| {
            ui.label(strong("Now").size(17.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if left > 0 && open {
                    if ui
                        .small_button("Select them")
                        .on_hover_text("Then drag them to a folder, or press Put here")
                        .clicked()
                    {
                        *act = Some(Act::Undecided);
                    }
                    ui.label(RichText::new(format!("{left} undecided")).color(WARN));
                }
            });
        });
        ui.add_space(4.0);
        let mods = ui.input(|i| i.modifiers);
        egui::ScrollArea::vertical()
            .id_salt("now")
            .auto_shrink([false, false])
            .show_rows(ui, 36.0, plan.units.len(), |ui, range| {
                for i in range {
                    let u = &plan.units[i];
                    let on = self.work.picked.contains(&i);
                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 36.0),
                        Sense::click_and_drag(),
                    );
                    let fill = match () {
                        _ if on => SELECTED,
                        _ if resp.hovered() => theme::HOVER,
                        _ => theme::RAISED,
                    };
                    let edge = match () {
                        _ if on => ACCENT,
                        _ if u.to.is_none() => WARN,
                        _ => fill,
                    };
                    ui.painter()
                        .rect(rect, 6.0, fill, Stroke::new(1.0, edge), StrokeKind::Inside);
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(rect.shrink2(egui::vec2(9.0, 0.0)))
                            .layout(Layout::left_to_right(Align::Center)),
                        |ui| {
                            icon(ui, if u.is_dir { DIR } else { FILE }, ACCENT);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (t, c) = match &u.to {
                                    Some(k) => (plan.shown(k), DIM),
                                    None => ("You decide".into(), WARN),
                                };
                                ui.label(RichText::new(t).small().color(c));
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(egui::Label::new(&u.from).truncate());
                                });
                            });
                        },
                    );
                    if !open {
                        continue;
                    }
                    if resp.clicked() {
                        *act = Some(Act::Pick(i, mods));
                    }
                    if resp.secondary_clicked() && !on {
                        *act = Some(Act::Pick(i, Modifiers::NONE));
                    }
                    let what = self.going(i);
                    if resp.dragged() {
                        ghost(ui, &what, &u.from);
                    }
                    resp.dnd_set_drag_payload(what.clone());
                    let resp = resp.on_hover_text(format!("{}, {}", u.from, size(u.size)));
                    resp.context_menu(|ui| {
                        if u.is_dir && ui.button("Sort what's inside one by one").clicked() {
                            *act = Some(Act::Open(i));
                            ui.close();
                        }
                        ui.menu_button("Put in", |ui| {
                            for k in plan.folders() {
                                if ui.button(plan.shown(&k)).clicked() {
                                    *act = Some(Act::Put(what.clone(), k));
                                    ui.close();
                                }
                            }
                        });
                    });
                }
            });
    }

    /// What a drag that starts on this row takes along.
    fn going(&self, i: usize) -> Picked {
        if self.work.picked.contains(&i) {
            let mut v: Picked = self.work.picked.iter().copied().collect();
            v.sort();
            v
        } else {
            vec![i]
        }
    }

    fn after_grid(&mut self, ui: &mut Ui, open: bool, act: &mut Option<Act>, todo: &mut Vec<Todo>) {
        let some = !self.work.picked.is_empty() && open;
        ui.horizontal(|ui| {
            ui.label(strong("After").size(17.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(open, egui::Button::new("New folder"))
                    .clicked()
                {
                    *act = Some(Act::AddFolder);
                }
                let r = self.work.reorg.as_mut().unwrap();
                let e = ui.add_enabled(
                    open,
                    egui::TextEdit::singleline(&mut r.plan.new_name)
                        .font(FontId::new(16.0, theme::strong()))
                        .margin(egui::Margin::symmetric(9, 6))
                        .desired_width(f32::INFINITY),
                );
                if e.on_hover_text("The project's folder. Click to change it")
                    .changed()
                {
                    todo.push(Todo::Work(Do::Changed));
                }
            });
        });
        ui.add_space(6.0);
        let plan = &self.work.reorg.as_ref().unwrap().plan;
        let mut by: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, u) in plan.units.iter().enumerate() {
            if let Some(k) = &u.to {
                by.entry(k).or_default().push(i);
            }
        }
        let keys = plan.folders();
        egui::ScrollArea::vertical()
            .id_salt("after")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let gap = 9.0;
                let w = ui.available_width() - 4.0;
                let n = ((w + gap) / (176.0 + gap)).floor().clamp(1.0, 6.0) as usize;
                let tile = (w - gap * (n as f32 - 1.0)) / n as f32;
                ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                for row in keys.chunks(n) {
                    let most = row
                        .iter()
                        .map(|k| by.get(k.as_str()).map_or(0, Vec::len).min(6))
                        .max()
                        .unwrap_or(0);
                    let h = 64.0 + most as f32 * 27.0 + if some { 34.0 } else { 0.0 };
                    let (all, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
                    for (i, k) in row.iter().enumerate() {
                        let v = by.get(k.as_str()).map(Vec::as_slice).unwrap_or(&[]);
                        let x = all.left() + i as f32 * (tile + gap);
                        let at = Rect::from_min_size(egui::pos2(x, all.top()), egui::vec2(tile, h));
                        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(at));
                        self.tile(&mut ui, k, v, at, open, some, act);
                    }
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn tile(
        &self,
        ui: &mut Ui,
        key: &str,
        items: &[usize],
        rect: Rect,
        open: bool,
        some: bool,
        act: &mut Option<Act>,
    ) {
        let plan = &self.work.reorg.as_ref().unwrap().plan;
        let resp = ui.interact(rect, ui.scope_id().with(key), Sense::hover());
        let over = open && resp.dnd_hover_payload::<Picked>().is_some();
        ui.painter().rect(
            rect,
            8.0,
            if over {
                SELECTED
            } else if items.is_empty() {
                theme::BG
            } else {
                theme::RAISED
            },
            Stroke::new(
                if over { 2.0 } else { 1.0 },
                if over { ACCENT } else { LINE },
            ),
            StrokeKind::Inside,
        );
        if let Some(v) = resp.dnd_release_payload::<Picked>().filter(|_| open) {
            *act = Some(Act::Put(v.to_vec(), key.to_string()));
        }
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt(("tile", key))
                .max_rect(rect.shrink(8.0))
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 3.0);
                let mut name = plan.name_of(key);
                let up = key.rsplit_once('/').map(|(u, _)| plan.shown(u));
                let e = ui.add_enabled(
                    open,
                    egui::TextEdit::singleline(&mut name)
                        .font(FontId::new(14.5, theme::strong()))
                        .margin(egui::Margin::symmetric(5, 3))
                        .desired_width(f32::INFINITY),
                );
                if e.changed() {
                    *act = Some(Act::Rename(key.to_string(), name));
                }
                e.on_hover_text("Click to change this folder's name");
                match (up, key) {
                    (Some(u), _) => {
                        ui.label(RichText::new(format!("in {u}")).small().color(DIM));
                    }
                    (_, reorg::DOWNLOADS) => {
                        ui.label(RichText::new("New files land here").small().color(DIM));
                    }
                    _ => {}
                }
                for i in items.iter().take(6) {
                    let u = &plan.units[*i];
                    let t = u.from.rsplit('/').next().unwrap_or(&u.from);
                    let r = ui.add(
                        egui::Button::new(RichText::new(t).small())
                            .fill(Color32::from_rgb(50, 82, 86))
                            .truncate()
                            .sense(Sense::click_and_drag())
                            .min_size(egui::vec2(ui.available_width(), 23.0)),
                    );
                    if open {
                        if r.dragged() {
                            ghost(ui, &vec![*i], t);
                        }
                        r.dnd_set_drag_payload::<Picked>(vec![*i]);
                        if r.clicked() {
                            *act = Some(Act::Pick(*i, Modifiers::NONE));
                        }
                    }
                    r.on_hover_text(&u.from);
                }
                if items.len() > 6 {
                    ui.label(
                        RichText::new(format!("and {} more", items.len() - 6))
                            .small()
                            .color(DIM),
                    );
                }
                let put = egui::Button::new("Put here")
                    .small()
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::new(1.0, ACCENT));
                if some && ui.add(put).clicked() {
                    let mut v: Picked = self.work.picked.iter().copied().collect();
                    v.sort();
                    *act = Some(Act::Put(v, key.to_string()));
                }
            },
        );
    }

    fn reorg_bar(
        &self,
        ui: &mut Ui,
        open: bool,
        busy: bool,
        plugged: &HashSet<i64>,
        todo: &mut Vec<Todo>,
    ) {
        let r = self.work.reorg.as_ref().unwrap();
        let fits = !r.looking && r.moves.as_ref().is_ok_and(|m| !m.is_empty());
        card(ui, |ui| {
            match &r.moves {
                _ if r.looking => {
                    ui.label(RichText::new("Working it out").color(DIM));
                }
                Err(e) => wrap(ui, e, WARN),
                Ok(m) if m.is_empty() && !r.started => {
                    ui.label(RichText::new("Everything is already where it belongs").color(GOOD));
                }
                Ok(_) if !r.started => {
                    ui.label(RichText::new("Ready. Everything has a place").color(GOOD));
                }
                _ => {}
            }
            if let Some(source) = &r.copying {
                ui.horizontal(|ui| {
                    if primary(ui, "Use this for the backup", !r.looking && r.moves.is_ok())
                        .clicked()
                    {
                        todo.push(Todo::Work(Do::UseSort));
                    }
                    if ui.button("Copy it as it is").clicked() {
                        todo.push(Todo::Work(Do::KeepLayout(source.clone())));
                    }
                });
                return;
            }
            if r.here.is_some() {
                ui.horizontal(|ui| {
                    if primary(ui, "Reorganize folder", open && fits).clicked() {
                        todo.push(Todo::Work(Do::MoveHere));
                    }
                    ui.label(
                        RichText::new(
                            "You can undo this. A Resolve project that uses these files has to be \
                             relinked.",
                        )
                        .color(DIM),
                    );
                });
                return;
            }
            for (id, name, s) in &r.drives {
                ui.horizontal(|ui| {
                    ui.add_sized([150.0, 28.0], egui::Label::new(strong(name)).truncate());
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
                                .add_enabled(here && !busy, egui::Button::new("Relink in Resolve…"))
                                .on_hover_text(
                                    "Imports a copy of the Resolve project and points it at the \
                                     new folders. Your own project isn't changed.",
                                )
                                .clicked()
                            {
                                todo.push(Todo::Work(Do::Relink(*id)));
                            }
                        }
                        Stand::Ready if here => {
                            ui.label(RichText::new("Ready").color(DIM));
                        }
                        Stand::Ready => {
                            ui.label(RichText::new("Not plugged in").color(WARN));
                        }
                        Stand::Blocked(w) => {
                            ui.add(egui::Label::new(RichText::new(w).color(WARN)).wrap());
                        }
                    }
                });
            }
            let go: Vec<i64> = r
                .drives
                .iter()
                .filter(|(id, _, s)| plugged.contains(id) && matches!(s, Stand::Ready))
                .map(|d| d.0)
                .collect();
            if !go.is_empty() {
                ui.horizontal(|ui| {
                    let t = if go.len() > 1 {
                        "Reorganize both drives"
                    } else {
                        "Reorganize this drive"
                    };
                    if primary(ui, t, !busy && fits).clicked() {
                        todo.push(Todo::Work(Do::Apply(go.clone())));
                    }
                    if go.len() > 1 {
                        ui.label(
                            RichText::new(
                                "The second starts after the first was read again in full",
                            )
                            .color(DIM),
                        );
                    }
                });
            }
        });
    }

    /// Folders sorted where they are, which can be undone.
    fn sorted_list(&self, ui: &mut Ui, busy: bool, todo: &mut Vec<Todo>) {
        ui.label(strong("Done before"));
        for s in &self.work.in_place {
            let folder = s.folder();
            let here = folder.is_dir();
            ui.horizontal(|ui| {
                icon(ui, DIR, ACCENT);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button("Hide")
                        .on_hover_text(
                            "Takes it off this list. The folder stays as it is, and can't be \
                             undone after this.",
                        )
                        .clicked()
                    {
                        todo.push(Todo::Work(Do::ForgetSort(s.id.clone())));
                    }
                    let on = here && !busy;
                    if ui.add_enabled(on, egui::Button::new("Undo")).clicked() {
                        todo.push(Todo::Work(Do::UndoSort(s.id.clone())));
                    }
                    if ui.add_enabled(on, egui::Button::new("Back up…")).clicked() {
                        todo.push(Todo::Work(Do::AddSource(folder.clone())));
                    }
                    if !here {
                        ui.label(RichText::new("Not found").small().color(DIM));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(folder.display().to_string()).truncate());
                    });
                });
            });
        }
    }

    /// The small indexes made for previews are DITTO's own.
    pub(super) fn close_reorg(&mut self) {
        if let Some(r) = self.work.reorg.take() {
            let used = self.work.sorted.values().any(|s| s.db == r.db);
            if !used && r.db.starts_with(sorting_dir()) {
                let _ = std::fs::remove_file(&r.db);
            }
        }
        self.work.picked.clear();
        self.work.picked_last = None;
    }
}

/// What's being dragged, next to the pointer.
fn ghost(ui: &Ui, v: &Picked, name: &str) {
    let Some(at) = ui.ctx().pointer_interact_pos() else {
        return;
    };
    let t = if v.len() > 1 {
        format!("{} items", v.len())
    } else {
        name.to_string()
    };
    let p = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::unique("ghost"),
    ));
    let g = p.layout_no_wrap(t, FontId::new(14.0, theme::strong()), theme::BG);
    let r = Rect::from_min_size(
        at + egui::vec2(14.0, 8.0),
        g.size() + egui::vec2(20.0, 12.0),
    );
    p.rect_filled(r, 7.0, ACCENT);
    p.galley(r.min + egui::vec2(10.0, 6.0), g, theme::BG);
}
