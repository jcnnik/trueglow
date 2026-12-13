use crate::sdk::{Device, TYPE_DRAM, TYPE_GPU, TYPE_MOTHERBOARD};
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
    pub fn load() -> Self {
        // Falls back to the config of the app's old name (FixRGB); save() then writes the new file.
        let read = |p: PathBuf| std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok());
        read(path()).or_else(|| read(path().with_file_name("fixrgb.json"))).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path(), json).map_err(|e| e.to_string())
    }

    /// Colors this config wants on the device, or None if Trueglow does not control it.
    pub fn desired(&self, dev: &Device) -> Option<Vec<[u8; 3]>> {
        match dev.kind {
            TYPE_DRAM if self.ram_enabled => Some(vec![self.ram_white.apply(self.ram_color); dev.led_count]),
            TYPE_GPU if self.gpu_enabled => Some(vec![self.gpu_white.apply(self.gpu_color); dev.led_count]),
            TYPE_MOTHERBOARD if self.board_enabled => {
                let mut out = dev.colors.clone();
                out.resize(dev.led_count, [0; 3]);
                let [r, g, b] = self.board_white.apply(self.board_color);
                let mut start = 0;
                for z in &dev.zones {
                    let end = (start + z.leds as usize).min(out.len());
                    if let Some(zc) = self.board_zones.get(&z.name).filter(|zc| zc.apply) {
                        out[start.min(end)..end].fill(if zc.swap_rg { [g, r, b] } else { [r, g, b] });
                    }
                    start = end;
                }
                Some(out)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::Zone;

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
        };
        let zones = BTreeMap::from([("PCH".into(), ZoneCfg { apply: true, swap_rg: true })]);
        let cfg = Config { board_color: [200, 100, 50], board_zones: zones, ..Config::default() };
        assert_eq!(cfg.desired(&dev).unwrap(), vec![[1, 2, 3], [1, 2, 3], [100, 200, 50]]);
        let off = Config { board_enabled: false, ..cfg };
        assert!(off.desired(&dev).is_none());
    }
}
