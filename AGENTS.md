# AGENTS.md — OpenATKHUB

## Project Goal
**OpenATKHUB** is a lightweight, open-source Rust replacement for the Electron-based **ATK HUB** on Windows.
Core priorities:
- **Minimal resource footprint**: single native Windows executable (`egui`/`eframe` + `tray-icon` + Win32 APIs). Never add Electron, Node.js, PowerShell polling, or external background services.
- **Core features**: hardware device discovery, mouse & headset settings adjustment, automatic per-app profile switching, and battery status monitoring with Windows Toast alerts.

---

## Repository Map
- `Cargo.toml` — Dependencies & size-optimized release profile (`opt-level = "s"`, `lto = true`, `strip = true`).
- `src/main.rs` — CLI entrypoints (`--scan`, `--status`, `--set-profile`, `--set-eq`, `--minimized`) and GUI launcher.
- `src/protocol/`
  - `mod.rs` — HID enumeration (`discover_devices`), device/protocol enums, and Windows control-collection selection.
  - `registry.rs` — 159 known ATK/VXE/MAD devices (152 Compx mice, 7 Bolutek headsets) extracted from `ATK HUB v3.2.36` (`resources/main/app.asar`).
  - `compx.rs` — Compx mouse HID protocol (17-byte Report ID `0x08`, checksum, EEPROM read/write, DPI encoding/decoding).
  - `bolutek.rs` — Bolutek headset HID protocol (64-byte Report ID `0x55`, battery/status/EQ/7.1/spatial/sidetone/auto-off).
- `src/state.rs` — Background worker thread: device polling, debounced auto-profile switching, wireless sleep retry, and UI command handling.
- `src/monitor.rs` — Win32 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` + `QueryFullProcessImageNameW` + throttled `WH_MOUSE_LL` activity hook.
- `src/config.rs` — TOML config persisted at `%APPDATA%\OpenATKHUB\config.toml`.
- `src/notify.rs` — Low-battery threshold + hysteresis tracker and Windows Toast notifications (`winrt-notification`).
- `src/tray.rs` — System tray icon, dynamic battery tooltip, and quick profile menu.
- `src/ui.rs` — Native `egui` settings window (loads `malgun.ttf` for Korean rendering, hides to tray on close).
- `src/autostart.rs` — `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` startup toggle.

---

## Critical Windows HID & Protocol Invariants

### 1. Always Open the Exact Control Collection via `HidApi::open_path`
Never use `HidApi::open(vid, pid)` and never copy WebHID `usagePage` filters blindly from Electron JS:
- Chromium WebHID matches a USB interface using one collection's `usagePage` (e.g., `0xFF04` for Compx mice or `0x000C` for Bolutek headsets) and routes `sendReport(reportId, ...)` across all collections of that interface.
- Windows `hidapi` exposes each Top-Level Collection (`Col01..Col08`) as a separate HID path. Writing to a non-matching collection fails with `WriteFile: (0x00000001) ERROR_INVALID_FUNCTION`.
- **Verified Windows control collections**:
  - **Compx Mice**: `UsagePage = 0xFF02`, `Usage = 0x0002` (`IN = 17, OUT = 17`, Report ID `0x08`).
  - **Bolutek Headsets**: `UsagePage = 0xFF90`, `Usage = 0x0001` (`IN = 64, OUT = 64`, Report ID `0x55`).

### 2. Compx Mouse Protocol (`src/protocol/compx.rs`)
- Packet layout: `[0x08, cmd, status, addr_hi, addr_lo, data_len, data[0..10], checksum]` (17 bytes total).
- Packet checksum: `85u8.wrapping_sub(8u8.wrapping_add(sum(payload[0..15])))`.
- Per-field EEPROM CRC: `85u8.wrapping_sub(val)` (for DPI 3-byte triplets: `85u8.wrapping_sub(x + y + ex)`).
- Always drain stale asynchronous input reports before writing and match `payload[0] == expected_cmd` when reading.
- Key commands: `0x03` Online, `0x04` Battery (`[level, charging, volt_hi, volt_lo]`), `0x07` SetEEPROM, `0x08` GetEEPROM, `0x0E` GetProfile, `0x0F` SetProfile, `0x10` CID/MID, `0x12` Firmware Version.
- `PAW3950Ultra` uses custom DPI encoding (see `encode_dpi` / `decode_dpi`) and 0.1mm LOD values (`7..=17` = `0.7mm..1.7mm`), whereas older sensors use discrete `0/1/2` LOD.

### 3. Bolutek Headset Protocol (`src/protocol/bolutek.rs`)
- Packet layout: `[0x55, cmd, args...]` padded to 64 bytes.
- `cmd = 101` (`0x65`) returns battery level (`t[1]`), battery state (`t[2]`: `2=Discharge, 3=Charging, 4=Full, 26=Offline`), EQ (`t[3]`), 7.1 (`t[4]`), spatial (`t[5]`), auto-off (`t[6]`), sidetone (`t[7..9]`), and dongle/headset firmware (`t[9..17]`).
- If the wireless headset is powered off while its dongle is plugged in, `cmd = 101` times out; treat timeouts gracefully as offline/sleeping rather than fatal errors.

### 4. Adding New Devices or Protocols
- Reference binary: `C:\Program Files\ATK HUB\resources\main\app.asar` (Compx filters in `static/filter-*.js`, headsets/keyboards in `static/useDevice-*.js`).
- Extract and inspect with REA (`open_binary` → `inspect_artifact` → `extract_artifact`) rather than guessing VID/PID or packet bytes.
- Always verify new `UsagePage` / `Usage` / report byte lengths against `HidP_GetCaps` on real hardware before updating `src/protocol/mod.rs`.

---

## Build, Test & Verification

Ensure MSVC build tools (`vcvars64.bat`) are loaded in the shell if `link.exe` is not on `PATH`:
```powershell
# Run unit tests (checksum, DPI roundtrip, status parsers)
cargo test

# Build optimized release executable
cargo build --release

# Verify real connected HID hardware
.\target\release\open-atk-hub.exe --scan
.\target\release\open-atk-hub.exe --status
```

### Guidelines for Changes
- Keep `cargo test` and `cargo build --release` warning-free.
- Add unit tests in `src/protocol/` for any newly added packet builders, checksums, or parsers.
- Preserve close-to-tray behavior (`ViewportCommand::CancelClose` + `Visible(false)` unless quitting from the tray menu).
- Keep background polling lightweight; never spawn shell processes or busy-wait loops.
