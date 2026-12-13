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
        let quiet = match last_apply {
            Some(t) => t.elapsed() > Duration::from_secs(15),
            None => client.is_some(), // connected and nothing ever needed fixing
        };
        if (start.elapsed() > Duration::from_secs(cfg.guard_secs) && quiet) || start.elapsed() > Duration::from_secs(300) {
            break;
        }
        // Follow changes made in the GUI meanwhile, or the guard reverts them. A half-written file does not parse and is skipped.
        if let Some(fresh) = std::fs::read(config::path()).ok().and_then(|b| serde_json::from_slice::<config::Config>(&b).ok()) {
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
