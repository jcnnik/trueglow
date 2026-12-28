# Trueglow

Windows-only Rust app that sets the RGB colors of memory (DRAM), motherboard and graphics card through the OpenRGB SDK server, right after boot, logon and wake. It replaces the slow OpenRGB integration of Lian Li L-Connect 3; L-Connect keeps the fans. Repo: https://github.com/jcnnik/trueglow (public). The local folder is `E:\Software\Trueglow` (formerly `FixRGB`, the app's old name).

## Commands

- Build: `cargo build --release` (output `target\release\trueglow.exe`).
- Test: `cargo test --release`. Tests cover the SDK parser and client, config and white balance, the color picker math, the effect previews, the logo and the updater. They only reach the server double in `src/sdk/mock.rs`, never the real server (exception: the ignored, read-only `dump_live_modes`).
- Try the GUI without touching real LEDs: run `cargo test -- --ignored --nocapture serve_mock` in one terminal, then start `target\debug\trueglow.exe` with `TRUEGLOW_SDK=127.0.0.1:16742`. Only debug builds read that variable, and the exe uses the `trueglow.json` in its own folder. The autostart switch, the Start menu shortcut and the update button stay real.
- Deploy locally: copy the exe to `Trueglow.exe` in the project root. A running exe cannot be overwritten; stop it first or rename it.
- Release: bump `version` in `Cargo.toml`, build, then `gh release create vX.Y.Z target/release/trueglow.exe --title "Trueglow X.Y.Z" --notes "..."`. The asset must be named `trueglow.exe`; the updater ignores releases without it.

## Modules

- `src/main.rs`: `--apply` runs the headless autostart mode, `--off` and `--locked` the headless lights-off modes, `--scene NAME` applies a saved scene and exits, anything else opens the GUI. `#![windows_subsystem = "windows"]`, so there is no console.
- `src/sdk.rs`: minimal OpenRGB SDK client, protocol version 3, `127.0.0.1:6742`. Packets used: 0 controller count, 1 controller data, 40 protocol version, 50 client name, 1050 UPDATELEDS, 1101 UPDATEMODE. SETCUSTOMMODE (1100) alone left the hardware in the old effect, so the static color switches to the Direct/Static mode through UPDATEMODE and then sends SETCUSTOMMODE: the Gainward card ignores UPDATEMODE into Direct (and into Breathing), and the server keeps reporting the old mode. `Want` is what a device should show: a static color (Direct mode plus LED colors) or a hardware effect (mode index and settings, plus LED colors when the effect takes them per LED).
- `src/sdk/mock.rs`: test-only OpenRGB server double with the modes of the reference hardware.
- `src/config.rs`: `Config` (serde, `#[serde(default)]`), stored as `trueglow.json` next to the exe. `Config::desired(dev)` computes the target `Want` per device. `Effect` per device type names an OpenRGB mode (empty means static color) and a speed from 0 to 100, mapped onto the mode's own range; an effect the device does not offer falls back to the static color. `Scene` is a saved look (colors, effects, brightness). `Config::dim` applies the brightness squared, because the eye sees LED power roughly as its square root. `WhiteCal` applies the per-device white point as a per-channel gain.
- `src/gui.rs`: eframe/egui 0.32 (glow) settings window. Pages: Overview, Device, Calibration (white balance walkthrough), Status, Settings.
- `src/gui/rig.rs`: the case view. `Motion::of` maps OpenRGB mode names to a preview, `Light::led` gives color and brightness per LED. The glow is one additive mesh (vertex alpha 0) that sums all lights on a grid; one mesh per light showed egui's dithering as a pattern. `scene_lights` draws the small scene pictures. Previews are not in sync with the hardware. Blinking stays at 2 Hz or below.
- `src/sys.rs`: Windows service state via the SCM, process list via Toolhelp, and the three scheduled tasks (`Task::Autostart`, `Task::LightsOff`, `Task::Locked`; `schtasks` started elevated through `ShellExecuteExW` with `runas`). Also the Start menu shortcut, written through the `IShellLinkW` COM object by vtable index because windows-sys has no COM interfaces. Do not replace that with a hidden PowerShell call, which looks like malware to Defender.
- `src/update.rs`: self-updater over GitHub releases, ported from VI Tools (github.com/jcnnik/vi-tools).
- `src/logo.rs`: draws the logo in code (SDF with supersampling, no dependencies). `build.rs` includes it with `include!`, builds a multi-size ICO and embeds it with `embed-resource`. Because of `include!`, the file must not use `//!` inner doc comments.

## How it works

- Autostart is the scheduled task `Trueglow`: runs as LOCAL SERVICE, priority 1, triggers at boot, at logon and on wake (Power-Troubleshooter event 1). It runs `Trueglow.exe --apply`, which waits for the SDK server, applies the colors and then guards them for `guard_secs` (default 90) because the OpenRGB service loads its own profile at startup. It exits when the guard time is over and nothing needed fixing for 15 s, or after 300 s at most. Each run overwrites `trueglow.log` next to the exe.
- Lights off is the scheduled task `TrueglowOff`: runs as LOCAL SERVICE on User32 event 1074 (a shutdown or restart begins) and starts `Trueglow.exe --off`. It sends `Config::dark()`, repeats it when something overwrites it, and restores the colors after 120 s if Windows is still running. Event 1074 is logged when a delayed shutdown is requested, not when it happens. While `--off` runs it holds the named event `Global\TrueglowLightsOff`, and a running `--apply` exits when it sees it. Log: `trueglow-off.log`.
- Lights off while locked is the task `TrueglowLocked`: runs as LOCAL SERVICE on session lock, starts `Trueglow.exe --locked`, holds the event `Global\TrueglowLocked` and polls `sys::unlocked()` until someone is back. It does not restore the colors while `--off` runs. Log: `trueglow-locked.log`.
- Nothing of Trueglow runs in the background otherwise. The OpenRGB service is the only resident process.
- Effects are OpenRGB hardware modes, so the controller runs them and nothing stays resident. The effect color goes through the LED colors on ENE memory and ASRock boards (per-LED color modes) and through the mode colors on the Gainward card (mode-specific colors). Speed ranges are inverted on all reference devices (min above max). On ASRock, a mode covers every board zone, not only the selected ones. `cargo test -- --ignored --nocapture dump_live_modes` lists the live modes read-only.
- Devices are matched by OpenRGB device type (0 motherboard, 1 DRAM, 2 GPU), not by name. Fans, coolers and peripherals are out of scope.
- Updates: the GUI checks `releases/latest` at startup (errors stay silent unless the user clicked the check). Install verifies size, the `MZ` header and the SHA-256 digest GitHub reports, then renames the running exe to `.old` and the download into place. `--apply` never checks for updates.

## Pitfalls already solved (do not reintroduce)

- `set_visuals` and `style_mut` only change the active theme. Without `set_theme(Dark)`, Windows in light mode shows egui's light widgets on the dark background.
- The reconnect runs off the UI thread (`App::connect_later`); on the UI thread it froze the window for 300 ms every 3 s while OpenRGB was offline.
- Motherboard LEDs flicker if the mode is written on every change. `Client::apply` only switches mode when it differs, and only devices that differ (`Device::differs`) are written. After a mode switch the LED colors are always sent again, even if the cached colors match.
- Effect names differ per controller (ENE "Flashing", ASRock/Gainward "Strobe"; the card has no "Rainbow"). `config::find_effect` falls back to a similar effect from `SIMILAR`, so the all-devices picker lists the union of all effects.
- `ctx.request_repaint_after(2s)` makes egui 0.32 repaint continuously on Windows (about 75 % CPU). A tick thread calls `request_repaint()` instead: every 2 s, and at 30 fps only while the case view shows a moving effect (`App::animate`, about 12 % of one core; under 1 % otherwise).
- `App::sent` is only updated after a successful send, so changes made while OpenRGB is offline go out after the reconnect. `on_exit` saves the last change and ends an open calibration like Cancel.
- Window zoom must use `frame_zoom` (ppp / native ppp) and only the window width. Multiplying content height by the zoom made the zoom oscillate and the window flicker.
- Non-admin `schtasks /Query` returns "Access is denied". `task_installed()` checks whether `%WINDIR%\System32\Tasks\Trueglow` exists instead (PermissionDenied also counts as installed).
- The tasks must not run as SYSTEM and must not be created through `cmd.exe`. Defender flagged that as malicious behavior on 2026-12-28 and removed the exe and all tasks, and a SYSTEM task that starts an exe from a writable folder is a real privilege escalation. They run as LOCAL SERVICE with `RequiredPrivileges` limited to `SeChangeNotifyPrivilege`.
- Release builds use the MSVC toolchain. The same detection hit a MinGW cross build.
- Task XML for `schtasks /Create /XML` must be UTF-16 LE with BOM.
- L-Connect 3 sets every OpenRGB device black (`StopAll`) at shutdown and logoff, even with its OpenRGB integration disabled. The boot run fixes it.
- The autostart task stores the absolute exe path. After moving or renaming the folder, reinstall the task.
- On the reference board, red and green are correct without the R/G swap, so `swap_rg` defaults to false.

## First start

Without `trueglow.json` (and `fixrgb.json`) the GUI opens the calibration and asks about the Start menu shortcut in a modal. Answering saves the config, which ends the first start. Closing the window without an answer brings the question back next time. Existing users are not asked; the switch is in Settings under Files.

## Migration from FixRGB

`Config::load()` falls back to `fixrgb.json`, and the GUI does not treat that as a first run.

## Reference hardware

ASRock B650 Steel Legend WiFi, G.Skill Trident Z5 Neo RGB (two ENE DRAM devices with 8 LEDs each), Gainward GeForce RTX 5080 Phoenix (1 LED). OpenRGB 1.1 runs as a Windows service. L-Connect 3 runs the services `LConnectService` and `LConnectServiceWatcher` and the app `L-Connect 3.exe`.

## Conventions

- All UI text, comments and logs in English.
- Design follows the OpenMouse Desktop look: near-black neutral surfaces, one muted green accent (`#64DB8B`), sidebar navigation, details collapsed by default. The palette constants are at the top of `src/gui.rs`.
- Design rules: section titles sit above their container, not inside it. Navigation selection is neutral; the accent marks state only (toggles, progress, status dots). Status is a dot plus text, and normal states stay dim while problems use full-contrast text. No glows (except the LEDs in the case view), pills or repeated primary buttons; at most one primary button per screen. The scene tiles are the only card grid. Color swatches show the chosen color, not the white-balanced output.
- Logo: ring of three arcs (red `#FF6B6B`, green `#64DB8B`, blue `#6B9BFF`) around a white dot, on a dark rounded tile for icons. `assets/logo.svg` is the same mark for the README.
- Commits use only the owner's git identity. No Claude or Anthropic attribution anywhere: no `Co-Authored-By` trailer, no "Generated with" lines, nothing in README or release notes.
- README, commit messages and release notes: full sentences, no em or en dashes, headings in sentence case.
