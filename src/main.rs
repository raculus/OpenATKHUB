#![windows_subsystem = "windows"]

mod app_icon;
mod autostart;
mod config;
mod i18n;
mod monitor;
mod notify;
mod protocol;
mod state;
mod theme;
mod tray;
mod tray_popup;
mod ui;

use protocol::bolutek::BolutekClient;
use protocol::compx::CompxClient;
use protocol::{discover_devices, DeviceKind, ProtocolKind};

#[cfg(windows)]
fn attach_parent_console() {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_parent_console() {}

fn run_cli(args: &[String]) -> Option<i32> {
    let is_cli = args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--scan" | "--status" | "--set-profile" | "--set-eq"
        )
    });
    if !is_cli {
        return None;
    }
    attach_parent_console();

    if args.iter().any(|a| a == "--scan") {
        match discover_devices() {
            Ok(list) => {
                if list.is_empty() {
                    println!("No supported ATK HUB HID devices found.");
                } else {
                    println!("Found {} ATK HUB device(s):", list.len());
                    for d in list {
                        println!(
                            "  [{:?}/{:?}] {} | VID={:04X} PID={:04X} UP={:04X} U={} | path={}",
                            d.kind, d.protocol, d.name, d.vid, d.pid, d.usage_page, d.usage, d.path_display
                        );
                    }
                }
                return Some(0);
            }
            Err(e) => {
                eprintln!("Scan error: {e}");
                return Some(1);
            }
        }
    }

    if args.iter().any(|a| a == "--status") {
        match discover_devices() {
            Ok(list) => {
                if list.is_empty() {
                    println!("No supported ATK HUB HID devices found.");
                    return Some(0);
                }
                for d in list {
                    println!("=== {} (VID={:04X} PID={:04X}) ===", d.name, d.vid, d.pid);
                    match d.protocol {
                        ProtocolKind::Compx => match CompxClient::open(&d) {
                            Ok(c) => {
                                match c.get_battery() {
                                    Ok(b) => println!(
                                        "  Battery: {}% | charging={} | online={} | voltage={:?}mV",
                                        b.level, b.is_charging, b.is_online, b.voltage_mv
                                    ),
                                    Err(e) => println!("  Battery error: {e}"),
                                }
                                match c.read_settings() {
                                    Ok(s) => println!(
                                        "  Profile: {} | Polling: {}Hz | DPI Stage: {}/{} {:?} | Debounce: {}ms | LOD: {} | MotionSync: {} | FW: {}",
                                        s.profile + 1,
                                        s.polling_rate_hz,
                                        s.current_dpi_stage + 1,
                                        s.dpi_stages_count,
                                        s.dpi_values,
                                        s.debounce_ms,
                                        s.lod,
                                        s.motion_sync,
                                        s.firmware_version
                                    ),
                                    Err(e) => println!("  Settings error: {e}"),
                                }
                            }
                            Err(e) => println!("  Open error: {e}"),
                        },
                        ProtocolKind::Bolutek => match BolutekClient::open(&d) {
                            Ok(c) => match c.get_status() {
                                Ok(st) if !st.battery.is_online => {
                                    println!("  Status: Sleeping / Offline");
                                }
                                Ok(st) => println!(
                                    "  Battery: {}% | charging={} | online={} | EQ={} | 7.1={} | Spatial={} | Sidetone={}({}) | AutoOff={}m | FW={}",
                                    st.battery.level,
                                    st.battery.is_charging,
                                    st.battery.is_online,
                                    st.eq_mode,
                                    st.surround_71,
                                    st.spatial_sound,
                                    st.sidetone_on,
                                    st.sidetone_volume,
                                    st.auto_power_off,
                                    st.headset_version
                                ),
                                Err(e) => println!("  Status error: {e}"),
                            },
                            Err(e) => println!("  Open error: {e}"),
                        },
                    }
                }
                return Some(0);
            }
            Err(e) => {
                eprintln!("Status error: {e}");
                return Some(1);
            }
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--set-profile") {
        let profile: u8 = args
            .get(pos + 1)
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        match discover_devices() {
            Ok(list) => {
                for d in list.into_iter().filter(|d| d.kind == DeviceKind::Mouse) {
                    match CompxClient::open(&d).and_then(|c| c.set_profile(profile)) {
                        Ok(()) => println!("{}: switched to profile {}", d.name, profile + 1),
                        Err(e) => eprintln!("{}: failed: {e}", d.name),
                    }
                }
                return Some(0);
            }
            Err(e) => {
                eprintln!("Error: {e}");
                return Some(1);
            }
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--set-eq") {
        let eq: u8 = args
            .get(pos + 1)
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        match discover_devices() {
            Ok(list) => {
                for d in list.into_iter().filter(|d| d.kind == DeviceKind::Headset) {
                    match BolutekClient::open(&d).and_then(|c| c.set_eq_mode(eq)) {
                        Ok(()) => println!("{}: switched EQ to {eq}", d.name),
                        Err(e) => eprintln!("{}: failed: {e}", d.name),
                    }
                }
                return Some(0);
            }
            Err(e) => {
                eprintln!("Error: {e}");
                return Some(1);
            }
        }
    }

    None
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = run_cli(&args) {
        std::process::exit(code);
    }

    let start_minimized = args.iter().any(|a| a == "--minimized");
    let backend = state::spawn_backend();

    let icon_data = app_icon::window_icon_data();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([740.0, 580.0])
            .with_min_inner_size([560.0, 440.0])
            .with_decorations(false)
            .with_icon(std::sync::Arc::new(icon_data))
            .with_title("OpenATKHUB"),
        ..Default::default()
    };

    if let Err(e) = eframe::run_native(
        "OpenATKHUB",
        options,
        Box::new(move |cc| Ok(Box::new(ui::OpenAtkApp::new(cc, backend, start_minimized)))),
    ) {
        eprintln!("Failed to launch GUI: {e}");
    }
}
