use crate::config::{self, Config, WhiteCal};
use crate::sdk::{self, TYPE_DRAM, TYPE_GPU, TYPE_MOTHERBOARD};
use crate::sys::{self, State, Task};
use crate::update;
use eframe::egui::{
    self, ecolor::Hsva, Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Layout, Margin, Mesh, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit, TextStyle, Ui, Vec2,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod rig;
use rig::{rig, scene_lights, Light, Motion};

// Palette sampled from the OpenMouse Desktop reference: neutral near-black, one muted green accent.
const BG: Color32 = Color32::from_rgb(0x0D, 0x0D, 0x0F);
const SURFACE: Color32 = Color32::from_rgb(0x18, 0x18, 0x1A);
const SURFACE2: Color32 = Color32::from_rgb(0x21, 0x21, 0x23);
const HOVER: Color32 = Color32::from_rgb(0x17, 0x17, 0x19);
const LINE: Color32 = Color32::from_rgb(0x24, 0x24, 0x27);
const LINE2: Color32 = Color32::from_rgb(0x2E, 0x2E, 0x32);
const TEXT: Color32 = Color32::from_rgb(0xED, 0xED, 0xEF);
const DIM: Color32 = Color32::from_rgb(0x8E, 0x8E, 0x93);
const NAV_TEXT: Color32 = Color32::from_rgb(0xA8, 0xA8, 0xAE);
const ACCENT: Color32 = Color32::from_rgb(0x64, 0xDB, 0x8B);
// Selection stays neutral; the accent is kept for state (toggles, sliders, status dots).
const NAV_ACTIVE: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x21);
const RED: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);
const AMBER: Color32 = Color32::from_rgb(0xF5, 0xC5, 0x4A);
const PRESETS: [[u8; 3]; 10] = [
    [255, 255, 255],
    [255, 0, 0],
    [255, 80, 0],
    [255, 190, 0],
    [0, 255, 40],
    [0, 255, 220],
    [0, 90, 255],
    [140, 0, 255],
    [255, 0, 140],
    [0, 0, 0],
];
const KINDS: [(i32, &str); 3] = [(TYPE_DRAM, "Memory"), (TYPE_MOTHERBOARD, "Motherboard"), (TYPE_GPU, "Graphics card")];
/// Window width (points) the layout is designed for; the UI zooms with the window width.
const DESIGN_W: f32 = 1080.0;
const SIDEBAR_W: f32 = 232.0;
const PAGE_W: f32 = 760.0;

pub fn run() -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Trueglow")
            .with_inner_size([DESIGN_W, 720.0])
            .with_min_inner_size([760.0, 480.0])
            .with_icon(egui::IconData { rgba: crate::logo::render(64, true), width: 64, height: 64 }),
        ..Default::default()
    };
    eframe::run_native("Trueglow", options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))))
        .map_err(|e| e.to_string())
}

#[derive(Default)]
struct TaskInfo {
    installed: Option<bool>,
    busy: bool,
    err: Option<String>,
}

#[derive(Default)]
struct UpdateInfo {
    checking: bool,
    /// A check finished and found no newer version.
    current: bool,
    release: Option<Arc<update::Release>>,
    /// Download progress from 0 to 1 while an update installs.
    progress: Option<f32>,
    err: Option<String>,
}

struct Status {
    openrgb: State,
    lc_service: State,
    lc_watcher: State,
    lc_app: bool,
}

impl Status {
    fn read() -> Self {
        Status {
            openrgb: sys::service("OpenRGB"),
            lc_service: sys::service("LConnectService"),
            lc_watcher: sys::service("LConnectServiceWatcher"),
            lc_app: sys::processes().iter().any(|p| p == "l-connect 3.exe"),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Overview,
    Device(i32),
    Calibration,
    Status,
    Settings,
}

/// White balance walkthrough. Step 0 is the intro, then one step per device type.
struct Wizard {
    step: usize,
    backup: Config,
}

/// How a device shows up in previews: not controlled, a color, or an effect with its own colors.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    Off,
    Color(Color32),
    Spectrum,
}

#[derive(Clone, Copy)]
enum Tone {
    Good,
    Bad,
    Warn,
    Neutral,
}

struct App {
    cfg: Config,
    saved: Config,
    changed_at: Option<Instant>,
    sent: Option<Config>,
    last_send: Instant,
    client: Option<sdk::Client>,
    devices: Vec<sdk::Device>,
    last_connect: Instant,
    connecting: Option<std::sync::mpsc::Receiver<Dialed>>,
    conn_err: String,
    status: Status,
    status_at: Instant,
    task: Arc<Mutex<TaskInfo>>,
    off_task: Arc<Mutex<TaskInfo>>,
    lock_task: Arc<Mutex<TaskInfo>>,
    page: Page,
    wizard: Option<Wizard>,
    /// Edit buffers and picker state for the page on screen (only one is visible at a time).
    hex: String,
    hex2: String,
    hsv: [f32; 3],
    all_color: [u8; 3],
    msg: Option<String>,
    logo: egui::TextureHandle,
    upd: Arc<Mutex<UpdateInfo>>,
    /// The case view is on screen and shows a moving effect, so the tick thread repaints at 30 fps.
    animate: Arc<AtomicBool>,
    /// Device under the pointer on the overview; the case view highlights it.
    peek: Option<i32>,
    /// First start: the question about the Start menu is still open.
    ask_start_menu: bool,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        style(ctx);
        let task = Arc::new(Mutex::new(TaskInfo::default()));
        let off_task = Arc::new(Mutex::new(TaskInfo::default()));
        spawn_task_job(Task::Autostart, task.clone(), ctx.clone(), None);
        let lock_task = Arc::new(Mutex::new(TaskInfo::default()));
        spawn_task_job(Task::LightsOff, off_task.clone(), ctx.clone(), None);
        spawn_task_job(Task::Locked, lock_task.clone(), ctx.clone(), None);
        update::remove_old_version();
        let upd = Arc::new(Mutex::new(UpdateInfo::default()));
        if !cfg!(test) {
            spawn_update_check(upd.clone(), ctx.clone(), false);
        }
        // Repaint tick: every 2 s for the status, at 30 fps while an effect preview runs.
        // request_repaint_after() made egui 0.32 repaint continuously on Windows.
        let animate = Arc::new(AtomicBool::new(false));
        let (tick, fast) = (ctx.clone(), animate.clone());
        std::thread::spawn(move || {
            for n in 1u64.. {
                std::thread::sleep(Duration::from_millis(33));
                if fast.load(Ordering::Relaxed) || n % 60 == 0 {
                    tick.request_repaint();
                }
            }
        });
        let first_run = !config::path().exists() && !config::path().with_file_name("fixrgb.json").exists();
        let cfg = Config::load();
        let mut app = App {
            saved: cfg.clone(),
            changed_at: None,
            sent: None,
            last_send: Instant::now(),
            client: None,
            devices: Vec::new(),
            last_connect: Instant::now(),
            connecting: None,
            conn_err: String::new(),
            status: Status::read(),
            status_at: Instant::now(),
            task,
            off_task,
            lock_task,
            page: Page::Overview,
            wizard: None,
            hex: String::new(),
            hex2: String::new(),
            hsv: [0.0, 0.0, 1.0],
            all_color: cfg.ram_color,
            msg: None,
            logo: ctx.load_texture(
                "logo",
                egui::ColorImage::from_rgba_unmultiplied([96, 96], &crate::logo::render(96, false)),
                egui::TextureOptions::LINEAR,
            ),
            upd,
            animate,
            peek: None,
            ask_start_menu: first_run,
            cfg,
        };
        app.connect();
        if first_run {
            app.go(Page::Calibration);
        }
        app
    }

    fn connect(&mut self) {
        self.connecting = None;
        self.connected(dial());
    }

    /// Reconnects off the UI thread: Windows takes the full timeout to refuse a local port, which froze the window.
    fn connect_later(&mut self, ctx: &egui::Context) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.connecting = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(dial());
            ctx.request_repaint();
        });
    }

    fn connected(&mut self, res: Dialed) {
        self.last_connect = Instant::now();
        match res {
            Ok((c, d)) => {
                self.client = Some(c);
                self.devices = d;
                self.conn_err.clear();
                self.msg = None;
            }
            Err(e) => {
                self.client = None;
                self.devices.clear();
                self.conn_err = e;
            }
        }
    }

    /// What the LEDs should show right now: the config, or plain static white while calibrating.
    fn effective(&self) -> Config {
        let mut c = self.cfg.clone();
        if self.wizard.is_some() {
            c.brightness = 100;
            for k in KINDS.map(|(k, _)| k) {
                *dev_mut(&mut c, k).1 = [255; 3];
                effect_mut(&mut c, k).mode.clear();
            }
        }
        c
    }

    /// Pushes the effective config to all controlled devices whose LEDs differ from it.
    fn send(&mut self) {
        let eff = self.effective();
        self.last_send = Instant::now();
        let Some(c) = self.client.as_mut() else { return };
        for d in &mut self.devices {
            let Some(want) = eff.desired(d) else { continue };
            if d.differs(&want) {
                if let Err(e) = c.apply(d, &want) {
                    self.msg = Some(format!("Send failed: {e}"));
                    self.client = None;
                    return; // `sent` stays old, so the change goes out after the reconnect
                }
            }
        }
        self.sent = Some(eff);
    }

    fn save(&mut self) {
        match self.cfg.save() {
            Ok(()) => {
                self.saved = self.cfg.clone();
                self.msg = None;
            }
            Err(e) => self.msg = Some(format!("Save failed: {e}")),
        }
    }

    /// Switches page. Leaving the calibration page without finishing restores the old white balance.
    fn go(&mut self, page: Page) {
        if page == self.page && (page != Page::Calibration || self.wizard.is_some()) {
            return;
        }
        if let Some(w) = self.wizard.take() {
            self.cfg = w.backup;
        }
        if page == Page::Calibration {
            self.wizard = Some(Wizard { step: 0, backup: self.cfg.clone() });
        }
        self.page = page;
        self.hex.clear();
        self.hex2.clear();
    }

    fn found(&self, kind: i32) -> Vec<&sdk::Device> {
        self.devices.iter().filter(|d| d.kind == kind).collect()
    }

    fn model(&self, kind: i32) -> String {
        let found = self.found(kind);
        match (kind, found.len()) {
            (_, 0) => "Not detected".into(),
            (TYPE_DRAM, n) => format!("{n} modules · {}", found[0].name),
            _ => found.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", "),
        }
    }

    fn device_tone(&self, kind: i32) -> (&'static str, Tone) {
        let enabled = *dev_mut(&mut self.cfg.clone(), kind).0;
        match (enabled, self.found(kind).is_empty()) {
            (false, _) => ("Off", Tone::Neutral),
            (true, true) => ("Not found", Tone::Warn),
            (true, false) => ("Active", Tone::Good),
        }
    }

    /// Device types the white balance walks through: enabled ones, and only those found if connected.
    fn wizard_targets(&self) -> Vec<(i32, &'static str)> {
        KINDS
            .into_iter()
            .filter(|&(k, _)| *dev_mut(&mut self.cfg.clone(), k).0)
            .filter(|&(k, _)| self.devices.is_empty() || !self.found(k).is_empty())
            .collect()
    }

    // ---------- sidebar ----------

    fn sidebar(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.add(egui::Image::new((self.logo.id(), Vec2::splat(22.0))));
            ui.add_space(2.0);
            ui.label(RichText::new("Trueglow").size(16.0).family(semi()).color(TEXT));
        });
        ui.add_space(18.0);
        if nav_item(ui, "Overview", None, self.page == Page::Overview).clicked() {
            self.go(Page::Overview);
        }
        nav_label(ui, "Devices");
        for (kind, name) in KINDS {
            let dot = Some(self.look(kind)).filter(|l| *l != Look::Off);
            if nav_item(ui, name, dot, self.page == Page::Device(kind)).clicked() {
                self.go(Page::Device(kind));
            }
        }
        nav_label(ui, "Tools");
        if nav_item(ui, "White balance", None, self.page == Page::Calibration).clicked() {
            self.go(Page::Calibration);
        }

        // Bottom-up: the first item added sits lowest.
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            let update_ready = self.upd.lock().unwrap().release.is_some();
            let settings = nav_item(ui, "Settings", update_ready.then_some(Look::Color(ACCENT)), self.page == Page::Settings);
            let settings = if update_ready { settings.on_hover_text("Update available") } else { settings };
            if settings.clicked() {
                self.go(Page::Settings);
            }
            let conn = if self.client.is_some() { ACCENT } else { RED };
            if nav_item(ui, "Status", Some(Look::Color(conn)), self.page == Page::Status)
                .on_hover_text(if self.client.is_some() { "OpenRGB connected" } else { "OpenRGB offline" })
                .clicked()
            {
                self.go(Page::Status);
            }
        });
    }

    /// Installs or removes the autostart task. Saves first so the task applies the current colors.
    fn set_autostart(&mut self, ctx: &egui::Context, on: bool) {
        if on && self.cfg != self.saved {
            self.save();
        }
        spawn_task_job(Task::Autostart, self.task.clone(), ctx.clone(), Some(on));
    }

    fn set_start_menu(&mut self, on: bool) {
        self.msg = sys::set_start_menu(on).err().map(|e| format!("Start menu not changed: {e}"));
    }

    /// Asked once on the first start. A click next to the dialog does not count as an answer.
    fn start_menu_question(&mut self, ctx: &egui::Context) {
        let mut answer = None;
        let frame = Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, LINE2))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(20));
        egui::Modal::new("start-menu".into()).frame(frame).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new("Add Trueglow to the Start menu?").size(15.0).family(semi()).color(TEXT));
            ui.label(RichText::new("You can then find it through Windows search. This can be changed later in Settings.").color(DIM));
            ui.add_space(10.0);
            ui.allocate_ui_with_layout(Vec2::new(380.0, 32.0), Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, "Add", 90.0).clicked() {
                    answer = Some(true);
                }
                if secondary_button(ui, "Not now").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    answer = Some(false);
                }
            });
        });
        if let Some(add) = answer {
            self.ask_start_menu = false;
            self.save(); // the config file ends the first start, so the question does not come back
            if add {
                self.set_start_menu(true);
            }
        }
    }

    // ---------- pages ----------

    fn overview(&mut self, ui: &mut Ui) {
        page_header(ui, "Overview", "");
        if self.cfg.ram_color == self.cfg.board_color && self.cfg.ram_color == self.cfg.gpu_color {
            self.all_color = self.cfg.ram_color;
        }

        if self.client.is_none() {
            notice(ui, "OpenRGB is not reachable", "Your changes are saved and sent as soon as it is back.", |ui| {
                if secondary_button(ui, "Show status").clicked() {
                    self.go(Page::Status);
                }
            });
            ui.add_space(20.0);
        }
        if self.task.lock().unwrap().installed == Some(false) {
            notice(ui, "Autostart is off", "Your colors are not applied after a restart or after sleep.", |ui| {
                if primary_button(ui, "Turn on", 0.0).clicked() {
                    self.set_autostart(ui.ctx(), true);
                }
            });
            ui.add_space(20.0);
        }

        let mut open = None;
        let mut peek = None;
        let lit = self.lit();
        panel(ui, Margin::same(12), LINE, |ui| {
            ui.horizontal_top(|ui| {
                let w = (ui.available_width() - 360.0).clamp(280.0, 376.0); // leaves room for the controls in a narrow window
                if let Some((kind, clicked)) = rig(ui, Vec2::new(w, w / 1.1), lit, self.peek, self.cfg.dual_chamber) {
                    peek = Some(kind);
                    open = clicked.then_some(kind);
                }
                ui.add_space(12.0);
                ui.vertical(|ui| self.all_devices(ui));
            });
        });
        ui.add_space(18.0);
        self.scenes_section(ui);
        ui.add_space(18.0);

        section_title(ui, "Devices");
        panel(ui, Margin::same(4), LINE, |ui| {
            ui.columns(KINDS.len(), |cols| {
                for (ui, (kind, name)) in cols.iter_mut().zip(KINDS) {
                    let (label, tone) = self.device_tone(kind);
                    let look = self.look(kind);
                    let shown = match (self.active_effect(kind), look) {
                        (Some(m), _) => m.name,
                        (None, Look::Color(c)) => hex([c.r(), c.g(), c.b()]),
                        _ => "No zone selected".to_owned(),
                    };
                    let right = if matches!(tone, Tone::Good) { (shown, Tone::Neutral) } else { (label.into(), tone) };
                    let tile = device_tile(ui, name, look, &right.0, right.1).on_hover_text(self.model(kind));
                    if tile.hovered() {
                        peek = Some(kind);
                    }
                    if tile.clicked() {
                        open = Some(kind);
                    }
                }
            });
        });
        self.peek = peek;
        if let Some(kind) = open {
            self.go(Page::Device(kind));
        }
    }

    /// The controls next to the case view: one effect, color and brightness for every device.
    fn all_devices(&mut self, ui: &mut Ui) {
        ui.add_space(2.0);
        let modes: Vec<String> = KINDS.map(|(k, _)| effect_mut(&mut self.cfg, k).mode.clone()).into();
        let mixed = modes.iter().any(|m| *m != modes[0]);
        let mut mode = if mixed { "\u{1}".to_owned() } else { modes[0].clone() };
        ui.horizontal(|ui| {
            ui.label(RichText::new("All devices").size(15.0).family(semi()).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                effect_combo(ui, "all-effect", &mut mode, &self.all_effects(), mixed);
            });
        });
        if mode != "\u{1}" && (mixed || mode != modes[0]) {
            for (k, _) in KINDS {
                effect_mut(&mut self.cfg, k).mode = mode.clone();
            }
        }
        ui.add_space(6.0);

        let active: Vec<(i32, sdk::Mode)> = KINDS.iter().filter_map(|(k, _)| Some((*k, self.active_effect(*k)?))).collect();
        let takes_color = active.len() < KINDS.len() || active.iter().any(|(_, m)| m.takes_color());
        let own_colors = active.len() == KINDS.len() && !takes_color;
        if own_colors {
            sub(ui, "This effect brings its own colors. The devices run it by themselves.");
            ui.add_space(6.0);
        } else {
            let before = self.all_color;
            picker(ui, &mut self.all_color, &mut self.hsv);
            ui.add_space(4.0);
            let picked = presets(ui, &mut self.all_color);
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                hex_field(ui, &mut self.all_color, &mut self.hex);
                rgb_fields(ui, &mut self.all_color);
            });
            // A click on the preset already shown still counts: the devices may have other colors by now.
            if picked || self.all_color != before {
                self.cfg.ram_color = self.all_color;
                self.cfg.board_color = self.all_color;
                self.cfg.gpu_color = self.all_color;
            }
        }
        // Speed and direction of the first device whose effect has one; a change applies to all devices.
        if let Some((k0, _)) = active.iter().find(|(_, m)| m.flags & sdk::MODE_FLAG_HAS_SPEED != 0) {
            let mut speed = effect_mut(&mut self.cfg, *k0).speed;
            ui.add_space(4.0);
            if level_slider(ui, "Speed", &mut speed, 0, "", |_| ACCENT) {
                for (k, _) in KINDS {
                    effect_mut(&mut self.cfg, k).speed = speed;
                }
            }
        }
        if let Some((k0, d)) = active.iter().find_map(|(k, m)| Some((*k, m.directions()?))).filter(|_| own_colors) {
            ui.add_space(4.0);
            let mut rev = effect_mut(&mut self.cfg, k0).reverse;
            setting_row(ui, "Direction", "", |ui| {
                egui::ComboBox::from_id_salt("all-direction").selected_text(d[rev as usize].1).width(130.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut rev, false, d[0].1);
                    ui.selectable_value(&mut rev, true, d[1].1);
                });
            });
            if rev != effect_mut(&mut self.cfg, k0).reverse {
                for (k, _) in KINDS {
                    effect_mut(&mut self.cfg, k).reverse = rev;
                }
            }
        }
        if !own_colors {
            ui.add_space(4.0);
            let c = rgb(self.all_color);
            level_slider(ui, "Brightness", &mut self.cfg.brightness, 10, " %", |x| {
                Color32::from_rgb(0x1C, 0x1C, 0x1F).lerp_to_gamma(c, 0.1 + 0.9 * x)
            });
        }
    }

    /// Saved looks as small pictures of the case. A click applies one; the current look can be added.
    fn scenes_section(&mut self, ui: &mut Ui) {
        const PER_ROW: usize = 5;
        section_title(ui, "Scenes");
        let now = self.cfg.scene("");
        let known = self.cfg.scenes.iter().any(|s| s.same_look(&now));
        let gap = 8.0;
        let size = Vec2::new((ui.available_width() - gap * (PER_ROW as f32 - 1.0)) / PER_ROW as f32, 92.0);
        let mut apply = None;
        let mut delete = None;
        let tiles = self.cfg.scenes.len() + !known as usize;
        let mut scenes = self.cfg.scenes.clone();
        for row in 0..tiles.div_ceil(PER_ROW) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for i in row * PER_ROW..((row + 1) * PER_ROW).min(tiles) {
                    let Some(scene) = scenes.get_mut(i) else {
                        if add_tile(ui, size).clicked() {
                            apply = Some(usize::MAX);
                        }
                        continue;
                    };
                    let mut look = self.cfg.clone();
                    look.apply_scene(scene);
                    let lit = self.lit_for(&look);
                    let resp = scene_tile(ui, size, &scene.name, &lit, scene.same_look(&now));
                    // The menu opens with a right click or with the dots that show while the pointer is on the tile.
                    let dots = Rect::from_min_size(resp.rect.right_top() + Vec2::new(-28.0, 4.0), Vec2::splat(24.0));
                    let menu = ui.interact(dots, resp.id.with("menu"), Sense::click()).on_hover_text("Rename or delete");
                    let popup = |ui: &mut Ui, scene: &mut config::Scene| {
                        ui.set_min_width(170.0);
                        field_label(ui, "Name");
                        ui.add(TextEdit::singleline(&mut scene.name).desired_width(154.0).char_limit(24).margin(Margin::symmetric(8, 6)));
                        ui.add_space(4.0);
                        if ui.button("Replace with current look").clicked() {
                            *scene = self.cfg.scene(&scene.name);
                            ui.close();
                        }
                        if ui.button("Delete").clicked() {
                            ui.close();
                            return true;
                        }
                        false
                    };
                    let close = egui::PopupCloseBehavior::CloseOnClickOutside;
                    let a = egui::Popup::menu(&menu).close_behavior(close).show(|ui| popup(ui, scene));
                    let b = egui::Popup::context_menu(&resp).close_behavior(close).show(|ui| popup(ui, scene));
                    if a.is_some_and(|r| r.inner) || b.is_some_and(|r| r.inner) {
                        delete = Some(i);
                    }
                    if resp.contains_pointer() || menu.contains_pointer() || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&menu)) {
                        let c = if menu.hovered() { TEXT } else { DIM };
                        for k in -1..=1 {
                            ui.painter().circle_filled(dots.center() + Vec2::new(k as f32 * 5.0, 0.0), 1.6, c);
                        }
                    }
                    if resp.clicked() {
                        apply = Some(i);
                    }
                }
            });
        }
        if let Some(i) = delete {
            scenes.remove(i);
        }
        if scenes != self.cfg.scenes {
            self.cfg.scenes = scenes;
        }
        match apply {
            Some(usize::MAX) => {
                let free = (1..).map(|n| format!("Scene {n}")).find(|n| self.cfg.scenes.iter().all(|s| s.name != *n));
                let scene = self.cfg.scene(&free.unwrap_or_default());
                self.cfg.scenes.push(scene);
            }
            Some(i) if delete.is_none() => {
                if let Some(s) = self.cfg.scenes.get(i).cloned() {
                    self.cfg.apply_scene(&s);
                    self.all_color = s.ram_color;
                }
            }
            _ => {}
        }
    }

    fn lit(&self) -> [(i32, Light); 3] {
        self.lit_for(&self.cfg)
    }

    /// What the case view shows for a config, which can be a scene that is not active.
    fn lit_for(&self, cfg: &Config) -> [(i32, Light); 3] {
        KINDS.map(|(k, _)| {
            let active = self.active_effect_for(cfg, k);
            let effect = effect_mut(&mut cfg.clone(), k).clone();
            let look = self.look_for(cfg, k);
            let light = Light {
                look,
                // The slider position, not the LED power: that is how bright it looks.
                level: if look == Look::Spectrum { 1.0 } else { cfg.brightness.clamp(10, 100) as f32 / 100.0 },
                motion: active.as_ref().map_or(Motion::Still, Motion::of),
                speed: if active.as_ref().is_some_and(|m| m.flags & sdk::MODE_FLAG_HAS_SPEED != 0) { effect.speed } else { 50 },
                reverse: effect.reverse && active.is_some_and(|m| m.directions().is_some()),
            };
            (k, light)
        })
    }

    /// The chosen color, not the white-balanced output: the correction makes the LED look like the chosen color.
    fn look(&self, kind: i32) -> Look {
        self.look_for(&self.cfg, kind)
    }

    fn look_for(&self, cfg: &Config, kind: i32) -> Look {
        let mut c = cfg.clone();
        let effect = effect_mut(&mut c, kind).mode.clone();
        let (enabled, color, _) = dev_mut(&mut c, kind);
        match self.active_effect_for(cfg, kind) {
            _ if !*enabled => Look::Off,
            // Offline nobody says what the effect looks like, so go by its name.
            None if self.found(kind).is_empty() && config::brings_colors(&effect) => Look::Spectrum,
            Some(m) if !m.takes_color() => Look::Spectrum,
            // Without an effect only the selected zones change, so with none selected nothing does.
            None if kind == TYPE_MOTHERBOARD && !cfg.board_zones.values().any(|z| z.apply) => Look::Off,
            _ => Look::Color(rgb(*color)),
        }
    }

    /// Hardware effects every detected device of this type offers, in the order of the first one.
    fn effects(&self, kind: i32) -> Vec<sdk::Mode> {
        let found = self.found(kind);
        let Some(first) = found.first() else { return Vec::new() };
        let offered = |m: &sdk::Mode| found.iter().all(|d| d.modes.iter().any(|n| n.name == m.name));
        first.modes.iter().filter(|m| m.is_effect() && offered(m)).cloned().collect()
    }

    /// The effect the devices run for the configured one: the same or a similar one (otherwise the static color applies).
    fn active_effect(&self, kind: i32) -> Option<sdk::Mode> {
        self.active_effect_for(&self.cfg, kind)
    }

    fn active_effect_for(&self, cfg: &Config, kind: i32) -> Option<sdk::Mode> {
        let mode = effect_mut(&mut cfg.clone(), kind).mode.clone();
        let effects = self.effects(kind);
        config::find_effect(&effects, &mode).map(|i| effects[i].clone())
    }

    /// Every effect name any device type offers, for the all-devices picker. Effects that run on the
    /// most devices (by name or as a similar effect) come first; the others keep their static color.
    fn all_effects(&self) -> Vec<String> {
        let lists: Vec<Vec<sdk::Mode>> = KINDS.iter().map(|(k, _)| self.effects(*k)).collect();
        let mut names: Vec<String> = Vec::new();
        for m in lists.iter().flatten() {
            if !names.contains(&m.name) {
                names.push(m.name.clone());
            }
        }
        names.sort_by_key(|n| std::cmp::Reverse(lists.iter().filter(|l| config::find_effect(l, n).is_some()).count()));
        names
    }

    fn device_page(&mut self, ui: &mut Ui, kind: i32) {
        let name = KINDS.iter().find(|(k, _)| *k == kind).map_or("", |(_, n)| *n);
        let model = self.model(kind);
        let lit = self.lit();
        let mut open = None;
        let mut enabled = *dev_mut(&mut self.cfg, kind).0;
        panel(ui, Margin::same(12), LINE, |ui| {
            ui.horizontal_top(|ui| {
                let w = (ui.available_width() - 360.0).clamp(280.0, 376.0); // the same place as on the overview
                open = rig(ui, Vec2::new(w, w / 1.1), lit, Some(kind), self.cfg.dual_chamber);
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(20.0).family(semi()).color(TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            toggle(ui, dev_mut(&mut self.cfg, kind).0).on_hover_text("Controlled by Trueglow");
                        });
                    });
                    sub(ui, &model);
                    enabled = *dev_mut(&mut self.cfg, kind).0;
                    ui.add_space(6.0);
                    if enabled {
                        self.device_controls(ui, kind);
                    } else {
                        sub(ui, "Trueglow leaves this device alone. Turn on the switch to control it.");
                    }
                });
            });
        });
        if let Some((k, _)) = open.filter(|&(k, clicked)| clicked && k != kind) {
            self.go(Page::Device(k));
            return;
        }
        ui.add_space(20.0);

        ui.add_enabled_ui(enabled, |ui| {
            let (_, _, cal) = dev_mut(&mut self.cfg, kind);
            section(ui, Some("White balance"), |ui| {
                sub(ui, "Corrects how this device renders white. Applies to every color you pick.");
                ui.add_space(8.0);
                tint_slider(ui, cal);
                ui.add_space(4.0);
                egui::CollapsingHeader::new(RichText::new("Custom white point").color(TEXT))
                    .id_salt(("white", kind))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().interact_size = Vec2::new(44.0, 28.0);
                            egui::widgets::color_picker::color_edit_button_srgb(ui, &mut cal.white);
                            hex_field(ui, &mut cal.white, &mut self.hex2);
                        });
                        rgb_fields(ui, &mut cal.white);
                        if secondary_button(ui, "Reset to neutral").clicked() {
                            *cal = WhiteCal::default();
                        }
                    });
            });
            if kind == TYPE_MOTHERBOARD {
                ui.add_space(20.0);
                self.zones_section(ui);
            }
        });
    }

    /// Effect, color and speed of one device, next to the case view.
    fn device_controls(&mut self, ui: &mut Ui, kind: i32) {
        let choices = self.effects(kind);
        let names: Vec<String> = choices.iter().map(|m| m.name.clone()).collect();
        let connected = self.client.is_some();
        let eff = effect_mut(&mut self.cfg, kind);
        setting_row(ui, "Effect", "", |ui| effect_combo(ui, ("effect", kind), &mut eff.mode, &names, false));
        let current = config::find_effect(&choices, &eff.mode).map(|i| &choices[i]);
        let mut hint = match current {
            _ if choices.is_empty() && !connected => "Connect to OpenRGB to see the effects of this device.".to_owned(),
            _ if choices.is_empty() => "This device offers no effects.".to_owned(),
            None if eff.mode.is_empty() => String::new(),
            None => format!("This device has no {}, so the static color is used.", eff.mode),
            Some(m) if m.name != eff.mode => format!("This device has no {}, so it runs {} instead.", eff.mode, m.name),
            Some(m) if m.takes_color() => String::new(),
            Some(_) => "This effect brings its own colors.".to_owned(),
        };
        if kind == TYPE_MOTHERBOARD && current.is_some() {
            hint = format!("{hint} It applies to every zone of the board.").trim_start().to_owned();
        }
        if !hint.is_empty() {
            sub(ui, &hint);
        }
        ui.add_space(4.0);
        if current.is_none_or(|m| m.takes_color()) {
            let color = dev_mut(&mut self.cfg, kind).1;
            picker(ui, color, &mut self.hsv);
            ui.add_space(4.0);
            presets(ui, color);
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                hex_field(ui, color, &mut self.hex);
                rgb_fields(ui, color);
            });
        }
        let eff = effect_mut(&mut self.cfg, kind);
        if current.is_some_and(|m| m.flags & sdk::MODE_FLAG_HAS_SPEED != 0) {
            ui.add_space(4.0);
            level_slider(ui, "Speed", &mut eff.speed, 0, "", |_| ACCENT);
        }
        if let Some(d) = current.and_then(|m| m.directions()) {
            ui.add_space(4.0);
            setting_row(ui, "Direction", "", |ui| {
                egui::ComboBox::from_id_salt(("direction", kind)).selected_text(d[eff.reverse as usize].1).width(130.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut eff.reverse, false, d[0].1);
                    ui.selectable_value(&mut eff.reverse, true, d[1].1);
                });
            });
        }
    }

    fn zones_section(&mut self, ui: &mut Ui) {
        let zones: Vec<(String, u32)> = match self.found(TYPE_MOTHERBOARD).first() {
            Some(b) => b.zones.iter().map(|z| (z.name.clone(), z.leds)).collect(),
            None => self.cfg.board_zones.keys().map(|k| (k.clone(), 0)).collect(),
        };
        section(ui, Some("Zones"), |ui| {
            sub(ui, "Only the zones you turn on are changed. The LEDs on the board itself are usually PCH.");
            ui.add_space(4.0);
            for (i, (zone, leds)) in zones.iter().enumerate() {
                if i > 0 {
                    divider(ui);
                }
                let mut zc = self.cfg.board_zones.get(zone).cloned().unwrap_or_default();
                let desc = if *leds > 0 { format!("{leds} LED{}", if *leds == 1 { "" } else { "s" }) } else { "Not detected".into() };
                setting_row(ui, zone, &desc, |ui| {
                    toggle(ui, &mut zc.apply);
                });
                if zc != self.cfg.board_zones.get(zone).cloned().unwrap_or_default() {
                    self.cfg.board_zones.insert(zone.clone(), zc);
                }
            }
            ui.add_space(6.0);
            egui::CollapsingHeader::new(RichText::new("Advanced").color(TEXT)).id_salt("zones-adv").show(ui, |ui| {
                sub(ui, "Swap red and green for zones that show them the wrong way round.");
                for (zone, _) in &zones {
                    let mut zc = self.cfg.board_zones.get(zone).cloned().unwrap_or_default();
                    if !zc.apply {
                        continue;
                    }
                    setting_row(ui, &format!("{zone}: swap R/G"), "", |ui| {
                        toggle(ui, &mut zc.swap_rg);
                    });
                    if zc != self.cfg.board_zones.get(zone).cloned().unwrap_or_default() {
                        self.cfg.board_zones.insert(zone.clone(), zc);
                    }
                }
            });
        });
    }

    fn calibration_page(&mut self, ui: &mut Ui) {
        let Some(mut wiz) = self.wizard.take() else { return };
        let targets = self.wizard_targets();
        wiz.step = wiz.step.min(targets.len());
        page_header(ui, "White balance", "Match the white of every device");

        let step_name = if wiz.step == 0 { "Introduction" } else { targets[wiz.step - 1].1 };
        steps(ui, &format!("Step {} of {}: {step_name}", wiz.step + 1, targets.len() + 1), wiz.step, targets.len() + 1);
        ui.add_space(14.0);

        let mut close: Option<bool> = None; // Some(true) = finish, Some(false) = cancel
        section(ui, None, |ui| {
            if wiz.step == 0 {
                ui.label(RichText::new("How it works").size(15.0).family(semi()).color(TEXT));
                ui.label("White looks different on every LED: some lean blue, some green or warm. All devices switch to white now, then you correct them one by one until they match.");
                ui.label("The correction is stored per device and applies to every color you pick later.");
                ui.add_space(2.0);
                sub(ui, "A white sheet of paper next to the PC is a good neutral reference.");
            } else {
                let (kind, name) = targets[wiz.step - 1];
                ui.label(RichText::new(name).size(15.0).family(semi()).color(TEXT));
                sub(ui, &self.model(kind));
                ui.add_space(4.0);
                ui.label(format!("Move the slider until the {} looks as neutral as the others.", name.to_lowercase()));
                ui.add_space(8.0);
                let cal = dev_mut(&mut self.cfg, kind).2;
                tint_slider(ui, cal);
                ui.add_space(6.0);
                egui::CollapsingHeader::new(RichText::new("Pick the exact white instead").color(TEXT))
                    .id_salt(("wiz-white", kind))
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width(260.0);
                                picker(ui, &mut cal.white, &mut self.hsv);
                            });
                            ui.add_space(16.0);
                            ui.vertical(|ui| {
                                hex_field(ui, &mut cal.white, &mut self.hex2);
                                rgb_fields(ui, &mut cal.white);
                            });
                        });
                    });
                if secondary_button(ui, "Reset to neutral").clicked() {
                    *cal = WhiteCal::default();
                }
            }
        });
        ui.add_space(20.0);
        ui.horizontal(|ui| {
            if secondary_button(ui, "Cancel").clicked() {
                close = Some(false);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let last = wiz.step >= targets.len();
                let label = match (wiz.step, last) {
                    (0, true) => "Close",
                    (0, false) => "Start",
                    (_, true) => "Finish",
                    _ => "Next",
                };
                if primary_button(ui, label, 120.0).clicked() {
                    if last {
                        close = Some(wiz.step > 0);
                    } else {
                        wiz.step += 1;
                    }
                }
                if wiz.step > 0 && secondary_button(ui, "Back").clicked() {
                    wiz.step -= 1;
                }
            });
        });
        match close {
            Some(true) => {
                self.page = Page::Overview; // keep the new white balance
                self.save();
            }
            Some(false) => {
                self.wizard = Some(wiz);
                self.go(Page::Overview); // restores the backup
            }
            None => self.wizard = Some(wiz),
        }
    }

    fn status_page(&mut self, ui: &mut Ui) {
        page_header(ui, "Status", "");
        let svc = |s: State, critical: bool| match s {
            State::Running => ("Running", if critical { Tone::Good } else { Tone::Neutral }),
            State::Stopped => ("Stopped", if critical { Tone::Bad } else { Tone::Neutral }),
            State::Missing => ("Not installed", if critical { Tone::Bad } else { Tone::Neutral }),
        };
        section(ui, Some("OpenRGB"), |ui| {
            let (t, c) = svc(self.status.openrgb, true);
            setting_row(ui, "Service", "Talks to the hardware. Trueglow sends its colors here.", |ui| status(ui, t, c));
            divider(ui);
            let (t, c, d) = match &self.client {
                Some(_) => (format!("{} devices", self.devices.len()), Tone::Good, "127.0.0.1:6742".to_string()),
                None => ("Offline".into(), Tone::Bad, self.conn_err.clone()),
            };
            setting_row(ui, "SDK connection", &d, |ui| status(ui, &t, c));
        });
        ui.add_space(20.0);
        // L-Connect is expected to run (it keeps the fans), so its states stay neutral.
        section(ui, Some("Lian Li L-Connect"), |ui| {
            sub(ui, "Keeps the fans. If it also controls memory, motherboard or graphics card, it overrides Trueglow.");
            ui.add_space(4.0);
            let (t, c) = svc(self.status.lc_service, false);
            setting_row(ui, "Service", "", |ui| status(ui, t, c));
            divider(ui);
            let (t, c) = svc(self.status.lc_watcher, false);
            setting_row(ui, "Watcher service", "", |ui| status(ui, t, c));
            divider(ui);
            let t = if self.status.lc_app { "Open" } else { "Closed" };
            setting_row(ui, "App", "", |ui| status(ui, t, Tone::Neutral));
        });
    }

    fn settings_page(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        page_header(ui, "Settings", "");
        section(ui, Some("Startup and shutdown"), |ui| {
            if let Some(on) = task_row(ui, &self.task, "Autostart", "Applies your colors at boot, at logon and after sleep. No window.", true) {
                self.set_autostart(ctx, on);
            }
            divider(ui);
            // Without autostart nothing would turn the LEDs back on, so it can only be turned off then.
            let autostart = self.task.lock().unwrap().installed == Some(true);
            let desc = if autostart {
                "Turns the LEDs off when Windows shuts down or restarts."
            } else {
                "Needs Autostart, which brings the colors back at the next start."
            };
            if let Some(on) = task_row(ui, &self.off_task, "Lights off at shutdown", desc, autostart) {
                spawn_task_job(Task::LightsOff, self.off_task.clone(), ctx.clone(), Some(on));
            }
            divider(ui);
            let desc = "Turns the LEDs off when you lock the PC and back on when you unlock it.";
            if let Some(on) = task_row(ui, &self.lock_task, "Lights off while locked", desc, true) {
                spawn_task_job(Task::Locked, self.lock_task.clone(), ctx.clone(), Some(on));
            }
        });
        ui.add_space(20.0);
        section(ui, Some("Case view"), |ui| {
            setting_row(ui, "Case", "Only changes the drawing, so it looks more like your PC.", |ui| {
                let names = ["Tower", "Dual chamber"];
                egui::ComboBox::from_id_salt("case").selected_text(names[self.cfg.dual_chamber as usize]).width(170.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.cfg.dual_chamber, false, names[0]);
                    ui.selectable_value(&mut self.cfg.dual_chamber, true, names[1]);
                });
            });
        });
        ui.add_space(20.0);
        section(ui, Some("Connection"), |ui| {
            setting_row(ui, "Apply now", "Reload the LED state from OpenRGB and send your colors again", |ui| {
                if secondary_button(ui, "Apply").clicked() {
                    self.connect(); // reload live LED state so changes by other apps get corrected
                    self.send();
                }
            });
            divider(ui);
            setting_row(ui, "Reconnect", "Reconnect to the OpenRGB service and rescan devices", |ui| {
                if secondary_button(ui, "Reconnect").clicked() {
                    self.connect();
                    self.sent = None;
                }
            });
        });
        ui.add_space(20.0);
        self.updates_section(ui, ctx);
        ui.add_space(20.0);
        section(ui, Some("Files"), |ui| {
            let dir = config::path().parent().map(|d| d.to_path_buf()).unwrap_or_default();
            setting_row(ui, "trueglow.json and trueglow.log", &dir.display().to_string(), |ui| {
                if secondary_button(ui, "Open folder").clicked() {
                    let _ = std::process::Command::new("explorer").arg(&dir).spawn();
                }
            });
            divider(ui);
            let mut on = sys::start_menu_link().is_some_and(|l| l.exists());
            setting_row(ui, "Start menu shortcut", "Lets you find Trueglow through Windows search.", |ui| {
                if toggle(ui, &mut on).clicked() {
                    self.set_start_menu(on);
                }
            });
        });
    }

    fn updates_section(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let (checking, current, release, progress, err) = {
            let u = self.upd.lock().unwrap();
            (u.checking, u.current, u.release.clone(), u.progress, u.err.clone())
        };
        section(ui, Some("Updates"), |ui| {
            let desc = match (&release, checking, current) {
                (Some(r), _, _) => format!("Version {} is available on GitHub.", r.version),
                (None, true, _) => "Checking GitHub for a newer version".to_owned(),
                (None, false, true) => "You have the latest version.".to_owned(),
                _ => "Updates come from the GitHub releases.".to_owned(),
            };
            setting_row(ui, &format!("Trueglow {}", update::CURRENT_VERSION), &desc, |ui| {
                if let Some(p) = progress {
                    status(ui, &format!("Downloading {:.0} %", p * 100.0), Tone::Warn);
                } else if let Some(r) = &release {
                    if primary_button(ui, "Update and restart", 0.0).clicked() {
                        if self.cfg != self.saved {
                            self.save();
                        }
                        spawn_update_install(self.upd.clone(), ctx.clone(), r.clone());
                    }
                } else if ui.add_enabled_ui(!checking, |ui| secondary_button(ui, "Check for updates")).inner.clicked() {
                    spawn_update_check(self.upd.clone(), ctx.clone(), true);
                }
            });
            if let Some(r) = release.as_ref().filter(|r| !r.notes.trim().is_empty()) {
                divider(ui);
                sub(ui, r.notes.trim());
            }
            if let Some(e) = err {
                ui.label(RichText::new(e).color(RED).size(12.5));
            }
        });
    }

    /// Zooms the whole UI with the window width so the layout keeps its proportions.
    fn fit_zoom(&self, ctx: &egui::Context) {
        let window = ctx.screen_rect().width() * frame_zoom(ctx); // window width at zoom 1
        let target = (window / DESIGN_W).clamp(0.75, 1.6);
        if (target - ctx.zoom_factor()).abs() > 0.02 {
            ctx.set_zoom_factor(target);
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame(ctx);
    }

    /// Closing the window keeps the last change and ends an open calibration like Cancel does.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.go(Page::Overview);
        if self.sent.is_some() && self.sent.as_ref() != Some(&self.cfg) {
            self.send();
        }
        if self.cfg != self.saved {
            self.save();
        }
    }
}

impl App {
    fn frame(&mut self, ctx: &egui::Context) {
        if self.status_at.elapsed() > Duration::from_secs(2) {
            self.status = Status::read();
            self.status_at = Instant::now();
            // Follow changes from outside, such as `--scene` from a shortcut. Unsaved changes here win.
            if self.wizard.is_none() && self.cfg == self.saved {
                if let Some(fresh) = Config::read().filter(|c| *c != self.saved) {
                    self.cfg = fresh.clone();
                    self.saved = fresh;
                }
            }
        }
        if let Some(res) = self.connecting.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.connecting = None;
            self.connected(res);
        }
        if self.client.is_none() && self.connecting.is_none() && self.last_connect.elapsed() > Duration::from_secs(3) {
            self.connect_later(ctx);
        }
        self.fit_zoom(ctx);
        let case_view = matches!(self.page, Page::Overview | Page::Device(_)) && !ctx.input(|i| i.viewport().minimized == Some(true));
        self.animate.store(case_view && self.lit().iter().any(|(_, l)| l.moves()), Ordering::Relaxed);

        egui::SidePanel::left("nav")
            .resizable(false)
            .exact_width(SIDEBAR_W)
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(12, 14)))
            .show(ctx, |ui| self.sidebar(ui));

        egui::CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(28, 22))).show(
            ctx,
            |ui| {
                egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                    ui.set_max_width(PAGE_W.min(ui.available_width()));
                    match self.page {
                        Page::Overview => self.overview(ui),
                        Page::Device(kind) => self.device_page(ui, kind),
                        Page::Calibration => self.calibration_page(ui),
                        Page::Status => self.status_page(ui),
                        Page::Settings => self.settings_page(ui, ctx),
                    }
                    if let Some(m) = &self.msg {
                        ui.add_space(10.0);
                        ui.label(RichText::new(m).color(RED).size(12.5));
                    }
                });
            },
        );

        if self.ask_start_menu {
            self.start_menu_question(ctx);
        }

        // Live preview: push changes at most every 40 ms while dragging a color.
        let eff = self.effective();
        // Changes made while OpenRGB is offline wait for the reconnect; the very first frame only shows the state.
        if self.sent.as_ref() != Some(&eff) && (self.client.is_some() || self.sent.is_none()) {
            if self.last_send.elapsed() >= Duration::from_millis(40) {
                if self.sent.is_some() {
                    self.send();
                } else {
                    self.sent = Some(eff); // first frame: show state, do not write
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(40));
            }
        }

        // Autosave 600 ms after the last change; not mid-calibration, which can still be cancelled.
        if self.cfg != self.saved && self.wizard.is_none() {
            let since = *self.changed_at.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_millis(600) {
                self.save();
                self.changed_at = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(600));
            }
        } else {
            self.changed_at = None;
        }
    }
}

type Dialed = Result<(sdk::Client, Vec<sdk::Device>), String>;

fn dial() -> Dialed {
    let mut c = sdk::Client::connect(Duration::from_millis(300))?;
    let d = c.devices()?;
    Ok((c, d))
}

/// Queries (and optionally installs/removes) a scheduled task off the UI thread.
fn spawn_task_job(kind: Task, task: Arc<Mutex<TaskInfo>>, ctx: egui::Context, install: Option<bool>) {
    task.lock().unwrap().busy = install.is_some();
    std::thread::spawn(move || {
        let err = match install {
            Some(true) => sys::install_task(kind).err(),
            Some(false) => sys::remove_task(kind).err(),
            None => None,
        };
        let installed = sys::task_installed(kind);
        *task.lock().unwrap() = TaskInfo { installed: Some(installed), busy: false, err };
        ctx.request_repaint();
    });
}

/// Asks GitHub for a newer release off the UI thread. Errors only show when the user asked.
fn spawn_update_check(upd: Arc<Mutex<UpdateInfo>>, ctx: egui::Context, manual: bool) {
    upd.lock().unwrap().checking = true;
    std::thread::spawn(move || {
        let result = update::check();
        let mut u = upd.lock().unwrap();
        u.checking = false;
        match result {
            Ok(r) => {
                u.current = r.is_none();
                u.release = r.map(Arc::new);
                u.err = None;
            }
            Err(e) if manual => u.err = Some(format!("Update check failed: {e}")),
            Err(_) => {} // offline at start: stay quiet, the next start tries again
        }
        drop(u);
        ctx.request_repaint();
    });
}

/// Downloads and installs the release, then starts the new version and exits.
fn spawn_update_install(upd: Arc<Mutex<UpdateInfo>>, ctx: egui::Context, release: Arc<update::Release>) {
    {
        let mut u = upd.lock().unwrap();
        u.progress = Some(0.0);
        u.err = None;
    }
    std::thread::spawn(move || {
        let (u2, c2) = (upd.clone(), ctx.clone());
        let result = update::install(&release, |p| {
            u2.lock().unwrap().progress = Some(p);
            c2.request_repaint();
        });
        let err = match result {
            Ok(exe) => match std::process::Command::new(&exe).spawn() {
                Ok(_) => std::process::exit(0),
                Err(e) => format!("Update installed, but the restart failed ({e}). Start Trueglow again."),
            },
            Err(e) => format!("Update failed: {e}"),
        };
        let mut u = upd.lock().unwrap();
        u.progress = None;
        u.err = Some(err);
        drop(u);
        ctx.request_repaint();
    });
}

fn frame_zoom(ctx: &egui::Context) -> f32 {
    ctx.pixels_per_point() / ctx.native_pixels_per_point().unwrap_or(1.0)
}

/// The enabled flag, color and white balance of one device type.
fn dev_mut(cfg: &mut Config, kind: i32) -> (&mut bool, &mut [u8; 3], &mut WhiteCal) {
    match kind {
        TYPE_DRAM => (&mut cfg.ram_enabled, &mut cfg.ram_color, &mut cfg.ram_white),
        TYPE_MOTHERBOARD => (&mut cfg.board_enabled, &mut cfg.board_color, &mut cfg.board_white),
        _ => (&mut cfg.gpu_enabled, &mut cfg.gpu_color, &mut cfg.gpu_white),
    }
}

fn effect_mut(cfg: &mut Config, kind: i32) -> &mut config::Effect {
    match kind {
        TYPE_DRAM => &mut cfg.ram_effect,
        TYPE_MOTHERBOARD => &mut cfg.board_effect,
        _ => &mut cfg.gpu_effect,
    }
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn semi() -> FontFamily {
    FontFamily::Name("semi".into())
}

// ---------- style ----------

fn style(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, file) in [("segoe", "segoeui.ttf"), ("segoe-semi", "seguisb.ttf"), ("mono", "CascadiaMono.ttf")] {
        if let Ok(bytes) = std::fs::read(format!("C:\\Windows\\Fonts\\{file}")) {
            fonts.font_data.insert(name.into(), Arc::new(FontData::from_owned(bytes)));
        }
    }
    let mut proportional = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if fonts.font_data.contains_key("segoe") {
        proportional.insert(0, "segoe".into());
    }
    let mut semibold = proportional.clone();
    if fonts.font_data.contains_key("segoe-semi") {
        semibold.insert(0, "segoe-semi".into());
    }
    fonts.families.insert(FontFamily::Proportional, proportional);
    fonts.families.insert(semi(), semibold);
    if fonts.font_data.contains_key("mono") {
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    }
    ctx.set_fonts(fonts);
    // Everything below styles the active theme only; without this, Windows in light mode shows egui's light widgets.
    ctx.set_theme(egui::Theme::Dark);
    ctx.options_mut(|o| o.zoom_with_keyboard = false); // zoom follows the window size

    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0_f32, LINE2);
    v.extreme_bg_color = Color32::from_rgb(0x11, 0x11, 0x13);
    v.faint_bg_color = SURFACE;
    v.selection.bg_fill = Color32::from_rgb(0x2F, 0x5A, 0x40);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.hyperlink_color = ACCENT;
    let r = CornerRadius::same(6);
    for (w, fill) in [
        (&mut v.widgets.inactive, SURFACE2),
        (&mut v.widgets.hovered, Color32::from_rgb(0x2A, 0x2A, 0x2D)),
        (&mut v.widgets.active, Color32::from_rgb(0x32, 0x32, 0x36)),
        (&mut v.widgets.open, SURFACE2),
    ] {
        w.weak_bg_fill = fill;
        w.bg_fill = fill;
        w.corner_radius = r;
        w.bg_stroke = Stroke::new(1.0_f32, LINE2);
        w.fg_stroke = Stroke::new(1.0_f32, TEXT);
    }
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x3A, 0x3A, 0x3F));
    v.widgets.noninteractive.corner_radius = r;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(14.0, 6.0);
        s.spacing.interact_size.y = 28.0;
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.5));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
    });
}

// ---------- building blocks ----------

fn page_header(ui: &mut Ui, title: &str, subtitle: &str) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(title).size(20.0).family(semi()).color(TEXT));
        if !subtitle.is_empty() {
            ui.label(RichText::new(subtitle).color(DIM).size(13.0));
        }
    });
    ui.add_space(14.0);
}

/// Settings row with the switch of a scheduled task. Returns the new state after a click.
fn task_row(ui: &mut Ui, task: &Mutex<TaskInfo>, title: &str, desc: &str, can_enable: bool) -> Option<bool> {
    let (installed, busy, err) = {
        let t = task.lock().unwrap();
        (t.installed, t.busy, t.err.clone())
    };
    let mut on = installed == Some(true);
    let usable = !busy && installed.is_some() && (on || can_enable);
    let mut clicked = false;
    setting_row(ui, title, desc, |ui| {
        clicked = ui.add_enabled_ui(usable, |ui| toggle(ui, &mut on)).inner.clicked();
        if busy {
            ui.label(RichText::new("Waiting for approval").color(DIM).size(12.5));
        }
    });
    if let Some(e) = err {
        ui.label(RichText::new(e).color(RED).size(12.5));
    }
    clicked.then_some(on)
}

/// Heading above a group; it sits outside the container like in the Windows settings app.
fn section_title(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).size(13.5).family(semi()).color(TEXT));
}

fn panel(ui: &mut Ui, margin: Margin, stroke: Color32, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, stroke))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
}

/// A group of settings rows with an optional heading.
fn section(ui: &mut Ui, title: Option<&str>, add: impl FnOnce(&mut Ui)) {
    if let Some(t) = title {
        section_title(ui, t);
    }
    panel(ui, Margin::symmetric(16, 12), LINE, add);
}

/// A warning row that asks for one action.
fn notice(ui: &mut Ui, title: &str, desc: &str, right: impl FnOnce(&mut Ui)) {
    panel(ui, Margin::symmetric(16, 12), AMBER.gamma_multiply(0.35), |ui| setting_row(ui, title, desc, right));
}

/// Title and description on the left, controls on the right.
fn setting_row(ui: &mut Ui, title: &str, desc: &str, right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(36.0);
        let w = ui.available_width();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            right(ui);
            let left = ui.available_width().min(w);
            // A title without description centers on the controls; with one, both lines start at the top.
            let layout = if desc.is_empty() { Layout::left_to_right(Align::Center) } else { Layout::top_down(Align::Min) };
            ui.with_layout(layout, |ui| {
                ui.set_width(left);
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(title).color(TEXT));
                if !desc.is_empty() {
                    ui.label(RichText::new(desc).color(DIM).size(12.5));
                }
            });
        });
    });
}

fn divider(ui: &mut Ui) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, LINE);
}

fn sub(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).color(DIM).size(12.5));
}

fn field_label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).color(DIM).size(12.0));
}

fn nav_label(ui: &mut Ui, text: &str) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(RichText::new(text).size(12.0).color(DIM));
    });
    ui.add_space(2.0);
}

fn nav_item(ui: &mut Ui, label: &str, dot: Option<Look>, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
    let fill = if active {
        NAV_ACTIVE
    } else if resp.hovered() {
        HOVER
    } else {
        Color32::TRANSPARENT
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), fill);
    let color = if active || resp.hovered() { TEXT } else { NAV_TEXT };
    p.text(rect.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(14.0), color);
    if resp.has_focus() {
        p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0_f32, NAV_TEXT), StrokeKind::Inside);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, label));
    if let Some(look) = dot {
        let at = rect.right_center() - Vec2::new(14.0, 0.0);
        match look {
            Look::Color(c) => {
                p.circle_filled(at, 4.0, c);
            }
            _ => spectrum(p, Rect::from_center_size(at, Vec2::splat(8.0)), 2.0),
        }
        p.circle_stroke(at, 4.0, Stroke::new(1.0_f32, LINE2));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn tone_color(tone: Tone) -> Color32 {
    match tone {
        Tone::Good => ACCENT,
        Tone::Bad => RED,
        Tone::Warn => AMBER,
        Tone::Neutral => Color32::from_rgb(0x5A, 0x5A, 0x60),
    }
}

/// Status text with a small colored dot in front. Problems use full-contrast text, normal states recede.
/// The fixed minimum width keeps the dots of stacked rows in one column.
fn status(ui: &mut Ui, text: &str, tone: Tone) {
    let color = if matches!(tone, Tone::Bad | Tone::Warn) { TEXT } else { DIM };
    let g = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(13.0), color);
    let (rect, _) = ui.allocate_exact_size(Vec2::new((g.size().x + 14.0).max(96.0), 20.0), Sense::hover());
    let top = rect.center().y - g.size().y / 2.0;
    ui.painter().circle_filled(Pos2::new(rect.left() + 3.5, top + text_mid(13.0)), 3.5, tone_color(tone));
    ui.painter().galley(Pos2::new(rect.left() + 14.0, top), g, color);
}

/// Distance from the top of a Segoe UI text line to the optical middle of its letters.
fn text_mid(size: f32) -> f32 {
    size * 0.72
}

/// Overview tile: color swatch, name and below it the hex value, the effect or a problem.
fn device_tile(ui: &mut Ui, name: &str, swatch: Look, value: &str, tone: Tone) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 54.0), Sense::click());
    let p = ui.painter();
    if resp.hovered() || resp.has_focus() {
        p.rect_filled(rect, CornerRadius::same(6), SURFACE2);
    }
    let cy = rect.center().y;
    let sw = Rect::from_min_size(Pos2::new(rect.left() + 12.0, cy - 14.0), Vec2::splat(28.0));
    match swatch {
        Look::Color(c) => {
            p.rect_filled(sw, CornerRadius::same(6), c);
            p.rect_stroke(sw, CornerRadius::same(6), Stroke::new(1.0_f32, Color32::from_white_alpha(18)), StrokeKind::Inside);
        }
        Look::Spectrum => spectrum(p, sw, 6.0),
        Look::Off => {
            p.rect_stroke(sw, CornerRadius::same(6), Stroke::new(1.0_f32, LINE2), StrokeKind::Inside);
        }
    }
    let mut x = sw.right() + 12.0;
    p.text(Pos2::new(x, cy - 9.0), Align2::LEFT_CENTER, name, FontId::new(14.0, semi()), TEXT);
    let neutral = matches!(tone, Tone::Neutral);
    if !neutral {
        p.circle_filled(Pos2::new(x + 3.5, cy + 11.0), 3.5, tone_color(tone));
        x += 14.0;
    }
    let font = if value.starts_with('#') { FontId::monospace(12.0) } else { FontId::proportional(12.5) };
    p.text(Pos2::new(x, cy + 10.0), Align2::LEFT_CENTER, value, font, if neutral { DIM } else { TEXT });
    p.text(rect.right_center() - Vec2::new(14.0, 0.0), Align2::CENTER_CENTER, "›", FontId::proportional(18.0), DIM);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Scene picture with its name. The active one has a light outline; the accent stays reserved for state.
fn scene_tile(ui: &mut Ui, size: Vec2, name: &str, lit: &[(i32, Light); 3], active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter_at(rect.expand(1.0));
    let r = CornerRadius::same(8);
    p.rect_filled(rect, r, if resp.contains_pointer() { SURFACE2 } else { SURFACE });
    let pic = Rect::from_min_max(rect.min, Pos2::new(rect.right(), rect.bottom() - 28.0));
    p.rect_filled(pic, CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, Color32::from_rgb(0x0C, 0x0C, 0x0E));
    scene_lights(&p.with_clip_rect(pic), pic, lit);
    let stroke = if active || resp.has_focus() { TEXT } else { LINE };
    p.rect_stroke(rect, r, Stroke::new(if active { 1.5_f32 } else { 1.0 }, stroke), StrokeKind::Inside);
    let color = if active { TEXT } else { NAV_TEXT };
    let mut job = egui::text::LayoutJob::simple_singleline(name.to_owned(), FontId::proportional(13.0), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(size.x - 20.0);
    let g = p.layout_job(job);
    p.galley(Pos2::new(rect.left() + 10.0, rect.bottom() - 14.0 - g.size().y / 2.0), g, color);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, name));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Empty slot at the end of the scenes that saves the current look.
fn add_tile(ui: &mut Ui, size: Vec2) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let on = resp.hovered() || resp.has_focus();
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(8), if on { HOVER } else { BG }, Stroke::new(1.0_f32, if on { DIM } else { LINE2 }), StrokeKind::Inside);
    let c = if on { TEXT } else { DIM };
    let at = rect.center() - Vec2::new(0.0, 10.0);
    p.line_segment([at - Vec2::new(7.0, 0.0), at + Vec2::new(7.0, 0.0)], Stroke::new(1.5_f32, c));
    p.line_segment([at - Vec2::new(0.0, 7.0), at + Vec2::new(0.0, 7.0)], Stroke::new(1.5_f32, c));
    p.text(rect.center() + Vec2::new(0.0, 16.0), Align2::CENTER_CENTER, "Save current look", FontId::proportional(12.5), c);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Save current look"));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Labelled slider up to 100. `track` colors the part left of the knob by position. Returns true on a change.
fn level_slider(ui: &mut Ui, label: &str, value: &mut u8, min: u8, unit: &str, track: impl Fn(f32) -> Color32) -> bool {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click_and_drag());
    let bar = Rect::from_min_max(Pos2::new(rect.left() + 84.0, rect.center().y - 3.0), Pos2::new(rect.right() - 48.0, rect.center().y + 3.0));
    let span = (100 - min) as f32;
    let old = *value;
    let mut v = old.clamp(min, 100);
    if let Some(p) = resp.interact_pointer_pos() {
        v = min + (((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0) * span).round() as u8;
    }
    if resp.has_focus() {
        // Keep the arrow keys here instead of moving the focus.
        let filter = egui::EventFilter { horizontal_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
        let (l, r) = ui.input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight)));
        v = (v as i32 - l as i32 + r as i32).clamp(min as i32, 100) as u8;
    }
    *value = v;
    let x = (v - min) as f32 / span;
    let p = ui.painter();
    p.rect_filled(bar, CornerRadius::same(3), LINE2);
    let knob = Pos2::new(bar.left() + bar.width() * x, bar.center().y);
    gradient(p, Rect::from_min_max(bar.min, Pos2::new(knob.x, bar.bottom())), |t| track(t * x));
    p.circle_filled(knob, 8.0, Color32::from_rgb(0xF2, 0xF2, 0xF3));
    if resp.has_focus() {
        p.circle_stroke(knob, 10.5, Stroke::new(1.0_f32, TEXT));
    }
    p.text(rect.left_center(), Align2::LEFT_CENTER, label, FontId::proportional(13.0), DIM);
    p.text(rect.right_center(), Align2::RIGHT_CENTER, format!("{v}{unit}"), FontId::proportional(13.0), TEXT);
    resp.widget_info(|| egui::WidgetInfo::slider(true, v as f64, label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    v != old
}

/// "Static color" plus the given hardware effects. `mixed` shows "Mixed" until something is picked.
fn effect_combo(ui: &mut Ui, id: impl std::hash::Hash, mode: &mut String, effects: &[String], mixed: bool) {
    let label = match mode.as_str() {
        _ if mixed => "Mixed".to_owned(),
        "" => "Static color".to_owned(),
        m => m.to_owned(),
    };
    egui::ComboBox::from_id_salt(id).selected_text(label).width(170.0).show_ui(ui, |ui| {
        ui.selectable_value(mode, String::new(), "Static color");
        for e in effects {
            ui.selectable_value(mode, e.clone(), e);
        }
    });
}

/// Conic hue sweep in a squircle (n = 2 is a circle, larger n gets squarer): marks effects that bring their own colors.
fn spectrum(p: &egui::Painter, rect: Rect, n: f32) {
    let (c, hw, hh) = (rect.center(), rect.width() / 2.0, rect.height() / 2.0);
    let segs = 48;
    let point = |i: usize| {
        let (sin, cos) = (i as f32 / segs as f32 * std::f32::consts::TAU).sin_cos();
        let f = |v: f32| v.signum() * v.abs().powf(2.0 / n);
        c + Vec2::new(f(cos) * hw, f(sin) * hh)
    };
    let hue = |i: usize| Color32::from(Hsva::new(i as f32 / segs as f32, 0.85, 1.0, 1.0));
    let mut mesh = Mesh::default();
    for i in 0..segs {
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(c, hue(i));
        mesh.colored_vertex(point(i), hue(i));
        mesh.colored_vertex(point(i + 1), hue(i + 1));
        mesh.add_triangle(base, base + 1, base + 2);
    }
    p.add(mesh);
}

/// "Step 2 of 4" label over a segmented progress bar.
fn steps(ui: &mut Ui, label: &str, current: usize, n: usize) {
    ui.label(RichText::new(label).color(DIM).size(12.5));
    let w = ui.available_width();
    let gap = 6.0;
    let seg = (w - gap * (n as f32 - 1.0)) / n as f32;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 3.0), Sense::hover());
    for i in 0..n {
        let r = Rect::from_min_size(Pos2::new(rect.left() + i as f32 * (seg + gap), rect.top()), Vec2::new(seg, 3.0));
        ui.painter().rect_filled(r, CornerRadius::same(2), if i <= current { ACCENT } else { LINE2 });
    }
}

fn primary_button(ui: &mut Ui, text: &str, width: f32) -> egui::Response {
    let b = egui::Button::new(RichText::new(text).color(BG).family(semi()))
        .fill(Color32::from_rgb(0xF2, 0xF2, 0xF3))
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(width, 32.0));
    ui.add(b).on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn secondary_button(ui: &mut Ui, text: &str) -> egui::Response {
    let b = egui::Button::new(RichText::new(text).color(TEXT))
        .fill(SURFACE2)
        .stroke(Stroke::new(1.0_f32, LINE2))
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(0.0, 32.0));
    ui.add(b).on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn toggle(ui: &mut Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(38.0, 22.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let track = if *on { ACCENT } else { Color32::from_rgb(0x2C, 0x2C, 0x30) };
    let track = if ui.is_enabled() { track } else { track.gamma_multiply(0.4) };
    ui.painter().rect_filled(rect, CornerRadius::same(11), track);
    let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    let knob = if *on { Color32::WHITE } else { Color32::from_rgb(0xC8, 0xC8, 0xCC) };
    ui.painter().circle_filled(Pos2::new(x, rect.center().y), 8.0, knob);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), CornerRadius::same(13), Stroke::new(1.0_f32, TEXT), StrokeKind::Outside);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn hex_field(ui: &mut Ui, color: &mut [u8; 3], buf: &mut String) {
    let te = ui.add(TextEdit::singleline(buf).desired_width(78.0).font(TextStyle::Monospace).margin(Margin::symmetric(8, 6)));
    if te.changed() {
        if let Some(c) = parse_hex(buf) {
            *color = c;
        }
    }
    if !te.has_focus() {
        *buf = hex(*color);
    }
}

fn rgb_fields(ui: &mut Ui, color: &mut [u8; 3]) {
    ui.horizontal(|ui| {
        for (i, ch) in ["R", "G", "B"].into_iter().enumerate() {
            ui.add(egui::DragValue::new(&mut color[i]).range(0..=255).prefix(format!("{ch}  ")).speed(0.5))
                .on_hover_text("Drag, or click to type a value");
        }
    });
}

/// Returns true when a preset was clicked, even the current one.
fn presets(ui: &mut Ui, color: &mut [u8; 3]) -> bool {
    let mut picked = false;
    ui.horizontal_wrapped(|ui| {
        // All of them fit in one row, also next to the case view.
        let n = PRESETS.len() as f32;
        ui.spacing_mut().item_spacing = Vec2::new(((ui.available_width() - 26.0 * n) / (n - 1.0) - 0.1).clamp(2.0, 8.0), 8.0);
        for p in PRESETS {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
            ui.painter().circle_filled(rect.center(), 11.0, rgb(p));
            let selected = *color == p;
            if selected || resp.hovered() {
                let s = Stroke::new(2.0_f32, if selected { TEXT } else { DIM });
                ui.painter().circle_stroke(rect.center(), 13.0, s);
            }
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                *color = p;
                picked = true;
            }
        }
    });
    picked
}

/// Warm/cool slider (1..=100, 50 neutral). The track is the white each position gives.
/// Drag or click to set, arrow keys step by one when focused, double-click resets to neutral.
fn tint_slider(ui: &mut Ui, cal: &mut WhiteCal) {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click_and_drag());
    let track = Rect::from_center_size(rect.center(), Vec2::new(w - 18.0, 6.0)); // inset so the knob fits
    let mut tint = cal.tint.clamp(1, 100);
    if let Some(p) = resp.interact_pointer_pos() {
        tint = 1 + (((p.x - track.left()) / track.width()).clamp(0.0, 1.0) * 99.0).round() as u8;
    }
    if resp.has_focus() {
        let (l, r) = ui.input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight)));
        tint = (tint as i32 - l as i32 + r as i32).clamp(1, 100) as u8;
    }
    if resp.double_clicked() {
        tint = 50;
    }
    if tint != cal.tint {
        cal.tint = tint;
        cal.white = WhiteCal::tint_white(tint);
    }

    let p = ui.painter().clone();
    gradient(&p, track, |x| rgb(WhiteCal::tint_white(1 + (x * 99.0).round() as u8)));
    let x_of = |t: u8| track.left() + track.width() * (t - 1) as f32 / 99.0;
    let mid = Rect::from_center_size(Pos2::new(x_of(50), track.center().y), Vec2::new(1.0, 14.0));
    p.rect_filled(mid, CornerRadius::ZERO, DIM);
    let knob = Pos2::new(x_of(cal.tint.clamp(1, 100)), track.center().y);
    p.circle_filled(knob, 8.0, rgb(WhiteCal::tint_white(cal.tint)));
    p.circle_stroke(knob, 8.0, Stroke::new(2.0_f32, BG));
    p.circle_stroke(knob, 9.5, Stroke::new(1.0_f32, if resp.has_focus() { TEXT } else { LINE2 }));

    let value = match cal.tint {
        50 => "Neutral".to_owned(),
        t if t < 50 => format!("Warmer by {}", 50 - t),
        t => format!("Cooler by {}", t - 50),
    };
    let (labels, _) = ui.allocate_exact_size(Vec2::new(w, 16.0), Sense::hover());
    let font = FontId::proportional(12.5);
    p.text(Pos2::new(track.left(), labels.center().y), Align2::LEFT_CENTER, "Warm", font.clone(), DIM);
    p.text(labels.center(), Align2::CENTER_CENTER, value, font.clone(), TEXT);
    p.text(Pos2::new(track.right(), labels.center().y), Align2::RIGHT_CENTER, "Cool", font, DIM);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
}

/// Smooth horizontal gradient; `color` gets the position from 0 to 1.
fn gradient(p: &egui::Painter, rect: Rect, color: impl Fn(f32) -> Color32) {
    let n = 48;
    let mut mesh = Mesh::default();
    for i in 0..=n {
        let x = i as f32 / n as f32;
        mesh.colored_vertex(Pos2::new(rect.left() + rect.width() * x, rect.top()), color(x));
        mesh.colored_vertex(Pos2::new(rect.left() + rect.width() * x, rect.bottom()), color(x));
        if i < n {
            let v = 2 * i as u32;
            mesh.add_triangle(v, v + 1, v + 2);
            mesh.add_triangle(v + 1, v + 2, v + 3);
        }
    }
    p.add(mesh);
}

/// Saturation/value square plus hue strip. `hsv` keeps the hue while the color is grey or white.
fn picker(ui: &mut Ui, color: &mut [u8; 3], hsv: &mut [f32; 3]) {
    if hsv_rgb(*hsv) != *color {
        let h = Hsva::from_srgb(*color);
        *hsv = [if h.s > 0.001 { h.h } else { hsv[0] }, h.s, h.v];
    }
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 150.0), Sense::click_and_drag());
    let n = 16;
    let mut mesh = Mesh::default();
    for yi in 0..=n {
        for xi in 0..=n {
            let (s, v) = (xi as f32 / n as f32, 1.0 - yi as f32 / n as f32);
            let pos = Pos2::new(rect.left() + rect.width() * s, rect.top() + rect.height() * (1.0 - v));
            mesh.colored_vertex(pos, Color32::from(Hsva::new(hsv[0], s, v, 1.0)));
            if xi < n && yi < n {
                let i = (yi * (n + 1) + xi) as u32;
                let row = (n + 1) as u32;
                mesh.add_triangle(i, i + 1, i + row);
                mesh.add_triangle(i + 1, i + row + 1, i + row);
            }
        }
    }
    ui.painter().add(mesh);
    ui.painter().rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0_f32, LINE2), StrokeKind::Outside);
    if let Some(p) = resp.interact_pointer_pos() {
        hsv[1] = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        hsv[2] = 1.0 - ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
        *color = hsv_rgb(*hsv);
    }
    let m = Pos2::new(rect.left() + rect.width() * hsv[1], rect.top() + rect.height() * (1.0 - hsv[2]));
    ui.painter().circle_stroke(m, 6.0, Stroke::new(2.0_f32, Color32::WHITE));
    ui.painter().circle_stroke(m, 7.5, Stroke::new(1.0_f32, Color32::BLACK));

    ui.add_space(4.0);
    let (bar, resp) = ui.allocate_exact_size(Vec2::new(w, 14.0), Sense::click_and_drag());
    gradient(ui.painter(), bar, |x| Color32::from(Hsva::new(x, 1.0, 1.0, 1.0)));
    if let Some(p) = resp.interact_pointer_pos() {
        hsv[0] = ((p.x - bar.left()) / bar.width()).clamp(0.0, 0.999);
        if hsv[1] < 0.001 {
            hsv[1] = 1.0; // picking a hue on white/grey should show that hue
        }
        *color = hsv_rgb(*hsv);
    }
    let x = bar.left() + bar.width() * hsv[0];
    let knob = Rect::from_center_size(Pos2::new(x, bar.center().y), Vec2::new(5.0, bar.height() + 6.0));
    ui.painter().rect_filled(knob, CornerRadius::same(2), Color32::WHITE);
}

fn hsv_rgb(h: [f32; 3]) -> [u8; 3] {
    Hsva::new(h[0], h[1], h[2], 1.0).to_srgb()
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 || !s.is_ascii() {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::App as _;

    /// One app against the server double, through the ways a change used to get lost.
    #[test]
    fn changes_survive_offline_closing_and_calibration() {
        let _ = std::fs::remove_file(config::path());
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx); // no server yet
        app.go(Page::Overview);
        let frame = |app: &mut App| {
            std::thread::sleep(Duration::from_millis(45)); // past the send limit
            let _ = ctx.run(egui::RawInput::default(), |ctx| app.frame(ctx));
        };
        let memory = || sdk::Client::connect(Duration::from_secs(2)).unwrap().devices().unwrap()[0].colors[0];
        frame(&mut app);
        app.cfg.ram_color = [255, 0, 0];
        frame(&mut app);
        *sdk::mock::SERVER.lock().unwrap() = Some(sdk::mock::start("127.0.0.1:0"));
        app.connect();
        frame(&mut app);
        assert_eq!(memory(), [255, 0, 0], "changed while offline");

        app.go(Page::Calibration);
        frame(&mut app);
        assert_eq!(memory(), [255; 3], "calibration shows white");
        app.on_exit(None);
        assert_eq!(memory(), [255, 0, 0], "closed during the calibration");

        app.cfg.ram_color = [0, 0, 255];
        app.on_exit(None);
        assert_eq!(memory(), [0, 0, 255], "closed right after a change");
        assert_eq!(Config::load().ram_color, [0, 0, 255], "saved on close");
    }

    #[test]
    fn hex_roundtrip() {
        assert_eq!(parse_hex("#FF8000"), Some([255, 128, 0]));
        assert_eq!(parse_hex("zz"), None);
        assert_eq!(hex([1, 2, 255]), "#0102FF");
    }

    #[test]
    fn hsv_roundtrip_keeps_color() {
        for c in [[255, 255, 255], [255, 0, 0], [12, 200, 90], [0, 0, 0]] {
            let h = eframe::egui::ecolor::Hsva::from_srgb(c);
            let back = hsv_rgb([h.h, h.s, h.v]);
            assert!(back.iter().zip(c).all(|(a, b)| a.abs_diff(b) <= 1), "{c:?} -> {back:?}");
        }
    }
}
