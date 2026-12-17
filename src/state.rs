use crate::config::AppConfig;
use crate::i18n;
use crate::monitor::{self, MonitorEvent};
use crate::notify::BatteryNotifier;
use crate::protocol::bolutek::{BolutekClient, HeadsetStatus};
use crate::protocol::compx::{CompxClient, MouseSettings};
use crate::protocol::{discover_devices, BatteryInfo, DeviceKind, DiscoveredDevice, ProtocolKind};
use eframe::egui;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum StatusEvent {
    Scanning,
    NoDevicesFound,
    DevicesConnected(usize),
    DevicesRefreshed(usize),
    ProfileSwitched { device: String, profile: u8 },
    ProfileSwitchFailed(String),
    MouseSettingsApplied(String),
    MouseSettingsFailed(String),
    HeadsetSettingsApplied(String),
    HeadsetSettingsFailed(String),
    ConfigSaved,
    ConfigSaveFailed(String),
    SleepResumeProfileApplied(u8),
    AutoSwitched { rule_name: Option<String>, profile: u8 },
}

impl StatusEvent {
    pub fn format(&self, lang: &str) -> String {
        let s = i18n::strings(lang);
        match self {
            StatusEvent::Scanning => s.status_scanning.clone(),
            StatusEvent::NoDevicesFound => s.status_no_devices.clone(),
            StatusEvent::DevicesConnected(n) => s.fmt1(&s.status_devices_connected_tpl, n),
            StatusEvent::DevicesRefreshed(n) => s.fmt1(&s.status_devices_refreshed_tpl, n),
            StatusEvent::ProfileSwitched { device, profile } => {
                s.fmt2(&s.status_profile_switched_tpl, device, &(profile + 1))
            }
            StatusEvent::ProfileSwitchFailed(err) => s.fmt1(&s.status_profile_switch_failed_tpl, err),
            StatusEvent::MouseSettingsApplied(dev) => s.fmt1(&s.status_mouse_applied_tpl, dev),
            StatusEvent::MouseSettingsFailed(err) => s.fmt1(&s.status_mouse_apply_failed_tpl, err),
            StatusEvent::HeadsetSettingsApplied(dev) => s.fmt1(&s.status_headset_applied_tpl, dev),
            StatusEvent::HeadsetSettingsFailed(err) => s.fmt1(&s.status_headset_apply_failed_tpl, err),
            StatusEvent::ConfigSaved => s.status_config_saved.clone(),
            StatusEvent::ConfigSaveFailed(err) => s.fmt1(&s.status_config_save_failed_tpl, err),
            StatusEvent::SleepResumeProfileApplied(profile) => {
                s.fmt1(&s.status_sleep_resume_profile_tpl, &(profile + 1))
            }
            StatusEvent::AutoSwitched { rule_name, profile } => {
                let target = rule_name.as_deref().unwrap_or(&s.default_rule_name);
                s.fmt2(&s.status_auto_switched_tpl, &target, &(profile + 1))
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct DeviceRuntime {
    pub info: DiscoveredDevice,
    pub battery: Option<BatteryInfo>,
    pub mouse_settings: Option<MouseSettings>,
    pub headset_status: Option<HeadsetStatus>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SharedSnapshot {
    pub devices: Vec<DeviceRuntime>,
    pub config: AppConfig,
    pub current_foreground: String,
    pub active_rule_name: Option<String>,
    pub status: StatusEvent,
}

#[allow(dead_code)]
#[derive(Debug)]
pub enum WorkerCommand {
    RefreshAll,
    RefreshSoft,
    SetMouseProfile { path: String, profile: u8 },
    ApplyMouseSettings { path: String, settings: MouseSettings },
    ApplyHeadsetSettings {
        path: String,
        eq_mode: u8,
        surround_71: bool,
        spatial_sound: bool,
        sidetone_on: bool,
        sidetone_volume: u8,
        auto_power_off: u8,
    },
    SetHeadsetEq { path: String, eq_mode: u8 },
    SaveConfig(AppConfig),
}

#[derive(Clone)]
pub struct BackendHandle {
    pub snapshot: Arc<Mutex<SharedSnapshot>>,
    pub cmd_tx: Sender<WorkerCommand>,
    ui_visible: Arc<AtomicBool>,
    ui_ctx: Arc<OnceLock<egui::Context>>,
}

impl BackendHandle {
    pub fn set_ui_context(&self, ctx: egui::Context) {
        let _ = self.ui_ctx.set(ctx);
    }

    pub fn set_ui_visible(&self, visible: bool) {
        self.ui_visible.store(visible, Ordering::Release);
    }
}

pub fn spawn_backend() -> BackendHandle {
    let config = AppConfig::load();
    let snapshot = Arc::new(Mutex::new(SharedSnapshot {
        devices: Vec::new(),
        config: config.clone(),
        current_foreground: String::new(),
        active_rule_name: None,
        status: StatusEvent::Scanning,
    }));

    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
    let (mon_tx, mon_rx) = mpsc::channel::<MonitorEvent>();
    monitor::spawn_monitor(mon_tx);

    let ui_visible = Arc::new(AtomicBool::new(false));
    let ui_ctx = Arc::new(OnceLock::new());

    let snap_clone = Arc::clone(&snapshot);
    let vis_clone = Arc::clone(&ui_visible);
    let ctx_clone = Arc::clone(&ui_ctx);
    thread::Builder::new()
        .name("atk-worker".into())
        .spawn(move || worker_loop(snap_clone, cmd_rx, mon_rx, vis_clone, ctx_clone))
        .expect("Failed to spawn worker thread");

    BackendHandle {
        snapshot,
        cmd_tx,
        ui_visible,
        ui_ctx,
    }
}

fn request_ui_repaint(ui_ctx: &OnceLock<egui::Context>) {
    if let Some(ctx) = ui_ctx.get() {
        ctx.request_repaint();
    }
}

fn query_device_full(info: &DiscoveredDevice) -> DeviceRuntime {
    let mut rt = DeviceRuntime {
        info: info.clone(),
        battery: None,
        mouse_settings: None,
        headset_status: None,
        last_error: None,
    };
    match info.protocol {
        ProtocolKind::Compx => match CompxClient::open(info) {
            Ok(client) => {
                match client.get_battery() {
                    Ok(b) => {
                        let online = b.is_online;
                        rt.battery = Some(b);
                        if online {
                            if let Ok(ms) = client.read_settings() {
                                rt.mouse_settings = Some(ms);
                            }
                        }
                    }
                    Err(e) => rt.last_error = Some(e),
                }
            }
            Err(e) => rt.last_error = Some(e),
        },
        ProtocolKind::Bolutek => match BolutekClient::open(info) {
            Ok(client) => match client.get_status() {
                Ok(st) => {
                    rt.battery = Some(st.battery.clone());
                    if st.battery.is_online {
                        rt.headset_status = Some(st);
                    }
                }
                Err(e) => rt.last_error = Some(e),
            },
            Err(e) => rt.last_error = Some(e),
        },
    }
    rt
}

fn scan_and_query_all() -> Vec<DeviceRuntime> {
    let discovered = match discover_devices() {
        Ok(list) => list,
        Err(_) => return Vec::new(),
    };

    discovered.iter().map(query_device_full).collect()
}

/// Reconcile a newly discovered HID device list against the previous runtime list,
/// preserving existing device state while detecting additions, removals, or reordering.
fn reconcile_device_list(
    prev: Vec<DeviceRuntime>,
    discovered: Vec<DiscoveredDevice>,
) -> (Vec<DeviceRuntime>, bool, Vec<bool>) {
    let prev_paths: Vec<String> = prev.iter().map(|d| d.info.path_display.clone()).collect();
    let next_paths: Vec<String> = discovered.iter().map(|d| d.path_display.clone()).collect();
    let topology_changed = prev_paths != next_paths;

    let mut by_path: HashMap<String, DeviceRuntime> = prev
        .into_iter()
        .map(|rt| (rt.info.path_display.clone(), rt))
        .collect();

    let mut next = Vec::with_capacity(discovered.len());
    let mut is_new = Vec::with_capacity(discovered.len());
    for info in discovered {
        if let Some(mut existing) = by_path.remove(&info.path_display) {
            existing.info = info;
            next.push(existing);
            is_new.push(false);
        } else {
            next.push(DeviceRuntime {
                info,
                battery: None,
                mouse_settings: None,
                headset_status: None,
                last_error: None,
            });
            is_new.push(true);
        }
    }

    (next, topology_changed, is_new)
}

fn refresh_single_device(
    rt: &mut DeviceRuntime,
    notifier: &mut BatteryNotifier,
    cfg: &AppConfig,
    refresh_mouse_settings: bool,
) {
    match rt.info.protocol {
        ProtocolKind::Compx => {
            if let Ok(client) = CompxClient::open(&rt.info) {
                match client.get_battery() {
                    Ok(b) => {
                        notifier.check_and_notify(
                            &rt.info.path_display,
                            &rt.info.name,
                            &b,
                            &cfg.battery_alert,
                            &cfg.language,
                        );
                        let woke_up = rt.battery.as_ref().is_none_or(|prev| !prev.is_online) && b.is_online;
                        rt.battery = Some(b.clone());
                        rt.last_error = None;
                        if b.is_online && (rt.mouse_settings.is_none() || woke_up || refresh_mouse_settings) {
                            if let Ok(ms) = client.read_settings() {
                                rt.mouse_settings = Some(ms);
                            }
                        }
                    }
                    Err(e) => {
                        if let Some(ref mut prev) = rt.battery {
                            prev.is_online = false;
                            prev.is_charging = false;
                        } else {
                            rt.last_error = Some(e);
                        }
                    }
                }
            }
        }
        ProtocolKind::Bolutek => {
            if let Ok(client) = BolutekClient::open(&rt.info) {
                match client.get_status() {
                    Ok(st) => {
                        notifier.check_and_notify(
                            &rt.info.path_display,
                            &rt.info.name,
                            &st.battery,
                            &cfg.battery_alert,
                            &cfg.language,
                        );
                        rt.battery = Some(st.battery.clone());
                        if st.battery.is_online {
                            rt.headset_status = Some(st);
                        } else if let Some(ref mut prev) = rt.headset_status {
                            prev.battery.is_online = false;
                            prev.battery.is_charging = false;
                        }
                        rt.last_error = None;
                    }
                    Err(e) => rt.last_error = Some(e),
                }
            }
        }
    }
}

fn sync_and_refresh_devices(
    devices: &mut Vec<DeviceRuntime>,
    notifier: &mut BatteryNotifier,
    cfg: &AppConfig,
    refresh_existing: bool,
    refresh_mouse_settings: bool,
) -> bool {
    let Ok(discovered) = discover_devices() else {
        return false;
    };

    let prev = std::mem::take(devices);
    let (mut next, topology_changed, is_new) = reconcile_device_list(prev, discovered);

    for (rt, new_dev) in next.iter_mut().zip(is_new.into_iter()) {
        if new_dev {
            *rt = query_device_full(&rt.info);
            if let Some(ref b) = rt.battery {
                notifier.check_and_notify(
                    &rt.info.path_display,
                    &rt.info.name,
                    b,
                    &cfg.battery_alert,
                    &cfg.language,
                );
            }
        } else if refresh_existing
            || rt.last_error.is_some()
            || (rt.info.kind == DeviceKind::Mouse && rt.mouse_settings.is_none())
        {
            refresh_single_device(rt, notifier, cfg, refresh_mouse_settings);
        }
    }

    *devices = next;
    topology_changed
}

fn worker_loop(
    snapshot: Arc<Mutex<SharedSnapshot>>,
    cmd_rx: Receiver<WorkerCommand>,
    mon_rx: Receiver<MonitorEvent>,
    ui_visible: Arc<AtomicBool>,
    ui_ctx: Arc<OnceLock<egui::Context>>,
) {
    let mut notifier = BatteryNotifier::default();
    let mut devices = scan_and_query_all();
    {
        let mut s = snapshot.lock().unwrap();
        let cfg = s.config.clone();
        for rt in &devices {
            if let Some(ref b) = rt.battery {
                notifier.check_and_notify(
                    &rt.info.path_display,
                    &rt.info.name,
                    b,
                    &cfg.battery_alert,
                    &cfg.language,
                );
            }
        }
        s.status = if devices.is_empty() {
            StatusEvent::NoDevicesFound
        } else {
            StatusEvent::DevicesConnected(devices.len())
        };
        s.devices = devices.clone();
    }
    request_ui_repaint(&ui_ctx);

    let mut last_poll = Instant::now();
    let mut last_wake_probe = Instant::now() - Duration::from_secs(10);
    let mut pending_fg: Option<(String, Instant)> = None;
    let mut pending_device_rescan: Option<Instant> = None;
    let mut last_applied_mouse_profile: Option<u8> = None;
    let mut last_applied_headset_eq: Option<u8> = None;
    let mut pending_sleep_retry_profile: Option<u8> = None;

    loop {
        // 1. Drain UI/tray commands
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                WorkerCommand::RefreshAll => {
                    devices = scan_and_query_all();
                    last_poll = Instant::now();
                    let mut s = snapshot.lock().unwrap();
                    let cfg = s.config.clone();
                    for rt in &devices {
                        if let Some(ref b) = rt.battery {
                            notifier.check_and_notify(
                                &rt.info.path_display,
                                &rt.info.name,
                                b,
                                &cfg.battery_alert,
                                &cfg.language,
                            );
                        }
                    }
                    s.devices = devices.clone();
                    s.status = if devices.is_empty() {
                        StatusEvent::NoDevicesFound
                    } else {
                        StatusEvent::DevicesRefreshed(devices.len())
                    };
                    drop(s);
                    request_ui_repaint(&ui_ctx);
                }
                WorkerCommand::RefreshSoft => {
                    if last_poll.elapsed() >= Duration::from_secs(2) {
                        last_poll = Instant::now();
                        let cfg = snapshot.lock().unwrap().config.clone();
                        let was_empty = devices.is_empty();
                        let changed = sync_and_refresh_devices(
                            &mut devices,
                            &mut notifier,
                            &cfg,
                            true,
                            true,
                        );
                        let mut s = snapshot.lock().unwrap();
                        s.devices = devices.clone();
                        if changed || was_empty || devices.is_empty() {
                            s.status = if devices.is_empty() {
                                StatusEvent::NoDevicesFound
                            } else {
                                StatusEvent::DevicesConnected(devices.len())
                            };
                        }
                        drop(s);
                        request_ui_repaint(&ui_ctx);
                    }
                }
                WorkerCommand::SetMouseProfile { path, profile } => {
                    if let Some(rt) = devices.iter_mut().find(|d| d.info.path_display == path) {
                        if let Ok(client) = CompxClient::open(&rt.info) {
                            match client.set_profile(profile) {
                                Ok(()) => {
                                    last_applied_mouse_profile = Some(profile);
                                    pending_sleep_retry_profile = None;
                                    if let Ok(ms) = client.read_settings() {
                                        rt.mouse_settings = Some(ms);
                                    }
                                    let dev_name = rt.info.name.clone();
                                    let _ = rt;
                                    let mut s = snapshot.lock().unwrap();
                                    s.devices = devices.clone();
                                    s.status = StatusEvent::ProfileSwitched {
                                        device: dev_name,
                                        profile,
                                    };
                                }
                                Err(e) => {
                                    let mut s = snapshot.lock().unwrap();
                                    s.status = StatusEvent::ProfileSwitchFailed(e);
                                }
                            }
                        }
                    }
                }
                WorkerCommand::ApplyMouseSettings { path, settings } => {
                    if let Some(rt) = devices.iter_mut().find(|d| d.info.path_display == path) {
                        if let Ok(client) = CompxClient::open(&rt.info) {
                            let res = client
                                .write_polling_and_dpi_stage(
                                    settings.polling_rate_hz,
                                    settings.dpi_stages_count,
                                    settings.current_dpi_stage,
                                )
                                .and_then(|_| client.write_dpi_slots(&settings.dpi_values))
                                .and_then(|_| client.write_lod(settings.lod))
                                .and_then(|_| {
                                    client.write_mouse_function(
                                        settings.debounce_ms,
                                        settings.motion_sync,
                                        settings.sleep_time_sec,
                                        settings.angle_snapping,
                                        settings.ripple_control,
                                    )
                                })
                                .and_then(|_| {
                                    client.write_sensor_performance(
                                        settings.sleep_time_sec,
                                        settings.sensor_mode,
                                    )
                                });

                            let dev_name = rt.info.name.clone();
                            match res {
                                Ok(()) => {
                                    if let Ok(fresh) = client.read_settings() {
                                        rt.mouse_settings = Some(fresh);
                                    } else {
                                        rt.mouse_settings = Some(settings);
                                    }
                                    let _ = rt;
                                    let mut s = snapshot.lock().unwrap();
                                    s.devices = devices.clone();
                                    s.status = StatusEvent::MouseSettingsApplied(dev_name);
                                }
                                Err(e) => {
                                    let mut s = snapshot.lock().unwrap();
                                    s.status = StatusEvent::MouseSettingsFailed(e);
                                }
                            }
                        }
                    }
                }
                WorkerCommand::ApplyHeadsetSettings {
                    path,
                    eq_mode,
                    surround_71,
                    spatial_sound,
                    sidetone_on,
                    sidetone_volume,
                    auto_power_off,
                } => {
                    if let Some(rt) = devices.iter_mut().find(|d| d.info.path_display == path) {
                        if let Ok(client) = BolutekClient::open(&rt.info) {
                            let res = client
                                .set_eq_mode(eq_mode)
                                .and_then(|_| client.set_surround_71(surround_71))
                                .and_then(|_| client.set_spatial_sound(spatial_sound))
                                .and_then(|_| client.set_sidetone(sidetone_on, sidetone_volume))
                                .and_then(|_| client.set_auto_power_off(auto_power_off));
                            let dev_name = rt.info.name.clone();
                            match res {
                                Ok(()) => {
                                    if let Ok(st) = client.get_status() {
                                        rt.battery = Some(st.battery.clone());
                                        if st.battery.is_online {
                                            rt.headset_status = Some(st);
                                        }
                                    }
                                    let _ = rt;
                                    let mut s = snapshot.lock().unwrap();
                                    s.devices = devices.clone();
                                    s.status = StatusEvent::HeadsetSettingsApplied(dev_name);
                                }
                                Err(e) => {
                                    let mut s = snapshot.lock().unwrap();
                                    s.status = StatusEvent::HeadsetSettingsFailed(e);
                                }
                            }
                        }
                    }
                }
                WorkerCommand::SetHeadsetEq { path, eq_mode } => {
                    if let Some(rt) = devices.iter_mut().find(|d| d.info.path_display == path) {
                        if let Ok(client) = BolutekClient::open(&rt.info) {
                            if client.set_eq_mode(eq_mode).is_ok() {
                                last_applied_headset_eq = Some(eq_mode);
                                if let Ok(st) = client.get_status() {
                                    rt.battery = Some(st.battery.clone());
                                    if st.battery.is_online {
                                        rt.headset_status = Some(st);
                                    }
                                }
                                let mut s = snapshot.lock().unwrap();
                                s.devices = devices.clone();
                            }
                        }
                    }
                }
                WorkerCommand::SaveConfig(new_cfg) => {
                    let status = match new_cfg.save() {
                        Ok(()) => StatusEvent::ConfigSaved,
                        Err(e) => StatusEvent::ConfigSaveFailed(e),
                    };
                    let mut s = snapshot.lock().unwrap();
                    s.config = new_cfg;
                    s.status = status;
                }
            }
        }

        // 2. Drain Win32 monitor events
        while let Ok(ev) = mon_rx.try_recv() {
            match ev {
                MonitorEvent::ForegroundChanged(exe_path) => {
                    pending_fg = Some((exe_path.clone(), Instant::now()));
                    if let Ok(mut s) = snapshot.lock() {
                        s.current_foreground = exe_path;
                    }
                }
                MonitorEvent::MouseActivity => {
                    let cfg_now = snapshot.lock().unwrap().config.clone();
                    // Retry profile switch if mouse was previously asleep
                    if let Some(target_profile) = pending_sleep_retry_profile {
                        for rt in devices.iter_mut().filter(|d| d.info.kind == DeviceKind::Mouse) {
                            if let Ok(client) = CompxClient::open(&rt.info) {
                                if client.set_profile(target_profile).is_ok() {
                                    last_applied_mouse_profile = Some(target_profile);
                                    pending_sleep_retry_profile = None;
                                    if let Ok(ms) = client.read_settings() {
                                        rt.mouse_settings = Some(ms);
                                    }
                                    if let Ok(mut s) = snapshot.lock() {
                                        s.devices = devices.clone();
                                        s.status = StatusEvent::SleepResumeProfileApplied(target_profile);
                                    }
                                    request_ui_repaint(&ui_ctx);
                                    break;
                                }
                            }
                        }
                    }

                    // Wake-up probe: if any Compx mouse was sleeping or missing settings, refresh it automatically
                    if last_wake_probe.elapsed() >= Duration::from_secs(3) {
                        let needs_wake_refresh = devices.iter().any(|d| {
                            d.info.protocol == ProtocolKind::Compx
                                && (d.mouse_settings.is_none()
                                    || d.last_error.is_some()
                                    || !d.battery.as_ref().is_some_and(|b| b.is_online))
                        });
                        if needs_wake_refresh {
                            last_wake_probe = Instant::now();
                            let mut any_updated = false;
                            for rt in devices
                                .iter_mut()
                                .filter(|d| d.info.protocol == ProtocolKind::Compx)
                            {
                                let was_ready = rt.mouse_settings.is_some()
                                    && rt.battery.as_ref().is_some_and(|b| b.is_online);
                                if !was_ready {
                                    refresh_single_device(rt, &mut notifier, &cfg_now, true);
                                    if rt.battery.as_ref().is_some_and(|b| b.is_online)
                                        || rt.mouse_settings.is_some()
                                    {
                                        any_updated = true;
                                    }
                                }
                            }
                            if any_updated {
                                if let Ok(mut s) = snapshot.lock() {
                                    s.devices = devices.clone();
                                    s.status = StatusEvent::DevicesConnected(devices.len());
                                }
                                request_ui_repaint(&ui_ctx);
                            }
                        }
                    }
                }
                MonitorEvent::DeviceChanged => {
                    pending_device_rescan = Some(Instant::now());
                }
            }
        }

        // 2b. Debounced HID hot-plug / power-resume rescan
        let cfg = snapshot.lock().unwrap().config.clone();
        if let Some(ts) = pending_device_rescan {
            if ts.elapsed() >= Duration::from_millis(450) {
                pending_device_rescan = None;
                last_poll = Instant::now();
                let topology_changed =
                    sync_and_refresh_devices(&mut devices, &mut notifier, &cfg, true, true);
                if topology_changed {
                    last_applied_mouse_profile = None;
                    last_applied_headset_eq = None;
                }
                let current_fg = {
                    let mut s = snapshot.lock().unwrap();
                    s.devices = devices.clone();
                    s.status = if devices.is_empty() {
                        StatusEvent::NoDevicesFound
                    } else {
                        StatusEvent::DevicesConnected(devices.len())
                    };
                    s.current_foreground.clone()
                };
                if topology_changed && cfg.auto_profile_enabled && !current_fg.is_empty() {
                    pending_fg = Some((current_fg, Instant::now()));
                }
                request_ui_repaint(&ui_ctx);
            }
        }

        // 3. Apply debounced auto-profile switch (300ms default)
        if let Some((ref exe_path, ts)) = pending_fg {
            if ts.elapsed() >= Duration::from_millis(cfg.debounce_ms) {
                let exe_path = exe_path.clone();
                pending_fg = None;

                if cfg.auto_profile_enabled {
                    let matched = cfg.match_rule(&exe_path);
                    let target_mouse = matched
                        .and_then(|r| r.mouse_profile)
                        .unwrap_or(cfg.default_mouse_profile);
                    let target_eq = matched
                        .and_then(|r| r.headset_eq)
                        .or(cfg.default_headset_eq);
                    let rule_name = matched.map(|r| r.name.clone());

                    if let Ok(mut s) = snapshot.lock() {
                        s.active_rule_name = rule_name.clone();
                    }

                    if last_applied_mouse_profile != Some(target_mouse) {
                        let mut switched = false;
                        for rt in devices.iter_mut().filter(|d| d.info.kind == DeviceKind::Mouse) {
                            if let Ok(client) = CompxClient::open(&rt.info) {
                                match client.set_profile(target_mouse) {
                                    Ok(()) => {
                                        last_applied_mouse_profile = Some(target_mouse);
                                        pending_sleep_retry_profile = None;
                                        if let Ok(ms) = client.read_settings() {
                                            rt.mouse_settings = Some(ms);
                                        }
                                        switched = true;
                                    }
                                    Err(_) => {
                                        // Mouse might be asleep; retry on next mouse movement
                                        pending_sleep_retry_profile = Some(target_mouse);
                                    }
                                }
                            }
                        }
                        if switched {
                            if let Ok(mut s) = snapshot.lock() {
                                s.devices = devices.clone();
                                s.status = StatusEvent::AutoSwitched {
                                    rule_name: rule_name.clone(),
                                    profile: target_mouse,
                                };
                            }
                            request_ui_repaint(&ui_ctx);
                        }
                    }

                    if let Some(eq) = target_eq {
                        if last_applied_headset_eq != Some(eq) {
                            for rt in devices.iter_mut().filter(|d| d.info.kind == DeviceKind::Headset) {
                                if let Ok(client) = BolutekClient::open(&rt.info) {
                                    if client.set_eq_mode(eq).is_ok() {
                                        last_applied_headset_eq = Some(eq);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 4. Adaptive periodic auto-refresh (fast when UI window is open, configured interval in tray)
        let ui_visible_now = ui_visible.load(Ordering::Acquire);
        let configured_poll = Duration::from_secs(cfg.battery_alert.poll_interval_secs.max(10));
        let has_sleeping = devices.iter().any(|d| {
            d.battery.as_ref().is_some_and(|b| !b.is_online)
                || (d.info.kind == DeviceKind::Mouse && d.mouse_settings.is_none())
        });
        let poll_interval = if ui_visible_now {
            Duration::from_secs(if has_sleeping { 10 } else { 5 }).min(configured_poll)
        } else {
            configured_poll
        };
        if last_poll.elapsed() >= poll_interval {
            last_poll = Instant::now();
            let was_empty = devices.is_empty();
            let topology_changed = sync_and_refresh_devices(
                &mut devices,
                &mut notifier,
                &cfg,
                true,
                ui_visible_now,
            );
            if topology_changed {
                last_applied_mouse_profile = None;
                last_applied_headset_eq = None;
            }
            let current_fg = {
                let mut s = snapshot.lock().unwrap();
                s.devices = devices.clone();
                if topology_changed || was_empty || devices.is_empty() {
                    s.status = if devices.is_empty() {
                        StatusEvent::NoDevicesFound
                    } else {
                        StatusEvent::DevicesConnected(devices.len())
                    };
                }
                s.current_foreground.clone()
            };
            if topology_changed && cfg.auto_profile_enabled && !current_fg.is_empty() {
                pending_fg = Some((current_fg, Instant::now()));
            }
            request_ui_repaint(&ui_ctx);
        }

        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::SensorKind;
    use std::ffi::CString;

    fn sample_discovered(path: &str, name: &str) -> DiscoveredDevice {
        DiscoveredDevice {
            path: CString::new(path).unwrap(),
            path_display: path.to_string(),
            vid: 0x373B,
            pid: 0x1001,
            usage_page: 0xFF02,
            usage: 0x0002,
            name: name.to_string(),
            product_string: name.to_string(),
            kind: DeviceKind::Mouse,
            protocol: ProtocolKind::Compx,
            sensor: SensorKind::Paw3950Ultra,
        }
    }

    fn sample_runtime(path: &str, name: &str, level: u8) -> DeviceRuntime {
        DeviceRuntime {
            info: sample_discovered(path, name),
            battery: Some(BatteryInfo {
                level,
                is_charging: false,
                is_online: true,
                voltage_mv: Some(4100),
            }),
            mouse_settings: Some(MouseSettings::default()),
            headset_status: None,
            last_error: None,
        }
    }

    #[test]
    fn test_reconcile_device_list_preserves_existing_and_detects_hotplug() {
        let prev = vec![
            sample_runtime("\\\\hid#mouse1", "ATK F1", 80),
            sample_runtime("\\\\hid#old", "Old Mouse", 50),
        ];
        let discovered = vec![
            sample_discovered("\\\\hid#mouse1", "ATK F1"),
            sample_discovered("\\\\hid#headset1", "ATK Mercury"),
        ];

        let (next, changed, is_new) = reconcile_device_list(prev, discovered);
        assert!(changed);
        assert_eq!(next.len(), 2);
        assert_eq!(is_new, vec![false, true]);
        // Existing device preserves cached battery & settings
        assert_eq!(next[0].battery.as_ref().unwrap().level, 80);
        assert!(next[0].mouse_settings.is_some());
        // New device is flagged as new and starts empty for querying
        assert_eq!(next[1].info.name, "ATK Mercury");
        assert!(next[1].battery.is_none());
    }

    #[test]
    fn test_reconcile_device_list_unchanged_topology() {
        let prev = vec![sample_runtime("\\\\hid#mouse1", "ATK F1", 72)];
        let discovered = vec![sample_discovered("\\\\hid#mouse1", "ATK F1")];

        let (next, changed, is_new) = reconcile_device_list(prev, discovered);
        assert!(!changed);
        assert_eq!(is_new, vec![false]);
        assert_eq!(next[0].battery.as_ref().unwrap().level, 72);
    }
}
