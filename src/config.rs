use crate::sdk::{Device, Mode, Want, MODE_COLORS_MODE_SPECIFIC, MODE_FLAG_HAS_SPEED, TYPE_DRAM, TYPE_GPU, TYPE_MOTHERBOARD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
#[serde(default)]
pub struct ZoneCfg {
    pub apply: bool,
    pub swap_rg: bool,
}

/// Per-device white point. Every color sent to the device is scaled per channel by `white`,
/// so pure white comes out as `white` and other colors shift the same way.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(default)]
pub struct WhiteCal {
    /// Warm/cool slider position, 1..=100, 50 = neutral. Only sets `white` when moved.
    pub tint: u8,
    pub white: [u8; 3],
}

impl Default for WhiteCal {
    fn default() -> Self {
        WhiteCal { tint: 50, white: [255; 3] }
    }
}

impl WhiteCal {
    /// White point for a slider position: below 50 cuts blue (warmer), above 50 cuts red (cooler).
    pub fn tint_white(tint: u8) -> [u8; 3] {
        let t = ((tint.clamp(1, 100) as f32 - 50.0) / 50.0).clamp(-1.0, 1.0);
        let (r, g, b) = if t < 0.0 { (1.0, 1.0 + 0.30 * t, 1.0 + 0.75 * t) } else { (1.0 - 0.55 * t, 1.0 - 0.15 * t, 1.0) };
        [r, g, b].map(|v: f32| (v * 255.0).round() as u8)
    }

    pub fn apply(&self, c: [u8; 3]) -> [u8; 3] {
        std::array::from_fn(|i| ((c[i] as u32 * self.white[i] as u32 + 127) / 255) as u8)
    }
}

/// Hardware effect of one device type. The controller runs it itself, so nothing stays in the background.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Effect {
    /// OpenRGB mode name such as "Rainbow"; empty means a static color.
    pub mode: String,
    /// 0 slowest to 100 fastest, mapped onto the mode's own speed range.
    pub speed: u8,
    /// Runs the effect in its second direction (right, down or vertical) where it has one.
    pub reverse: bool,
}

impl Default for Effect {
    fn default() -> Self {
        Effect { mode: String::new(), speed: 50, reverse: false }
    }
}

/// Effects that look alike but are named differently per controller. A device without the chosen
/// effect runs the first one of its group that it has, so "Rainbow" still cycles colors on a card
/// that only offers Spectrum Cycle.
const SIMILAR: &[&[&str]] = &[
    &["Rainbow", "Rainbow Wave", "Spectrum Cycle", "Color Cycle"],
    &["Flashing", "Strobe", "Flash"],
    &["Random Flicker", "Random"],
];

/// Whether an effect usually cycles through its own colors, judged by the name alone.
pub fn brings_colors(name: &str) -> bool {
    !name.is_empty() && !["Breathing", "Flashing", "Strobe", "Flash", "Chase", "Chase Fade"].contains(&name)
}

/// Index of the effect `name` among `modes`, or of a similar one (see `SIMILAR`).
pub fn find_effect(modes: &[Mode], name: &str) -> Option<usize> {
    let find = |n: &str| modes.iter().position(|m| m.name == n && m.is_effect());
    if name.is_empty() {
        return None;
    }
    find(name).or_else(|| SIMILAR.iter().find(|g| g.contains(&name))?.iter().find_map(|n| find(n)))
}

/// A saved look: colors, effects and brightness. White balance, zones and switches are about the
/// hardware, so they are not part of it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Scene {
    pub name: String,
    pub ram_color: [u8; 3],
    pub board_color: [u8; 3],
    pub gpu_color: [u8; 3],
    pub ram_effect: Effect,
    pub board_effect: Effect,
    pub gpu_effect: Effect,
    pub brightness: u8,
}

impl Default for Scene {
    fn default() -> Self {
        Scene::solid("", [255; 3], 100)
    }
}

impl Scene {
    fn solid(name: &str, c: [u8; 3], brightness: u8) -> Self {
        let e = Effect::default();
        Scene {
            name: name.into(),
            ram_color: c,
            board_color: c,
            gpu_color: c,
            ram_effect: e.clone(),
            board_effect: e.clone(),
            gpu_effect: e,
            brightness,
        }
    }

    /// Scenes of a new installation. They can be changed and deleted like any other.
    fn starters() -> Vec<Self> {
        let rainbow = Effect { mode: "Rainbow".into(), ..Effect::default() };
        vec![
            Scene::solid("White", [255; 3], 100),
            Scene::solid("Deep blue", [0, 60, 255], 100),
            Scene::solid("Evening", [255, 110, 20], 45),
            Scene {
                ram_effect: rainbow.clone(),
                board_effect: rainbow.clone(),
                gpu_effect: rainbow,
                ..Scene::solid("Rainbow", [255; 3], 100)
            },
        ]
    }

    /// True when both look the same, whatever they are called.
    pub fn same_look(&self, other: &Scene) -> bool {
        // Speed and direction mean nothing without an effect, but the config remembers them.
        let clean = |e: &Effect| if e.mode.is_empty() { Effect::default() } else { e.clone() };
        let look = |s: &Scene| Scene {
            name: String::new(),
            ram_effect: clean(&s.ram_effect),
            board_effect: clean(&s.board_effect),
            gpu_effect: clean(&s.gpu_effect),
            ..s.clone()
        };
        look(self) == look(other)
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct Config {
    pub ram_enabled: bool,
    pub ram_color: [u8; 3],
    pub board_enabled: bool,
    pub board_color: [u8; 3],
    pub gpu_enabled: bool,
    pub gpu_color: [u8; 3],
    pub ram_white: WhiteCal,
    pub board_white: WhiteCal,
    pub gpu_white: WhiteCal,
    pub ram_effect: Effect,
    pub board_effect: Effect,
    pub gpu_effect: Effect,
    /// 10 to 100, for every color Trueglow sends. Effects with their own colors ignore it.
    pub brightness: u8,
    pub scenes: Vec<Scene>,
    /// Draws the case view as a dual-chamber case (fans at the bottom, no power supply cover).
    pub dual_chamber: bool,
    /// Board zones by OpenRGB zone name; zones not listed are left as they are.
    pub board_zones: BTreeMap<String, ZoneCfg>,
    /// How long the autostart run keeps watching and re-applies if something overwrites the colors.
    pub guard_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            ram_enabled: true,
            ram_color: [255, 255, 255],
            board_enabled: true,
            board_color: [255, 255, 255],
            gpu_enabled: true,
            gpu_color: [255, 255, 255],
            ram_white: WhiteCal::default(),
            board_white: WhiteCal::default(),
            gpu_white: WhiteCal::default(),
            ram_effect: Effect::default(),
            board_effect: Effect::default(),
            gpu_effect: Effect::default(),
            brightness: 100,
            scenes: Scene::starters(),
            dual_chamber: false,
            board_zones: BTreeMap::from([("PCH".into(), ZoneCfg { apply: true, swap_rg: false })]),
            guard_secs: 90,
        }
    }
}

/// Config lives next to the exe, so the SYSTEM autostart task and the GUI read the same file.
pub fn path() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("trueglow.json")
}

impl Config {
    /// The saved config, or None when there is no file or it does not parse (for example half written).
    pub fn read() -> Option<Self> {
        std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok())
    }

    pub fn load() -> Self {
        // Falls back to the config of the app's old name (FixRGB); save() then writes the new file.
        let read = |p: PathBuf| std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok());
        read(path()).or_else(|| read(path().with_file_name("fixrgb.json"))).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path(), json).map_err(|e| e.to_string())
    }

    /// The current look as a scene.
    pub fn scene(&self, name: &str) -> Scene {
        Scene {
            name: name.into(),
            ram_color: self.ram_color,
            board_color: self.board_color,
            gpu_color: self.gpu_color,
            ram_effect: self.ram_effect.clone(),
            board_effect: self.board_effect.clone(),
            gpu_effect: self.gpu_effect.clone(),
            brightness: self.brightness,
        }
    }

    pub fn apply_scene(&mut self, s: &Scene) {
        (self.ram_color, self.board_color, self.gpu_color) = (s.ram_color, s.board_color, s.gpu_color);
        self.ram_effect = s.ram_effect.clone();
        self.board_effect = s.board_effect.clone();
        self.gpu_effect = s.gpu_effect.clone();
        self.brightness = s.brightness;
    }

    /// Dims a color. The eye sees LED power roughly as its square root, so 50 % brightness is 25 % power.
    /// Channels that are on never drop to zero, which would shift the hue.
    fn dim(&self, c: [u8; 3]) -> [u8; 3] {
        let b = self.brightness.clamp(10, 100) as f32 / 100.0;
        c.map(|v| if v == 0 { 0 } else { ((v as f32 * b * b).round() as u8).max(1) })
    }

    /// What this config wants on the device, or None if Trueglow does not control it.
    /// An effect the device does not offer falls back to the static color.
    pub fn desired(&self, dev: &Device) -> Option<Want> {
        let (effect, color) = match dev.kind {
            TYPE_DRAM if self.ram_enabled => (&self.ram_effect, self.ram_white.apply(self.ram_color)),
            TYPE_GPU if self.gpu_enabled => (&self.gpu_effect, self.gpu_white.apply(self.gpu_color)),
            TYPE_MOTHERBOARD if self.board_enabled => (&self.board_effect, self.board_white.apply(self.board_color)),
            _ => return None,
        };
        let color = self.dim(color);
        if let Some(i) = find_effect(&dev.modes, &effect.mode) {
            let mut m = dev.modes[i].clone();
            if m.flags & MODE_FLAG_HAS_SPEED != 0 {
                // Lerp in i64: some controllers list speed_min above speed_max.
                let (a, b) = (m.speed_min as i64, m.speed_max as i64);
                m.speed = (a + (b - a) * effect.speed.min(100) as i64 / 100) as u32;
            }
            if let Some(d) = m.directions() {
                m.direction = d[effect.reverse as usize].0;
            }
            if m.mode_color() {
                m.color_mode = MODE_COLORS_MODE_SPECIFIC;
                let n = (m.colors.len() as u32).max(m.colors_min).clamp(1, m.colors_max);
                m.colors = vec![color; n as usize];
            }
            let leds = m.per_led_color().then(|| self.static_leds(dev, color));
            return Some(Want { mode: Some((i as u32, m)), leds });
        }
        Some(Want::leds(self.static_leds(dev, color)))
    }

    /// The same devices and zones, but dark: what `--off` sends when Windows shuts down.
    pub fn dark(&self) -> Self {
        Config {
            ram_color: [0; 3],
            board_color: [0; 3],
            gpu_color: [0; 3],
            ram_effect: Effect::default(),
            board_effect: Effect::default(),
            gpu_effect: Effect::default(),
            ..self.clone()
        }
    }

    fn static_leds(&self, dev: &Device, color: [u8; 3]) -> Vec<[u8; 3]> {
        match dev.kind {
            TYPE_MOTHERBOARD => {
                let mut out = dev.colors.clone();
                out.resize(dev.led_count, [0; 3]);
                let [r, g, b] = color;
                let mut start = 0;
                for z in &dev.zones {
                    let end = (start + z.leds as usize).min(out.len());
                    if let Some(zc) = self.board_zones.get(&z.name).filter(|zc| zc.apply) {
                        out[start.min(end)..end].fill(if zc.swap_rg { [g, r, b] } else { [r, g, b] });
                    }
                    start = end;
                }
                out
            }
            _ => vec![color; dev.led_count],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::{Zone, MODE_FLAG_HAS_MODE_SPECIFIC_COLOR};

    #[test]
    fn white_calibration() {
        assert_eq!(WhiteCal::tint_white(50), [255, 255, 255]);
        let warm = WhiteCal::tint_white(1);
        let cool = WhiteCal::tint_white(100);
        assert!(warm[0] == 255 && warm[2] < 80, "{warm:?}");
        assert!(cool[2] == 255 && cool[0] < 130, "{cool:?}");
        let cal = WhiteCal { tint: 50, white: [255, 200, 100] };
        assert_eq!(cal.apply([255, 255, 255]), [255, 200, 100]);
        assert_eq!(cal.apply([0, 128, 255]), [0, 100, 100]);
        assert_eq!(WhiteCal::default().apply([12, 34, 56]), [12, 34, 56]);
    }

    #[test]
    fn board_swaps_only_selected_zone() {
        let dev = Device {
            index: 0,
            kind: TYPE_MOTHERBOARD,
            name: "Board".into(),
            zones: vec![Zone { name: "Header".into(), leds: 2 }, Zone { name: "PCH".into(), leds: 1 }],
            led_count: 3,
            colors: vec![[1, 2, 3]; 3],
            active_mode: 0,
            custom_mode: Some(0),
            modes: vec![],
        };
        let zones = BTreeMap::from([("PCH".into(), ZoneCfg { apply: true, swap_rg: true })]);
        let cfg = Config { board_color: [200, 100, 50], board_zones: zones, ..Config::default() };
        assert_eq!(cfg.desired(&dev).unwrap(), Want::leds(vec![[1, 2, 3], [1, 2, 3], [100, 200, 50]]));
        let off = Config { board_enabled: false, ..cfg };
        assert!(off.desired(&dev).is_none());
    }

    #[test]
    fn effect_sets_speed_and_color() {
        let breathing = Mode {
            name: "Breathing".into(),
            value: 2,
            flags: MODE_FLAG_HAS_SPEED | 1 << 2 | /* up/down */ MODE_FLAG_HAS_MODE_SPECIFIC_COLOR,
            speed_min: 4,
            speed_max: 0, // inverted range, as some controllers report it
            brightness_min: 0,
            brightness_max: 0,
            colors_min: 1,
            colors_max: 1,
            speed: 2,
            brightness: 0,
            direction: 0,
            color_mode: 3,
            colors: vec![],
        };
        let dev = Device {
            index: 0,
            kind: TYPE_DRAM,
            name: "RAM".into(),
            zones: vec![],
            led_count: 2,
            colors: vec![[0; 3]; 2],
            active_mode: 0,
            custom_mode: None,
            modes: vec![breathing],
        };
        let mut cfg = Config { ram_color: [255, 0, 0], ..Config::default() };
        cfg.ram_effect = Effect { mode: "Breathing".into(), speed: 100, reverse: true };
        let Some(Want { mode: Some((0, m)), leds: None }) = cfg.desired(&dev) else { panic!("expected the effect") };
        assert_eq!((m.speed, m.direction, m.color_mode, m.colors), (0, 3, MODE_COLORS_MODE_SPECIFIC, vec![[255, 0, 0]])); // 3 = down
        cfg.ram_effect.mode = "Missing".into();
        assert_eq!(cfg.desired(&dev), Some(Want::leds(vec![[255, 0, 0]; 2])));
    }

    #[test]
    fn scenes_and_brightness() {
        let mut cfg = Config { ram_color: [255, 128, 1], brightness: 50, ..Config::default() };
        cfg.board_white.white = [255, 200, 100];
        assert_eq!(cfg.dim(cfg.ram_color), [64, 32, 1]);
        let mine = cfg.scene("Mine");
        let blue = cfg.scenes.iter().find(|s| s.name == "Deep blue").unwrap().clone();
        cfg.apply_scene(&blue);
        assert!(cfg.scene("x").same_look(&blue) && !blue.same_look(&mine));
        assert_eq!(cfg.board_white.white, [255, 200, 100], "a scene leaves the white balance alone");
        cfg.gpu_effect.speed = 100;
        assert!(cfg.scene("x").same_look(&blue), "the speed of an effect that is off does not count");
        cfg.apply_scene(&mine);
        assert_eq!((cfg.ram_color, cfg.brightness), ([255, 128, 1], 50));
        // Files from before 1.2 have no scenes and no brightness.
        let old: Config = serde_json::from_str(r#"{"ram_color":[1,2,3]}"#).unwrap();
        assert_eq!((old.brightness, old.scenes.len()), (100, 4));
    }

    #[test]
    fn similar_effects() {
        let mode = |name: &str| Mode {
            name: name.into(),
            value: 0,
            flags: 0,
            speed_min: 0,
            speed_max: 0,
            brightness_min: 0,
            brightness_max: 0,
            colors_min: 0,
            colors_max: 0,
            speed: 0,
            brightness: 0,
            direction: 0,
            color_mode: 0,
            colors: vec![],
        };
        let gpu = [mode("Direct"), mode("Breathing"), mode("Spectrum Cycle"), mode("Strobe")];
        assert_eq!(find_effect(&gpu, "Breathing"), Some(1));
        assert!(brings_colors("Rainbow") && !brings_colors("Breathing") && !brings_colors(""));
        assert_eq!(find_effect(&gpu, "Rainbow"), Some(2));
        assert_eq!(find_effect(&gpu, "Flashing"), Some(3));
        assert_eq!(find_effect(&gpu, "Chase"), None);
        assert_eq!(find_effect(&gpu, "Direct"), None);
        assert_eq!(find_effect(&gpu, ""), None);
        let ram = [mode("Spectrum Cycle"), mode("Rainbow")];
        assert_eq!(find_effect(&ram, "Rainbow"), Some(1)); // the exact name wins over a similar one
    }
}
