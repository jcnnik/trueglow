use crate::config::{self, Config, WhiteCal};
use crate::sdk::{self, TYPE_DRAM, TYPE_GPU, TYPE_MOTHERBOARD};
use crate::sys::{self, State};
use crate::update;
use eframe::egui::{
    self, ecolor::Hsva, Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Layout, Margin, Mesh, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit, TextStyle, Ui, Vec2,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Palette sampled from the OpenMouse Desktop reference: neutral near-black, one muted green accent.
const BG: Color32 = Color32::from_rgb(0x0D, 0x0D, 0x0F);
const SURFACE: Color32 = Color32::from_rgb(0x18, 0x18, 0x1A);
const SURFACE2: Color32 = Color32::from_rgb(0x21, 0x21, 0x23);
const HOVER: Color32 = Color32::from_rgb(0x17, 0x17, 0x19);
const LINE: Color32 = Color32::from_rgb(0x24, 0x24, 0x27);
const LINE2: Color32 = Color32::from_rgb(0x2E, 0x2E, 0x32);
const TEXT: Color32 = Color32::from_rgb(0xED, 0xED, 0xEF);
const DIM: Color32 = Color32::from_rgb(0x8E, 0x8E, 0x93);
const ACCENT: Color32 = Color32::from_rgb(0x64, 0xDB, 0x8B);
const NAV_ACTIVE: Color32 = Color32::from_rgb(0x19, 0x2F, 0x23);
const CHIP_ACTIVE: Color32 = Color32::from_rgb(0x2D, 0x41, 0x35);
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
    conn_err: String,
    status: Status,
    status_at: Instant,
    task: Arc<Mutex<TaskInfo>>,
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
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        style(ctx);
        let task = Arc::new(Mutex::new(TaskInfo::default()));
        spawn_task_job(task.clone(), ctx.clone(), None);
        update::remove_old_version();
        let upd = Arc::new(Mutex::new(UpdateInfo::default()));
        spawn_update_check(upd.clone(), ctx.clone(), false);
        // Status refresh tick. request_repaint_after() made egui 0.32 repaint continuously on Windows.
        let tick = ctx.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(2));
            tick.request_repaint();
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
            conn_err: String::new(),
            status: Status::read(),
            status_at: Instant::now(),
            task,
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
            cfg,
        };
        app.connect();
        if first_run {
            app.go(Page::Calibration);
        }
        app
    }

    fn connect(&mut self) {
        self.last_connect = Instant::now();
        let res = sdk::Client::connect(Duration::from_millis(300)).and_then(|mut c| c.devices().map(|d| (c, d)));
        match res {
            Ok((c, d)) => {
                self.client = Some(c);
                self.devices = d;
                self.conn_err.clear();
            }
            Err(e) => {
                self.client = None;
                self.devices.clear();
                self.conn_err = e;
            }
        }
    }

    /// What the LEDs should show right now: the config, or plain white while calibrating.
    fn effective(&self) -> Config {
        let mut c = self.cfg.clone();
        if self.wizard.is_some() {
            c.ram_color = [255; 3];
            c.board_color = [255; 3];
            c.gpu_color = [255; 3];
        }
        c
    }

    /// Pushes the effective config to all controlled devices whose LEDs differ from it.
    fn send(&mut self) {
        let eff = self.effective();
        self.last_send = Instant::now();
        let Some(c) = self.client.as_mut() else {
            self.sent = Some(eff);
            return;
        };
        for d in &mut self.devices {
            let Some(want) = eff.desired(d) else { continue };
            if d.differs(&want) {
                if let Err(e) = c.set_leds(d, &want) {
                    self.msg = Some(format!("Send failed: {e}"));
                    self.client = None;
                    break;
                }
            }
        }
        self.sent = Some(eff);
    }

    fn save(&mut self) {
        match self.cfg.save() {
            Ok(()) => self.saved = self.cfg.clone(),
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
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.add(egui::Image::new((self.logo.id(), Vec2::splat(24.0))));
            ui.add_space(4.0);
            ui.label(RichText::new("Trueglow").size(17.0).family(semi()).color(TEXT));
        });
        ui.add_space(14.0);
        if nav_item(ui, "Overview", None, self.page == Page::Overview).clicked() {
            self.go(Page::Overview);
        }
        ui.add_space(10.0);
        ui.label(RichText::new("     DEVICES").size(11.0).color(DIM));
        for (kind, name) in KINDS {
            let (enabled, color, cal) = dev_mut(&mut self.cfg, kind);
            let dot = enabled.then(|| rgb(cal.apply(*color)));
            if nav_item(ui, name, dot, self.page == Page::Device(kind)).clicked() {
                self.go(Page::Device(kind));
            }
        }
        ui.add_space(10.0);
        ui.label(RichText::new("     TOOLS").size(11.0).color(DIM));
        if nav_item(ui, "White balance", None, self.page == Page::Calibration).clicked() {
            self.go(Page::Calibration);
        }

        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            let autostart = self.task.lock().unwrap().installed;
            let conn = if self.client.is_some() { "OpenRGB connected" } else { "OpenRGB offline" };
            let update_ready = self.upd.lock().unwrap().release.is_some();
            let auto = match autostart {
                _ if update_ready => "Update available",
                Some(true) => "Autostart on",
                Some(false) => "Autostart off",
                None => "Checking",
            };
            Frame::new()
                .fill(HOVER)
                .stroke(Stroke::new(1.0_f32, LINE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if side_link(ui, "Status", conn, self.page == Page::Status).clicked() {
                        self.go(Page::Status);
                    }
                    if side_link(ui, "Settings", auto, self.page == Page::Settings).clicked() {
                        self.go(Page::Settings);
                    }
                });
        });
    }

    // ---------- pages ----------

    fn overview(&mut self, ui: &mut Ui) {
        let active = KINDS.iter().filter(|(k, _)| matches!(self.device_tone(*k).1, Tone::Good)).count();
        page_header(ui, "Overview", &format!("{active} of 3 devices active"));

        section(ui, None, |ui| {
            let before = self.all_color;
            setting_row(ui, "All devices", "One color for memory, motherboard and graphics card", |ui| {
                hex_field(ui, &mut self.all_color, &mut self.hex);
                ui.spacing_mut().interact_size = Vec2::new(44.0, 28.0);
                egui::widgets::color_picker::color_edit_button_srgb(ui, &mut self.all_color)
                    .on_hover_text("Open color picker");
            });
            if self.all_color != before {
                self.cfg.ram_color = self.all_color;
                self.cfg.board_color = self.all_color;
                self.cfg.gpu_color = self.all_color;
            }
        });
        ui.add_space(12.0);

        let mut open = None;
        ui.columns(3, |cols| {
            for (i, (kind, name)) in KINDS.into_iter().enumerate() {
                let (label, tone) = self.device_tone(kind);
                let model = self.model(kind);
                let (enabled, color, cal) = dev_mut(&mut self.cfg, kind);
                let shown = rgb(cal.apply(*color));
                let enabled = *enabled;
                let ui = &mut cols[i];
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(16.0).family(semi()).color(TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| pill(ui, label, tone));
                    });
                    ui.add(egui::Label::new(RichText::new(model).color(DIM).size(12.5)).truncate());
                    ui.add_space(14.0);
                    glow_swatch(ui, if enabled { shown } else { SURFACE2 });
                    ui.add_space(14.0);
                    if primary_button(ui, "Configure", ui.available_width()).clicked() {
                        open = Some(kind);
                    }
                });
            }
        });
        if let Some(kind) = open {
            self.go(Page::Device(kind));
        }
    }

    fn device_page(&mut self, ui: &mut Ui, kind: i32) {
        let name = KINDS.iter().find(|(k, _)| *k == kind).map_or("", |(_, n)| *n);
        let model = self.model(kind);
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(RichText::new("←").size(16.0)).frame(false)).clicked() {
                self.go(Page::Overview);
            }
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(name).size(22.0).family(semi()).color(TEXT));
                ui.label(RichText::new(&model).color(DIM).size(12.5));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                toggle(ui, dev_mut(&mut self.cfg, kind).0);
                ui.label(RichText::new("Controlled by Trueglow").color(DIM));
            });
        });
        ui.add_space(16.0);

        let enabled = *dev_mut(&mut self.cfg, kind).0;
        ui.add_enabled_ui(enabled, |ui| {
            let (_, color, cal) = dev_mut(&mut self.cfg, kind);
            section(ui, Some("Color"), |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(280.0);
                        picker(ui, color, &mut self.hsv);
                    });
                    ui.add_space(16.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Hex").color(DIM));
                            hex_field(ui, color, &mut self.hex);
                        });
                        rgb_fields(ui, color);
                        ui.add_space(4.0);
                        presets(ui, color);
                    });
                });
            });
            ui.add_space(12.0);
            section(ui, Some("White balance"), |ui| {
                sub(ui, "Corrects how this device renders white. Applies to every color you pick.");
                ui.add_space(4.0);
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
                ui.add_space(12.0);
                self.zones_section(ui);
            }
        });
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
                let desc = if *leds > 0 { format!("{leds} LEDs") } else { "Not detected".into() };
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

        ui.horizontal(|ui| {
            chip(ui, "Intro", wiz.step == 0);
            for (i, (_, name)) in targets.iter().enumerate() {
                chip(ui, name, wiz.step == i + 1);
            }
        });
        ui.add_space(12.0);

        let mut close: Option<bool> = None; // Some(true) = finish, Some(false) = cancel
        section(ui, None, |ui| {
            if wiz.step == 0 {
                ui.label(RichText::new("How it works").size(16.0).family(semi()).color(TEXT));
                ui.add_space(4.0);
                ui.label("White looks different on every LED: some lean blue, some green or warm. All devices switch to white now, then you correct them one by one until they match.");
                ui.label("The correction is stored per device and applies to every color you pick later.");
                ui.add_space(4.0);
                sub(ui, "Tip: a white sheet of paper next to the PC is a good neutral reference.");
            } else {
                let (kind, name) = targets[wiz.step - 1];
                ui.label(RichText::new(name).size(18.0).family(semi()).color(TEXT));
                sub(ui, &self.model(kind));
                ui.add_space(6.0);
                ui.label(format!("Move the slider until the {} looks as neutral as the others.", name.to_lowercase()));
                ui.add_space(6.0);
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
        ui.add_space(12.0);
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
        page_header(ui, "Status", "Services Trueglow depends on or competes with");
        let svc = |s: State| match s {
            State::Running => ("Running", Tone::Good),
            State::Stopped => ("Stopped", Tone::Bad),
            State::Missing => ("Not installed", Tone::Neutral),
        };
        section(ui, Some("OpenRGB"), |ui| {
            let (t, c) = svc(self.status.openrgb);
            setting_row(ui, "OpenRGB service", "Talks to the hardware. Trueglow sends its colors here.", |ui| pill(ui, t, c));
            divider(ui);
            let (t, c, d) = match &self.client {
                Some(_) => (format!("{} devices", self.devices.len()), Tone::Good, "127.0.0.1:6742".to_string()),
                None => ("Offline".into(), Tone::Bad, self.conn_err.clone()),
            };
            setting_row(ui, "SDK connection", &d, |ui| pill(ui, &t, c));
        });
        ui.add_space(12.0);
        section(ui, Some("Lian Li L-Connect"), |ui| {
            sub(ui, "If L-Connect also controls memory, motherboard or graphics card, it overrides Trueglow.");
            let (t, c) = svc(self.status.lc_service);
            setting_row(ui, "L-Connect Service", "", |ui| pill(ui, t, c));
            divider(ui);
            let (t, c) = svc(self.status.lc_watcher);
            setting_row(ui, "L-Connect Watcher", "", |ui| pill(ui, t, c));
            divider(ui);
            let (t, c) = if self.status.lc_app { ("Open", Tone::Good) } else { ("Closed", Tone::Neutral) };
            setting_row(ui, "L-Connect App", "", |ui| pill(ui, t, c));
        });
    }

    fn settings_page(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        page_header(ui, "Settings", "Startup, connection and updates");
        let (installed, busy, err) = {
            let t = self.task.lock().unwrap();
            (t.installed, t.busy, t.err.clone())
        };
        section(ui, Some("Startup"), |ui| {
            setting_row(ui, "Autostart", "Applies your colors at boot, at logon and after sleep. No window.", |ui| {
                let label = if installed == Some(true) { "Remove" } else { "Set up" };
                if ui.add_enabled_ui(!busy && installed.is_some(), |ui| secondary_button(ui, label)).inner.clicked() {
                    let install = installed != Some(true);
                    if install && self.cfg != self.saved {
                        self.save();
                    }
                    spawn_task_job(self.task.clone(), ctx.clone(), Some(install));
                }
                let (t, c) = match (busy, installed) {
                    (true, _) => ("Updating", Tone::Warn),
                    (_, Some(true)) => ("On", Tone::Good),
                    (_, Some(false)) => ("Off", Tone::Neutral),
                    (_, None) => ("Checking", Tone::Neutral),
                };
                pill(ui, t, c);
            });
            if let Some(e) = err {
                ui.label(RichText::new(e).color(RED).size(12.5));
            }
        });
        ui.add_space(12.0);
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
        ui.add_space(12.0);
        self.updates_section(ui, ctx);
        ui.add_space(12.0);
        section(ui, Some("Files"), |ui| {
            let cfg_path = config::path();
            setting_row(ui, "Settings", &cfg_path.display().to_string(), |_| {});
            divider(ui);
            setting_row(ui, "Autostart log", &cfg_path.with_file_name("trueglow.log").display().to_string(), |_| {});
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
                    pill(ui, &format!("Downloading {:.0} %", p * 100.0), Tone::Warn);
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
        if self.status_at.elapsed() > Duration::from_secs(2) {
            self.status = Status::read();
            self.status_at = Instant::now();
        }
        if self.client.is_none() && self.last_connect.elapsed() > Duration::from_secs(3) {
            self.connect();
        }
        self.fit_zoom(ctx);

        egui::SidePanel::left("nav")
            .resizable(false)
            .exact_width(SIDEBAR_W)
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(12, 14)))
            .show(ctx, |ui| self.sidebar(ui));

        egui::CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(28, 22))).show(
            ctx,
            |ui| {
                egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                    ui.set_max_width(PAGE_W);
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

        // Live preview: push changes at most every 40 ms while dragging a color.
        let eff = self.effective();
        if self.sent.as_ref() != Some(&eff) {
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

/// Queries (and optionally installs/removes) the autostart task off the UI thread.
fn spawn_task_job(task: Arc<Mutex<TaskInfo>>, ctx: egui::Context, install: Option<bool>) {
    task.lock().unwrap().busy = install.is_some();
    std::thread::spawn(move || {
        let err = match install {
            Some(true) => sys::install_task().err(),
            Some(false) => sys::remove_task().err(),
            None => None,
        };
        let installed = sys::task_installed();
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

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn semi() -> FontFamily {
    FontFamily::Name("semi".into())
}

// ---------- style ----------

fn style(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, file) in [("segoe", "segoeui.ttf"), ("segoe-semi", "seguisb.ttf")] {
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
    ctx.set_fonts(fonts);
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
    let r = CornerRadius::same(8);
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
    ui.label(RichText::new(title).size(22.0).family(semi()).color(TEXT));
    ui.label(RichText::new(subtitle).color(DIM).size(13.0));
    ui.add_space(14.0);
}

fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, LINE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
}

/// A settings card with an optional heading.
fn section(ui: &mut Ui, title: Option<&str>, add: impl FnOnce(&mut Ui)) {
    card(ui, |ui| {
        if let Some(t) = title {
            ui.label(RichText::new(t).size(15.0).family(semi()).color(TEXT));
            ui.add_space(2.0);
        }
        add(ui)
    });
}

/// Title and description on the left, controls on the right.
fn setting_row(ui: &mut Ui, title: &str, desc: &str, right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let w = ui.available_width();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            right(ui);
            let left = ui.available_width().min(w);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.set_width(left);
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

fn nav_item(ui: &mut Ui, label: &str, dot: Option<Color32>, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::click());
    let fill = if active {
        NAV_ACTIVE
    } else if resp.hovered() {
        HOVER
    } else {
        Color32::TRANSPARENT
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(8), fill);
    if active {
        let bar = Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 9.0), Vec2::new(3.0, rect.height() - 18.0));
        p.rect_filled(bar, CornerRadius::same(2), ACCENT);
    }
    let color = if active { TEXT } else { Color32::from_rgb(0xB4, 0xB4, 0xB9) };
    let font = if active { FontId::new(14.0, semi()) } else { FontId::proportional(14.0) };
    p.text(rect.left_center() + Vec2::new(16.0, 0.0), Align2::LEFT_CENTER, label, font, color);
    if let Some(c) = dot {
        p.circle_filled(rect.right_center() - Vec2::new(16.0, 0.0), 5.0, c);
        p.circle_stroke(rect.right_center() - Vec2::new(16.0, 0.0), 5.0, Stroke::new(1.0_f32, LINE2));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn side_link(ui: &mut Ui, title: &str, subtitle: &str, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 48.0), Sense::click());
    let fill = if active {
        NAV_ACTIVE
    } else if resp.hovered() {
        SURFACE
    } else {
        Color32::TRANSPARENT
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), fill);
    let x = rect.left() + 12.0;
    p.text(Pos2::new(x, rect.center().y - 8.0), Align2::LEFT_CENTER, title, FontId::new(13.5, semi()), TEXT);
    p.text(Pos2::new(x, rect.center().y + 9.0), Align2::LEFT_CENTER, subtitle, FontId::proportional(12.0), DIM);
    p.text(rect.right_center() - Vec2::new(14.0, 0.0), Align2::CENTER_CENTER, "›", FontId::proportional(18.0), DIM);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn pill(ui: &mut Ui, text: &str, tone: Tone) {
    let (fg, bg) = match tone {
        Tone::Good => (ACCENT, Color32::from_rgb(0x15, 0x29, 0x1D)),
        Tone::Bad => (RED, Color32::from_rgb(0x2C, 0x17, 0x17)),
        Tone::Warn => (AMBER, Color32::from_rgb(0x2B, 0x24, 0x12)),
        Tone::Neutral => (DIM, SURFACE2),
    };
    Frame::new().fill(bg).corner_radius(CornerRadius::same(99)).inner_margin(Margin::symmetric(9, 3)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (r, _) = ui.allocate_exact_size(Vec2::new(6.0, 14.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 3.0, fg);
            ui.label(RichText::new(text).color(fg).size(12.0));
        });
    });
}

fn chip(ui: &mut Ui, text: &str, active: bool) {
    let (fill, color) = if active { (CHIP_ACTIVE, TEXT) } else { (SURFACE, DIM) };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, if active { CHIP_ACTIVE } else { LINE }))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(12, 5))
        .show(ui, |ui| ui.label(RichText::new(text).color(color).size(13.0)));
}

fn primary_button(ui: &mut Ui, text: &str, width: f32) -> egui::Response {
    let b = egui::Button::new(RichText::new(text).color(BG).family(semi()))
        .fill(Color32::from_rgb(0xFA, 0xFA, 0xFA))
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(width, 34.0));
    ui.add(b).on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn secondary_button(ui: &mut Ui, text: &str) -> egui::Response {
    let b = egui::Button::new(RichText::new(text).color(TEXT))
        .fill(SURFACE2)
        .stroke(Stroke::new(1.0_f32, LINE2))
        .corner_radius(CornerRadius::same(8))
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
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// LED-like color preview with a soft glow.
fn glow_swatch(ui: &mut Ui, c: Color32) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 110.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), Color32::from_rgb(0x12, 0x12, 0x14));
    let bar = Rect::from_center_size(rect.center(), Vec2::new(w * 0.62, 14.0));
    for (grow, alpha) in [(26.0, 0.05), (16.0, 0.08), (8.0, 0.14)] {
        p.rect_filled(bar.expand(grow), CornerRadius::same(30), c.gamma_multiply(alpha));
    }
    p.rect_filled(bar, CornerRadius::same(7), c);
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

fn presets(ui: &mut Ui, color: &mut [u8; 3]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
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
            }
        }
    });
}

/// Warm/cool slider (1..=100, 50 neutral) with a strip showing the white each position gives.
fn tint_slider(ui: &mut Ui, cal: &mut WhiteCal) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Warm").color(DIM).size(12.5));
        ui.spacing_mut().slider_width = (ui.available_width() - 110.0).max(120.0);
        if ui.add(egui::Slider::new(&mut cal.tint, 1..=100).trailing_fill(true)).changed() {
            cal.white = WhiteCal::tint_white(cal.tint);
        }
        ui.label(RichText::new("Cool").color(DIM).size(12.5));
    });
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 8.0), Sense::hover());
    let n = 64;
    for i in 0..n {
        let c = WhiteCal::tint_white(1 + (i * 99 / (n - 1)) as u8);
        let x0 = rect.left() + rect.width() * i as f32 / n as f32;
        let x1 = rect.left() + rect.width() * (i + 1) as f32 / n as f32 + 0.5;
        let seg = Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.bottom()));
        ui.painter().rect_filled(seg, CornerRadius::ZERO, rgb(c));
    }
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
    let segs = 48;
    for i in 0..segs {
        let x0 = bar.left() + bar.width() * i as f32 / segs as f32;
        let x1 = bar.left() + bar.width() * (i + 1) as f32 / segs as f32 + 0.5;
        let c = Color32::from(Hsva::new(i as f32 / segs as f32, 1.0, 1.0, 1.0));
        ui.painter().rect_filled(Rect::from_min_max(Pos2::new(x0, bar.top()), Pos2::new(x1, bar.bottom())), CornerRadius::ZERO, c);
    }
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
    #[test]
    fn hex_roundtrip() {
        assert_eq!(super::parse_hex("#FF8000"), Some([255, 128, 0]));
        assert_eq!(super::parse_hex("zz"), None);
        assert_eq!(super::hex([1, 2, 255]), "#0102FF");
    }

    #[test]
    fn hsv_roundtrip_keeps_color() {
        for c in [[255, 255, 255], [255, 0, 0], [12, 200, 90], [0, 0, 0]] {
            let h = eframe::egui::ecolor::Hsva::from_srgb(c);
            let back = super::hsv_rgb([h.h, h.s, h.v]);
            assert!(back.iter().zip(c).all(|(a, b)| a.abs_diff(b) <= 1), "{c:?} -> {back:?}");
        }
    }
}
