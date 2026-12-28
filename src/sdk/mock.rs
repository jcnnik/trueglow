//! OpenRGB server double with the reference hardware, so tests and the debug GUI never touch real LEDs.
//! For the GUI: `cargo test -- --ignored --nocapture serve_mock`, then start the debug exe with
//! `TRUEGLOW_SDK=127.0.0.1:16742`. The debug exe keeps its own `trueglow.json` in `target\debug`.

use super::*;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// Where `Client::connect` goes in tests; None is an offline server.
pub static SERVER: Mutex<Option<SocketAddr>> = Mutex::new(None);

fn mode(name: &str, flags: u32, speed: (u32, u32), color_mode: u32) -> Mode {
    Mode {
        name: name.into(),
        value: 0,
        flags,
        speed_min: speed.0,
        speed_max: speed.1,
        brightness_min: 0,
        brightness_max: 0,
        colors_min: 0,
        colors_max: 0,
        speed: speed.1,
        brightness: 0,
        direction: 0,
        color_mode,
        colors: vec![],
    }
}

fn device(index: u32, kind: i32, name: &str, zones: &[(&str, u32)], active_mode: u32, custom: u32, modes: Vec<Mode>) -> Device {
    let led_count = zones.iter().map(|z| z.1 as usize).sum();
    Device {
        index,
        kind,
        name: name.into(),
        zones: zones.iter().map(|(n, l)| Zone { name: (*n).into(), leds: *l }).collect(),
        led_count,
        colors: vec![[0; 3]; led_count],
        active_mode,
        custom_mode: Some(custom),
        modes,
    }
}

/// Names, flags and ranges as `dump_live_modes` reads them from the reference hardware.
pub fn reference_devices() -> Vec<Device> {
    let ram = || {
        let s = (4, 0);
        vec![
            mode("Direct", 0x20, (0, 0), 1),
            mode("Off", 0, (0, 0), 0),
            mode("Static", 0x20, (0, 0), 1),
            mode("Breathing", 0xa1, s, 1),
            mode("Flashing", 0x21, s, 1),
            mode("Spectrum Cycle", 0x01, s, 0),
            mode("Rainbow", 0x03, s, 0),
            mode("Chase Fade", 0xa3, s, 1),
            mode("Chase", 0xa3, s, 1),
            mode("Random Flicker", 0x01, s, 0),
        ]
    };
    let mut gpu = vec![
        mode("Off", 0, (0, 0), 0),
        mode("Direct", 0x30, (0, 0), 1),
        mode("Breathing", 0x41, (4900, 10), 2),
        mode("Spectrum Cycle", 0x03, (100, 0), 0),
        mode("Strobe", 0x43, (15, 0), 2),
    ];
    for (i, n) in [(2, 2), (4, 1)] {
        (gpu[i].colors_min, gpu[i].colors_max, gpu[i].colors) = (n, n, vec![[0; 3]; n as usize]);
    }
    let mut board = vec![mode("Off", 0, (0, 0), 0), mode("Static", 0x20, (0, 0), 1)];
    board.extend(["Breathing", "Strobe"].map(|n| mode(n, 0x21, (255, 0), 1)));
    board.extend(["Spectrum Cycle", "Random", "Music", "Wave", "Spring", "Stack", "Cram", "Scan"].map(|n| mode(n, 0x01, (255, 0), 0)));
    board.push(mode("Neon", 0, (0, 0), 0));
    board.extend(["Water", "Rainbow"].map(|n| mode(n, 0x01, (255, 0), 0)));
    board.push(mode("Direct", 0x20, (0, 0), 1));
    let zones = [
        ("RGB LED 1 Header", 1),
        ("Addressable Header 1", 80),
        ("Addressable Header 2", 80),
        ("PCH", 6),
        ("Addressable Header 3/Audio", 80),
    ];
    vec![
        device(0, TYPE_DRAM, "ENE DRAM", &[("DRAM", 8)], 0, 0, ram()),
        device(1, TYPE_DRAM, "ENE DRAM", &[("DRAM", 8)], 0, 0, ram()),
        device(2, TYPE_GPU, "Gainward GeForce RTX 5080 Phoenix", &[("GPU Zone", 1)], 1, 1, gpu),
        device(3, TYPE_MOTHERBOARD, "ASRock B650 Steel Legend WiFi", &zones, 15, 15, board),
    ]
}

fn put_str(v: &mut Vec<u8>, s: &str) {
    v.extend_from_slice(&((s.len() + 1) as u16).to_le_bytes());
    v.extend_from_slice(s.as_bytes());
    v.push(0);
}

fn encode(d: &Device) -> Vec<u8> {
    let mut v = vec![0; 4];
    v.extend_from_slice(&d.kind.to_le_bytes());
    put_str(&mut v, &d.name);
    for _ in 0..5 {
        put_str(&mut v, "");
    }
    v.extend_from_slice(&(d.modes.len() as u16).to_le_bytes());
    v.extend_from_slice(&d.active_mode.to_le_bytes());
    for m in &d.modes {
        m.write(&mut v);
    }
    v.extend_from_slice(&(d.zones.len() as u16).to_le_bytes());
    for z in &d.zones {
        put_str(&mut v, &z.name);
        v.extend_from_slice(&[0; 12]);
        v.extend_from_slice(&z.leds.to_le_bytes());
        v.extend_from_slice(&0u16.to_le_bytes());
    }
    v.extend_from_slice(&(d.led_count as u16).to_le_bytes());
    for _ in 0..d.led_count {
        put_str(&mut v, "");
        v.extend_from_slice(&[0; 4]);
    }
    v.extend_from_slice(&(d.colors.len() as u16).to_le_bytes());
    for c in &d.colors {
        v.extend_from_slice(&[c[0], c[1], c[2], 0]);
    }
    v
}

/// Answers one client until it disconnects. Every write is logged to stdout.
fn serve(mut sock: TcpStream, devs: Arc<Mutex<Vec<Device>>>) -> std::io::Result<()> {
    loop {
        let mut hdr = [0u8; 16];
        sock.read_exact(&mut hdr)?;
        let word = |i: usize| u32::from_le_bytes(hdr[i..i + 4].try_into().unwrap());
        let (dev, id) = (word(4), word(8));
        let mut data = vec![0u8; word(12) as usize];
        sock.read_exact(&mut data)?;
        let mut devs = devs.lock().unwrap();
        let reply = match id {
            PKT_PROTOCOL_VERSION => PROTOCOL.to_le_bytes().to_vec(),
            PKT_CONTROLLER_COUNT => (devs.len() as u32).to_le_bytes().to_vec(),
            PKT_CONTROLLER_DATA => encode(&devs[dev as usize]),
            _ => {
                let mut c = Cursor::new(&data);
                let d = devs.get_mut(dev as usize);
                match (id, d) {
                    (PKT_UPDATE_LEDS, Some(d)) => {
                        c.take(6).unwrap();
                        d.colors = (0..d.led_count).map(|_| c.take(4).unwrap()[..3].try_into().unwrap()).collect();
                        println!("{}: LEDs, last {:?}", d.name, d.colors.last().unwrap());
                    }
                    (PKT_UPDATE_MODE, Some(d)) => {
                        c.take(4).unwrap();
                        let i = c.u32().unwrap();
                        let m = Mode::parse(&mut c).unwrap();
                        println!("{}: mode {} speed {} direction {} colors {:?}", d.name, m.name, m.speed, m.direction, m.colors);
                        // The Gainward card ignores a switch into Direct sent this way.
                        if !(d.kind == TYPE_GPU && m.name == "Direct") {
                            d.active_mode = i;
                            d.modes[i as usize] = m;
                        }
                    }
                    (PKT_SET_CUSTOM_MODE, Some(d)) => {
                        println!("{}: custom mode", d.name);
                        d.active_mode = d.custom_mode.unwrap();
                    }
                    _ => {}
                }
                continue;
            }
        };
        drop(devs);
        let mut out = b"ORGB".to_vec();
        for x in [dev, id, reply.len() as u32] {
            out.extend_from_slice(&x.to_le_bytes());
        }
        out.extend_from_slice(&reply);
        sock.write_all(&out)?;
    }
}

/// Starts the double and returns its address.
pub fn start(addr: &str) -> SocketAddr {
    let listener = TcpListener::bind(addr).unwrap();
    let local = listener.local_addr().unwrap();
    let devs = Arc::new(Mutex::new(reference_devices()));
    std::thread::spawn(move || {
        for sock in listener.incoming().flatten() {
            let devs = devs.clone();
            std::thread::spawn(move || serve(sock, devs));
        }
    });
    local
}

#[test]
#[ignore]
fn serve_mock() {
    let addr = std::env::var("TRUEGLOW_MOCK").unwrap_or("127.0.0.1:16742".into());
    println!("listening on {}", start(&addr));
    loop {
        std::thread::park();
    }
}

/// Every effect on every device, then back to a static color, checked against what the server holds.
#[test]
fn applies_every_effect_and_returns_to_static() {
    use crate::config::{Config, Effect};
    let addr = start("127.0.0.1:0");
    let timeout = Duration::from_secs(2);
    let mut c = Client::connect_to(addr, timeout).unwrap();
    let mut devs = c.devices().unwrap();
    let names: Vec<String> = devs.iter().flat_map(|d| &d.modes).filter(|m| m.is_effect()).map(|m| m.name.clone()).collect();
    for name in names.iter().map(String::as_str).chain([""]) {
        let e = Effect { mode: name.into(), speed: 80, reverse: true };
        let cfg = Config {
            ram_color: [255, 0, 0],
            board_color: [0, 255, 0],
            gpu_color: [0, 0, 255],
            ram_effect: e.clone(),
            board_effect: e.clone(),
            gpu_effect: e,
            ..Config::default()
        };
        for d in &mut devs {
            let want = cfg.desired(d).unwrap();
            c.apply(d, &want).unwrap();
            assert!(!d.differs(&want), "{name:?} on {}: local state", d.name);
        }
        for d in &c.devices().unwrap() {
            assert!(!d.differs(&cfg.desired(d).unwrap()), "{name:?} on {}: server state", d.name);
        }
    }
    // Only the PCH zone (LEDs 161..167) is on by default; the headers stay untouched.
    let board = &c.devices().unwrap()[3];
    assert!(board.colors.iter().enumerate().all(|(i, c)| *c == if (161..167).contains(&i) { [0, 255, 0] } else { [0; 3] }));
}

/// Lights off from a static color and from an effect: controlled LEDs are black, other board zones keep their color.
#[test]
fn dark_turns_controlled_leds_off_and_back_on() {
    use crate::config::{Config, Effect};
    let mut c = Client::connect_to(start("127.0.0.1:0"), Duration::from_secs(2)).unwrap();
    let mut board = c.devices().unwrap().remove(3);
    c.apply(&mut board, &Want::leds(vec![[9; 3]; 247])).unwrap(); // someone else lights the headers
    for effect in ["", "Breathing"] {
        let e = Effect { mode: effect.into(), ..Effect::default() };
        let cfg = Config { ram_effect: e.clone(), board_effect: e.clone(), gpu_effect: e, ..Config::default() };
        for state in [&cfg, &cfg.dark(), &cfg] {
            for d in &mut c.devices().unwrap() {
                let want = state.desired(d).unwrap();
                c.apply(d, &want).unwrap();
            }
            for d in &c.devices().unwrap() {
                assert!(!d.differs(&state.desired(d).unwrap()), "{effect:?} on {}", d.name);
            }
        }
        for d in &mut c.devices().unwrap() {
            c.apply(d, &cfg.dark().desired(d).unwrap()).unwrap();
        }
        for d in &c.devices().unwrap() {
            assert_eq!(Some(d.active_mode), d.custom_mode, "{}", d.name);
            let off = |i: usize| d.kind != TYPE_MOTHERBOARD || (161..167).contains(&i);
            assert!(d.colors.iter().enumerate().all(|(i, c)| *c == if off(i) { [0; 3] } else { [9; 3] }), "{}", d.name);
        }
    }
}
