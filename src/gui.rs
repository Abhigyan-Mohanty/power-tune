//! The window. Slow work runs on other threads and sends back a closure that updates it, so it never freezes.
use crate::Res;
use crate::model::*;
use crate::nvml::{Gpu, throttle};
use crate::user::{self, changes, current, reset_items, summary};
use eframe::egui::{self, Align, Color32, ComboBox, DragValue, Grid, Layout, Pos2, RichText, ScrollArea, Sense, Stroke, Ui, Vec2, pos2, vec2};
use std::collections::VecDeque;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const HISTORY: usize = 180;
const CLOCK_MAX: f64 = 1911.0;
const FIRMWARE_CUT_W: i64 = 10; // below this the firmware is holding the CPU back
const RED: Color32 = Color32::from_rgb(242, 115, 77);
const BLUE: Color32 = Color32::from_rgb(89, 153, 255);
const GREEN: Color32 = Color32::from_rgb(89, 204, 115);
const CHANGED: Color32 = Color32::from_rgb(230, 170, 60);

type Update = Box<dyn FnOnce(&mut App) + Send>;

pub struct App {
    ctx: egui::Context,
    g: Arc<Gpu>,
    tx: mpsc::Sender<Update>,
    rx: mpsc::Receiver<Update>,
    cur: State,
    want: State,
    page: usize,
    busy: bool,
    status: String,
    preset: String,
    names: Vec<String>,
    ask: Option<(Vec<Item>, String)>,
    sample: Sample,
    slow: Vec<(String, u64)>,
    since: Instant,
    history: VecDeque<[Option<f64>; 3]>,
}

impl App {
    fn new(ctx: &egui::Context) -> App {
        let (tx, rx) = mpsc::channel();
        ctx.all_styles_mut(|s| s.visuals.weak_text_alpha = 0.8);
        let g = Arc::new(Gpu::new());
        let none: State = DEFS.iter().map(|d| (d.key, None)).collect();
        let mut a = App {
            ctx: ctx.clone(),
            g: g.clone(),
            tx: tx.clone(),
            rx,
            cur: none.clone(),
            want: none,
            page: 0,
            busy: false,
            status: String::new(),
            preset: String::new(),
            names: preset_names(),
            ask: None,
            sample: Sample::default(),
            slow: vec![],
            since: Instant::now(),
            history: VecDeque::new(),
        };
        let first = g.err.clone();
        a.work(move |g| {
            let new = current(g);
            Box::new(move |a| {
                a.cur = new.clone();
                a.want = new;
                a.status = first;
            })
        });
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut n = 0u32;
            loop {
                let s = Sample::take(&g);
                if tx.send(Box::new(move |a: &mut App| a.monitor_update(s)) as Update).is_err() {
                    return;
                }
                n += 1;
                if n % 5 == 0 {
                    // changes made elsewhere, such as the desktop's power mode
                    let new = current(&g);
                    let _ = tx.send(Box::new(move |a: &mut App| if !a.busy { a.merge(new) }));
                }
                ctx.request_repaint();
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        a
    }

    /// Runs `f` on a thread; the buttons are off until it is done.
    fn work(&mut self, f: impl FnOnce(&Gpu) -> Update + Send + 'static) {
        self.busy = true;
        let (tx, ctx, g) = (self.tx.clone(), self.ctx.clone(), self.g.clone());
        std::thread::spawn(move || {
            let done = f(&g);
            let _ = tx.send(Box::new(move |a: &mut App| {
                a.busy = false;
                done(a);
            }));
            ctx.request_repaint();
        });
    }

    /// Takes over new values, keeping edits that were not applied yet.
    fn merge(&mut self, new: State) {
        for (k, v) in &new {
            if self.want[k] == self.cur[k] {
                self.want.insert(k, *v);
            }
        }
        self.cur = new;
    }

    fn todo(&self) -> Vec<Item> {
        let want: Vec<Item> = self.want.iter().filter_map(|(k, v)| Some((*k, (*v)?))).collect();
        changes(&self.cur, &want)
    }

    fn start(&mut self, items: Vec<Item>) {
        let risks: Vec<&str> = items.iter().filter_map(|i| warning(i.0, i.1)).collect();
        if risks.is_empty() {
            self.apply(items);
        } else {
            self.ask = Some((items, risks.join("\n\n")));
        }
    }

    fn apply(&mut self, items: Vec<Item>) {
        self.status = "Applying…".into();
        self.work(move |g| {
            let bad = user::apply(&items, false);
            let new = current(g);
            Box::new(move |a| {
                a.status = summary(&items, &bad);
                if bad.is_empty() {
                    for i in &items {
                        a.want.insert(i.0, a.cur[i.0]); // no longer an edit
                    }
                }
                a.merge(new);
            })
        });
    }

    fn fill(&mut self, items: &[Item], from: &str) {
        self.want = self.cur.clone();
        for (k, v) in changes(&self.cur, items) {
            self.want.insert(k, Some(v));
        }
        let n = self.todo().len();
        self.status = if n == 0 { format!("{from}: already in force.") } else { format!("{from}: {n} change(s) filled in. Press Apply to use them.") };
    }

    fn monitor_update(&mut self, s: Sample) {
        let t = throttle(s.gpu.why);
        let mut now: Vec<String> = if matches!(t.as_str(), "none" | "unknown") { vec![] } else { t.split(", ").map(|n| format!("GPU: {n}")).collect() };
        if s.fwcap.is_some_and(|w| w < FIRMWARE_CUT_W) {
            now.push("CPU: firmware's cap".into());
        }
        for n in now {
            match self.slow.iter_mut().find(|s| s.0 == n) {
                Some(s) => s.1 += 1,
                None => self.slow.push((n, 1)),
            }
        }
        self.slow.sort_by_key(|s| std::cmp::Reverse(s.1));
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back([s.gpu.clock.map(f64::from), s.cpu_temp.map(|t| t as f64), s.gpu.temp.map(f64::from)]);
        self.sample = s;
    }

    // ---------- drawing ----------
    fn field(&mut self, ui: &mut Ui, d: &Def) {
        let (now, mut want) = (self.cur[d.key], self.want[d.key]);
        let changed = now != want;
        ui.vertical(|ui| {
            ui.set_min_width(165.0);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.label(if changed { RichText::new(d.label).color(CHANGED).strong() } else { RichText::new(d.label) });
            if changed {
                ui.label(RichText::new(format!("now {}", show(d.key, &now))).small().color(CHANGED));
            } else if d.key == "limit" && self.sample.gpu.target.is_some_and(|t| now != Some(Val::N(t as i64))) {
                ui.label(RichText::new("reboot to activate").small().color(CHANGED));
            }
        });
        ui.add_enabled_ui(want.is_some() && !self.busy, |ui| match (&d.kind, &mut want) {
            (Kind::Num(lo, hi, step, unit), Some(Val::N(n))) => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.add_sized([82.0, 22.0], DragValue::new(n).range(*lo..=*hi).speed(*step as f64 * 0.2).suffix(*unit));
                    for (sign, by) in [("-", -step), ("+", *step)] {
                        if ui.add_sized([22.0, 22.0], egui::Button::new(sign)).clicked() {
                            *n = (*n + by).clamp(*lo, *hi);
                        }
                    }
                });
            }
            (Kind::Pick(["off", "on"]), Some(Val::S(s))) => {
                let mut b = *s == "on";
                if ui.checkbox(&mut b, *s).changed() {
                    *s = if b { "on" } else { "off" };
                }
            }
            (Kind::Pick(all), Some(Val::S(s))) => {
                ComboBox::from_id_salt(d.key).selected_text(*s).width(150.0).show_ui(ui, |ui| {
                    for o in all.iter() {
                        ui.selectable_value(s, *o, *o);
                    }
                });
            }
            _ => {
                ui.label("n/a");
            }
        });
        self.want.insert(d.key, want);
        ui.scope(|ui| {
            ui.set_max_width(350.0);
            ui.add(egui::Label::new(RichText::new(d.help).weak()).wrap());
        });
        ui.end_row();
    }

    fn graph(&self, ui: &mut Ui) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 150.0), Sense::hover());
        let paint = ui.painter_at(r);
        let font = egui::FontId::proportional(10.0);
        let at = |x: f64, y: f64| -> Pos2 { pos2(r.left() + r.width() * x as f32, r.bottom() - r.height() * y as f32) };
        paint.rect_filled(r, 0.0, Color32::from_rgb(31, 31, 36));
        for t in [25.0, 50.0, 75.0] {
            paint.hline(r.x_range(), at(0.0, t / 100.0).y, Stroke::new(1.0, Color32::from_white_alpha(30)));
            paint.text(at(0.0, t / 100.0) + vec2(2.0, -1.0), egui::Align2::LEFT_BOTTOM, format!("{t}°"), font.clone(), Color32::from_white_alpha(115));
        }
        for (i, (top, color)) in [(CLOCK_MAX, GREEN), (100.0, RED), (100.0, BLUE)].into_iter().enumerate() {
            let skip = HISTORY - self.history.len();
            let pts: Vec<Pos2> = self.history.iter().enumerate().filter_map(|(n, v)| Some(at((n + skip) as f64 / (HISTORY - 1) as f64, v[i]?.min(top) / top))).collect();
            if pts.len() > 1 {
                paint.line(pts, Stroke::new(1.6, color));
            }
        }
        for (i, (label, color)) in [("CPU °C", RED), ("GPU °C", BLUE), ("GPU MHz", GREEN)].into_iter().enumerate() {
            paint.text(pos2(r.right() - 150.0 + 50.0 * i as f32, r.top() + 3.0), egui::Align2::LEFT_TOP, label, font.clone(), color);
        }
    }

    fn monitor(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.strong("Now");
        self.graph(ui);
        let (s, g) = (&self.sample, &self.sample.gpu);
        let f = |v: Option<i64>, u: &str| v.map_or("n/a".to_string(), |v| format!("{v}{u}"));
        let n = |v: Option<u32>, u: &str| f(v.map(i64::from), u);
        let text = |v: &Option<String>| v.clone().unwrap_or("?".into());
        let rows = [
            ("CPU temperature", f(s.cpu_temp, " °C")),
            ("Board (SEN2)", f(s.board, " °C")),
            ("CPU clock", format!("{} of {}", f(s.cpu_mhz, ""), f(s.cpu_top, " MHz"))),
            ("CPU power cap", f(s.cap, " W")),
            ("Firmware's own cap", f(s.fwcap, " W")),
            ("Fan", format!("{} RPM (level {})", text(&s.fan), text(&s.level))),
            ("GPU temperature", format!("{}, limit {}", n(g.temp, " °C"), n(g.target, " °C"))),
            ("GPU clock", n(g.clock, " MHz")),
            ("GPU memory clock", n(g.mclock, " MHz")),
            ("GPU load", n(g.util, " %")),
            ("GPU memory used", g.vram.map_or("n/a".into(), |(u, a)| format!("{u} of {a} MB"))),
            ("GPU slowed by", throttle(g.why).replace(", ", "\n")),
        ];
        Grid::new("now").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
            for (label, v) in rows {
                ui.add(egui::Label::new(RichText::new(label).weak()).extend());
                let cut = label == "Firmware's own cap" && s.fwcap.is_some_and(|w| w < FIRMWARE_CUT_W);
                ui.add(egui::Label::new(if cut { RichText::new(v).color(CHANGED).strong() } else { RichText::new(v) }).extend());
                ui.end_row();
            }
        });
        ui.add_space(8.0);
        let secs = self.since.elapsed().as_secs();
        ui.strong(format!("Time slowed down, last {secs} s"));
        if self.slow.is_empty() {
            ui.label("none");
        }
        for (name, t) in &self.slow {
            ui.label(format!("{name}: {t} s ({:.0}%)", 100.0 * *t as f64 / secs.max(1) as f64));
        }
        if ui.button("Start again").clicked() {
            self.slow.clear();
            self.since = Instant::now();
        }
    }

    fn bar(&mut self, ui: &mut Ui) {
        let n = self.todo().len();
        ui.horizontal(|ui| {
            ui.label("Preset");
            ui.add(egui::TextEdit::singleline(&mut self.preset).hint_text("name").desired_width(120.0));
            let mut pick = None;
            ComboBox::from_id_salt("presets").selected_text("").width(18.0).show_ui(ui, |ui| {
                for name in &self.names {
                    if ui.selectable_label(self.preset == *name, name).clicked() {
                        pick = Some(name.clone());
                    }
                }
            });
            if let Some(name) = pick {
                match preset(&name) {
                    Ok(items) => self.fill(&items, &format!("Preset {name}")),
                    Err(e) => self.status = e,
                }
                self.preset = name;
            }
            for (label, save) in [("Save", true), ("Delete", false)] {
                if ui.button(label).clicked() {
                    let name = self.preset.trim();
                    let r = if save { save_preset(name, &self.want) } else { delete_preset(name) };
                    self.status = r.map_or_else(|e| e, |_| format!("Preset {name} {}.", if save { "saved" } else { "deleted" }));
                    self.names = preset_names();
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if n == 0 { "Apply".to_string() } else { format!("Apply {n}") };
                let button = egui::Button::new(RichText::new(label).strong().color(Color32::WHITE)).fill(Color32::from_rgb(38, 110, 190));
                if ui.add_enabled(!self.busy && n > 0, button).clicked() {
                    self.start(self.todo());
                }
                if ui.add_enabled(!self.busy && n > 0, egui::Button::new("Undo")).clicked() {
                    self.want = self.cur.clone();
                    self.status.clear();
                }
                if ui.add_enabled(!self.busy, egui::Button::new("Stock")).on_hover_text("Fill in the values the laptop came with").clicked() {
                    self.want = self.cur.clone();
                    let items = reset_items(&self.cur);
                    if items.is_empty() {
                        self.status = "Already at stock settings.".into();
                    } else {
                        self.ask = Some((items, "Put back the stock settings, including the 57 °C GPU limit?".into()));
                    }
                }
            });
        });
        ui.add(egui::Label::new(&self.status).truncate()); // the full text shows on hover
    }

    fn question(&mut self, ctx: &egui::Context) {
        let Some((items, text)) = &self.ask else { return };
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("ask")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.label(text);
            ui.add_space(6.0);
            for (k, v) in items {
                let label = def(k).map_or(*k, |d| d.label);
                ui.label(RichText::new(format!("{label}: {}", show(k, &Some(*v)))).weak());
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    answer = Some(false);
                }
                if ui.button("Apply").clicked() {
                    answer = Some(true);
                }
            });
        });
        if let Some(yes) = answer
            && let Some((items, _)) = self.ask.take()
            && yes
        {
            self.apply(items);
        }
    }

    fn draw(&mut self, ui: &mut Ui) {
        egui::Panel::left("monitor").resizable(false).exact_size(320.0).show(ui, |ui| {
            ScrollArea::vertical().show(ui, |ui| self.monitor(ui));
        });
        egui::Panel::bottom("bar").show(ui, |ui| {
            ui.add_space(6.0);
            self.bar(ui);
            ui.add_space(4.0);
        });
        let page = self.page;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, t) in PAGES.iter().enumerate() {
                    if ui.add(egui::Button::selectable(self.page == i, *t).min_size(Vec2::new(64.0, 24.0))).clicked() {
                        self.page = i;
                    }
                }
            });
            ui.separator();
            ScrollArea::vertical().id_salt(page).auto_shrink(false).show(ui, |ui| {
                Grid::new(page).num_columns(3).spacing([16.0, 12.0]).show(ui, |ui| {
                    for d in DEFS.iter().filter(|d| d.page == page) {
                        self.field(ui, d);
                    }
                });
                ui.add_space(8.0);
                ui.label(RichText::new("Settings are kept after a reboot unless their text says otherwise.").weak());
            });
        });
    }

    fn receive(&mut self) {
        while let Ok(update) = self.rx.try_recv() {
            update(self);
        }
    }
}

impl eframe::App for App {
    // also runs while the window is hidden, so the counters keep counting
    fn logic(&mut self, _: &egui::Context, _: &mut eframe::Frame) {
        self.receive();
    }
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.draw(ui);
        self.question(&self.ctx.clone());
    }
}

pub fn run() -> Res<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Power Tune").with_app_id("power-tune").with_inner_size([1040.0, 700.0]),
        ..Default::default()
    };
    eframe::run_native("Power Tune", options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx))))).map_err(|e| e.to_string())
}
