//! Minimal OpenRGB SDK client (protocol version 3: index-based device ids, no segments).
//! Format reference: OpenRGB 1.1 NetworkServer.cpp / RGBController.cpp.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const SERVER: &str = "127.0.0.1:6742";
const PROTOCOL: u32 = 3;
const PKT_CONTROLLER_COUNT: u32 = 0;
const PKT_CONTROLLER_DATA: u32 = 1;
const PKT_PROTOCOL_VERSION: u32 = 40;
const PKT_SET_CLIENT_NAME: u32 = 50;
const PKT_UPDATE_LEDS: u32 = 1050;
const PKT_SET_CUSTOM_MODE: u32 = 1100;
const PKT_UPDATE_MODE: u32 = 1101;

pub const TYPE_MOTHERBOARD: i32 = 0;
pub const TYPE_DRAM: i32 = 1;
pub const TYPE_GPU: i32 = 2;
pub const MODE_FLAG_HAS_SPEED: u32 = 1 << 0;
const MODE_FLAG_HAS_DIRECTION_LR: u32 = 1 << 1;
const MODE_FLAG_HAS_DIRECTION_UD: u32 = 1 << 2;
const MODE_FLAG_HAS_DIRECTION_HV: u32 = 1 << 3;
pub const MODE_FLAG_HAS_PER_LED_COLOR: u32 = 1 << 5;
pub const MODE_FLAG_HAS_MODE_SPECIFIC_COLOR: u32 = 1 << 6;
const MODE_COLORS_PER_LED: u32 = 1;
pub const MODE_COLORS_MODE_SPECIFIC: u32 = 2;

/// One OpenRGB mode (hardware effect) as the server describes it, protocol version 3 layout.
#[derive(Debug, Clone, PartialEq)]
pub struct Mode {
    pub name: String,
    pub value: u32,
    pub flags: u32,
    pub speed_min: u32,
    pub speed_max: u32,
    pub brightness_min: u32,
    pub brightness_max: u32,
    pub colors_min: u32,
    pub colors_max: u32,
    pub speed: u32,
    pub brightness: u32,
    pub direction: u32,
    pub color_mode: u32,
    pub colors: Vec<[u8; 3]>,
}

impl Mode {
    fn parse(c: &mut Cursor) -> Res<Mode> {
        let name = c.str()?;
        let mut v = [0u32; 12];
        for x in &mut v {
            *x = c.u32()?;
        }
        let mut colors = Vec::new();
        for _ in 0..c.u16()? {
            let b = c.take(4)?;
            colors.push([b[0], b[1], b[2]]);
        }
        let [value, flags, speed_min, speed_max, brightness_min, brightness_max, colors_min, colors_max, speed, brightness, direction, color_mode] = v;
        Ok(Mode { name, value, flags, speed_min, speed_max, brightness_min, brightness_max, colors_min, colors_max, speed, brightness, direction, color_mode, colors })
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&((self.name.len() + 1) as u16).to_le_bytes());
        out.extend_from_slice(self.name.as_bytes());
        out.push(0);
        for x in [
            self.value, self.flags, self.speed_min, self.speed_max, self.brightness_min, self.brightness_max,
            self.colors_min, self.colors_max, self.speed, self.brightness, self.direction, self.color_mode,
        ] {
            out.extend_from_slice(&x.to_le_bytes());
        }
        out.extend_from_slice(&(self.colors.len() as u16).to_le_bytes());
        for c in &self.colors {
            out.extend_from_slice(&[c[0], c[1], c[2], 0]);
        }
    }

    /// Static-color modes are what a plain color uses, and Off is the same as black, so neither counts as an effect.
    pub fn is_effect(&self) -> bool {
        !["Direct", "Custom", "Static", "Off"].contains(&self.name.as_str())
    }

    /// The effect takes its color from the LED colors (ENE memory, ASRock boards).
    pub fn per_led_color(&self) -> bool {
        self.flags & MODE_FLAG_HAS_PER_LED_COLOR != 0 && self.color_mode == MODE_COLORS_PER_LED
    }

    /// The effect has its own color slots (Gainward graphics cards).
    pub fn mode_color(&self) -> bool {
        self.flags & MODE_FLAG_HAS_MODE_SPECIFIC_COLOR != 0 && self.colors_max >= 1
    }

    /// The two directions the effect can run in, as OpenRGB direction values with labels.
    pub fn directions(&self) -> Option<[(u32, &'static str); 2]> {
        [
            (MODE_FLAG_HAS_DIRECTION_LR, [(0, "Left"), (1, "Right")]),
            (MODE_FLAG_HAS_DIRECTION_UD, [(2, "Up"), (3, "Down")]),
            (MODE_FLAG_HAS_DIRECTION_HV, [(4, "Horizontal"), (5, "Vertical")]),
        ]
        .into_iter()
        .find(|(f, _)| self.flags & f != 0)
        .map(|(_, d)| d)
    }

    /// True when the effect can show a color of the user's choice.
    pub fn takes_color(&self) -> bool {
        self.per_led_color() || self.mode_color()
    }
}

/// What Trueglow wants a device to show. Without `mode`, `leds` is a static color in the Direct mode;
/// with it, the device runs that hardware effect (index and settings), colored by `leds` if it uses LED colors.
#[derive(Debug, Clone, PartialEq)]
pub struct Want {
    pub mode: Option<(u32, Mode)>,
    pub leds: Option<Vec<[u8; 3]>>,
}

impl Want {
    pub fn leds(colors: Vec<[u8; 3]>) -> Self {
        Want { mode: None, leds: Some(colors) }
    }
}

#[derive(Debug, Clone)]
pub struct Zone {
    pub name: String,
    pub leds: u32,
}

#[derive(Debug, Clone)]
pub struct Device {
    pub index: u32,
    pub kind: i32,
    pub name: String,
    pub zones: Vec<Zone>,
    pub led_count: usize,
    /// Current LED colors as the server reports them (OpenRGB stores the raw values it sent).
    pub colors: Vec<[u8; 3]>,
    pub active_mode: u32,
    /// Mode the server switches to on SetCustomMode, if the device has one.
    pub custom_mode: Option<u32>,
    pub modes: Vec<Mode>,
}

impl Device {
    /// True when the device is not in the mode we drive it in, or shows other colors or effect settings.
    pub fn differs(&self, want: &Want) -> bool {
        self.mode_differs(want) || want.leds.as_ref().is_some_and(|c| self.colors != *c)
    }

    fn mode_differs(&self, want: &Want) -> bool {
        match &want.mode {
            None => self.custom_mode.is_some_and(|m| m != self.active_mode),
            Some((i, m)) => self.active_mode != *i || self.modes.get(*i as usize) != Some(m),
        }
    }
}

pub struct Client {
    sock: TcpStream,
}

type Res<T> = Result<T, String>;

impl Client {
    pub fn connect(timeout: Duration) -> Res<Self> {
        Self::connect_to(Self::server()?, timeout)
    }

    /// Debug builds can be pointed at the server double (sdk/mock.rs), so testing never changes real LEDs.
    #[cfg(not(test))]
    fn server() -> Res<SocketAddr> {
        let test = std::env::var("TRUEGLOW_SDK").ok().filter(|_| cfg!(debug_assertions));
        test.as_deref().unwrap_or(SERVER).parse().map_err(|_| "TRUEGLOW_SDK is not an address".into())
    }

    /// Tests only ever reach the server double they started.
    #[cfg(test)]
    fn server() -> Res<SocketAddr> {
        mock::SERVER.lock().unwrap().ok_or("offline".into())
    }

    fn connect_to(addr: SocketAddr, timeout: Duration) -> Res<Self> {
        let sock = TcpStream::connect_timeout(&addr, timeout).map_err(|e| e.to_string())?;
        sock.set_read_timeout(Some(Duration::from_secs(3))).ok();
        sock.set_nodelay(true).ok();
        let mut c = Client { sock };
        c.send(0, PKT_PROTOCOL_VERSION, &PROTOCOL.to_le_bytes())?;
        c.recv(PKT_PROTOCOL_VERSION, 0)?;
        c.send(0, PKT_SET_CLIENT_NAME, b"Trueglow\0")?;
        Ok(c)
    }

    fn send(&mut self, dev: u32, id: u32, data: &[u8]) -> Res<()> {
        let mut buf = Vec::with_capacity(16 + data.len());
        buf.extend_from_slice(b"ORGB");
        buf.extend_from_slice(&dev.to_le_bytes());
        buf.extend_from_slice(&id.to_le_bytes());
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(data);
        self.sock.write_all(&buf).map_err(|e| e.to_string())
    }

    /// Reads packets until one with the wanted id and device arrives; others (server name, notifications) are dropped.
    fn recv(&mut self, want_id: u32, want_dev: u32) -> Res<Vec<u8>> {
        loop {
            let mut hdr = [0u8; 16];
            self.sock.read_exact(&mut hdr).map_err(|e| e.to_string())?;
            if &hdr[0..4] != b"ORGB" {
                return Err("bad magic from server".into());
            }
            let dev = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
            let id = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
            let size = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
            if size > 8 * 1024 * 1024 {
                return Err("packet too large".into());
            }
            let mut data = vec![0u8; size];
            self.sock.read_exact(&mut data).map_err(|e| e.to_string())?;
            if id == want_id && dev == want_dev {
                return Ok(data);
            }
        }
    }

    pub fn devices(&mut self) -> Res<Vec<Device>> {
        self.send(0, PKT_CONTROLLER_COUNT, &[])?;
        let d = self.recv(PKT_CONTROLLER_COUNT, 0)?;
        let count = Cursor::new(&d).u32()?;
        let mut out = Vec::new();
        for i in 0..count {
            self.send(i, PKT_CONTROLLER_DATA, &PROTOCOL.to_le_bytes())?;
            let d = self.recv(PKT_CONTROLLER_DATA, i)?;
            out.push(parse_device(i, &d)?);
        }
        Ok(out)
    }

    /// Brings the device to `want`, writing only what differs: a mode write makes some controllers
    /// (ASRock) blank their LEDs briefly, so an unchanged mode is never sent again.
    pub fn apply(&mut self, dev: &mut Device, want: &Want) -> Res<()> {
        let switch = dev.mode_differs(want);
        if switch {
            // SETCUSTOMMODE only changes the server's active mode without touching the hardware,
            // so the device kept running the old effect. UPDATEMODE with the custom mode switches it for real.
            let mode = match &want.mode {
                Some((i, m)) => Some((*i, m.clone())),
                None => dev.custom_mode.and_then(|i| Some((i, dev.modes.get(i as usize)?.clone()))),
            };
            if let Some((i, m)) = mode {
                self.set_mode(dev, i, &m)?;
                // The Gainward card ignores UPDATEMODE into Direct; SETCUSTOMMODE switches it (and the server's active mode).
                if want.mode.is_none() {
                    self.send(dev.index, PKT_SET_CUSTOM_MODE, &[])?;
                }
            }
        }
        // After a mode switch the device may not show the stored colors yet, so they are always sent again.
        match &want.leds {
            Some(c) if switch || dev.colors != *c => self.write_leds(dev, c),
            _ => Ok(()),
        }
    }

    /// Switches the device to a hardware effect with the given settings (UPDATEMODE, not saved to flash).
    pub fn set_mode(&mut self, dev: &mut Device, idx: u32, mode: &Mode) -> Res<()> {
        if idx as usize >= dev.modes.len() {
            return Err(format!("{}: no mode {idx}", dev.name));
        }
        let mut body = idx.to_le_bytes().to_vec();
        mode.write(&mut body);
        let mut data = ((body.len() + 4) as u32).to_le_bytes().to_vec();
        data.extend_from_slice(&body);
        self.send(dev.index, PKT_UPDATE_MODE, &data)?;
        dev.active_mode = idx;
        dev.modes[idx as usize] = mode.clone();
        Ok(())
    }

    /// Writes one color per LED in the current mode.
    /// Updates `dev` to the new state so callers can skip unchanged devices next time.
    fn write_leds(&mut self, dev: &mut Device, colors: &[[u8; 3]]) -> Res<()> {
        if colors.len() != dev.led_count {
            return Err(format!("{}: {} colors for {} LEDs", dev.name, colors.len(), dev.led_count));
        }
        let size = 4 + 2 + 4 * colors.len();
        let mut data = Vec::with_capacity(size);
        data.extend_from_slice(&(size as u32).to_le_bytes());
        data.extend_from_slice(&(colors.len() as u16).to_le_bytes());
        for c in colors {
            data.extend_from_slice(&[c[0], c[1], c[2], 0]);
        }
        self.send(dev.index, PKT_UPDATE_LEDS, &data)?;
        dev.colors = colors.to_vec();
        Ok(())
    }
}

struct Cursor<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Cursor<'a> {
    fn new(d: &'a [u8]) -> Self {
        Cursor { d, p: 0 }
    }
    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let s = self.d.get(self.p..self.p + n).ok_or("controller data truncated")?;
        self.p += n;
        Ok(s)
    }
    fn u16(&mut self) -> Res<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Res<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn str(&mut self) -> Res<String> {
        let n = self.u16()? as usize;
        let s = self.take(n)?;
        Ok(String::from_utf8_lossy(s.strip_suffix(&[0]).unwrap_or(s)).into_owned())
    }
}

fn parse_device(index: u32, d: &[u8]) -> Res<Device> {
    let mut c = Cursor::new(d);
    c.u32()?; // data size
    let kind = c.u32()? as i32;
    let name = c.str()?;
    for _ in 0..5 {
        c.str()?; // vendor, description, version, serial, location
    }
    let modes = c.u16()?;
    let active_mode = c.u32()?;
    // Mirrors RGBController::SetCustomMode: first of Direct/Custom/Static with per-LED colors.
    let modes = (0..modes).map(|_| Mode::parse(&mut c)).collect::<Res<Vec<_>>>()?;
    let custom_mode = ["Direct", "Custom", "Static"].iter().find_map(|w| {
        modes.iter().position(|m| m.name == *w && m.color_mode == MODE_COLORS_PER_LED).map(|i| i as u32)
    });
    let mut zones = Vec::new();
    for _ in 0..c.u16()? {
        let name = c.str()?;
        c.take(4 * 3)?; // type, leds min, leds max
        let leds = c.u32()?;
        let matrix = c.u16()? as usize;
        c.take(matrix)?;
        zones.push(Zone { name, leds });
    }
    let led_count = c.u16()? as usize;
    for _ in 0..led_count {
        c.str()?;
        c.u32()?;
    }
    let mut colors = Vec::new();
    for _ in 0..c.u16()? {
        let b = c.take(4)?;
        colors.push([b[0], b[1], b[2]]);
    }
    Ok(Device { index, kind, name, zones, led_count, colors, active_mode, custom_mode, modes })
}

#[cfg(test)]
pub mod mock;

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &mut Vec<u8>, x: &str) {
        v.extend_from_slice(&((x.len() + 1) as u16).to_le_bytes());
        v.extend_from_slice(x.as_bytes());
        v.push(0);
    }

    #[test]
    fn parses_v3_device() {
        let mut v = vec![0, 0, 0, 0];
        v.extend_from_slice(&TYPE_DRAM.to_le_bytes());
        for x in ["RAM", "ENE", "d", "v", "s", "l"] {
            s(&mut v, x);
        }
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        s(&mut v, "Direct");
        v.extend_from_slice(&[0u8; 44]);
        v.extend_from_slice(&MODE_COLORS_PER_LED.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&[1, 2, 3, 0]);
        v.extend_from_slice(&1u16.to_le_bytes());
        s(&mut v, "DRAM");
        v.extend_from_slice(&[0u8; 12]);
        v.extend_from_slice(&2u32.to_le_bytes());
        v.extend_from_slice(&0u16.to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        for x in ["L0", "L1"] {
            s(&mut v, x);
            v.extend_from_slice(&0u32.to_le_bytes());
        }
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);
        let d = parse_device(4, &v).unwrap();
        assert_eq!((d.index, d.kind, d.name.as_str(), d.led_count), (4, TYPE_DRAM, "RAM", 2));
        assert_eq!((d.zones[0].name.as_str(), d.zones[0].leds), ("DRAM", 2));
        assert_eq!(d.colors, vec![[10, 20, 30], [40, 50, 60]]);
        assert_eq!((d.active_mode, d.custom_mode), (0, Some(0)));
        assert!(!d.differs(&Want::leds(vec![[10, 20, 30], [40, 50, 60]])));
        assert!(d.differs(&Want::leds(vec![[255; 3], [255; 3]])));
        assert_eq!(d.modes[0].colors, vec![[1, 2, 3]]);
        let mut back = Vec::new();
        d.modes[0].write(&mut back);
        assert_eq!(Mode::parse(&mut Cursor::new(&back)).unwrap(), d.modes[0]);
        let effect = |m: Mode| Want { mode: Some((0, m)), leds: None };
        assert!(!d.differs(&effect(d.modes[0].clone())));
        assert!(d.differs(&effect(Mode { speed: 9, ..d.modes[0].clone() })));
    }

    /// Lists the modes of the real devices. Read-only. Run with `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn dump_live_modes() {
        let mut c = Client::connect_to(SERVER.parse().unwrap(), Duration::from_millis(500)).unwrap();
        for d in c.devices().unwrap() {
            println!("{} (type {}, active {}) zones {:?}", d.name, d.kind, d.active_mode, d.zones);
            for (i, m) in d.modes.iter().enumerate() {
                println!("  {i}: {:<20} flags {:#06x} speed {}..{}={} colors {}..{} cm {} {:?}",
                    m.name, m.flags, m.speed_min, m.speed_max, m.speed, m.colors_min, m.colors_max, m.color_mode, m.colors);
            }
        }
    }
}
