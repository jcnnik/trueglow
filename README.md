<p align="center"><img src="assets/logo.svg" width="96" alt="Trueglow logo"></p>

# Trueglow

Trueglow sets the RGB colors of your memory, motherboard and graphics card right after Windows starts. It talks to a running OpenRGB SDK server, so it needs no driver of its own and starts in milliseconds.

It was built to replace the slow OpenRGB integration of Lian Li L-Connect 3: L-Connect keeps controlling fans and coolers, Trueglow takes care of the rest.

## What it does

- Applies one color per device type: memory (DRAM), motherboard and graphics card.
- Can run a hardware effect instead, such as Breathing or Spectrum Cycle. The effects are the ones OpenRGB lists for each device, and the controller plays them by itself, so no program has to keep running. On a motherboard, an effect covers every zone.
- Corrects the white point per device. A warm/cool slider or a custom white point makes white look the same on every part.
- Shows a view into the PC case with each part lit in its color. Effects play there as an animated preview, and the part you change or point at is highlighted.
- Lets you choose which motherboard zones it controls. Zones you leave off keep their current colors.
- Shows whether the OpenRGB service and the L-Connect services are running.
- Installs an optional autostart task that runs at boot, at logon and after waking from sleep.

Fans, coolers, keyboards and mice are not supported.

## Requirements

- Windows 10 or 11.
- [OpenRGB](https://openrgb.org) (tested with 1.1) with its SDK server enabled on `127.0.0.1:6742`. Running OpenRGB as a Windows service works best, because the server is then up before you log in.
- Your devices must show up in OpenRGB. Trueglow controls every device OpenRGB reports as DRAM, motherboard or GPU.

## Build

Install the Rust toolchain for Windows (MSVC) and run:

```
cargo build --release
```

The program is `target\release\trueglow.exe`. Copy it to a folder of your choice. Settings are saved as `trueglow.json` next to the exe.

## Usage

Start `trueglow.exe` to open the settings window. Pick a color per device, adjust the white balance and the motherboard zones. Changes are sent to the hardware live and saved automatically.

On the first start, a short walkthrough helps you calibrate white for each device. You can repeat it any time under White balance.

### Autostart

Open Settings and turn on Autostart. After a UAC prompt, Trueglow registers a scheduled task that runs `trueglow.exe --apply` as SYSTEM with high priority. This mode has no window. It waits for the OpenRGB server, applies your colors or effects and then watches for about 90 seconds, in case another program resets them during startup. After that it exits, so nothing of Trueglow keeps running in the background.

Each autostart run writes `trueglow.log` next to the exe.

### Working together with L-Connect

If L-Connect also controls your memory, motherboard or graphics card through its own OpenRGB integration, it overrides Trueglow. Turn that integration off in L-Connect and let it handle only the fans.

### Updates

Trueglow looks for a newer release on GitHub each time the settings window opens. When one is out, Settings shows it with its changelog. Update and restart downloads `trueglow.exe` from the release, checks its SHA-256 checksum against the one GitHub reports and replaces the running program. The autostart task keeps working, because the file keeps its path.

The autostart mode (`--apply`) never checks for updates.

## Install

Download `trueglow.exe` from the [latest release](https://github.com/jcnnik/trueglow/releases/latest) and put it in a folder you can write to, so the updater can replace it.

## Tests

```
cargo test
```
