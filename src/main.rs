#![windows_subsystem = "windows"]

mod config;
mod gui;
mod logo;
mod sdk;
mod sys;
mod update;

use std::collections::HashMap;
use std::time::{Duration, Instant};

fn main() {
    if std::env::args().any(|a| a == "--apply") {
        run_apply();
    } else if std::env::args().any(|a| a == "--off") {
        run_off();
    } else if std::env::args().any(|a| a == "--locked") {
        run_locked();
    } else if let Some(name) = std::env::args().skip_while(|a| a != "--scene").nth(1) {
        std::process::exit(run_scene(&name));
    } else if let Err(e) = gui::run() {
        eprintln!("{e}");
    }
}

/// Headless autostart run: wait for the OpenRGB service, set the colors, then keep watching for
/// `guard_secs` and re-apply whenever something (service profile, L-Connect, resume) overwrites them.
fn run_apply() {
    let mut cfg = config::Config::load();
    let start = Instant::now();
    let log_path = config::path().with_file_name("trueglow.log");
    let mut log = String::new();
    let mut note = |msg: String| {
        log.push_str(&format!("[{:>6} ms] {msg}\n", start.elapsed().as_millis()));
        let _ = std::fs::write(&log_path, &log);
    };
    note("start".into());

    let mut client: Option<sdk::Client> = None;
    let mut last_apply: Option<Instant> = None;
    let mut applies: HashMap<u32, u32> = HashMap::new();
    loop {
        if sys::Dark::Shutdown.active() || sys::Dark::Locked.active() {
            note("LEDs have to stay off: Windows is shutting down or locked".into());
            break; // the guard would turn the LEDs back on
        }
        let quiet = match last_apply {
            Some(t) => t.elapsed() > Duration::from_secs(15),
            None => client.is_some(), // connected and nothing ever needed fixing
        };
        if (start.elapsed() > Duration::from_secs(cfg.guard_secs) && quiet) || start.elapsed() > Duration::from_secs(300) {
            break;
        }
        // Follow changes made in the GUI meanwhile, or the guard reverts them. A half-written file does not parse and is skipped.
        if let Some(fresh) = config::Config::read() {
            if fresh != cfg {
                note("config changed".into());
                cfg = fresh;
                applies.clear();
            }
        }
        let Some(c) = client.as_mut() else {
            match sdk::Client::connect(Duration::from_millis(500)) {
                Ok(c) => {
                    note("connected to OpenRGB".into());
                    client = Some(c);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(250)),
            }
            continue;
        };
        let result = c.devices().and_then(|mut devs| {
            for d in &mut devs {
                let Some(want) = cfg.desired(d) else { continue };
                let n = applies.entry(d.index).or_default();
                // Cap re-applies so a device that never reports our colors back is not rewritten forever.
                if d.differs(&want) && *n < 20 {
                    c.apply(d, &want)?;
                    *n += 1;
                    last_apply = Some(Instant::now());
                    note(format!("applied: {} (#{})", d.name, n));
                }
            }
            Ok(())
        });
        if let Err(e) = result {
            note(format!("connection lost: {e}"));
            client = None;
        }
        std::thread::sleep(Duration::from_millis(if last_apply.is_some() { 400 } else { 150 }));
    }
    note("done".into());
}

/// `--scene NAME` for shortcuts, macro keys and scripts: switches to a saved scene and exits.
/// The exit code is 0 on success, 1 for an unknown name and 2 if OpenRGB cannot be reached.
fn run_scene(name: &str) -> i32 {
    let mut cfg = config::Config::load();
    let Some(scene) = cfg.scenes.iter().find(|s| s.name.eq_ignore_ascii_case(name)).cloned() else { return 1 };
    cfg.apply_scene(&scene);
    let _ = cfg.save(); // an open window and a running autostart guard follow the file
    match sdk::Client::connect(Duration::from_secs(2)).and_then(|mut c| {
        apply_all(&mut c, &cfg, |_| true)?;
        c.devices() // the answer proves that the server has read everything before the connection closes
    }) {
        Ok(_) => 0,
        Err(_) => 2,
    }
}

/// How long `--off` keeps the LEDs dark before it assumes that the shutdown was canceled.
const OFF_HOLD: Duration = Duration::from_secs(120);

/// Headless shutdown run: turn the LEDs off and keep them off until Windows ends this process.
fn run_off() {
    let start = Instant::now();
    run_dark(sys::Dark::Shutdown, "trueglow-off.log", move || start.elapsed() < OFF_HOLD);
}

/// Headless run while the PC is locked: LEDs off until someone unlocks it.
fn run_locked() {
    run_dark(sys::Dark::Locked, "trueglow-locked.log", || !sys::unlocked());
}

/// Keeps the LEDs off while `hold` says so, then brings the colors back.
fn run_dark(why: sys::Dark, log_name: &str, hold: impl Fn() -> bool) {
    let start = Instant::now();
    let log_path = config::path().with_file_name(log_name);
    let mut log = String::new();
    let mut note = |msg: String| {
        log.push_str(&format!("[{:>6} ms] {msg}\n", start.elapsed().as_millis()));
        let _ = std::fs::write(&log_path, &log);
    };
    note("start".into());
    let guard = why.announce(); // stops an autostart run that still guards the colors
    hold_dark(&config::Config::load(), hold, &mut note);
    drop(guard);
    // The LEDs stay off if the PC is shutting down while locked, or if a canceled shutdown leaves it locked.
    if [sys::Dark::Shutdown, sys::Dark::Locked].iter().any(|d| d.active()) {
        note("done, LEDs stay off for another reason".into());
        return;
    }
    // Read again: the look may have changed in the meantime.
    let cfg = config::Config::load();
    let restored = sdk::Client::connect(Duration::from_millis(500)).and_then(|mut c| {
        apply_all(&mut c, &cfg, |_| true)?;
        c.devices()
    });
    note(match restored {
        Ok(_) => "colors restored".into(),
        Err(e) => format!("colors not restored: {e}"),
    });
}

/// Sends black to every device Trueglow controls and repeats it when something overwrites it.
fn hold_dark(cfg: &config::Config, hold: impl Fn() -> bool, note: &mut impl FnMut(String)) {
    let start = Instant::now();
    let dark = cfg.dark();
    let mut client: Option<sdk::Client> = None;
    let mut applies: HashMap<u32, u32> = HashMap::new();
    let mut checked: Option<Instant> = None;
    while hold() {
        // Often at first, when other programs still react to the same event, then rarely: a lock can last for hours.
        let every = Duration::from_millis(if start.elapsed() < Duration::from_secs(120) { 200 } else { 3000 });
        if checked.is_none_or(|t| t.elapsed() >= every) {
            checked = Some(Instant::now());
            if client.is_none() {
                client = sdk::Client::connect(Duration::from_millis(500)).ok();
            }
            if let Some(c) = client.as_mut() {
                // Capped like the autostart guard, for devices that never report our colors back.
                let sent = apply_all(c, &dark, |d| {
                    let n = applies.entry(d.index).or_default();
                    *n += 1;
                    *n <= 20
                });
                match sent {
                    Ok(names) => names.into_iter().for_each(|n| note(format!("off: {n}"))),
                    Err(e) => {
                        note(format!("connection lost: {e}"));
                        client = None;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Brings every device that differs to `cfg`, if `allow` agrees, and returns the names of those it wrote.
fn apply_all(c: &mut sdk::Client, cfg: &config::Config, mut allow: impl FnMut(&sdk::Device) -> bool) -> Result<Vec<String>, String> {
    let mut written = Vec::new();
    for d in &mut c.devices()? {
        let Some(want) = cfg.desired(d) else { continue };
        if d.differs(&want) && allow(d) {
            c.apply(d, &want)?;
            written.push(d.name.clone());
        }
    }
    Ok(written)
}
