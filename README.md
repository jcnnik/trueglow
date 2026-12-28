<p align="center"><img src="assets/logo.svg" width="96" alt="Trueglow logo"></p>

# Trueglow

Trueglow sets the RGB colors of your memory, motherboard and graphics card right after Windows starts. It talks to a running OpenRGB SDK server, so it needs no driver of its own and starts in milliseconds.

It was built to replace the slow OpenRGB integration of Lian Li L-Connect 3: L-Connect keeps controlling fans and coolers, Trueglow takes care of the rest.

## What it does

- Applies one color per device type: memory (DRAM), motherboard and graphics card.
- Can run a hardware effect instead, such as Breathing or Spectrum Cycle. The effects are the ones OpenRGB lists for each device, and the controller plays them by itself, so no program has to keep running. On a motherboard, an effect covers every zone.
- Dims all colors with one brightness slider.
- Saves looks as scenes. Click one to apply it, or switch from a shortcut or macro key with `trueglow.exe --scene "Deep blue"`.
- Corrects the white point per device. A warm/cool slider or a custom white point makes white look the same on every part.
- Shows a view into the PC case with each part lit in its color. Effects play there as an animated preview, and the part you change or point at is highlighted.
- Lets you choose which motherboard zones it controls. Zones you leave off keep their current colors.
- Shows whether the OpenRGB service and the L-Connect services are running.
- Installs an optional autostart task that runs at boot, at logon and after waking from sleep.
- Can turn the LEDs off when Windows shuts down, for boards that keep them lit on standby power, and while the PC is locked.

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

On the first start, Trueglow asks whether you want a shortcut in the Start menu. You can add or remove it later at the bottom of Settings. If you move the program to another folder, turn the shortcut off and on again.

After that, a short walkthrough helps you calibrate white for each device. You can repeat it any time under White balance.

### Autostart

Open Settings and turn on Autostart. After a UAC prompt, Trueglow registers a scheduled task that runs `trueglow.exe --apply` with high priority as LOCAL SERVICE, a Windows account with few rights. This mode has no window. It waits for the OpenRGB server, applies your colors or effects and then watches for about 90 seconds, in case another program resets them during startup. After that it exits, so nothing of Trueglow keeps running in the background.

Each autostart run writes `trueglow.log` next to the exe.

Versions before 1.2 ran this task as SYSTEM. After updating, turn Autostart off and on again once, so that it gets the lower rights.

### Scenes

A scene stores the color and effect of every device plus the brightness. White balance, motherboard zones and the switches per device stay as they are. Right-click a scene, or use the dots in its corner, to rename, replace or delete it.

`trueglow.exe --scene NAME` applies a scene without opening a window and saves it as the current look, so the autostart uses it too. The exit code is 0 on success, 1 for an unknown name and 2 if OpenRGB cannot be reached. An open Trueglow window follows within two seconds.

### Lights off at shutdown

Some boards keep their LEDs lit after a shutdown because they still get standby power. Check the BIOS first: on ASRock boards, look for "Turn On Onboard LED in S5" and "Deep Sleep". If that does not help, turn on Lights off at shutdown in Settings. It needs Autostart, which brings the colors back at the next start.

Trueglow then registers a second scheduled task that runs `trueglow.exe --off` when a shutdown or restart begins. It sets the devices and motherboard zones Trueglow controls to black. If Windows is still running after two minutes, for example because the shutdown was canceled, the colors come back. A shutdown with a delay of more than two minutes (`shutdown /t`) therefore leaves the LEDs on.

Each run writes `trueglow-off.log` next to the exe.

### Lights off while locked

A third scheduled task runs `trueglow.exe --locked` when you lock the PC. It keeps the LEDs off and brings the colors back when you unlock it, then it exits. Its log is `trueglow-locked.log`.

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
