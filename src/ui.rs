use crate::autostart;
use crate::config::{AppConfig, ProfileRule, WEB_DRIVER_URL};
use crate::i18n::{self, Strings};
use crate::monitor::{self, ActiveWindowInfo};
use crate::protocol::compx::MouseSettings;
use crate::protocol::DeviceKind;
use crate::state::{BackendHandle, DeviceRuntime, WorkerCommand};
use crate::tray::{self, TraySharedState};
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Devices,
    Mouse,
    Headset,
    AutoProfile,
    Settings,
}

pub struct OpenAtkApp {
    backend: BackendHandle,
    tray_shared: Option<Arc<TraySharedState>>,
    tab: Tab,
    selected_mouse_path: Option<String>,
    selected_headset_path: Option<String>,
    mouse_draft: Option<MouseSettings>,
    mouse_draft_loaded_for: Option<String>,
    headset_eq: u8,
    headset_surround_71: bool,
    headset_spatial: bool,
    headset_sidetone_on: bool,
    headset_sidetone_vol: u8,
    headset_auto_off: u8,
    headset_draft_loaded_for: Option<String>,
    cfg_draft: AppConfig,
    new_rule_name: String,
    new_rule_exe: String,
    new_rule_mouse_profile: u8,
    new_rule_use_mouse: bool,
    new_rule_headset_eq: u8,
    new_rule_use_headset: bool,
    show_window_picker: bool,
    active_windows: Vec<ActiveWindowInfo>,
    window_picker_filter: String,
    last_auto_rule_name: Option<String>,
    autostart_enabled: bool,
    start_minimized: bool,
    initial_frame_done: bool,
    did_initial_hide: bool,
    quitting: bool,
    show_web_driver_warning: bool,
    web_driver_dont_warn_draft: bool,
    web_driver_open_error: Option<String>,
}

impl OpenAtkApp {
    pub fn new(cc: &eframe::CreationContext<'_>, backend: BackendHandle, start_minimized: bool) -> Self {
        install_korean_font(&cc.egui_ctx);
        let cfg_draft = backend.snapshot.lock().unwrap().config.clone();
        let hwnd_raw = cc
            .window_handle()
            .ok()
            .and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
                _ => None,
            })
            .unwrap_or(0);
        let tray_shared = tray::init(
            &cfg_draft.language,
            hwnd_raw,
            cc.egui_ctx.clone(),
            BackendHandle {
                snapshot: Arc::clone(&backend.snapshot),
                cmd_tx: backend.cmd_tx.clone(),
            },
        )
        .ok();

        Self {
            backend,
            tray_shared,
            tab: Tab::Devices,
            selected_mouse_path: None,
            selected_headset_path: None,
            mouse_draft: None,
            mouse_draft_loaded_for: None,
            headset_eq: 0,
            headset_surround_71: false,
            headset_spatial: false,
            headset_sidetone_on: false,
            headset_sidetone_vol: 5,
            headset_auto_off: 10,
            headset_draft_loaded_for: None,
            cfg_draft,
            new_rule_name: String::new(),
            new_rule_exe: String::new(),
            new_rule_mouse_profile: 1,
            new_rule_use_mouse: true,
            new_rule_headset_eq: 0,
            new_rule_use_headset: false,
            show_window_picker: false,
            active_windows: Vec::new(),
            window_picker_filter: String::new(),
            last_auto_rule_name: None,
            autostart_enabled: autostart::is_enabled(),
            start_minimized,
            initial_frame_done: false,
            did_initial_hide: false,
            quitting: false,
            show_web_driver_warning: false,
            web_driver_dont_warn_draft: false,
            web_driver_open_error: None,
        }
    }

    fn sync_selections(&mut self, devices: &[DeviceRuntime]) {
        if self.selected_mouse_path.is_none() {
            if let Some(m) = devices.iter().find(|d| d.info.kind == DeviceKind::Mouse) {
                self.selected_mouse_path = Some(m.info.path_display.clone());
            }
        }
        if self.selected_headset_path.is_none() {
            if let Some(h) = devices.iter().find(|d| d.info.kind == DeviceKind::Headset) {
                self.selected_headset_path = Some(h.info.path_display.clone());
            }
        }

        if let Some(ref mp) = self.selected_mouse_path {
            if self.mouse_draft_loaded_for.as_deref() != Some(mp.as_str()) {
                if let Some(m) = devices.iter().find(|d| &d.info.path_display == mp) {
                    if let Some(ref ms) = m.mouse_settings {
                        self.mouse_draft = Some(ms.clone());
                        self.mouse_draft_loaded_for = Some(mp.clone());
                    }
                }
            }
        }

        if let Some(ref hp) = self.selected_headset_path {
            if self.headset_draft_loaded_for.as_deref() != Some(hp.as_str()) {
                if let Some(h) = devices.iter().find(|d| &d.info.path_display == hp) {
                    if let Some(ref st) = h.headset_status {
                        self.headset_eq = st.eq_mode;
                        self.headset_surround_71 = st.surround_71;
                        self.headset_spatial = st.spatial_sound;
                        self.headset_sidetone_on = st.sidetone_on;
                        self.headset_sidetone_vol = st.sidetone_volume;
                        self.headset_auto_off = st.auto_power_off;
                        self.headset_draft_loaded_for = Some(hp.clone());
                    }
                }
            }
        }
    }
}

impl Drop for OpenAtkApp {
    fn drop(&mut self) {
        tray::shutdown();
    }
}

impl eframe::App for OpenAtkApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Hide after frame 0 completes because eframe calls window.set_visible(true) after the first frame.
        if self.start_minimized && !self.did_initial_hide {
            if self.initial_frame_done {
                self.did_initial_hide = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                ctx.request_repaint();
            }
        }
        self.initial_frame_done = true;

        // Intercept window close button -> hide to tray unless Quit was clicked
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.tray_shared.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        if let Some(ref shared) = self.tray_shared {
            if shared.pending_show.swap(false, Ordering::AcqRel) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            if shared.draft_dirty.swap(false, Ordering::AcqRel) {
                self.mouse_draft_loaded_for = None;
                self.headset_draft_loaded_for = None;
            }
        }

        let snap = self.backend.snapshot.lock().unwrap().clone();
        self.sync_selections(&snap.devices);
        let lang = i18n::normalize_code(&self.cfg_draft.language);
        let s = i18n::strings(&lang);

        if self.tray_shared.is_some() {
            tray::set_language(&lang);
        }

        if self.cfg_draft.use_web_driver && matches!(self.tab, Tab::Mouse | Tab::Headset) {
            self.tab = Tab::Devices;
        }

        // Top navigation bar
        egui::TopBottomPanel::top("top_nav").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("OpenATKHUB");
                ui.separator();
                ui.selectable_value(&mut self.tab, Tab::Devices, &s.tab_devices);
                if !self.cfg_draft.use_web_driver {
                    ui.selectable_value(&mut self.tab, Tab::Mouse, &s.tab_mouse);
                    ui.selectable_value(&mut self.tab, Tab::Headset, &s.tab_headset);
                }
                ui.selectable_value(&mut self.tab, Tab::AutoProfile, &s.tab_auto_profile);
                ui.selectable_value(&mut self.tab, Tab::Settings, &s.tab_settings);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(&s.btn_refresh).clicked() {
                        self.mouse_draft_loaded_for = None;
                        self.headset_draft_loaded_for = None;
                        let _ = self.backend.cmd_tx.send(WorkerCommand::RefreshAll);
                    }
                });
            });
        });

        // Bottom status bar
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(snap.status.format(&lang));
                if let Some(ref rule) = snap.active_rule_name {
                    ui.separator();
                    ui.label(s.fmt1(&s.active_rule_tpl, rule));
                }
            });
        });

        // Main tab contents
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                Tab::Devices => self.render_devices_tab(ui, &snap.devices, &s),
                Tab::Mouse => self.render_mouse_tab(ui, &snap.devices, &s),
                Tab::Headset => self.render_headset_tab(ui, &snap.devices, &s),
                Tab::AutoProfile => self.render_auto_profile_tab(ui, &snap.current_foreground, &s),
                Tab::Settings => self.render_settings_tab(ui, &s),
            });
        });

        self.render_web_driver_warning_modal(ctx, &s);

        ctx.request_repaint_after(Duration::from_millis(500));
    }
}

impl OpenAtkApp {
    fn render_devices_tab(&mut self, ui: &mut egui::Ui, devices: &[DeviceRuntime], s: &Strings) {
        ui.heading(&s.devices_heading);
        ui.add_space(6.0);

        let use_web_driver = self.cfg_draft.use_web_driver;
        if use_web_driver {
            let mut open_requested = false;
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(&s.web_driver_mode_notice);
                    if ui.button(&s.btn_change_device_settings).clicked() {
                        open_requested = true;
                    }
                });
            });
            if let Some(ref err) = self.web_driver_open_error {
                ui.colored_label(egui::Color32::RED, s.fmt1(&s.web_driver_open_failed_tpl, err));
            }
            if open_requested {
                self.request_open_web_driver();
            }
            ui.add_space(6.0);
        }

        if devices.is_empty() {
            ui.label(&s.devices_empty);
            return;
        }

        let mut open_from_card = false;
        for d in devices {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let kind_str = if d.info.kind == DeviceKind::Mouse {
                        &s.kind_mouse
                    } else {
                        &s.kind_headset
                    };
                    ui.strong(format!("[{kind_str}] {}", d.info.name));
                    ui.label(format!(
                        "(VID:{:04X} PID:{:04X} UP:{:04X} U:{})",
                        d.info.vid, d.info.pid, d.info.usage_page, d.info.usage
                    ));
                });

                if let Some(ref b) = d.battery {
                    ui.horizontal(|ui| {
                        let status = if !b.is_online {
                            s.status_sleeping_offline.clone()
                        } else if b.is_charging {
                            s.fmt1(&s.battery_charging_tpl, &b.level)
                        } else {
                            format!("{}%", b.level)
                        };
                        ui.label(s.fmt1(&s.battery_label_tpl, &status));
                        if let Some(mv) = b.voltage_mv {
                            let volts = format!("{:.2}", mv as f32 / 1000.0);
                            ui.label(s.fmt1(&s.voltage_label_tpl, &volts));
                        }
                    });
                    if b.is_online {
                        ui.add(egui::ProgressBar::new(b.level as f32 / 100.0).show_percentage());
                    }
                } else if let Some(ref err) = d.last_error {
                    ui.colored_label(egui::Color32::YELLOW, s.fmt1(&s.status_query_error_tpl, err));
                }

                if let Some(ref ms) = d.mouse_settings {
                    ui.horizontal(|ui| {
                        ui.label(s.format(
                            &s.mouse_summary_tpl,
                            &[
                                &(ms.profile + 1),
                                &ms.polling_rate_hz,
                                &(ms.current_dpi_stage + 1),
                                &ms.dpi_stages_count,
                                &ms.firmware_version,
                            ],
                        ));
                    });
                    ui.horizontal(|ui| {
                        ui.label(&s.quick_profile_switch);
                        for p in 0..4u8 {
                            if ui.selectable_label(ms.profile == p, format!("P{}", p + 1)).clicked() {
                                let _ = self.backend.cmd_tx.send(WorkerCommand::SetMouseProfile {
                                    path: d.info.path_display.clone(),
                                    profile: p,
                                });
                                self.mouse_draft_loaded_for = None;
                            }
                        }
                    });
                }

                if let Some(ref hs) = d.headset_status {
                    if hs.battery.is_online {
                        let eq_name = match hs.eq_mode {
                            0 => "Game 1",
                            1 => "Game 2",
                            2 => "Custom",
                            _ => "Unknown",
                        };
                        let s71 = if hs.surround_71 { &s.on_label } else { &s.off_label };
                        let sp = if hs.spatial_sound { &s.on_label } else { &s.off_label };
                        ui.label(s.format(
                            &s.headset_summary_tpl,
                            &[&eq_name, &s71, &sp, &hs.headset_version],
                        ));
                    }
                }

                if use_web_driver {
                    ui.add_space(4.0);
                    if ui.button(&s.btn_change_device_settings).clicked() {
                        open_from_card = true;
                    }
                }
            });
            ui.add_space(6.0);
        }
        if open_from_card {
            self.request_open_web_driver();
        }
    }

    fn render_mouse_tab(&mut self, ui: &mut egui::Ui, devices: &[DeviceRuntime], s: &Strings) {
        let mice: Vec<&DeviceRuntime> = devices.iter().filter(|d| d.info.kind == DeviceKind::Mouse).collect();
        if mice.is_empty() {
            ui.label(&s.mouse_none);
            return;
        }

        let Some(ref path) = self.selected_mouse_path.clone() else {
            return;
        };

        if let Some(m) = mice.iter().find(|d| &d.info.path_display == path) {
            ui.heading(s.fmt1(&s.mouse_heading_tpl, &m.info.name));
        }

        let Some(ref mut draft) = self.mouse_draft else {
            ui.label(&s.mouse_loading_hint);
            return;
        };

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(&s.mouse_onboard_profile);
            for p in 0..4u8 {
                if ui
                    .selectable_label(draft.profile == p, s.fmt1(&s.mouse_profile_tpl, &(p + 1)))
                    .clicked()
                {
                    draft.profile = p;
                    let _ = self.backend.cmd_tx.send(WorkerCommand::SetMouseProfile {
                        path: path.clone(),
                        profile: p,
                    });
                    self.mouse_draft_loaded_for = None;
                }
            }
        });

        ui.separator();
        ui.horizontal(|ui| {
            ui.label(&s.mouse_polling_rate);
            for hz in [125u16, 250, 500, 1000, 2000, 4000, 8000] {
                ui.selectable_value(&mut draft.polling_rate_hz, hz, format!("{hz}"));
            }
        });

        ui.separator();
        ui.horizontal(|ui| {
            ui.label(&s.mouse_dpi_stages);
            if ui.add(egui::Slider::new(&mut draft.dpi_stages_count, 1..=8)).changed() {
                draft.dpi_values.resize(draft.dpi_stages_count as usize, (800, 800));
                if draft.current_dpi_stage >= draft.dpi_stages_count {
                    draft.current_dpi_stage = draft.dpi_stages_count - 1;
                }
            }
        });

        ui.label(&s.mouse_dpi_stage_hint);
        for i in 0..(draft.dpi_stages_count as usize) {
            if i >= draft.dpi_values.len() {
                draft.dpi_values.push((800, 800));
            }
            ui.horizontal(|ui| {
                ui.selectable_value(
                    &mut draft.current_dpi_stage,
                    i as u8,
                    s.fmt1(&s.mouse_stage_tpl, &(i + 1)),
                );
                let (ref mut x, ref mut y) = draft.dpi_values[i];
                let mut val = *x;
                if ui
                    .add(egui::DragValue::new(&mut val).speed(50).range(50..=30000).suffix(" DPI"))
                    .changed()
                {
                    *x = val;
                    *y = val;
                }
            });
        }

        ui.separator();
        ui.horizontal(|ui| {
            ui.label(&s.mouse_debounce);
            ui.add(egui::Slider::new(&mut draft.debounce_ms, 0..=20));
        });

        ui.horizontal(|ui| {
            ui.label(&s.mouse_lod);
            if draft.lod >= 7 {
                // PAW3950Ultra 0.1mm precision (7 = 0.7mm .. 17 = 1.7mm)
                ui.add(egui::Slider::new(&mut draft.lod, 7..=17).custom_formatter(|v, _| format!("{:.1}mm", v / 10.0)));
            } else {
                ui.selectable_value(&mut draft.lod, 0, &s.mouse_lod_low);
                ui.selectable_value(&mut draft.lod, 1, &s.mouse_lod_mid);
                ui.selectable_value(&mut draft.lod, 2, &s.mouse_lod_high);
            }
        });

        ui.horizontal(|ui| {
            ui.label(&s.mouse_sensor_mode);
            ui.selectable_value(&mut draft.sensor_mode, 0, &s.mouse_sensor_lp);
            ui.selectable_value(&mut draft.sensor_mode, 1, &s.mouse_sensor_hp);
            ui.selectable_value(&mut draft.sensor_mode, 2, &s.mouse_sensor_corded);
        });

        ui.horizontal(|ui| {
            ui.label(&s.mouse_sleep_time);
            ui.add(egui::Slider::new(&mut draft.sleep_time_sec, 10..=1800).step_by(10.0));
        });

        ui.horizontal(|ui| {
            ui.checkbox(&mut draft.motion_sync, &s.mouse_motion_sync);
            ui.checkbox(&mut draft.angle_snapping, &s.mouse_angle_snapping);
            ui.checkbox(&mut draft.ripple_control, &s.mouse_ripple_control);
        });

        ui.add_space(10.0);
        if ui.button(&s.mouse_apply_btn).clicked() {
            let _ = self.backend.cmd_tx.send(WorkerCommand::ApplyMouseSettings {
                path: path.clone(),
                settings: draft.clone(),
            });
        }
    }

    fn render_headset_tab(&mut self, ui: &mut egui::Ui, devices: &[DeviceRuntime], s: &Strings) {
        let headsets: Vec<&DeviceRuntime> = devices.iter().filter(|d| d.info.kind == DeviceKind::Headset).collect();
        if headsets.is_empty() {
            ui.label(&s.headset_none);
            return;
        }
        let Some(ref path) = self.selected_headset_path.clone() else {
            return;
        };
        let selected_headset = headsets.iter().find(|d| &d.info.path_display == path);
        if let Some(h) = selected_headset {
            ui.heading(s.fmt1(&s.headset_heading_tpl, &h.info.name));
            if h.battery.as_ref().is_some_and(|b| !b.is_online) {
                ui.add_space(4.0);
                ui.colored_label(egui::Color32::YELLOW, &s.headset_sleeping_hint);
            }
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(&s.headset_eq_mode);
            ui.selectable_value(&mut self.headset_eq, 0, "Game 1");
            ui.selectable_value(&mut self.headset_eq, 1, "Game 2");
            ui.selectable_value(&mut self.headset_eq, 2, "Custom");
        });

        ui.checkbox(&mut self.headset_surround_71, &s.headset_surround_71);
        ui.checkbox(&mut self.headset_spatial, &s.headset_spatial_sound);
        ui.checkbox(&mut self.headset_sidetone_on, &s.headset_sidetone_on);
        ui.horizontal(|ui| {
            ui.label(&s.headset_sidetone_vol);
            ui.add(egui::Slider::new(&mut self.headset_sidetone_vol, 0..=15));
        });
        ui.horizontal(|ui| {
            ui.label(&s.headset_auto_off);
            ui.add(egui::Slider::new(&mut self.headset_auto_off, 0..=60));
        });

        ui.add_space(10.0);
        if ui.button(&s.headset_apply_btn).clicked() {
            let _ = self.backend.cmd_tx.send(WorkerCommand::ApplyHeadsetSettings {
                path: path.clone(),
                eq_mode: self.headset_eq,
                surround_71: self.headset_surround_71,
                spatial_sound: self.headset_spatial,
                sidetone_on: self.headset_sidetone_on,
                sidetone_volume: self.headset_sidetone_vol,
                auto_power_off: self.headset_auto_off,
            });
        }
    }

    fn render_auto_profile_tab(&mut self, ui: &mut egui::Ui, current_fg: &str, s: &Strings) {
        ui.heading(&s.auto_heading);
        ui.add_space(4.0);
        ui.checkbox(&mut self.cfg_draft.auto_profile_enabled, &s.auto_enable);

        ui.horizontal(|ui| {
            ui.label(&s.auto_default_mouse);
            for p in 0..4u8 {
                ui.selectable_value(&mut self.cfg_draft.default_mouse_profile, p, format!("P{}", p + 1));
            }
        });

        ui.horizontal(|ui| {
            ui.label(&s.auto_debounce);
            ui.add(egui::Slider::new(&mut self.cfg_draft.debounce_ms, 100..=1500));
        });

        ui.label(s.fmt1(&s.auto_current_fg_tpl, &current_fg));
        ui.separator();

        ui.strong(&s.auto_rules_heading);
        let mut remove_idx = None;
        for (idx, rule) in self.cfg_draft.rules.iter().enumerate() {
            ui.horizontal(|ui| {
                let mp = rule
                    .mouse_profile
                    .map(|p| s.fmt1(&s.auto_rule_mouse_tpl, &(p + 1)))
                    .unwrap_or_else(|| "-".to_string());
                let eq = rule
                    .headset_eq
                    .map(|e| s.fmt1(&s.auto_rule_headset_tpl, &(e + 1)))
                    .unwrap_or_else(|| "-".to_string());
                ui.label(format!("{} | {} → {mp} / {eq}", rule.name, rule.match_exe));
                if ui.button(&s.btn_delete).clicked() {
                    remove_idx = Some(idx);
                }
            });
        }
        if let Some(i) = remove_idx {
            self.cfg_draft.rules.remove(i);
            let _ = self.backend.cmd_tx.send(WorkerCommand::SaveConfig(self.cfg_draft.clone()));
        }

        ui.separator();
        ui.strong(&s.auto_add_heading);
        ui.horizontal(|ui| {
            ui.label(&s.auto_rule_name);
            ui.text_edit_singleline(&mut self.new_rule_name);
        });
        ui.horizontal(|ui| {
            ui.label(&s.auto_rule_exe);
            ui.text_edit_singleline(&mut self.new_rule_exe);
            if ui.button(&s.btn_browse).clicked() {
                if let Some(path) = rfd::FileDialog::new().add_filter("Executable", &["exe"]).pick_file() {
                    if let Some(fname) = path.file_name().and_then(|s| s.to_str()) {
                        self.apply_selected_exe(fname);
                    }
                }
            }
            let picker_label = if self.show_window_picker {
                &s.btn_window_picker_close
            } else {
                &s.btn_window_picker_open
            };
            if ui.button(picker_label).clicked() {
                self.show_window_picker = !self.show_window_picker;
                if self.show_window_picker {
                    self.active_windows = monitor::list_active_windows();
                    self.window_picker_filter.clear();
                }
            }
        });
        if self.show_window_picker {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(&s.window_picker_title);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(&s.btn_close).clicked() {
                            self.show_window_picker = false;
                        }
                        if ui.button(&s.btn_refresh_list).clicked() {
                            self.active_windows = monitor::list_active_windows();
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(&s.label_search);
                    ui.text_edit_singleline(&mut self.window_picker_filter);
                });
                ui.add_space(4.0);

                let filter = self.window_picker_filter.trim().to_ascii_lowercase();
                let mut selected_exe: Option<String> = None;

                egui::ScrollArea::vertical()
                    .id_salt("active_window_picker_scroll")
                    .max_height(150.0)
                    .show(ui, |ui| {
                        let mut shown = 0usize;
                        for win in &self.active_windows {
                            if !filter.is_empty()
                                && !win.title.to_ascii_lowercase().contains(&filter)
                                && !win.exe_name.to_ascii_lowercase().contains(&filter)
                            {
                                continue;
                            }
                            shown += 1;
                            let display_title = truncate_chars(&win.title, 48);
                            let label = format!("{display_title} ({})", win.exe_name);
                            let is_selected = self.new_rule_exe.eq_ignore_ascii_case(&win.exe_name);
                            let resp = ui
                                .selectable_label(is_selected, label)
                                .on_hover_text(&win.exe_path);
                            if resp.clicked() {
                                selected_exe = Some(win.exe_name.clone());
                            }
                        }
                        if shown == 0 {
                            ui.label(&s.window_picker_empty);
                        }
                    });

                if let Some(exe) = selected_exe {
                    self.apply_selected_exe(&exe);
                    self.show_window_picker = false;
                }
            });
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.new_rule_use_mouse, &s.auto_use_mouse);
            if self.new_rule_use_mouse {
                for p in 0..4u8 {
                    ui.selectable_value(&mut self.new_rule_mouse_profile, p, format!("P{}", p + 1));
                }
            }
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.new_rule_use_headset, &s.auto_use_headset);
            if self.new_rule_use_headset {
                ui.selectable_value(&mut self.new_rule_headset_eq, 0, "Game 1");
                ui.selectable_value(&mut self.new_rule_headset_eq, 1, "Game 2");
                ui.selectable_value(&mut self.new_rule_headset_eq, 2, "Custom");
            }
        });

        ui.horizontal(|ui| {
            if ui.button(&s.btn_add_rule).clicked() && !self.new_rule_exe.trim().is_empty() {
                let name = if self.new_rule_name.trim().is_empty() {
                    self.new_rule_exe.trim().to_string()
                } else {
                    self.new_rule_name.trim().to_string()
                };
                self.cfg_draft.rules.push(ProfileRule {
                    name,
                    match_exe: self.new_rule_exe.trim().to_string(),
                    mouse_profile: if self.new_rule_use_mouse {
                        Some(self.new_rule_mouse_profile)
                    } else {
                        None
                    },
                    headset_eq: if self.new_rule_use_headset {
                        Some(self.new_rule_headset_eq)
                    } else {
                        None
                    },
                });
                self.new_rule_name.clear();
                self.new_rule_exe.clear();
                self.last_auto_rule_name = None;
                self.show_window_picker = false;
                let _ = self.backend.cmd_tx.send(WorkerCommand::SaveConfig(self.cfg_draft.clone()));
            }
            if ui.button(&s.btn_save_config).clicked() {
                let _ = self.backend.cmd_tx.send(WorkerCommand::SaveConfig(self.cfg_draft.clone()));
            }
        });
    }

    fn render_settings_tab(&mut self, ui: &mut egui::Ui, s: &Strings) {
        ui.heading(&s.settings_heading);
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.label(&s.settings_language);
            let prev_lang = self.cfg_draft.language.clone();
            let current_name = i18n::locale_name(&self.cfg_draft.language);
            let locales = i18n::available_locales();
            egui::ComboBox::from_id_salt("app_language_combo")
                .selected_text(current_name)
                .show_ui(ui, |ui| {
                    for loc in &locales {
                        ui.selectable_value(&mut self.cfg_draft.language, loc.code.clone(), &loc.name);
                    }
                });
            if ui.button(&s.settings_reload_languages).clicked() {
                i18n::reload_locales();
                if self.tray_shared.is_some() {
                    tray::refresh_labels(&self.cfg_draft.language);
                }
            }
            if self.cfg_draft.language != prev_lang {
                let _ = self.backend.cmd_tx.send(WorkerCommand::SaveConfig(self.cfg_draft.clone()));
            }
        });
        if let Some(dir) = i18n::user_locales_dir() {
            ui.small(format!("JSON locales: {}", dir.display()));
        }

        ui.separator();
        ui.checkbox(&mut self.cfg_draft.battery_alert.enabled, &s.settings_battery_enable);
        ui.horizontal(|ui| {
            ui.label(&s.settings_battery_threshold);
            ui.add(egui::Slider::new(&mut self.cfg_draft.battery_alert.threshold, 5..=50));
        });
        ui.horizontal(|ui| {
            ui.label(&s.settings_battery_span);
            ui.add(egui::Slider::new(&mut self.cfg_draft.battery_alert.level_span, 1..=20));
        });
        ui.horizontal(|ui| {
            ui.label(&s.settings_poll_interval);
            ui.add(egui::Slider::new(&mut self.cfg_draft.battery_alert.poll_interval_secs, 15..=600));
        });

        ui.separator();
        if ui
            .checkbox(&mut self.cfg_draft.use_web_driver, &s.settings_use_web_driver)
            .changed()
        {
            if self.cfg_draft.use_web_driver && matches!(self.tab, Tab::Mouse | Tab::Headset) {
                self.tab = Tab::Devices;
            }
            let _ = self.backend.cmd_tx.send(WorkerCommand::SaveConfig(self.cfg_draft.clone()));
        }
        if self.cfg_draft.use_web_driver {
            ui.indent("web_driver_sub_opts", |ui| {
                if ui
                    .checkbox(
                        &mut self.cfg_draft.suppress_web_driver_warning,
                        &s.settings_suppress_web_warning,
                    )
                    .changed()
                {
                    let _ = self
                        .backend
                        .cmd_tx
                        .send(WorkerCommand::SaveConfig(self.cfg_draft.clone()));
                }
            });
        }

        ui.separator();
        if ui
            .checkbox(&mut self.autostart_enabled, &s.settings_autostart)
            .changed()
        {
            if autostart::set_enabled(self.autostart_enabled).is_err() {
                self.autostart_enabled = autostart::is_enabled();
            }
        }

        ui.add_space(8.0);
        if ui.button(&s.btn_save_config).clicked() {
            let _ = self.backend.cmd_tx.send(WorkerCommand::SaveConfig(self.cfg_draft.clone()));
        }
    }

    fn apply_selected_exe(&mut self, exe_name: &str) {
        self.new_rule_exe = exe_name.to_string();
        let stem = Path::new(exe_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(exe_name)
            .to_string();
        let can_autofill_name = self.new_rule_name.trim().is_empty()
            || self.last_auto_rule_name.as_deref() == Some(self.new_rule_name.trim());
        if can_autofill_name {
            self.new_rule_name = stem.clone();
            self.last_auto_rule_name = Some(stem);
        }
    }

    fn request_open_web_driver(&mut self) {
        if self.cfg_draft.suppress_web_driver_warning {
            self.launch_web_driver_url();
        } else {
            self.web_driver_dont_warn_draft = false;
            self.web_driver_open_error = None;
            self.show_web_driver_warning = true;
        }
    }

    fn launch_web_driver_url(&mut self) {
        match open_external_url(WEB_DRIVER_URL) {
            Ok(()) => self.web_driver_open_error = None,
            Err(e) => self.web_driver_open_error = Some(e),
        }
    }

    fn render_web_driver_warning_modal(&mut self, ctx: &egui::Context, s: &Strings) {
        if !self.show_web_driver_warning {
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_web_driver_warning = false;
            return;
        }

        egui::Area::new(egui::Id::new("web_driver_modal_backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(egui::Pos2::ZERO)
            .show(ctx, |ui| {
                let screen_rect = ctx.screen_rect();
                let resp = ui.allocate_rect(screen_rect, egui::Sense::click());
                ui.painter()
                    .rect_filled(screen_rect, 0.0, egui::Color32::from_black_alpha(140));
                let _ = resp;
            });

        let mut should_open = false;
        let mut should_close = false;
        egui::Window::new(&s.web_driver_modal_title)
            .id(egui::Id::new("web_driver_warning_modal"))
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([420.0, 0.0])
            .show(ctx, |ui| {
                ui.label(s.fmt1(&s.web_driver_modal_body_tpl, &WEB_DRIVER_URL));
                ui.add_space(8.0);
                ui.checkbox(&mut self.web_driver_dont_warn_draft, &s.web_driver_dont_warn_again);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button(&s.btn_open_url).clicked() {
                        should_open = true;
                    }
                    if ui.button(&s.btn_cancel).clicked() {
                        should_close = true;
                    }
                });
            });

        if should_open {
            if self.web_driver_dont_warn_draft {
                self.cfg_draft.suppress_web_driver_warning = true;
                let _ = self
                    .backend
                    .cmd_tx
                    .send(WorkerCommand::SaveConfig(self.cfg_draft.clone()));
            }
            self.show_web_driver_warning = false;
            self.launch_web_driver_url();
        } else if should_close {
            self.show_web_driver_warning = false;
        }
    }
}

fn open_external_url(url: &str) -> Result<(), String> {
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let hinst = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (hinst.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed (code {})", hinst.0 as isize))
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

fn install_korean_font(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\malgun.ttf",
        r"C:\Windows\Fonts\gulim.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("korean".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "korean".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .insert(0, "korean".to_owned());
            ctx.set_fonts(fonts);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::truncate_chars;

    #[test]
    fn test_truncate_chars_preserves_multibyte_boundaries() {
        assert_eq!(truncate_chars("짧은제목", 10), "짧은제목");
        assert_eq!(truncate_chars("가나다라마바", 3), "가나다...");
        assert_eq!(truncate_chars("abcdef", 6), "abcdef");
        assert_eq!(truncate_chars("abcdefg", 6), "abcdef...");
    }
}
