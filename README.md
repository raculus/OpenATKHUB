English | [한국어](README.ko.md)

# OpenATKHUB
  <img src="./icon.png" width="20%" alt="아이콘" />
Lightweight, open-source Rust replacement for **ATK HUB** (Electron) on Windows (`v0.1.0`), designed for minimal resource usage and direct hardware control.

## Screenshots
<p align="center">
  <img src="https://github.com/user-attachments/assets/bcbf3007-aef5-4e4a-8aeb-7c8a75c260cd" width="48%" alt="app screenshot 1" />
  <img src="https://github.com/user-attachments/assets/67851182-5b75-41dd-aabf-3eca12b9178e" width="48%" alt="app screenshot 2" />
  <br />
  <img src="https://github.com/user-attachments/assets/eecf122e-9735-4f4f-9875-978cdd1be173" width="60%" alt="app screenshot 3" />
  <img src="https://github.com/user-attachments/assets/b2bb7c7a-b980-4d7f-b4a3-800d2d2a3036" width="38%" alt="app screenshot 4" />
</p>

## Key Highlights
- **Minimal Resource Footprint**: Single native Windows executable built with pure Rust, `egui`/`eframe`, `tray-icon`, and Win32 APIs — no Electron, Chromium, Node.js, PowerShell polling, or external background services.
- **Direct Mouse & Headset Control**: Implements the Compx mouse protocol and Bolutek headset protocol (reverse-engineered from `ATK HUB v3.2.36`) directly over Windows HID control collections.
- **Automatic Per-App Profile Switching**: Uses `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` with configurable debounce (default `300 ms`), executable/path matching, a live running-window picker, and `WH_MOUSE_LL` activity detection to retry profile switches after wireless mouse wake.
- **Battery Monitoring & Toast Alerts**: System tray tooltip with live per-device battery/charging/sleep status and Windows Toast low-battery alerts with hysteresis.
- **Multi-Language UI (`i18n`)**: Built-in Korean (`ko`, default) and English (`en`), plus hot-reloadable external JSON locales.

## Supported Protocols & Devices

### Tested Hardware (Development)
Verified on physical hardware during development:
- **Mouse**: ATK A9 Air
- **Headset**: ATK N9 V2 Ultimate

### Compx Mice (`152` models in registry + fallback)
- **Examples**: ATK A9 Air (`373B:120A`), ATK F1 / X1 / Z1 / U2 / Y9 series, VXE R1 / X3 series, MAD R series, and fallback discovery for unlisted ATK/VXE/MAD devices (`VID`: `0x373B`, `0x3554`, `0x1D57`, `0x1A81`).
- **Windows HID Control Collection**: `UsagePage 0xFF02`, `Usage 0x0002` (17-byte Report ID `0x08`).
- **Sensors**: `PAW3955Master`, `PAW3950Ultra`, `PAW3950`, `PAW3395`, `PAW3395Se`.
- **Features**:
  - Battery %, charging state, and voltage (`mV` / `V`)
  - Onboard Profile (`1–4`, quick-switchable from the Devices tab and tray menu)
  - Polling Rate (`125 / 250 / 500 / 1000 / 2000 / 4000 / 8000 Hz`)
  - DPI Stages (`1–8` stages, `50–30000 DPI` in UI, active stage selection)
  - Debounce Time (`0–20 ms`)
  - Lift-Off Distance (`LOD`): `0.7–1.7 mm` in `0.1 mm` steps (`PAW3950Ultra`) or discrete Low (`0.7 mm`) / Medium (`1.0 mm`) / High (`2.0 mm`)
  - Sensor Mode (`Low Power (LP)` / `High Perf (HP)` / `Competitive (Corded)`)
  - Sleep Timeout (`10–1800 sec`), Motion Sync, Angle Snapping, Ripple Control

### Bolutek Headsets (`7` models in registry)
- **Models**: ATK N9 V2 Ultimate (`373B:1261`, `373B:1262`), ATK Horizon (`373B:129F`), ATK N9 V2 PRO (`373B:12D3`, `373B:12D4`), ATK N9 V2 ULTRA (`373B:12D5`, `373B:12D6`).
- **Windows HID Control Collection**: `UsagePage 0xFF90`, `Usage 0x0001` (64-byte Report ID `0x55`).
- **Features**:
  - Battery %, charging state, and sleeping/offline detection (gracefully handles powered-off headsets when the wireless dongle remains plugged in)
  - EQ Mode (`Music` / `Game` / `Custom`)
  - 7.1 Surround Sound & Spatial Sound
  - Mic Monitoring / Sidetone (`ON/OFF` + volume `0–15`)
  - Auto Power Off (`0–60 min`, `0 = off`)

## GUI Overview
The application window is organized into 5 tabs and hides to the system tray when closed (use **Quit** in the tray menu to exit):
1. **Devices / Battery**: Lists connected ATK mice and headsets with VID/PID/HID info, battery bar, voltage, firmware version, and quick `P1–P4` mouse profile switching.
2. **Mouse**: Edits and applies onboard profile, polling rate, DPI stages, debounce, LOD, sensor mode, sleep timeout, Motion Sync, Angle Snapping, and Ripple Control.
3. **Headset**: Edits and applies EQ mode, 7.1 surround, spatial sound, sidetone, and auto power-off.
4. **Auto Profile**: Enables/disables automatic switching, sets fallback default mouse profile and debounce (`100–1500 ms`), displays current foreground executable, and manages rules via **Browse...** or **Pick Window...** (searchable list of running application windows).
5. **Alerts / App**: Switches UI language and reloads JSON locales, configures low-battery Windows Toast alerts (threshold `5–50%`, re-alert drop step `1–20%`, poll interval `15–600 sec`), and toggles Windows startup (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` with `--minimized`).

## Build, Test & Run

> **Note**: On Windows, ensure MSVC build tools (`vcvars64.bat` / `link.exe`) are available on `PATH` before building.

```powershell
# Run unit tests
cargo test

# Build size-optimized release binary
cargo build --release
```

### GUI & System Tray Mode
```powershell
.\target\release\open-atk-hub.exe
# Or start minimized to the system tray:
.\target\release\open-atk-hub.exe --minimized
```

### CLI Diagnostics & Quick Control
```powershell
.\target\release\open-atk-hub.exe --scan
.\target\release\open-atk-hub.exe --status
.\target\release\open-atk-hub.exe --set-profile 0   # 0..3 (Profile 1..4)
.\target\release\open-atk-hub.exe --set-eq 0        # 0=Music, 1=Game, 2=Custom
```

## Configuration & Localization
- **Config file**: Automatically saved to `%APPDATA%\OpenATKHUB\config.toml`.
- **Built-in languages**: `ko` (`한국어`, default) and `en` (`English`), with automatic Windows Korean font loading (`malgun.ttf` / `gulim.ttc`).
- **Custom JSON locales**: Place `<lang>.json` files (following the structure of `locales/en.json` or `locales/ko.json`) in any of:
  - `./locales/`
  - `<exe_dir>/locales/`
  - `%APPDATA%\OpenATKHUB\locales/`
  
  Unspecified keys fall back to English (`en`). Click **Reload Languages** in the **Alerts / App** tab to reload locale files without restarting.

## Disclaimer
- **No Affiliation & Trademarks**: **OpenATKHUB** is an independent, unofficial open-source project and is not affiliated with, endorsed by, or sponsored by **ATK** or related manufacturers (such as VXE or MAD). **ATK** and all product names mentioned in this repository and application are used solely to identify compatible devices, and all trademarks and product names remain the property of their respective owners.
- **Limitation of Liability**: This software is provided **"AS IS"**, without warranty of any kind, express or implied. The developer assumes no responsibility or liability for any hardware issues, malfunctions caused by configuration changes, data loss, or any other direct or indirect damages arising from the use of this program; all risks and responsibilities lie solely with the user.
