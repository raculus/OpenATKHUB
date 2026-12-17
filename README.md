English | [한국어](README.ko.md)

# OpenATKHUB
  <img src="./icon.png" width="20%" alt="icon" />

A lightweight, open-source utility built in Rust as a replacement for **ATK HUB** on Windows.

## Screenshots
<p align="center">
  <img src="https://github.com/user-attachments/assets/bcbf3007-aef5-4e4a-8aeb-7c8a75c260cd" width="48%" alt="app screenshot 1" />
  <img src="https://github.com/user-attachments/assets/67851182-5b75-41dd-aabf-3eca12b9178e" width="48%" alt="app screenshot 2" />
  <br />
  <img src="https://github.com/user-attachments/assets/eecf122e-9735-4f4f-9875-978cdd1be173" width="60%" alt="app screenshot 3" />
  <img src="https://github.com/user-attachments/assets/b2bb7c7a-b980-4d7f-b4a3-800d2d2a3036" width="38%" alt="app screenshot 4" />
</p>

## Key Features
- **Lightweight & Fast**: Runs as a single native executable using minimal resources, without separate background services or heavy web runtimes.
- **Unified Mouse & Headset Control**: Connect supported ATK, VXE, and MAD mice and headsets to check battery levels and adjust hardware settings directly.
- **Automatic Per-App Profile Switching**: Automatically switches mouse profiles based on the active application. Easily add rules from a list of running windows, and automatically re-apply settings when a wireless mouse wakes from sleep.
- **Battery Monitoring & Low-Battery Alerts**: View real-time battery levels, charging, and sleep status per device from the system tray, and receive Windows Toast notifications when battery drops below your configured threshold.
- **Multi-Language Support**: Includes built-in support for Korean and English, with hot-reloadable external JSON language files that apply without restarting.

## Supported Devices & Features

### Hardware Tested During Development
Verified on physical hardware during development:
- **Mouse**: ATK A9 Air
- **Headset**: ATK N9 V2 Ultimate

### Supported Mice (152 models + compatible devices)
- **Key Supported Models**: ATK A9 Air, ATK F1 / X1 / Z1 / U2 / Y9 series, VXE R1 / X3 series, MAD R series, and more (compatible unlisted devices are also detected automatically)
- **Supported Features**:
  - Battery level (%), charging status, and voltage
  - Onboard Profile (`1–4`, quick-switchable from the app UI and tray menu)
  - Polling Rate (`125 / 250 / 500 / 1000 / 2000 / 4000 / 8000 Hz`)
  - DPI Stages (`1–8` stages, `50–30000 DPI`, active stage selection)
  - Key Debounce Time (`0–20 ms`)
  - Lift-Off Distance (`LOD`): `0.7–1.7 mm` in `0.1 mm` steps or Low (`0.7 mm`) / Medium (`1.0 mm`) / High (`2.0 mm`), depending on the model
  - Sensor Performance Mode: `Low Power (LP)` / `High Perf (HP)` / `Competitive (Corded)`
  - Sleep Timeout (`10–1800 sec`), Motion Sync, Angle Snapping, Ripple Control

### Supported Headsets (7 models)
- **Supported Models**: ATK N9 V2 Ultimate, ATK Horizon, ATK N9 V2 PRO, ATK N9 V2 ULTRA
- **Supported Features**:
  - Battery level (%), charging status, and sleep/offline detection (safely displays sleeping status when the headset is powered off while the wireless dongle remains plugged in)
  - EQ Mode (`Music` / `Game` / `Custom`)
  - 7.1 Surround Sound & Spatial Sound
  - Mic Monitoring / Sidetone (`ON/OFF` and volume `0–15`)
  - Auto Power Off (`0–60 min`, `0 = off`)

## UI Overview
Closing the window minimizes the app to the system tray instead of exiting; use **Quit** in the tray menu to exit completely.

1. **Devices / Battery**: Lists connected ATK mice and headsets, showing battery level, voltage, and firmware version, with quick mouse profile switching.
2. **Mouse Settings**: Edit and apply onboard profile, polling rate, per-stage DPI values, debounce time, LOD, sensor mode, sleep timeout, Motion Sync, Angle Snapping, and Ripple Control.
3. **Headset Settings**: Edit and apply EQ mode, 7.1 Surround Sound, Spatial Sound, Sidetone, and auto power-off.
4. **Auto Profile**: Enable/disable automatic switching, configure the fallback default profile and switch delay (`100–1500 ms`), view the current active window, and manage per-app rules via **Browse...** and **Pick Window...**.
5. **Alerts / App**: Select and reload the UI language, configure low-battery alerts (threshold `5–50%`, re-alert drop step `1–20%`, check interval `15–600 sec`), and toggle launching minimized to the tray on Windows startup.

## Build & Run

```powershell
# Run tests
cargo test

# Build release
cargo build --release
```

### GUI & Tray Mode
```powershell
.\target\release\open-atk-hub.exe
# Start minimized to system tray:
.\target\release\open-atk-hub.exe --minimized
```

### CLI Quick Control
```powershell
.\target\release\open-atk-hub.exe --scan
.\target\release\open-atk-hub.exe --status
.\target\release\open-atk-hub.exe --set-profile 0   # 0..3 (Profile 1..4)
.\target\release\open-atk-hub.exe --set-eq 0        # 0=Music, 1=Game, 2=Custom
```

## Configuration & Localization
- **Config File Location**: Automatically saved to `%APPDATA%\OpenATKHUB\config.toml`.
- **Supported Languages**: Korean, English
- **Adding Custom Language Files**: Place a `<code>.json` file following the format of `locales/ko.json` or `locales/en.json` in one of the following directories for automatic detection:
  - `./locales/`
  - `<executable_dir>/locales/`
  - `%APPDATA%\OpenATKHUB\locales/`

  Missing entries fall back to English defaults, and clicking **Reload Languages** in the **Alerts / App** tab applies changes immediately without restarting.

## Disclaimer
- **No Affiliation & Trademarks**: **OpenATKHUB** is an independent, unofficial open-source project and is not affiliated with, endorsed by, or sponsored by **ATK** or related manufacturers (such as VXE or MAD). **ATK** and all product names mentioned in this repository and application are used solely to identify compatible devices, and all trademarks and product names remain the property of their respective owners.
- **Limitation of Liability**: This software is provided **"AS IS"**, without warranty of any kind, express or implied. The developer assumes no responsibility or liability for any hardware issues, malfunctions caused by configuration changes, data loss, or any other direct or indirect damages arising from the use of this program; all risks and responsibilities lie solely with the user.
