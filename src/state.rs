use crate::config::AppConfig;
use crate::i18n;
use crate::monitor::{self, MonitorEvent};
use crate::notify::BatteryNotifier;
use crate::protocol::bolutek::{BolutekClient, HeadsetStatus};
use crate::protocol::compx::{CompxClient, MouseSettings};
use crate::protocol::{discover_devices, BatteryInfo, DeviceKind, DiscoveredDevice, ProtocolKind};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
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

pub struct BackendHandle {
    pub snapshot: Arc<Mutex<SharedSnapshot>>,
    pub cmd_tx: Sender<WorkerCommand>,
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

    let snap_clone = Arc::clone(&snapshot);
    thread::Builder::new()
        .name("atk-worker".into())
        .spawn(move || worker_loop(snap_clone, cmd_rx, mon_rx))
        .expect("Failed to spawn worker thread");

    BackendHandle { snapshot, cmd_tx }
}

fn scan_and_query_all() -> Vec<DeviceRuntime> {
    let discovered = match discover_devices() {
        Ok(list) => list,
        Err(_) => return Vec::new(),
    };

    discovered
        .into_iter()
        .map(|info| {
            let mut rt = DeviceRuntime {
                info: info.clone(),
                battery: None,
                mouse_settings: None,
                headset_status: None,
                last_error: None,
            };
            match info.protocol {
                ProtocolKind::Compx => match CompxClient::open(&info) {
                    Ok(client) => {
                        match client.get_battery() {
                            Ok(b) => rt.battery = Some(b),
                            Err(e) => rt.last_error = Some(e),
                        }
                        if let Ok(ms) = client.read_settings() {
                            rt.mouse_settings = Some(ms);
                        }
                    }
                    Err(e) => rt.last_error = Some(e),
                },
                ProtocolKind::Bolutek => match BolutekClient::open(&info) {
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
        })
        .collect()
}

fn refresh_batteries(devices: &mut [DeviceRuntime], notifier: &mut BatteryNotifier, cfg: &AppConfig) {
    for rt in devices.iter_mut() {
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
                            rt.battery = Some(b);
                            rt.last_error = None;
                        }
                        Err(e) => rt.last_error = Some(e),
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
}

fn worker_loop(
    snapshot: Arc<Mutex<SharedSnapshot>>,
    cmd_rx: Receiver<WorkerCommand>,
    mon_rx: Receiver<MonitorEvent>,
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

    let mut last_poll = Instant::now();
    let mut pending_fg: Option<(String, Instant)> = None;
    let mut last_applied_mouse_profile: Option<u8> = None;
    let mut last_applied_headset_eq: Option<u8> = None;
    let mut pending_sleep_retry_profile: Option<u8> = None;

    loop {
        // 1. Drain UI/tray commands
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                WorkerCommand::RefreshAll => {
                    devices = scan_and_query_all();
                    let mut s = snapshot.lock().unwrap();
                    s.devices = devices.clone();
                    s.status = if devices.is_empty() {
                        StatusEvent::NoDevicesFound
                    } else {
                        StatusEvent::DevicesRefreshed(devices.len())
                    };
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
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        // 3. Apply debounced auto-profile switch (300ms default)
        let cfg = snapshot.lock().unwrap().config.clone();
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

        // 4. Periodic battery poll
        let poll_interval = Duration::from_secs(cfg.battery_alert.poll_interval_secs.max(10));
        if last_poll.elapsed() >= poll_interval {
            last_poll = Instant::now();
            if devices.is_empty() {
                devices = scan_and_query_all();
            } else {
                refresh_batteries(&mut devices, &mut notifier, &cfg);
            }
            if let Ok(mut s) = snapshot.lock() {
                s.devices = devices.clone();
            }
        }

        thread::sleep(Duration::from_millis(50));
    }
}
