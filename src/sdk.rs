//! Minimal OpenRGB SDK client (protocol version 3: index-based device ids, no segments).
//! Format reference: OpenRGB 1.1 NetworkServer.cpp / RGBController.cpp.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const PROTOCOL: u32 = 3;
const PKT_CONTROLLER_COUNT: u32 = 0;
const PKT_CONTROLLER_DATA: u32 = 1;
const PKT_PROTOCOL_VERSION: u32 = 40;
const PKT_SET_CLIENT_NAME: u32 = 50;
const PKT_UPDATE_LEDS: u32 = 1050;
const PKT_SET_CUSTOM_MODE: u32 = 1100;

pub const TYPE_MOTHERBOARD: i32 = 0;
pub const TYPE_DRAM: i32 = 1;
pub const TYPE_GPU: i32 = 2;
const MODE_COLORS_PER_LED: u32 = 1;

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
}

impl Device {
    /// True when the device is not in the mode we drive it in, or shows other colors.
    pub fn differs(&self, want: &[[u8; 3]]) -> bool {
        self.custom_mode.is_some_and(|m| m != self.active_mode) || self.colors != want
    }
}

pub struct Client {
    sock: TcpStream,
}

type Res<T> = Result<T, String>;

impl Client {
    pub fn connect(timeout: Duration) -> Res<Self> {
        let addr: SocketAddr = "127.0.0.1:6742".parse().unwrap();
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

    /// Writes one color per LED, switching to the Direct (or closest) mode first only if needed:
    /// a mode write makes some controllers (ASRock) blank their LEDs briefly.
    /// Updates `dev` to the new state so callers can skip unchanged devices next time.
    pub fn set_leds(&mut self, dev: &mut Device, colors: &[[u8; 3]]) -> Res<()> {
        if colors.len() != dev.led_count {
            return Err(format!("{}: {} colors for {} LEDs", dev.name, colors.len(), dev.led_count));
        }
        if let Some(m) = dev.custom_mode.filter(|&m| m != dev.active_mode) {
            self.send(dev.index, PKT_SET_CUSTOM_MODE, &[])?;
            dev.active_mode = m;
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
    let mut candidates = Vec::new();
    for i in 0..modes as u32 {
        let name = c.str()?;
        c.take(4 * 11)?; // value, flags, speed min/max, brightness min/max, colors min/max, speed, brightness, direction
        if c.u32()? == MODE_COLORS_PER_LED {
            candidates.push((name, i));
        }
        let n = c.u16()? as usize;
        c.take(4 * n)?;
    }
    let custom_mode = ["Direct", "Custom", "Static"]
        .iter()
        .find_map(|w| candidates.iter().find(|(n, _)| n == w).map(|&(_, i)| i));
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
    Ok(Device { index, kind, name, zones, led_count, colors, active_mode, custom_mode })
}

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
        assert!(!d.differs(&[[10, 20, 30], [40, 50, 60]]));
        assert!(d.differs(&[[255; 3], [255; 3]]));
    }
}
