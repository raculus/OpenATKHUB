use crate::app_icon;
use crate::autostart;
use crate::config::{
    merge_unique_exes, parse_exe_entries, push_unique_exe, AppConfig, ProfileRule, ThemeMode,
    WEB_DRIVER_URL,
};
use crate::i18n::{self, Strings};
use crate::monitor::{self, ActiveWindowInfo};
use crate::protocol::bolutek::HeadsetStatus;
use crate::protocol::compx::MouseSettings;
use crate::protocol::DeviceKind;
use crate::state::{BackendHandle, DeviceRuntime, StatusEvent, WorkerCommand};
use crate::theme::{self, icons, Palette};
use crate::tray::{
    self, TraySharedState, TAB_REQ_DEVICES, TAB_REQ_HEADSET, TAB_REQ_MOUSE, TAB_REQ_NONE,
    TAB_REQ_SETTINGS,
};
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, IsZoomed, SetWindowLongPtrW, GWLP_WNDPROC, SET_WINDOW_POS_FLAGS, SWP_NOMOVE,
    SWP_NOSIZE, SW_SHOWNORMAL, WINDOWPOS, WM_DPICHANGED, WM_NCDESTROY, WM_WINDOWPOSCHANGING,
    WNDPROC,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Devices,
    Mouse,
    Headset,
    AutoProfile,
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HeadsetDraft {
    eq_mode: u8,
    surround_71: bool,
    spatial_sound: bool,
    sidetone_on: bool,
    sidetone_volume: u8,
    auto_power_off: u8,
}

impl Default for HeadsetDraft {
    fn default() -> Self {
        Self {
            eq_mode: 0,
            surround_71: false,
            spatial_sound: false,
            sidetone_on: false,
            sidetone_volume: 5,
            auto_power_off: 10,
        }
    }
}

impl HeadsetDraft {
    fn from_status(st: &HeadsetStatus) -> Self {
        Self {
            eq_mode: st.eq_mode,
            surround_71: st.surround_71,
            spatial_sound: st.spatial_sound,
            sidetone_on: st.sidetone_on,
            sidetone_volume: st.sidetone_volume,
            auto_power_off: st.auto_power_off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditAction {
    None,
    Commit,
    Cancel,
}

#[derive(Debug, Clone, Copy, Default)]
struct WidgetInteraction {
    changed: bool,
    has_focus: bool,
    lost_focus: bool,
    dragged: bool,
    pointer_down: bool,
    escape_pressed: bool,
}

impl WidgetInteraction {
    fn from_response(resp: &egui::Response, ui: &egui::Ui) -> Self {
        Self {
            changed: resp.changed(),
            has_focus: resp.has_focus(),
            lost_focus: resp.lost_focus(),
            dragged: resp.dragged(),
            pointer_down: resp.is_pointer_button_down_on(),
            escape_pressed: ui.input(|i| i.key_pressed(egui::Key::Escape)),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ContinuousEditTracker {
    active_key: Option<u32>,
    dirty: bool,
}

impl ContinuousEditTracker {
    fn reset(&mut self) {
        self.active_key = None;
        self.dirty = false;
    }

    fn observe(&mut self, key: u32, resp: &egui::Response, ui: &egui::Ui) -> EditAction {
        self.observe_interaction(key, WidgetInteraction::from_response(resp, ui))
    }

    fn observe_interaction(&mut self, key: u32, state: WidgetInteraction) -> EditAction {
        let is_active = state.has_focus || state.dragged || state.pointer_down;

        if state.changed {
            if is_active {
                self.active_key = Some(key);
                self.dirty = true;
                return EditAction::None;
            }
            if self.active_key == Some(key) {
                self.reset();
            }
            return EditAction::Commit;
        }

        if self.active_key == Some(key) {
            if state.lost_focus && state.escape_pressed {
                self.reset();
                return EditAction::Cancel;
            }
            if !is_active {
                let was_dirty = self.dirty;
                self.reset();
                if was_dirty {
                    return EditAction::Commit;
                }
            }
        }

        EditAction::None
    }
}

pub struct OpenAtkApp {
    backend: BackendHandle,
    tray_shared: Option<Arc<TraySharedState>>,
    hwnd_raw: isize,
    tab: Tab,
    selected_mouse_path: Option<String>,
    selected_headset_path: Option<String>,
    mouse_draft: Option<MouseSettings>,
    mouse_committed: Option<MouseSettings>,
    last_seen_mouse_settings: Option<MouseSettings>,
    mouse_draft_loaded_for: Option<String>,
    mouse_edit: ContinuousEditTracker,
    headset_draft: HeadsetDraft,
    headset_committed: HeadsetDraft,
    last_seen_headset_draft: Option<HeadsetDraft>,
    headset_draft_loaded_for: Option<String>,
    headset_edit: ContinuousEditTracker,
    cfg_draft: AppConfig,
    cfg_edit: ContinuousEditTracker,
    editing_rule_idx: Option<usize>,
    new_rule_name: String,
    new_rule_exes: Vec<String>,
    new_rule_exe_input: String,
    new_rule_mouse_profile: u8,
    new_rule_use_mouse: bool,
    new_rule_headset_eq: u8,
    new_rule_use_headset: bool,
    show_window_picker: bool,
    active_windows: Vec<ActiveWindowInfo>,
    last_window_picker_refresh: Instant,
    window_picker_filter: String,
    last_auto_rule_name: Option<String>,
    autostart_enabled: bool,
    start_minimized: bool,
    initial_frame_done: bool,
    did_initial_hide: bool,
    window_hidden: bool,
    quitting: bool,
    show_web_driver_warning: bool,
    web_driver_dont_warn_draft: bool,
    web_driver_open_error: Option<String>,
    applied_dark: Option<bool>,
    last_theme_check: Instant,
    brand_icon_tex: Option<egui::TextureHandle>,
}

impl OpenAtkApp {
    pub fn new(cc: &eframe::CreationContext<'_>, backend: BackendHandle, start_minimized: bool) -> Self {
        install_fonts(&cc.egui_ctx);
        let cfg_draft = backend.snapshot.lock().unwrap().config.clone();
        let hwnd_raw = cc
            .window_handle()
            .ok()
            .and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
                _ => None,
            })
            .unwrap_or(0);

        let dark = theme::resolve_app_dark(cfg_draft.theme);
        theme::apply_egui_theme(&cc.egui_ctx, dark);
        theme::set_dwm_dark_mode(hwnd_raw, dark);
        theme::set_dwm_popup_style(hwnd_raw, dark);
        install_dpi_drag_fix(hwnd_raw);

        backend.set_ui_context(cc.egui_ctx.clone());
        backend.set_ui_visible(!start_minimized);

        let tray_shared = tray::init(
            &cfg_draft.language,
            hwnd_raw,
            cc.egui_ctx.clone(),
            backend.clone(),
        )
        .ok();

        let brand_icon_tex = app_icon::titlebar_color_image().map(|img| {
            cc.egui_ctx
                .load_texture("app_brand_icon", img, egui::TextureOptions::LINEAR)
        });

        Self {
            backend,
            tray_shared,
            hwnd_raw,
            tab: Tab::Devices,
            selected_mouse_path: None,
            selected_headset_path: None,
            mouse_draft: None,
            mouse_committed: None,
            last_seen_mouse_settings: None,
            mouse_draft_loaded_for: None,
            mouse_edit: ContinuousEditTracker::default(),
            headset_draft: HeadsetDraft::default(),
            headset_committed: HeadsetDraft::default(),
            last_seen_headset_draft: None,
            headset_draft_loaded_for: None,
            headset_edit: ContinuousEditTracker::default(),
            cfg_draft,
            cfg_edit: ContinuousEditTracker::default(),
            editing_rule_idx: None,
            new_rule_name: String::new(),
            new_rule_exes: Vec::new(),
            new_rule_exe_input: String::new(),
            new_rule_mouse_profile: 1,
            new_rule_use_mouse: true,
            new_rule_headset_eq: 0,
            new_rule_use_headset: false,
            show_window_picker: false,
            active_windows: Vec::new(),
            last_window_picker_refresh: Instant::now(),
            window_picker_filter: String::new(),
            last_auto_rule_name: None,
            autostart_enabled: autostart::is_enabled(),
            start_minimized,
            initial_frame_done: false,
            did_initial_hide: false,
            window_hidden: false,
            quitting: false,
            show_web_driver_warning: false,
            web_driver_dont_warn_draft: false,
            web_driver_open_error: None,
            applied_dark: Some(dark),
            last_theme_check: Instant::now(),
            brand_icon_tex,
        }
    }

    fn sync_theme(&mut self, ctx: &egui::Context, force: bool) {
        if !force
            && self.cfg_draft.theme == ThemeMode::Auto
            && self.last_theme_check.elapsed() < Duration::from_secs(1)
        {
            return;
        }
        self.last_theme_check = Instant::now();
        let dark = theme::resolve_app_dark(self.cfg_draft.theme);
        if self.applied_dark != Some(dark) {
            theme::apply_egui_theme(ctx, dark);
            theme::set_dwm_dark_mode(self.hwnd_raw, dark);
            theme::set_dwm_popup_style(self.hwnd_raw, dark);
            self.applied_dark = Some(dark);
        }
    }

    fn sync_selections(&mut self, devices: &[DeviceRuntime]) {
        if self.selected_mouse_path.is_none()
            || !devices
                .iter()
                .any(|d| d.info.kind == DeviceKind::Mouse && Some(&d.info.path_display) == self.selected_mouse_path.as_ref())
        {
            self.selected_mouse_path = devices
                .iter()
                .find(|d| d.info.kind == DeviceKind::Mouse)
                .map(|m| m.info.path_display.clone());
        }
        if self.selected_headset_path.is_none()
            || !devices.iter().any(|d| {
                d.info.kind == DeviceKind::Headset
                    && Some(&d.info.path_display) == self.selected_headset_path.as_ref()
            })
        {
            self.selected_headset_path = devices
                .iter()
                .find(|d| d.info.kind == DeviceKind::Headset)
                .map(|h| h.info.path_display.clone());
        }

        if let Some(ref mp) = self.selected_mouse_path {
            let device_ms = devices
                .iter()
                .find(|d| &d.info.path_display == mp)
                .and_then(|m| m.mouse_settings.as_ref());

            if self.mouse_draft_loaded_for.as_deref() != Some(mp.as_str()) {
                self.mouse_draft = None;
                self.mouse_committed = None;
                self.last_seen_mouse_settings = None;
                self.mouse_edit.reset();
                if let Some(ms) = device_ms {
                    self.mouse_draft = Some(ms.clone());
                    self.mouse_committed = Some(ms.clone());
                    self.last_seen_mouse_settings = Some(ms.clone());
                    self.mouse_draft_loaded_for = Some(mp.clone());
                }
            } else if let Some(ms) = device_ms {
                if self.last_seen_mouse_settings.as_ref() != Some(ms) {
                    self.last_seen_mouse_settings = Some(ms.clone());
                    if self.mouse_edit.active_key.is_none() && !self.mouse_edit.dirty {
                        self.mouse_draft = Some(ms.clone());
                        self.mouse_committed = Some(ms.clone());
                    }
                }
            }
        }

        if let Some(ref hp) = self.selected_headset_path {
            let device_hs = devices
                .iter()
                .find(|d| &d.info.path_display == hp)
                .and_then(|h| h.headset_status.as_ref())
                .filter(|st| st.battery.is_online);

            if self.headset_draft_loaded_for.as_deref() != Some(hp.as_str()) {
                self.last_seen_headset_draft = None;
                self.headset_edit.reset();
                if let Some(st) = device_hs {
                    let loaded = HeadsetDraft::from_status(st);
                    self.headset_draft = loaded.clone();
                    self.headset_committed = loaded.clone();
                    self.last_seen_headset_draft = Some(loaded);
                    self.headset_draft_loaded_for = Some(hp.clone());
                }
            } else if let Some(st) = device_hs {
                let loaded = HeadsetDraft::from_status(st);
                if self.last_seen_headset_draft.as_ref() != Some(&loaded) {
                    self.last_seen_headset_draft = Some(loaded.clone());
                    if self.headset_edit.active_key.is_none() && !self.headset_edit.dirty {
                        self.headset_draft = loaded.clone();
                        self.headset_committed = loaded;
                    }
                }
            }
        }
    }
}

impl Drop for OpenAtkApp {
    fn drop(&mut self) {
        self.flush_pending_mouse_settings();
        self.flush_pending_headset_settings();
        if self.cfg_edit.dirty {
            self.save_config();
        }
        tray::shutdown();
    }
}

impl eframe::App for OpenAtkApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Hide after frame 0 completes because eframe calls window.set_visible(true) after the first frame.
        if self.start_minimized && !self.did_initial_hide {
            if self.initial_frame_done {
                self.did_initial_hide = true;
                self.window_hidden = true;
                self.backend.set_ui_visible(false);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                ctx.request_repaint();
            }
        }
        self.initial_frame_done = true;

        // Intercept window close button -> hide to tray unless Quit was clicked
        if ctx.input(|i| i.viewport().close_requested()) {
            self.flush_pending_mouse_settings();
            self.flush_pending_headset_settings();
            if self.cfg_edit.dirty {
                self.save_config();
            }
            if !self.quitting && self.tray_shared.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.window_hidden = true;
                self.backend.set_ui_visible(false);
            }
        }

        let mut just_restored = false;
        if let Some(ref shared) = self.tray_shared {
            let req_tab = shared.pending_tab.swap(TAB_REQ_NONE, Ordering::AcqRel);
            match req_tab {
                TAB_REQ_DEVICES => self.tab = Tab::Devices,
                TAB_REQ_MOUSE => {
                    self.tab = if self.cfg_draft.use_web_driver {
                        Tab::Devices
                    } else {
                        Tab::Mouse
                    };
                }
                TAB_REQ_HEADSET => {
                    self.tab = if self.cfg_draft.use_web_driver {
                        Tab::Devices
                    } else {
                        Tab::Headset
                    };
                }
                TAB_REQ_SETTINGS => self.tab = Tab::Settings,
                _ => {}
            }
            if shared.pending_show.swap(false, Ordering::AcqRel) {
                self.window_hidden = false;
                self.backend.set_ui_visible(true);
                just_restored = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                let _ = self.backend.cmd_tx.send(WorkerCommand::RefreshSoft);
            }
            if shared.draft_dirty.swap(false, Ordering::AcqRel) {
                self.mouse_draft_loaded_for = None;
                self.headset_draft_loaded_for = None;
                self.last_seen_mouse_settings = None;
                self.last_seen_headset_draft = None;
                self.mouse_edit.reset();
                self.headset_edit.reset();
            }
        }

        self.backend.set_ui_visible(!self.window_hidden);
        if self.window_hidden {
            return;
        }

        self.sync_theme(ctx, just_restored);
        let current_dark = self.applied_dark.unwrap_or(true);
        let pal = Palette::for_dark(current_dark);
        handle_window_resize(ctx);

        let snap = self.backend.snapshot.lock().unwrap().clone();
        self.sync_selections(&snap.devices);
        let lang = i18n::normalize_code(&self.cfg_draft.language);
        let s = i18n::strings(&lang);

        if self.cfg_draft.use_web_driver && matches!(self.tab, Tab::Mouse | Tab::Headset) {
            self.tab = Tab::Devices;
        }

        // Custom integrated window titlebar (brand on left, theme + refresh + window captions on right)
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        egui::TopBottomPanel::top("title_bar")
            .exact_height(36.0)
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_panel)
                    .inner_margin(egui::Margin {
                        left: 14.0,
                        right: 4.0,
                        top: 2.0,
                        bottom: 2.0,
                    }),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    // Brand icon + title (also draggable)
                    if let Some(ref tex) = self.brand_icon_tex {
                        ui.add(
                            egui::Image::from_texture(tex)
                                .fit_to_exact_size(egui::vec2(18.0, 18.0))
                                .rounding(4.0),
                        );
                    } else {
                        let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot_rect.center(), 4.5, pal.accent);
                    }
                    ui.label(
                        egui::RichText::new("OpenATKHUB")
                            .size(13.5)
                            .strong()
                            .color(pal.text_primary),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        // Window caption controls (Close, Maximize/Restore, Minimize)
                        if caption_button(ui, icons::WIN_CLOSE, true, &pal).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        let max_icon = if is_maximized {
                            icons::WIN_RESTORE
                        } else {
                            icons::WIN_MAXIMIZE
                        };
                        if caption_button(ui, max_icon, false, &pal).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                        }
                        if caption_button(ui, icons::WIN_MINIMIZE, false, &pal).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }

                        // Subtle divider between utility buttons and caption buttons
                        ui.add_space(4.0);
                        let (sep_rect, _) = ui.allocate_exact_size(egui::vec2(1.0, 16.0), egui::Sense::hover());
                        ui.painter().rect_filled(sep_rect, 0.0, pal.border);
                        ui.add_space(4.0);

                        // Refresh button in titlebar
                        if titlebar_action_button(ui, icons::REFRESH, &s.btn_refresh, &pal).clicked() {
                            self.mouse_draft_loaded_for = None;
                            self.headset_draft_loaded_for = None;
                            self.last_seen_mouse_settings = None;
                            self.last_seen_headset_draft = None;
                            self.mouse_edit.reset();
                            self.headset_edit.reset();
                            let _ = self.backend.cmd_tx.send(WorkerCommand::RefreshAll);
                        }

                        // 1-click Theme toggle button in titlebar
                        let (theme_icon, theme_tip) = if current_dark {
                            (icons::MOON, &s.theme_dark)
                        } else {
                            (icons::SUN, &s.theme_light)
                        };
                        if titlebar_icon_button(ui, theme_icon, &pal)
                            .on_hover_text(format!("{} {}", s.settings_theme, theme_tip))
                            .clicked()
                        {
                            self.cfg_draft.theme = if current_dark {
                                ThemeMode::Light
                            } else {
                                ThemeMode::Dark
                            };
                            self.sync_theme(ctx, true);
                            self.save_config();
                        }

                        // Remaining middle space acts as window drag handle + double-click maximize
                        let drag_rect = ui.available_rect_before_wrap();
                        if drag_rect.width() > 4.0 {
                            let drag_resp = ui.interact(
                                drag_rect,
                                ui.id().with("titlebar_drag"),
                                egui::Sense::click_and_drag(),
                            );
                            if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                            }
                            if drag_resp.double_clicked() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                            }
                        }
                    });
                });
            });

        // Navigation tab bar
        let mut requested_tab: Option<Tab> = None;
        let display_tab = self.tab;
        egui::TopBottomPanel::top("top_nav")
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_panel)
                    .inner_margin(egui::Margin {
                        left: 16.0,
                        right: 16.0,
                        top: 4.0,
                        bottom: 10.0,
                    })
                    .stroke(egui::Stroke::new(1.0_f32, pal.border_subtle)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    nav_tab(ui, display_tab, &mut requested_tab, Tab::Devices, icons::DEVICES, &s.tab_devices, &pal);
                    nav_tab(ui, display_tab, &mut requested_tab, Tab::AutoProfile, icons::AUTO_PROFILE, &s.tab_auto_profile, &pal);
                    nav_tab(ui, display_tab, &mut requested_tab, Tab::Settings, icons::SETTINGS, &s.tab_settings, &pal);
                });
            });

        // Bottom status bar
        egui::TopBottomPanel::bottom("status_bar")
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_panel)
                    .inner_margin(egui::Margin::symmetric(16.0, 7.0))
                    .stroke(egui::Stroke::new(1.0_f32, pal.border_subtle)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let dot_color = match &snap.status {
                        StatusEvent::NoDevicesFound => pal.text_muted,
                        StatusEvent::ProfileSwitchFailed(_)
                        | StatusEvent::MouseSettingsFailed(_)
                        | StatusEvent::HeadsetSettingsFailed(_)
                        | StatusEvent::ConfigSaveFailed(_) => pal.danger,
                        StatusEvent::Scanning => pal.warning,
                        _ => pal.success,
                    };
                    let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 3.5, dot_color);
                    ui.label(
                        egui::RichText::new(snap.status.format(&lang))
                            .size(12.0)
                            .color(pal.text_secondary),
                    );

                    if let Some(ref rule) = snap.active_rule_name {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            badge_chip(ui, &s.fmt1(&s.active_rule_tpl, rule), pal.accent_soft, pal.accent_text);
                        });
                    }
                });
            });

        // Main tab contents
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_base)
                    .inner_margin(egui::Margin::symmetric(18.0, 14.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.tab {
                        Tab::Devices => self.render_devices_tab(ui, &snap.devices, &s, &pal),
                        Tab::Mouse => self.render_mouse_tab(ui, &snap.devices, &mut requested_tab, &s, &pal),
                        Tab::Headset => self.render_headset_tab(ui, &snap.devices, &mut requested_tab, &s, &pal),
                        Tab::AutoProfile => self.render_auto_profile_tab(ui, &snap.current_foreground, &s, &pal),
                        Tab::Settings => self.render_settings_tab(ui, &s, &pal),
                    });
            });

        if let Some(target) = requested_tab {
            if target != self.tab {
                self.flush_pending_edits_for_tab(self.tab);
                self.tab = target;
                ctx.request_repaint();
            }
        }

        self.render_web_driver_warning_modal(ctx, &s, &pal);

        ctx.request_repaint_after(Duration::from_millis(750));
    }
}

impl OpenAtkApp {
    fn render_devices_tab(&mut self, ui: &mut egui::Ui, devices: &[DeviceRuntime], s: &Strings, pal: &Palette) {
        let use_web_driver = self.cfg_draft.use_web_driver;
        if use_web_driver {
            let mut open_requested = false;
            section_card(ui, pal, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(icon_rich(icons::OPEN_EXT, 15.0).color(pal.accent_text));
                    ui.label(egui::RichText::new(&s.web_driver_mode_notice).color(pal.text_secondary));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, &s.btn_change_device_settings, pal).clicked() {
                            open_requested = true;
                        }
                    });
                });
            });
            if let Some(ref err) = self.web_driver_open_error {
                ui.add_space(4.0);
                ui.colored_label(pal.danger, s.fmt1(&s.web_driver_open_failed_tpl, err));
            }
            if open_requested {
                self.request_open_web_driver();
            }
            ui.add_space(8.0);
        }

        if devices.is_empty() {
            section_card(ui, pal, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(18.0);
                    ui.label(icon_rich(icons::DEVICES, 32.0).color(pal.text_muted));
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(&s.devices_empty).color(pal.text_secondary));
                    ui.add_space(18.0);
                });
            });
            return;
        }

        let mut open_from_card = false;
        let mut jump_to_mouse: Option<String> = None;
        let mut jump_to_headset: Option<String> = None;

        for (idx, d) in devices.iter().enumerate() {
            let is_online = d.battery.as_ref().is_none_or(|b| b.is_online);
            let card_resp = clickable_device_card(ui, ("device_card", idx, &d.info.path_display), pal, |ui| {
                ui.horizontal(|ui| {
                    device_icon_badge(ui, d.info.kind, is_online, pal);
                    ui.add_space(6.0);

                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            let name_resp = ui.label(
                                egui::RichText::new(&d.info.name)
                                    .size(15.5)
                                    .strong()
                                    .color(pal.text_primary),
                            );
                            name_resp.on_hover_text(format!(
                                "VID:{:04X}  PID:{:04X}  UP:{:04X}  U:{}",
                                d.info.vid, d.info.pid, d.info.usage_page, d.info.usage
                            ));
                        });

                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "VID:{:04X} · PID:{:04X}",
                                    d.info.vid, d.info.pid
                                ))
                                .size(11.5)
                                .color(pal.text_muted),
                            );
                            if let Some(ref b) = d.battery {
                                if let Some(mv) = b.voltage_mv {
                                    let volts = format!("{:.2}V", mv as f32 / 1000.0);
                                    ui.label(egui::RichText::new(format!("· {volts}")).size(11.5).color(pal.text_muted));
                                }
                            }
                            if let Some(ref ms) = d.mouse_settings {
                                ui.label(
                                    egui::RichText::new(format!("· FW {}", ms.firmware_version))
                                        .size(11.5)
                                        .color(pal.text_muted),
                                );
                            } else if let Some(ref hs) = d.headset_status {
                                if hs.battery.is_online {
                                    ui.label(
                                        egui::RichText::new(format!("· FW {}", hs.headset_version))
                                            .size(11.5)
                                            .color(pal.text_muted),
                                    );
                                }
                            }
                        });
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(ref b) = d.battery {
                            if b.is_online {
                                battery_ring_widget(ui, b.level, b.is_charging, pal);
                            } else {
                                badge_chip(ui, &s.status_sleeping_offline, pal.bg_elevated, pal.text_muted);
                            }
                        } else if let Some(ref err) = d.last_error {
                            badge_chip(ui, &s.fmt1(&s.status_query_error_tpl, err), pal.bg_elevated, pal.warning);
                        }
                    });
                });

                if let Some(ref ms) = d.mouse_settings {
                    // Specs + quick actions row
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(4.0);

                    ui.horizontal_wrapped(|ui| {
                        let dpi_val = ms
                            .dpi_values
                            .get(ms.current_dpi_stage as usize)
                            .map(|(x, _)| *x)
                            .unwrap_or(800);
                        badge_chip(ui, &format!("{}Hz", ms.polling_rate_hz), pal.bg_elevated, pal.text_secondary);
                        badge_chip(
                            ui,
                            &format!("{dpi_val} DPI ({}/{})", ms.current_dpi_stage + 1, ms.dpi_stages_count),
                            pal.bg_elevated,
                            pal.text_secondary,
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            for p in (0..4u8).rev() {
                                if pill_button(ui, ms.profile == p, &format!("P{}", p + 1), pal).clicked() {
                                    let _ = self.backend.cmd_tx.send(WorkerCommand::SetMouseProfile {
                                        path: d.info.path_display.clone(),
                                        profile: p,
                                    });
                                    self.mouse_draft_loaded_for = None;
                                }
                            }
                            ui.label(egui::RichText::new(&s.quick_profile_switch).size(12.0).color(pal.text_muted));
                        });
                    });
                } else if let Some(ref hs) = d.headset_status.as_ref().filter(|hs| hs.battery.is_online) {
                    // Specs row
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(4.0);

                    let eq_name = headset_eq_label(hs.eq_mode, &s);
                    let s71 = if hs.surround_71 { &s.on_label } else { &s.off_label };
                    let sp = if hs.spatial_sound { &s.on_label } else { &s.off_label };
                    ui.horizontal_wrapped(|ui| {
                        badge_chip(ui, &format!("EQ: {eq_name}"), pal.bg_elevated, pal.text_secondary);
                        badge_chip(ui, &format!("7.1: {s71}"), pal.bg_elevated, pal.text_secondary);
                        badge_chip(ui, &format!("Spatial: {sp}"), pal.bg_elevated, pal.text_secondary);
                    });
                }
            });
            if card_resp.clicked() {
                if use_web_driver {
                    open_from_card = true;
                } else {
                    match d.info.kind {
                        DeviceKind::Mouse => jump_to_mouse = Some(d.info.path_display.clone()),
                        DeviceKind::Headset => jump_to_headset = Some(d.info.path_display.clone()),
                    }
                }
            }
        }

        if let Some(path) = jump_to_mouse {
            self.selected_mouse_path = Some(path.clone());
            self.mouse_draft = devices
                .iter()
                .find(|d| d.info.path_display == path)
                .and_then(|d| d.mouse_settings.clone());
            self.mouse_committed = self.mouse_draft.clone();
            self.last_seen_mouse_settings = self.mouse_draft.clone();
            self.mouse_edit.reset();
            self.mouse_draft_loaded_for = self.mouse_draft.as_ref().map(|_| path);
            self.tab = Tab::Mouse;
        } else if let Some(path) = jump_to_headset {
            self.selected_headset_path = Some(path.clone());
            self.headset_edit.reset();
            if let Some(st) = devices
                .iter()
                .find(|d| d.info.path_display == path)
                .and_then(|d| d.headset_status.as_ref())
            {
                let loaded = HeadsetDraft::from_status(st);
                self.headset_draft = loaded.clone();
                self.headset_committed = loaded.clone();
                self.last_seen_headset_draft = Some(loaded);
                self.headset_draft_loaded_for = Some(path);
            } else {
                self.last_seen_headset_draft = None;
                self.headset_draft_loaded_for = None;
            }
            self.tab = Tab::Headset;
        }
        if open_from_card {
            self.request_open_web_driver();
        }
    }

    fn render_mouse_tab(
        &mut self,
        ui: &mut egui::Ui,
        devices: &[DeviceRuntime],
        requested_tab: &mut Option<Tab>,
        s: &Strings,
        pal: &Palette,
    ) {
        let mice: Vec<&DeviceRuntime> = devices.iter().filter(|d| d.info.kind == DeviceKind::Mouse).collect();
        if mice.is_empty() {
            if subtle_button(ui, icons::BACK, &s.btn_back, pal).clicked() {
                *requested_tab = Some(Tab::Devices);
                return;
            }
            ui.add_space(8.0);
            section_card(ui, pal, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(18.0);
                    ui.label(icon_rich(icons::MOUSE, 30.0).color(pal.text_muted));
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(&s.mouse_none).color(pal.text_secondary));
                    ui.add_space(18.0);
                });
            });
            return;
        }

        let Some(ref path) = self.selected_mouse_path.clone() else {
            return;
        };

        if let Some(m) = mice.iter().find(|d| &d.info.path_display == path) {
            ui.horizontal(|ui| {
                device_icon_badge(ui, DeviceKind::Mouse, m.battery.as_ref().is_none_or(|b| b.is_online), pal);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new(s.fmt1(&s.mouse_heading_tpl, &m.info.name))
                            .size(16.0)
                            .strong()
                            .color(pal.text_primary),
                    );
                    if let Some(ref ms) = m.mouse_settings {
                        ui.label(
                            egui::RichText::new(format!("FW {}", ms.firmware_version))
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if subtle_button(ui, icons::BACK, &s.btn_back, pal).clicked() {
                        *requested_tab = Some(Tab::Devices);
                    }
                });
            });
            ui.add_space(8.0);
        }

        let Some(ref mut draft) = self.mouse_draft else {
            section_card(ui, pal, |ui| {
                ui.label(egui::RichText::new(&s.mouse_loading_hint).color(pal.text_secondary));
            });
            return;
        };

        let mut apply_now = false;
        let mut cancel_edit = false;
        let mut switch_profile: Option<u8> = None;

        // Card 1: Profile & Polling Rate
        section_card(ui, pal, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&s.mouse_onboard_profile).strong().color(pal.text_primary));
                ui.add_space(6.0);
                for p in 0..4u8 {
                    if pill_button(ui, draft.profile == p, &s.fmt1(&s.mouse_profile_tpl, &(p + 1)), pal).clicked()
                        && draft.profile != p
                    {
                        switch_profile = Some(p);
                    }
                }
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(&s.mouse_polling_rate).strong().color(pal.text_primary));
                ui.add_space(6.0);
                for hz in [125u16, 250, 500, 1000, 2000, 4000, 8000] {
                    if pill_button(ui, draft.polling_rate_hz == hz, &format!("{hz}"), pal).clicked()
                        && draft.polling_rate_hz != hz
                    {
                        draft.polling_rate_hz = hz;
                        apply_now = true;
                    }
                }
            });
        });

        ui.add_space(8.0);

        // Card 2: DPI Stages
        section_card(ui, pal, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&s.mouse_dpi_stages).strong().color(pal.text_primary));
                let stages_resp = accent_slider(ui, egui::Slider::new(&mut draft.dpi_stages_count, 1..=8), pal);
                if stages_resp.changed() {
                    draft.dpi_values.resize(draft.dpi_stages_count as usize, (800, 800));
                    if draft.current_dpi_stage >= draft.dpi_stages_count {
                        draft.current_dpi_stage = draft.dpi_stages_count - 1;
                    }
                }
                match self.mouse_edit.observe(1, &stages_resp, ui) {
                    EditAction::Commit => apply_now = true,
                    EditAction::Cancel => cancel_edit = true,
                    EditAction::None => {}
                }
            });
            ui.label(egui::RichText::new(&s.mouse_dpi_stage_hint).size(12.0).color(pal.text_muted));
            ui.add_space(4.0);

            egui::Grid::new("dpi_grid")
                .num_columns(2)
                .spacing([18.0, 6.0])
                .show(ui, |ui| {
                    for i in 0..(draft.dpi_stages_count as usize) {
                        if i >= draft.dpi_values.len() {
                            draft.dpi_values.push((800, 800));
                        }
                        ui.horizontal(|ui| {
                            if pill_button(
                                ui,
                                draft.current_dpi_stage == i as u8,
                                &s.fmt1(&s.mouse_stage_tpl, &(i + 1)),
                                pal,
                            )
                            .clicked()
                                && draft.current_dpi_stage != i as u8
                            {
                                draft.current_dpi_stage = i as u8;
                                apply_now = true;
                            }
                            let (ref mut x, ref mut y) = draft.dpi_values[i];
                            let mut val = *x;
                            let dpi_resp = ui.add(
                                egui::DragValue::new(&mut val)
                                    .speed(50)
                                    .range(50..=30000)
                                    .suffix(" DPI")
                                    .update_while_editing(false),
                            );
                            if dpi_resp.changed() {
                                *x = val;
                                *y = val;
                            }
                            match self.mouse_edit.observe(100 + i as u32, &dpi_resp, ui) {
                                EditAction::Commit => apply_now = true,
                                EditAction::Cancel => cancel_edit = true,
                                EditAction::None => {}
                            }
                        });
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
        });

        ui.add_space(8.0);

        // Card 3: Sensor & Power
        section_card(ui, pal, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&s.mouse_debounce).color(pal.text_primary));
                let resp = accent_slider(ui, egui::Slider::new(&mut draft.debounce_ms, 0..=20), pal);
                match self.mouse_edit.observe(2, &resp, ui) {
                    EditAction::Commit => apply_now = true,
                    EditAction::Cancel => cancel_edit = true,
                    EditAction::None => {}
                }
            });

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&s.mouse_lod).color(pal.text_primary));
                if draft.lod >= 7 {
                    let resp = accent_slider(
                        ui,
                        egui::Slider::new(&mut draft.lod, 7..=17)
                            .custom_formatter(|v, _| format!("{:.1}mm", v / 10.0)),
                        pal,
                    );
                    match self.mouse_edit.observe(3, &resp, ui) {
                        EditAction::Commit => apply_now = true,
                        EditAction::Cancel => cancel_edit = true,
                        EditAction::None => {}
                    }
                } else {
                    for (val, label) in [
                        (0u8, &s.mouse_lod_low),
                        (1, &s.mouse_lod_mid),
                        (2, &s.mouse_lod_high),
                    ] {
                        if pill_button(ui, draft.lod == val, label, pal).clicked() && draft.lod != val {
                            draft.lod = val;
                            apply_now = true;
                        }
                    }
                }
            });

            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(&s.mouse_sensor_mode).color(pal.text_primary));
                for (val, label) in [
                    (0u8, &s.mouse_sensor_lp),
                    (1, &s.mouse_sensor_hp),
                    (2, &s.mouse_sensor_corded),
                ] {
                    if pill_button(ui, draft.sensor_mode == val, label, pal).clicked() && draft.sensor_mode != val {
                        draft.sensor_mode = val;
                        apply_now = true;
                    }
                }
            });

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&s.mouse_sleep_time).color(pal.text_primary));
                let resp = accent_slider(
                    ui,
                    egui::Slider::new(&mut draft.sleep_time_sec, 10..=1800).step_by(10.0),
                    pal,
                );
                match self.mouse_edit.observe(4, &resp, ui) {
                    EditAction::Commit => apply_now = true,
                    EditAction::Cancel => cancel_edit = true,
                    EditAction::None => {}
                }
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.checkbox(&mut draft.motion_sync, &s.mouse_motion_sync).changed() {
                    apply_now = true;
                }
                if ui.checkbox(&mut draft.angle_snapping, &s.mouse_angle_snapping).changed() {
                    apply_now = true;
                }
                if ui.checkbox(&mut draft.ripple_control, &s.mouse_ripple_control).changed() {
                    apply_now = true;
                }
            });
        });

        if cancel_edit && !apply_now {
            if let Some(ref committed) = self.mouse_committed {
                *draft = committed.clone();
            }
        }
        if apply_now && self.mouse_committed.as_ref() != Some(&*draft) {
            let settings = draft.clone();
            self.mouse_committed = Some(settings.clone());
            self.mouse_edit.reset();
            let _ = self.backend.cmd_tx.send(WorkerCommand::ApplyMouseSettings {
                path: path.clone(),
                settings,
            });
        }
        if let Some(p) = switch_profile {
            if let Some(ref mut d) = self.mouse_draft {
                d.profile = p;
            }
            let _ = self.backend.cmd_tx.send(WorkerCommand::SetMouseProfile {
                path: path.clone(),
                profile: p,
            });
            self.mouse_draft_loaded_for = None;
            self.mouse_edit.reset();
        }
    }

    fn render_headset_tab(
        &mut self,
        ui: &mut egui::Ui,
        devices: &[DeviceRuntime],
        requested_tab: &mut Option<Tab>,
        s: &Strings,
        pal: &Palette,
    ) {
        let headsets: Vec<&DeviceRuntime> = devices.iter().filter(|d| d.info.kind == DeviceKind::Headset).collect();
        if headsets.is_empty() {
            if subtle_button(ui, icons::BACK, &s.btn_back, pal).clicked() {
                *requested_tab = Some(Tab::Devices);
                return;
            }
            ui.add_space(8.0);
            section_card(ui, pal, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(18.0);
                    ui.label(icon_rich(icons::HEADSET, 30.0).color(pal.text_muted));
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(&s.headset_none).color(pal.text_secondary));
                    ui.add_space(18.0);
                });
            });
            return;
        }
        let Some(ref path) = self.selected_headset_path.clone() else {
            return;
        };
        let selected_headset = headsets.iter().find(|d| &d.info.path_display == path);
        if let Some(h) = selected_headset {
            let is_online = h.battery.as_ref().is_none_or(|b| b.is_online);
            ui.horizontal(|ui| {
                device_icon_badge(ui, DeviceKind::Headset, is_online, pal);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new(s.fmt1(&s.headset_heading_tpl, &h.info.name))
                            .size(16.0)
                            .strong()
                            .color(pal.text_primary),
                    );
                    if let Some(ref hs) = h.headset_status {
                        if hs.battery.is_online {
                            ui.label(
                                egui::RichText::new(format!("FW {}", hs.headset_version))
                                    .size(11.5)
                                    .color(pal.text_muted),
                            );
                        }
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if subtle_button(ui, icons::BACK, &s.btn_back, pal).clicked() {
                        *requested_tab = Some(Tab::Devices);
                    }
                });
            });
            if !is_online {
                ui.add_space(8.0);
                section_card(ui, pal, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(icon_rich(icons::WARNING, 15.0).color(pal.warning));
                        ui.label(egui::RichText::new(&s.headset_sleeping_hint).color(pal.warning));
                    });
                });
            }
            ui.add_space(8.0);
        }

        let mut apply_now = false;
        let mut cancel_edit = false;

        section_card(ui, pal, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&s.headset_eq_mode).strong().color(pal.text_primary));
                ui.add_space(6.0);
                for (val, label) in headset_eq_options(&s) {
                    if pill_button(ui, self.headset_draft.eq_mode == val, label, pal).clicked()
                        && self.headset_draft.eq_mode != val
                    {
                        self.headset_draft.eq_mode = val;
                        apply_now = true;
                    }
                }
            });

            ui.add_space(6.0);
            if ui.checkbox(&mut self.headset_draft.surround_71, &s.headset_surround_71).changed() {
                apply_now = true;
            }
            if ui.checkbox(&mut self.headset_draft.spatial_sound, &s.headset_spatial_sound).changed() {
                apply_now = true;
            }
            if ui.checkbox(&mut self.headset_draft.sidetone_on, &s.headset_sidetone_on).changed() {
                apply_now = true;
            }
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                ui.label(&s.headset_sidetone_vol);
                let resp = accent_slider(ui, egui::Slider::new(&mut self.headset_draft.sidetone_volume, 0..=15), pal);
                match self.headset_edit.observe(1, &resp, ui) {
                    EditAction::Commit => apply_now = true,
                    EditAction::Cancel => cancel_edit = true,
                    EditAction::None => {}
                }
            });
            ui.horizontal(|ui| {
                ui.label(&s.headset_auto_off);
                let resp = accent_slider(ui, egui::Slider::new(&mut self.headset_draft.auto_power_off, 0..=60), pal);
                match self.headset_edit.observe(2, &resp, ui) {
                    EditAction::Commit => apply_now = true,
                    EditAction::Cancel => cancel_edit = true,
                    EditAction::None => {}
                }
            });
        });

        if cancel_edit && !apply_now {
            self.headset_draft = self.headset_committed.clone();
        }
        if apply_now && self.headset_draft != self.headset_committed {
            self.send_headset_settings(path);
        }
    }

    fn render_auto_profile_tab(&mut self, ui: &mut egui::Ui, current_fg: &str, s: &Strings, pal: &Palette) {
        section_header(ui, &s.auto_heading, None, pal);
        ui.add_space(8.0);

        section_card(ui, pal, |ui| {
            if ui
                .checkbox(&mut self.cfg_draft.auto_profile_enabled, &s.auto_enable)
                .changed()
            {
                self.save_config();
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(&s.auto_default_mouse);
                for p in 0..4u8 {
                    if pill_button(ui, self.cfg_draft.default_mouse_profile == p, &format!("P{}", p + 1), pal).clicked()
                        && self.cfg_draft.default_mouse_profile != p
                    {
                        self.cfg_draft.default_mouse_profile = p;
                        self.save_config();
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(&s.auto_debounce);
                let resp = accent_slider(ui, egui::Slider::new(&mut self.cfg_draft.debounce_ms, 100..=1500), pal);
                self.handle_config_slider(1, &resp, ui);
            });
            ui.label(
                egui::RichText::new(s.fmt1(&s.auto_current_fg_tpl, &current_fg))
                    .size(12.0)
                    .color(pal.text_muted),
            );
        });

        ui.add_space(8.0);

        // Configured rules card
        section_card(ui, pal, |ui| {
            ui.label(egui::RichText::new(&s.auto_rules_heading).strong().color(pal.text_primary));
            ui.add_space(4.0);
            if self.cfg_draft.rules.is_empty() {
                ui.label(egui::RichText::new("-").color(pal.text_muted));
            }
            let mut edit_idx = None;
            let mut remove_idx = None;
            let mut remove_exe: Option<(usize, usize)> = None;
            for (idx, rule) in self.cfg_draft.rules.iter().enumerate() {
                let is_editing = self.editing_rule_idx == Some(idx);
                let stroke = if is_editing {
                    egui::Stroke::new(1.2_f32, pal.accent)
                } else {
                    egui::Stroke::NONE
                };
                egui::Frame::none()
                    .fill(pal.bg_elevated)
                    .stroke(stroke)
                    .rounding(7.0)
                    .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&rule.name).strong().color(pal.text_primary));
                            if let Some(p) = rule.mouse_profile {
                                badge_chip(ui, &s.fmt1(&s.auto_rule_mouse_tpl, &(p + 1)), pal.accent_soft, pal.accent_text);
                            }
                            if let Some(e) = rule.headset_eq {
                                badge_chip(
                                    ui,
                                    &s.fmt1(&s.auto_rule_headset_tpl, &headset_eq_label(e, &s)),
                                    pal.bg_card,
                                    pal.text_secondary,
                                );
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(egui::Button::new(icon_rich(icons::DELETE, 13.0).color(pal.danger)).min_size(egui::vec2(26.0, 24.0)))
                                    .on_hover_text(&s.btn_delete)
                                    .clicked()
                                {
                                    remove_idx = Some(idx);
                                }
                                let edit_color = if is_editing { pal.accent } else { pal.text_secondary };
                                if ui
                                    .add(egui::Button::new(icon_rich(icons::EDIT, 13.0).color(edit_color)).min_size(egui::vec2(26.0, 24.0)))
                                    .on_hover_text(&s.btn_edit)
                                    .clicked()
                                {
                                    edit_idx = Some(idx);
                                }
                            });
                        });
                        if !rule.match_exes.is_empty() {
                            ui.add_space(4.0);
                            let can_remove_single = rule.match_exes.len() > 1;
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
                                for (exe_idx, exe) in rule.match_exes.iter().enumerate() {
                                    egui::Frame::none()
                                        .fill(pal.bg_card)
                                        .stroke(egui::Stroke::new(1.0_f32, pal.border_subtle))
                                        .rounding(6.0)
                                        .inner_margin(egui::Margin::symmetric(7.0, 2.0))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 4.0;
                                                ui.label(egui::RichText::new(exe).size(11.5).color(pal.text_secondary));
                                                if can_remove_single
                                                    && ui
                                                        .add(
                                                            egui::Button::new(
                                                                icon_rich(icons::CLOSE, 9.5).color(pal.text_muted),
                                                            )
                                                            .frame(false)
                                                            .min_size(egui::vec2(14.0, 14.0)),
                                                        )
                                                        .on_hover_text(&s.auto_remove_exe_tip)
                                                        .clicked()
                                                {
                                                    remove_exe = Some((idx, exe_idx));
                                                }
                                            });
                                        });
                                }
                            });
                        }
                    });
            }
            if let Some((rule_idx, exe_idx)) = remove_exe {
                let removed = remove_rule_exe_with_edit_tracking(
                    &mut self.cfg_draft.rules,
                    &mut self.new_rule_exes,
                    self.editing_rule_idx,
                    rule_idx,
                    exe_idx,
                );
                if removed {
                    self.save_config();
                }
            }
            if let Some(i) = edit_idx {
                self.start_editing_rule(i);
            }
            if let Some(i) = remove_idx {
                let cleared_active_edit = remove_rule_with_edit_tracking(
                    &mut self.cfg_draft.rules,
                    &mut self.editing_rule_idx,
                    i,
                );
                if cleared_active_edit {
                    self.reset_rule_form();
                }
                self.save_config();
            }
        });

        ui.add_space(8.0);

        // Add / Edit rule card
        let is_editing_rule = self.editing_rule_idx.is_some();
        let merge_target = if !is_editing_rule {
            find_rule_index_by_name(&self.cfg_draft.rules, &self.new_rule_name)
                .map(|idx| (idx, self.cfg_draft.rules[idx].name.clone()))
        } else {
            None
        };
        section_card(ui, pal, |ui| {
            let heading = if is_editing_rule {
                &s.auto_edit_heading
            } else {
                &s.auto_add_heading
            };
            ui.label(egui::RichText::new(heading).strong().color(pal.text_primary));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(&s.auto_rule_name);
                ui.text_edit_singleline(&mut self.new_rule_name);
            });
            if let Some((target_idx, ref target_name)) = merge_target {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(s.fmt1(&s.auto_merge_existing_hint_tpl, target_name))
                            .size(11.5)
                            .color(pal.accent_text),
                    );
                    if subtle_button(ui, icons::EDIT, &s.btn_edit, pal).clicked() {
                        self.start_editing_rule(target_idx);
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(&s.auto_rule_exe);
                let exe_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.new_rule_exe_input)
                        .hint_text(&s.auto_rule_exe_hint),
                );
                if exe_resp.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && !self.new_rule_exe_input.trim().is_empty()
                {
                    self.commit_exe_input();
                    exe_resp.request_focus();
                }
                if subtle_button(ui, icons::ADD, &s.btn_add_exe, pal).clicked() {
                    self.commit_exe_input();
                }
                if subtle_button(ui, icons::FOLDER, &s.btn_browse, pal).clicked() {
                    if let Some(path) = rfd::FileDialog::new().add_filter("Executable", &["exe"]).pick_file() {
                        if let Some(fname) = path.file_name().and_then(|s| s.to_str()) {
                            self.add_exe_to_draft(fname);
                        }
                    }
                }
                let picker_label = if self.show_window_picker {
                    &s.btn_window_picker_close
                } else {
                    &s.btn_window_picker_open
                };
                if subtle_button(ui, icons::WINDOW, picker_label, pal).clicked() {
                    self.show_window_picker = !self.show_window_picker;
                    if self.show_window_picker {
                        self.active_windows = monitor::list_active_windows();
                        self.last_window_picker_refresh = Instant::now();
                        self.window_picker_filter.clear();
                    }
                }
            });

            if !self.new_rule_exes.is_empty() {
                ui.add_space(4.0);
                let mut remove_draft_idx: Option<usize> = None;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
                    for (idx, exe) in self.new_rule_exes.iter().enumerate() {
                        egui::Frame::none()
                            .fill(pal.bg_elevated)
                            .stroke(egui::Stroke::new(1.0_f32, pal.border))
                            .rounding(6.0)
                            .inner_margin(egui::Margin::symmetric(8.0, 3.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    ui.label(egui::RichText::new(exe).size(12.0).color(pal.text_primary));
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                icon_rich(icons::CLOSE, 10.0).color(pal.text_muted),
                                            )
                                            .frame(false)
                                            .min_size(egui::vec2(14.0, 14.0)),
                                        )
                                        .on_hover_text(&s.auto_remove_exe_tip)
                                        .clicked()
                                    {
                                        remove_draft_idx = Some(idx);
                                    }
                                });
                            });
                    }
                });
                if let Some(idx) = remove_draft_idx {
                    if idx < self.new_rule_exes.len() {
                        self.new_rule_exes.remove(idx);
                    }
                }
            }

            if self.show_window_picker {
                if self.last_window_picker_refresh.elapsed() >= Duration::from_secs(2) {
                    self.active_windows = monitor::list_active_windows();
                    self.last_window_picker_refresh = Instant::now();
                }
                ui.add_space(4.0);
                egui::Frame::none()
                    .fill(pal.bg_elevated)
                    .rounding(8.0)
                    .stroke(egui::Stroke::new(1.0_f32, pal.border))
                    .inner_margin(egui::Margin::same(10.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(&s.window_picker_title);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if subtle_button(ui, icons::CLOSE, &s.btn_close, pal).clicked() {
                                    self.show_window_picker = false;
                                }
                                if subtle_button(ui, icons::REFRESH, &s.btn_refresh_list, pal).clicked() {
                                    self.active_windows = monitor::list_active_windows();
                                    self.last_window_picker_refresh = Instant::now();
                                }
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.label(icon_rich(icons::SEARCH, 13.0).color(pal.text_muted));
                            ui.label(&s.label_search);
                            ui.text_edit_singleline(&mut self.window_picker_filter);
                        });
                        ui.add_space(4.0);

                        let filter = self.window_picker_filter.trim().to_ascii_lowercase();
                        let mut toggled_exe: Option<String> = None;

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
                                    let is_selected = self.has_draft_exe(&win.exe_name);
                                    let resp = ui
                                        .selectable_label(is_selected, label)
                                        .on_hover_text(&win.exe_path);
                                    if resp.clicked() {
                                        toggled_exe = Some(win.exe_name.clone());
                                    }
                                }
                                if shown == 0 {
                                    ui.label(&s.window_picker_empty);
                                }
                            });

                        if let Some(exe) = toggled_exe {
                            self.toggle_draft_exe(&exe);
                        }
                    });
            }

            ui.add_enabled_ui(merge_target.is_none(), |ui| {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.new_rule_use_mouse, &s.auto_use_mouse);
                    if self.new_rule_use_mouse {
                        for p in 0..4u8 {
                            if pill_button(ui, self.new_rule_mouse_profile == p, &format!("P{}", p + 1), pal).clicked() {
                                self.new_rule_mouse_profile = p;
                            }
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.new_rule_use_headset, &s.auto_use_headset);
                    if self.new_rule_use_headset {
                        for (eq, lbl) in headset_eq_options(&s) {
                            if pill_button(ui, self.new_rule_headset_eq == eq, lbl, pal).clicked() {
                                self.new_rule_headset_eq = eq;
                            }
                        }
                    }
                });
            });

            ui.add_space(6.0);
            let can_submit =
                !self.new_rule_exes.is_empty() || !parse_exe_entries(&self.new_rule_exe_input).is_empty();
            ui.horizontal(|ui| {
                let (btn_icon, btn_label) = if is_editing_rule {
                    (icons::CHECK, &s.btn_save_rule)
                } else {
                    (icons::ADD, &s.btn_add_rule)
                };
                ui.add_enabled_ui(can_submit, |ui| {
                    if icon_label_button(ui, btn_icon, btn_label, pal).clicked() {
                        if let Some(rule) = build_profile_rule(
                            &self.new_rule_name,
                            &self.new_rule_exes,
                            &self.new_rule_exe_input,
                            self.new_rule_use_mouse.then_some(self.new_rule_mouse_profile),
                            self.new_rule_use_headset.then_some(self.new_rule_headset_eq),
                        ) {
                            upsert_rule_with_edit_tracking(
                                &mut self.cfg_draft.rules,
                                &mut self.editing_rule_idx,
                                rule,
                            );
                            self.reset_rule_form();
                            self.save_config();
                        }
                    }
                });
                if is_editing_rule && icon_label_button(ui, icons::CLOSE, &s.btn_cancel, pal).clicked() {
                    self.reset_rule_form();
                }
            });
        });
    }

    fn render_settings_tab(&mut self, ui: &mut egui::Ui, s: &Strings, pal: &Palette) {
        section_header(ui, &s.settings_heading, None, pal);
        ui.add_space(8.0);

        // Card 1: Appearance & Language
        section_card(ui, pal, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&s.settings_theme).strong().color(pal.text_primary));
                ui.add_space(6.0);
                let prev_theme = self.cfg_draft.theme;
                for (mode, icon, label) in [
                    (ThemeMode::Auto, icons::AUTO_THEME, &s.theme_auto),
                    (ThemeMode::Light, icons::SUN, &s.theme_light),
                    (ThemeMode::Dark, icons::MOON, &s.theme_dark),
                ] {
                    if pill_icon_button(ui, self.cfg_draft.theme == mode, icon, label, pal).clicked() {
                        self.cfg_draft.theme = mode;
                    }
                }
                if self.cfg_draft.theme != prev_theme {
                    self.sync_theme(ui.ctx(), true);
                    self.save_config();
                }
            });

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
                if subtle_button(ui, icons::REFRESH, &s.settings_reload_languages, pal).clicked() {
                    i18n::reload_locales();
                }
                if self.cfg_draft.language != prev_lang {
                    self.save_config();
                }
            });
            if let Some(dir) = i18n::user_locales_dir() {
                ui.label(
                    egui::RichText::new(format!("JSON locales: {}", dir.display()))
                        .size(11.5)
                        .color(pal.text_muted),
                );
            }
        });

        ui.add_space(8.0);

        // Card 2: Battery Alerts
        section_card(ui, pal, |ui| {
            if ui
                .checkbox(&mut self.cfg_draft.battery_alert.enabled, &s.settings_battery_enable)
                .changed()
            {
                self.save_config();
            }
            ui.horizontal(|ui| {
                ui.label(&s.settings_battery_threshold);
                let resp = accent_slider(ui, egui::Slider::new(&mut self.cfg_draft.battery_alert.threshold, 5..=50), pal);
                self.handle_config_slider(2, &resp, ui);
            });
            ui.horizontal(|ui| {
                ui.label(&s.settings_battery_span);
                let resp = accent_slider(ui, egui::Slider::new(&mut self.cfg_draft.battery_alert.level_span, 1..=20), pal);
                self.handle_config_slider(3, &resp, ui);
            });
            ui.horizontal(|ui| {
                ui.label(&s.settings_poll_interval);
                let resp = accent_slider(
                    ui,
                    egui::Slider::new(&mut self.cfg_draft.battery_alert.poll_interval_secs, 15..=600),
                    pal,
                );
                self.handle_config_slider(4, &resp, ui);
            });
        });

        ui.add_space(8.0);

        // Card 3: System & Web Driver
        section_card(ui, pal, |ui| {
            if ui
                .checkbox(&mut self.cfg_draft.use_web_driver, &s.settings_use_web_driver)
                .changed()
            {
                if self.cfg_draft.use_web_driver && matches!(self.tab, Tab::Mouse | Tab::Headset) {
                    self.tab = Tab::Devices;
                }
                self.save_config();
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
                        self.save_config();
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
        });
    }

    fn save_config(&mut self) {
        self.cfg_edit.reset();
        let _ = self.backend.cmd_tx.send(WorkerCommand::SaveConfig(self.cfg_draft.clone()));
    }

    fn handle_config_slider(&mut self, key: u32, resp: &egui::Response, ui: &egui::Ui) {
        match self.cfg_edit.observe(key, resp, ui) {
            EditAction::Commit => self.save_config(),
            EditAction::Cancel => {
                self.cfg_draft = self.backend.snapshot.lock().unwrap().config.clone();
            }
            EditAction::None => {}
        }
    }

    fn send_headset_settings(&mut self, path: &str) {
        self.headset_committed = self.headset_draft.clone();
        self.headset_edit.reset();
        let _ = self.backend.cmd_tx.send(WorkerCommand::ApplyHeadsetSettings {
            path: path.to_string(),
            eq_mode: self.headset_draft.eq_mode,
            surround_71: self.headset_draft.surround_71,
            spatial_sound: self.headset_draft.spatial_sound,
            sidetone_on: self.headset_draft.sidetone_on,
            sidetone_volume: self.headset_draft.sidetone_volume,
            auto_power_off: self.headset_draft.auto_power_off,
        });
    }

    fn flush_pending_mouse_settings(&mut self) {
        if self.mouse_edit.dirty {
            self.mouse_edit.reset();
            if let (Some(ref path), Some(ref draft)) = (&self.selected_mouse_path, &self.mouse_draft) {
                if self.mouse_committed.as_ref() != Some(draft) {
                    let settings = draft.clone();
                    self.mouse_committed = Some(settings.clone());
                    let _ = self.backend.cmd_tx.send(WorkerCommand::ApplyMouseSettings {
                        path: path.clone(),
                        settings,
                    });
                }
            }
        }
    }

    fn flush_pending_headset_settings(&mut self) {
        if self.headset_edit.dirty {
            self.headset_edit.reset();
            if let Some(path) = self.selected_headset_path.clone() {
                if self.headset_draft != self.headset_committed {
                    self.send_headset_settings(&path);
                }
            }
        }
    }

    fn flush_pending_edits_for_tab(&mut self, tab: Tab) {
        match tab {
            Tab::Mouse => self.flush_pending_mouse_settings(),
            Tab::Headset => self.flush_pending_headset_settings(),
            Tab::AutoProfile | Tab::Settings => {
                if self.cfg_edit.dirty {
                    self.save_config();
                }
            }
            Tab::Devices => {}
        }
    }

    fn start_editing_rule(&mut self, idx: usize) {
        let Some(rule) = self.cfg_draft.rules.get(idx).cloned() else {
            return;
        };
        self.editing_rule_idx = Some(idx);
        self.new_rule_name = rule.name;
        self.new_rule_exes = rule.match_exes;
        self.new_rule_exe_input.clear();
        self.new_rule_use_mouse = rule.mouse_profile.is_some();
        self.new_rule_mouse_profile = rule
            .mouse_profile
            .unwrap_or(self.cfg_draft.default_mouse_profile);
        self.new_rule_use_headset = rule.headset_eq.is_some();
        self.new_rule_headset_eq = rule.headset_eq.unwrap_or(0);
        self.last_auto_rule_name = None;
        self.show_window_picker = false;
    }

    fn reset_rule_form(&mut self) {
        self.editing_rule_idx = None;
        self.new_rule_name.clear();
        self.new_rule_exes.clear();
        self.new_rule_exe_input.clear();
        self.new_rule_mouse_profile = 1;
        self.new_rule_use_mouse = true;
        self.new_rule_headset_eq = 0;
        self.new_rule_use_headset = false;
        self.last_auto_rule_name = None;
        self.show_window_picker = false;
    }

    fn maybe_autofill_rule_name(&mut self, exe_name: &str) {
        let stem = Path::new(exe_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(exe_name)
            .to_string();
        let can_autofill_name = self.new_rule_name.trim().is_empty()
            || self.last_auto_rule_name.as_deref() == Some(self.new_rule_name.trim());
        if can_autofill_name && self.new_rule_exes.is_empty() {
            self.new_rule_name = stem.clone();
            self.last_auto_rule_name = Some(stem);
        }
    }

    fn add_exe_to_draft(&mut self, exe_name: &str) {
        self.maybe_autofill_rule_name(exe_name);
        push_unique_exe(&mut self.new_rule_exes, exe_name);
    }

    fn commit_exe_input(&mut self) {
        let entries = parse_exe_entries(&self.new_rule_exe_input);
        if let Some(first) = entries.first() {
            self.maybe_autofill_rule_name(first);
        }
        merge_unique_exes(&mut self.new_rule_exes, entries);
        self.new_rule_exe_input.clear();
    }

    fn has_draft_exe(&self, exe_name: &str) -> bool {
        self.new_rule_exes
            .iter()
            .any(|e| e.eq_ignore_ascii_case(exe_name))
            || parse_exe_entries(&self.new_rule_exe_input)
                .iter()
                .any(|e| e.eq_ignore_ascii_case(exe_name))
    }

    fn toggle_draft_exe(&mut self, exe_name: &str) {
        if self
            .new_rule_exes
            .iter()
            .any(|e| e.eq_ignore_ascii_case(exe_name))
        {
            self.new_rule_exes
                .retain(|e| !e.eq_ignore_ascii_case(exe_name));
        } else {
            self.add_exe_to_draft(exe_name);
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

    fn render_web_driver_warning_modal(&mut self, ctx: &egui::Context, s: &Strings, pal: &Palette) {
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
                    if primary_button(ui, &s.btn_open_url, pal).clicked() {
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
                self.save_config();
            }
            self.show_web_driver_warning = false;
            self.launch_web_driver_url();
        } else if should_close {
            self.show_web_driver_warning = false;
        }
    }
}

fn icon_rich(glyph: &str, size: f32) -> egui::RichText {
    egui::RichText::new(glyph)
        .family(egui::FontFamily::Name("icons".into()))
        .size(size)
}

fn caption_button(ui: &mut egui::Ui, icon: &str, is_close: bool, pal: &Palette) -> egui::Response {
    let size = egui::vec2(38.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let bg = if hovered && is_close {
            egui::Color32::from_rgb(0xE8, 0x11, 0x23)
        } else if hovered {
            pal.bg_elevated
        } else {
            egui::Color32::TRANSPARENT
        };
        let fg = if hovered && is_close {
            egui::Color32::WHITE
        } else if hovered {
            pal.text_primary
        } else {
            pal.text_secondary
        };
        ui.painter().rect_filled(rect, 6.0, bg);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::new(10.5, egui::FontFamily::Name("icons".into())),
            fg,
        );
    }
    resp
}

fn titlebar_icon_button(ui: &mut egui::Ui, icon: &str, pal: &Palette) -> egui::Response {
    let size = egui::vec2(28.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let bg = if hovered {
            if pal.is_dark {
                egui::Color32::from_rgb(0x2F, 0x35, 0x42)
            } else {
                egui::Color32::from_rgb(0xE4, 0xE7, 0xEE)
            }
        } else {
            pal.bg_elevated
        };
        let stroke = if hovered { pal.accent } else { pal.border };
        let fg = if hovered { pal.text_primary } else { pal.text_secondary };
        ui.painter().rect(rect, 6.0, bg, egui::Stroke::new(1.0_f32, stroke));
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::new(13.0, egui::FontFamily::Name("icons".into())),
            fg,
        );
    }
    resp
}

fn titlebar_action_button(ui: &mut egui::Ui, icon: &str, label: &str, pal: &Palette) -> egui::Response {
    let icon_font = egui::FontId::new(12.5, egui::FontFamily::Name("icons".into()));
    let text_font = egui::FontId::proportional(12.0);
    let icon_galley = ui.painter().layout_no_wrap(icon.to_string(), icon_font, pal.text_secondary);
    let text_galley = ui.painter().layout_no_wrap(label.to_string(), text_font, pal.text_primary);

    let pad_x = 9.0_f32;
    let gap = 5.0_f32;
    let width = pad_x + icon_galley.size().x + gap + text_galley.size().x + pad_x;
    let size = egui::vec2(width, 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());

    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let bg = if hovered {
            if pal.is_dark {
                egui::Color32::from_rgb(0x2F, 0x35, 0x42)
            } else {
                egui::Color32::from_rgb(0xE4, 0xE7, 0xEE)
            }
        } else {
            pal.bg_elevated
        };
        let stroke = if hovered { pal.accent } else { pal.border };
        ui.painter().rect(rect, 6.0, bg, egui::Stroke::new(1.0_f32, stroke));

        let icon_pos = egui::pos2(
            rect.left() + pad_x,
            rect.center().y - icon_galley.size().y * 0.5,
        );
        let text_pos = egui::pos2(
            icon_pos.x + icon_galley.size().x + gap,
            rect.center().y - text_galley.size().y * 0.5,
        );
        ui.painter().galley(
            icon_pos,
            icon_galley,
            if hovered { pal.text_primary } else { pal.text_secondary },
        );
        ui.painter().galley(text_pos, text_galley, pal.text_primary);
    }
    resp
}

fn handle_window_resize(ctx: &egui::Context) {
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if maximized {
        return;
    }
    let screen = ctx.screen_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let margin = 5.0_f32;
    let left = pos.x - screen.left() <= margin;
    let right = screen.right() - pos.x <= margin;
    let top = pos.y - screen.top() <= margin;
    let bottom = screen.bottom() - pos.y <= margin;

    let dir = match (left, right, top, bottom) {
        (true, _, true, _) => Some((egui::ResizeDirection::NorthWest, egui::CursorIcon::ResizeNwSe)),
        (_, true, true, _) => Some((egui::ResizeDirection::NorthEast, egui::CursorIcon::ResizeNeSw)),
        (true, _, _, true) => Some((egui::ResizeDirection::SouthWest, egui::CursorIcon::ResizeNeSw)),
        (_, true, _, true) => Some((egui::ResizeDirection::SouthEast, egui::CursorIcon::ResizeNwSe)),
        (true, _, _, _) => Some((egui::ResizeDirection::West, egui::CursorIcon::ResizeHorizontal)),
        (_, true, _, _) => Some((egui::ResizeDirection::East, egui::CursorIcon::ResizeHorizontal)),
        (_, _, true, _) => Some((egui::ResizeDirection::North, egui::CursorIcon::ResizeVertical)),
        (_, _, _, true) => Some((egui::ResizeDirection::South, egui::CursorIcon::ResizeVertical)),
        _ => None,
    };

    if let Some((resize_dir, cursor)) = dir {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(resize_dir));
        }
    }
}

fn section_header(ui: &mut egui::Ui, title: &str, subtitle: Option<&str>, pal: &Palette) {
    ui.label(egui::RichText::new(title).size(18.0).strong().color(pal.text_primary));
    if let Some(sub) = subtitle {
        ui.label(egui::RichText::new(sub).size(12.5).color(pal.text_secondary));
    }
}

fn section_card(ui: &mut egui::Ui, pal: &Palette, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(pal.bg_card)
        .rounding(10.0)
        .stroke(egui::Stroke::new(1.0_f32, pal.border_subtle))
        .inner_margin(egui::Margin::same(14.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

fn lerp_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp_u8 = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round() as u8 };
    egui::Color32::from_rgba_premultiplied(
        lerp_u8(a.r(), b.r()),
        lerp_u8(a.g(), b.g()),
        lerp_u8(a.b(), b.b()),
        lerp_u8(a.a(), b.a()),
    )
}

fn clickable_device_card(
    ui: &mut egui::Ui,
    id_source: impl std::hash::Hash,
    pal: &Palette,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    // Reserve outer margin so the hover expansion never clips against ScrollArea or neighboring cards.
    let outer_reserve = 4.0_f32;
    egui::Frame::none()
        .inner_margin(egui::Margin::same(outer_reserve))
        .show(ui, |ui| {
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let resp = ui
                .scope_builder(
                    egui::UiBuilder::new()
                        .id_salt(id_source)
                        .sense(egui::Sense::click()),
                    |ui| {
                        // Prevent non-interactive labels from intercepting clicks meant for the card.
                        ui.style_mut().interaction.selectable_labels = false;
                        egui::Frame::none()
                            .inner_margin(egui::Margin::same(14.0))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                add_contents(ui);
                            });
                    },
                )
                .response;

            let is_hovered = resp.contains_pointer() && ui.ctx().dragged_id().is_none();
            let is_pressed = is_hovered && resp.is_pointer_button_down_on();
            let hover_t = ui
                .ctx()
                .animate_bool_with_time(resp.id.with("card_hover"), is_hovered, 0.12);
            let press_t = ui
                .ctx()
                .animate_bool_with_time(resp.id.with("card_press"), is_pressed, 0.06);

            let expand = 3.0_f32 * hover_t - 1.5_f32 * press_t;
            let draw_rect = resp.rect.expand(expand);
            let rounding = 10.0 + 1.0 * hover_t;
            let fill = lerp_color(pal.bg_card, pal.bg_elevated, 0.25 * hover_t);
            let stroke_col = lerp_color(pal.border_subtle, pal.accent, 0.45 * hover_t);
            let stroke_w = 1.0 + 0.35 * hover_t;

            ui.painter().set(
                bg_idx,
                egui::Shape::Rect(egui::epaint::RectShape::new(
                    draw_rect,
                    rounding,
                    fill,
                    egui::Stroke::new(stroke_w, stroke_col),
                )),
            );

            resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        })
        .inner
}

fn nav_tab(
    ui: &mut egui::Ui,
    current: Tab,
    requested_tab: &mut Option<Tab>,
    target: Tab,
    icon: &str,
    label: &str,
    pal: &Palette,
) {
    let selected = current == target
        || (target == Tab::Devices && matches!(current, Tab::Mouse | Tab::Headset));
    let mut job = egui::text::LayoutJob::default();
    let fg = if selected { pal.accent_text } else { pal.text_secondary };
    job.append(
        icon,
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::new(13.5, egui::FontFamily::Name("icons".into())),
            color: fg,
            ..Default::default()
        },
    );
    job.append(
        &format!("  {label}"),
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::proportional(13.0),
            color: fg,
            ..Default::default()
        },
    );

    let fill = if selected { pal.accent_soft } else { egui::Color32::TRANSPARENT };
    let stroke = if selected {
        egui::Stroke::new(1.0_f32, pal.accent)
    } else {
        egui::Stroke::NONE
    };
    let btn = egui::Button::new(job)
        .fill(fill)
        .stroke(stroke)
        .rounding(7.0)
        .min_size(egui::vec2(0.0, 28.0));
    if ui.add(btn).clicked() {
        *requested_tab = Some(target);
    }
}

fn pill_button(ui: &mut egui::Ui, selected: bool, label: &str, pal: &Palette) -> egui::Response {
    let fill = if selected { pal.accent_soft } else { pal.bg_elevated };
    let stroke = if selected {
        egui::Stroke::new(1.0_f32, pal.accent)
    } else {
        egui::Stroke::new(1.0_f32, pal.border)
    };
    let fg = if selected { pal.accent_text } else { pal.text_primary };
    ui.add(
        egui::Button::new(egui::RichText::new(label).size(12.5).color(fg))
            .fill(fill)
            .stroke(stroke)
            .rounding(7.0),
    )
}

fn pill_icon_button(ui: &mut egui::Ui, selected: bool, icon: &str, label: &str, pal: &Palette) -> egui::Response {
    let fill = if selected { pal.accent_soft } else { pal.bg_elevated };
    let stroke = if selected {
        egui::Stroke::new(1.0_f32, pal.accent)
    } else {
        egui::Stroke::new(1.0_f32, pal.border)
    };
    let fg = if selected { pal.accent_text } else { pal.text_primary };
    let mut job = egui::text::LayoutJob::default();
    job.append(
        icon,
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::new(12.5, egui::FontFamily::Name("icons".into())),
            color: fg,
            ..Default::default()
        },
    );
    job.append(
        &format!("  {label}"),
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::proportional(12.5),
            color: fg,
            ..Default::default()
        },
    );
    ui.add(egui::Button::new(job).fill(fill).stroke(stroke).rounding(7.0))
}

fn primary_button(ui: &mut egui::Ui, label: &str, pal: &Palette) -> egui::Response {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        icons::CHECK,
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::new(13.0, egui::FontFamily::Name("icons".into())),
            color: egui::Color32::WHITE,
            ..Default::default()
        },
    );
    job.append(
        &format!("  {label}"),
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::proportional(13.0),
            color: egui::Color32::WHITE,
            ..Default::default()
        },
    );
    ui.add(
        egui::Button::new(job)
            .fill(pal.accent)
            .stroke(egui::Stroke::NONE)
            .rounding(8.0)
            .min_size(egui::vec2(0.0, 32.0)),
    )
}

fn subtle_button(ui: &mut egui::Ui, icon: &str, label: &str, pal: &Palette) -> egui::Response {
    icon_label_button(ui, icon, label, pal)
}

fn icon_label_button(ui: &mut egui::Ui, icon: &str, label: &str, pal: &Palette) -> egui::Response {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        icon,
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::new(12.5, egui::FontFamily::Name("icons".into())),
            color: pal.text_secondary,
            ..Default::default()
        },
    );
    job.append(
        &format!("  {label}"),
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::proportional(12.5),
            color: pal.text_primary,
            ..Default::default()
        },
    );
    ui.add(
        egui::Button::new(job)
            .fill(pal.bg_elevated)
            .stroke(egui::Stroke::new(1.0_f32, pal.border))
            .rounding(7.0),
    )
}

fn badge_chip(ui: &mut egui::Ui, text: &str, bg: egui::Color32, fg: egui::Color32) {
    egui::Frame::none()
        .fill(bg)
        .rounding(6.0)
        .inner_margin(egui::Margin::symmetric(8.0, 3.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.5).color(fg));
        });
}

fn device_icon_badge(ui: &mut egui::Ui, kind: DeviceKind, is_online: bool, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
    ui.painter().rect(
        rect,
        10.0,
        pal.bg_elevated,
        egui::Stroke::new(1.0_f32, pal.border_subtle),
    );
    let glyph = match kind {
        DeviceKind::Mouse => icons::MOUSE,
        DeviceKind::Headset => icons::HEADSET,
    };
    let fg = if is_online { pal.text_primary } else { pal.text_muted };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        egui::FontId::new(20.0, egui::FontFamily::Name("icons".into())),
        fg,
    );
}

fn accent_slider(ui: &mut egui::Ui, slider: egui::Slider<'_>, pal: &Palette) -> egui::Response {
    ui.scope(|ui| {
        let visuals = &mut ui.style_mut().visuals;
        visuals.slider_trailing_fill = true;
        visuals.selection.bg_fill = pal.accent;
        visuals.widgets.active.bg_fill = pal.accent;
        ui.add(slider)
    })
    .inner
}

fn battery_ring_widget(ui: &mut egui::Ui, level: u8, is_charging: bool, pal: &Palette) {
    let ring_size = 44.0;
    let bolt_space = if is_charging { 20.0 } else { 0.0 };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ring_size + bolt_space, ring_size), egui::Sense::hover());
    let painter = ui.painter();
    let center = egui::pos2(rect.right() - ring_size * 0.5, rect.center().y);
    let radius = 18.0;
    let stroke_w = 3.2_f32;

    let track_col = if pal.is_dark {
        egui::Color32::from_rgb(0x35, 0x3A, 0x46)
    } else {
        egui::Color32::from_rgb(0xDC, 0xE0, 0xE8)
    };
    painter.circle_stroke(center, radius, egui::Stroke::new(stroke_w, track_col));

    let ring_col = if level <= 20 && !is_charging {
        pal.danger
    } else {
        pal.accent
    };
    let frac = (level as f32 / 100.0).clamp(0.0, 1.0);
    if frac > 0.0 {
        let steps = ((frac * 48.0).ceil() as usize).max(2);
        let start = -std::f32::consts::FRAC_PI_2;
        let sweep = frac * std::f32::consts::TAU;
        let pts: Vec<egui::Pos2> = (0..=steps)
            .map(|i| {
                let a = start + sweep * (i as f32 / steps as f32);
                egui::pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
            })
            .collect();
        painter.add(egui::Shape::line(pts, egui::Stroke::new(stroke_w, ring_col)));
    }

    if is_charging {
        let bolt_pos = egui::pos2(rect.left() + 8.0, center.y);
        painter.text(
            bolt_pos,
            egui::Align2::CENTER_CENTER,
            icons::LIGHTNING,
            egui::FontId::new(14.5, egui::FontFamily::Name("icons".into())),
            pal.accent,
        );
    }

    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        format!("{level}%"),
        egui::FontId::proportional(11.0),
        pal.text_primary,
    );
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

/// Returns the localized display label for a Bolutek headset EQ mode (`0=Music`, `1=Game`, `2=Custom`).
fn headset_eq_label(mode: u8, s: &Strings) -> &str {
    match mode {
        0 => &s.headset_eq_music,
        1 => &s.headset_eq_game,
        2 => &s.headset_eq_custom,
        _ => &s.headset_eq_unknown,
    }
}

/// Returns the ordered `(mode_id, label)` pairs for selectable headset EQ modes.
fn headset_eq_options(s: &Strings) -> [(u8, &str); 3] {
    [
        (0, &s.headset_eq_music),
        (1, &s.headset_eq_game),
        (2, &s.headset_eq_custom),
    ]
}

fn find_rule_index_by_name(rules: &[ProfileRule], raw_name: &str) -> Option<usize> {
    let target = raw_name.trim();
    if target.is_empty() {
        return None;
    }
    rules
        .iter()
        .position(|r| r.name.trim().eq_ignore_ascii_case(target))
}

fn build_profile_rule(
    raw_name: &str,
    exes: &[String],
    raw_exe_input: &str,
    mouse_profile: Option<u8>,
    headset_eq: Option<u8>,
) -> Option<ProfileRule> {
    let mut match_exes = Vec::new();
    for exe in exes {
        push_unique_exe(&mut match_exes, exe);
    }
    merge_unique_exes(&mut match_exes, parse_exe_entries(raw_exe_input));
    if match_exes.is_empty() {
        return None;
    }
    let trimmed_name = raw_name.trim();
    let name = if trimmed_name.is_empty() {
        match_exes[0].clone()
    } else {
        trimmed_name.to_string()
    };
    Some(ProfileRule {
        name,
        match_exes,
        mouse_profile,
        headset_eq,
    })
}

fn upsert_rule_with_edit_tracking(
    rules: &mut Vec<ProfileRule>,
    editing_idx: &mut Option<usize>,
    rule: ProfileRule,
) {
    if let Some(idx) = editing_idx.take() {
        if idx < rules.len() {
            if let Some(other_idx) = rules
                .iter()
                .enumerate()
                .position(|(i, r)| i != idx && r.name.trim().eq_ignore_ascii_case(rule.name.trim()))
            {
                let mut merged = rules[other_idx].match_exes.clone();
                merge_unique_exes(&mut merged, rule.match_exes);
                rules[other_idx].match_exes = merged;
                rules[other_idx].mouse_profile = rule.mouse_profile;
                rules[other_idx].headset_eq = rule.headset_eq;
                remove_rule_with_edit_tracking(rules, editing_idx, idx);
            } else {
                rules[idx] = rule;
            }
            return;
        }
    }

    if let Some(existing_idx) = find_rule_index_by_name(rules, &rule.name) {
        merge_unique_exes(&mut rules[existing_idx].match_exes, rule.match_exes);
        return;
    }

    rules.push(rule);
}

fn remove_rule_exe_with_edit_tracking(
    rules: &mut [ProfileRule],
    draft_exes: &mut Vec<String>,
    editing_idx: Option<usize>,
    rule_idx: usize,
    exe_idx: usize,
) -> bool {
    let Some(rule) = rules.get_mut(rule_idx) else {
        return false;
    };
    if rule.match_exes.len() <= 1 || exe_idx >= rule.match_exes.len() {
        return false;
    }
    let removed = rule.match_exes.remove(exe_idx);
    if editing_idx == Some(rule_idx) {
        draft_exes.retain(|e| !e.eq_ignore_ascii_case(&removed));
    }
    true
}

/// Removes a rule and keeps `editing_idx` aligned. Returns `true` if the rule being edited was removed.
fn remove_rule_with_edit_tracking(
    rules: &mut Vec<ProfileRule>,
    editing_idx: &mut Option<usize>,
    remove_idx: usize,
) -> bool {
    if remove_idx >= rules.len() {
        return false;
    }
    rules.remove(remove_idx);
    match *editing_idx {
        Some(edit_idx) if edit_idx == remove_idx => {
            *editing_idx = None;
            true
        }
        Some(edit_idx) if edit_idx > remove_idx => {
            *editing_idx = Some(edit_idx - 1);
            false
        }
        _ => false,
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

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    for path in [
        r"C:\Windows\Fonts\malgun.ttf",
        r"C:\Windows\Fonts\gulim.ttc",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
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
            break;
        }
    }

    for path in [
        r"C:\Windows\Fonts\SegoeIcons.ttf",
        r"C:\Windows\Fonts\segmdl2.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("win_icons".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Name("icons".into()))
                .or_default()
                .push("win_icons".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("win_icons".to_owned());
            break;
        }
    }

    ctx.set_fonts(fonts);
}

static DPI_FIX_HWND: AtomicIsize = AtomicIsize::new(0);
static DPI_FIX_ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static PENDING_DPI_SUGGESTED_RECT: Cell<Option<RECT>> = const { Cell::new(None) };
}

fn is_valid_dpi_rect(rect: &RECT) -> bool {
    rect.right > rect.left && rect.bottom > rect.top
}

fn apply_suggested_rect_to_windowpos(wp: &mut WINDOWPOS, suggested: RECT) -> bool {
    if !is_valid_dpi_rect(&suggested) {
        return false;
    }
    if (wp.flags & (SWP_NOMOVE | SWP_NOSIZE)) != SET_WINDOW_POS_FLAGS(0) {
        return false;
    }
    wp.x = suggested.left;
    wp.y = suggested.top;
    wp.cx = suggested.right - suggested.left;
    wp.cy = suggested.bottom - suggested.top;
    true
}

struct PendingDpiRectGuard;

impl Drop for PendingDpiRectGuard {
    fn drop(&mut self) {
        PENDING_DPI_SUGGESTED_RECT.with(|cell| cell.set(None));
    }
}

unsafe extern "system" fn dpi_fix_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let orig_raw = DPI_FIX_ORIG_WNDPROC.load(Ordering::Acquire);
    let orig_proc: WNDPROC = if orig_raw != 0 {
        Some(std::mem::transmute(orig_raw))
    } else {
        None
    };

    match msg {
        WM_DPICHANGED => {
            // winit's WM_DPICHANGED overrides Windows' suggested_rect with its own
            // bias/nudge + SetWindowPos, which causes DPI ping-pong and cursor teleporting
            // when dragging across monitors with different scale factors. Let winit run
            // its ScaleFactorChanged bookkeeping, but steer its SetWindowPos back to
            // Windows' suggested_rect during WM_WINDOWPOSCHANGING.
            let _guard = PendingDpiRectGuard;
            if !IsZoomed(hwnd).as_bool() && lparam.0 != 0 {
                let suggested = *(lparam.0 as *const RECT);
                if is_valid_dpi_rect(&suggested) {
                    PENDING_DPI_SUGGESTED_RECT.with(|cell| cell.set(Some(suggested)));
                }
            }
            CallWindowProcW(orig_proc, hwnd, msg, wparam, lparam)
        }
        WM_WINDOWPOSCHANGING => {
            if let Some(suggested) = PENDING_DPI_SUGGESTED_RECT.with(|cell| cell.get()) {
                if lparam.0 != 0 {
                    let wp = &mut *(lparam.0 as *mut WINDOWPOS);
                    if apply_suggested_rect_to_windowpos(wp, suggested) {
                        PENDING_DPI_SUGGESTED_RECT.with(|cell| cell.set(None));
                    }
                }
            }
            CallWindowProcW(orig_proc, hwnd, msg, wparam, lparam)
        }
        WM_NCDESTROY => {
            let res = CallWindowProcW(orig_proc, hwnd, msg, wparam, lparam);
            if DPI_FIX_HWND.load(Ordering::Acquire) == hwnd.0 as isize {
                if orig_raw != 0 {
                    let _ = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig_raw);
                }
                DPI_FIX_HWND.store(0, Ordering::Release);
                DPI_FIX_ORIG_WNDPROC.store(0, Ordering::Release);
            }
            res
        }
        _ => CallWindowProcW(orig_proc, hwnd, msg, wparam, lparam),
    }
}

fn install_dpi_drag_fix(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    let self_proc = dpi_fix_wnd_proc as *const () as usize as isize;
    if DPI_FIX_HWND.load(Ordering::Acquire) == hwnd_raw {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, self_proc) };
    if prev != 0 && prev != self_proc {
        DPI_FIX_HWND.store(hwnd_raw, Ordering::Release);
        DPI_FIX_ORIG_WNDPROC.store(prev, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        apply_suggested_rect_to_windowpos, build_profile_rule, find_rule_index_by_name,
        headset_eq_label, headset_eq_options, remove_rule_exe_with_edit_tracking,
        remove_rule_with_edit_tracking, truncate_chars, upsert_rule_with_edit_tracking,
        ContinuousEditTracker, EditAction, WidgetInteraction,
    };
    use crate::config::ProfileRule;
    use crate::i18n;
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        SET_WINDOW_POS_FLAGS, SWP_NOMOVE, SWP_NOSIZE, WINDOWPOS,
    };

    fn sample_rule(name: &str, exes: &[&str]) -> ProfileRule {
        ProfileRule {
            name: name.to_string(),
            match_exes: exes.iter().map(|s| (*s).to_string()).collect(),
            mouse_profile: Some(1),
            headset_eq: None,
        }
    }

    #[test]
    fn test_truncate_chars_preserves_multibyte_boundaries() {
        assert_eq!(truncate_chars("짧은제목", 10), "짧은제목");
        assert_eq!(truncate_chars("가나다라마바", 3), "가나다...");
        assert_eq!(truncate_chars("abcdef", 6), "abcdef");
        assert_eq!(truncate_chars("abcdefg", 6), "abcdef...");
    }

    #[test]
    fn test_build_profile_rule_validation_and_defaults() {
        assert!(build_profile_rule("Name", &[], "   ", Some(0), None).is_none());
        let rule = build_profile_rule("  ", &[], " overwatch, apex , overwatch ", Some(2), Some(1)).unwrap();
        assert_eq!(rule.name, "overwatch");
        assert_eq!(rule.match_exes, vec!["overwatch", "apex"]);
        assert_eq!(rule.mouse_profile, Some(2));
        assert_eq!(rule.headset_eq, Some(1));

        let combined = build_profile_rule(
            "FPS",
            &["overwatch.exe".to_string()],
            "apex.exe, OVERWATCH.EXE",
            Some(1),
            None,
        )
        .unwrap();
        assert_eq!(combined.name, "FPS");
        assert_eq!(combined.match_exes, vec!["overwatch.exe", "apex.exe"]);
    }

    #[test]
    fn test_upsert_rule_merges_same_name_and_updates_edits() {
        let mut rules = vec![sample_rule("FPS", &["overwatch"]), sample_rule("MOBA", &["lol"])];
        let mut editing = None;

        // Adding with same name (case-insensitive) merges processes and preserves existing settings
        upsert_rule_with_edit_tracking(
            &mut rules,
            &mut editing,
            ProfileRule {
                name: "fps".to_string(),
                match_exes: vec!["apex".to_string(), "OVERWATCH".to_string()],
                mouse_profile: Some(3),
                headset_eq: Some(2),
            },
        );
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].name, "FPS");
        assert_eq!(rules[0].match_exes, vec!["overwatch", "apex"]);
        assert_eq!(rules[0].mouse_profile, Some(1));
        assert_eq!(rules[0].headset_eq, None);

        // Editing updates rule in place
        editing = Some(0);
        upsert_rule_with_edit_tracking(
            &mut rules,
            &mut editing,
            ProfileRule {
                name: "FPS-edited".to_string(),
                match_exes: vec!["overwatch".to_string(), "valorant".to_string()],
                mouse_profile: None,
                headset_eq: Some(2),
            },
        );
        assert_eq!(editing, None);
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].name, "FPS-edited");
        assert_eq!(rules[0].match_exes, vec!["overwatch", "valorant"]);
        assert_eq!(rules[0].mouse_profile, None);
        assert_eq!(rules[0].headset_eq, Some(2));

        // Renaming edited rule to another existing profile merges them cleanly
        editing = Some(1);
        upsert_rule_with_edit_tracking(
            &mut rules,
            &mut editing,
            ProfileRule {
                name: "FPS-edited".to_string(),
                match_exes: vec!["apex".to_string()],
                mouse_profile: Some(2),
                headset_eq: Some(1),
            },
        );
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].match_exes, vec!["overwatch", "valorant", "apex"]);
        assert_eq!(rules[0].mouse_profile, Some(2));
        assert_eq!(rules[0].headset_eq, Some(1));
    }

    #[test]
    fn test_remove_rule_tracks_editing_index() {
        let mut rules = vec![
            sample_rule("A", &["a.exe"]),
            sample_rule("B", &["b.exe"]),
            sample_rule("C", &["c.exe"]),
        ];
        let mut editing = Some(2);
        assert!(!remove_rule_with_edit_tracking(&mut rules, &mut editing, 0));
        assert_eq!(editing, Some(1));
        assert_eq!(rules[1].name, "C");

        assert!(remove_rule_with_edit_tracking(&mut rules, &mut editing, 1));
        assert_eq!(editing, None);
        assert_eq!(rules.len(), 1);
    }

    #[test]
    fn test_remove_single_exe_from_rule_keeps_at_least_one_and_syncs_draft() {
        let mut rules = vec![sample_rule("FPS", &["overwatch", "apex"])];
        let mut draft_exes = vec!["overwatch".to_string(), "apex".to_string()];

        assert!(remove_rule_exe_with_edit_tracking(
            &mut rules,
            &mut draft_exes,
            Some(0),
            0,
            0
        ));
        assert_eq!(rules[0].match_exes, vec!["apex"]);
        assert_eq!(draft_exes, vec!["apex"]);

        // Cannot remove the last remaining process from a rule card directly
        assert!(!remove_rule_exe_with_edit_tracking(
            &mut rules,
            &mut draft_exes,
            Some(0),
            0,
            0
        ));
        assert_eq!(rules[0].match_exes, vec!["apex"]);
        assert_eq!(find_rule_index_by_name(&rules, " fps "), Some(0));
        assert_eq!(find_rule_index_by_name(&rules, "   "), None);
    }

    #[test]
    fn test_continuous_edit_waits_while_typing_then_commits_on_blur() {
        let mut tracker = ContinuousEditTracker::default();
        // Focus gained, no value change yet
        assert_eq!(
            tracker.observe_interaction(
                1,
                WidgetInteraction {
                    has_focus: true,
                    ..Default::default()
                }
            ),
            EditAction::None
        );
        // Keystroke 1 ('1') while focused -> must NOT commit
        assert_eq!(
            tracker.observe_interaction(
                1,
                WidgetInteraction {
                    changed: true,
                    has_focus: true,
                    ..Default::default()
                }
            ),
            EditAction::None
        );
        // Idle frame while still focused -> must NOT commit
        assert_eq!(
            tracker.observe_interaction(
                1,
                WidgetInteraction {
                    has_focus: true,
                    ..Default::default()
                }
            ),
            EditAction::None
        );
        // Keystroke 2 ('2') while focused -> must NOT commit
        assert_eq!(
            tracker.observe_interaction(
                1,
                WidgetInteraction {
                    changed: true,
                    has_focus: true,
                    ..Default::default()
                }
            ),
            EditAction::None
        );
        // User presses Enter or clicks away -> lost focus without Escape -> Commit!
        assert_eq!(
            tracker.observe_interaction(
                1,
                WidgetInteraction {
                    lost_focus: true,
                    ..Default::default()
                }
            ),
            EditAction::Commit
        );
        assert!(!tracker.dirty);
    }

    #[test]
    fn test_continuous_edit_cancels_on_escape() {
        let mut tracker = ContinuousEditTracker::default();
        assert_eq!(
            tracker.observe_interaction(
                2,
                WidgetInteraction {
                    changed: true,
                    has_focus: true,
                    ..Default::default()
                }
            ),
            EditAction::None
        );
        assert_eq!(
            tracker.observe_interaction(
                2,
                WidgetInteraction {
                    lost_focus: true,
                    escape_pressed: true,
                    ..Default::default()
                }
            ),
            EditAction::Cancel
        );
        assert!(!tracker.dirty);
    }

    #[test]
    fn test_continuous_edit_waits_during_drag_and_commits_on_release() {
        let mut tracker = ContinuousEditTracker::default();
        assert_eq!(
            tracker.observe_interaction(
                3,
                WidgetInteraction {
                    changed: true,
                    dragged: true,
                    pointer_down: true,
                    ..Default::default()
                }
            ),
            EditAction::None
        );
        assert_eq!(
            tracker.observe_interaction(
                3,
                WidgetInteraction {
                    dragged: true,
                    pointer_down: true,
                    ..Default::default()
                }
            ),
            EditAction::None
        );
        assert_eq!(
            tracker.observe_interaction(3, WidgetInteraction::default()),
            EditAction::Commit
        );
    }

    #[test]
    fn test_continuous_edit_immediate_commit_when_not_active() {
        let mut tracker = ContinuousEditTracker::default();
        // e.g. DragValue with update_while_editing(false) committing on blur/Enter
        assert_eq!(
            tracker.observe_interaction(
                100,
                WidgetInteraction {
                    changed: true,
                    lost_focus: true,
                    ..Default::default()
                }
            ),
            EditAction::Commit
        );
        assert!(!tracker.dirty);
    }

    #[test]
    fn test_headset_eq_labels_and_options_match_order() {
        let ko = i18n::strings("ko");
        assert_eq!(
            headset_eq_options(&ko),
            [(0, "음악"), (1, "게임"), (2, "커스텀")]
        );
        assert_eq!(headset_eq_label(0, &ko), "음악");
        assert_eq!(headset_eq_label(1, &ko), "게임");
        assert_eq!(headset_eq_label(2, &ko), "커스텀");
        assert_eq!(headset_eq_label(99, &ko), "알 수 없음");

        let en = i18n::strings("en");
        assert_eq!(
            headset_eq_options(&en),
            [(0, "Music"), (1, "Game"), (2, "Custom")]
        );
        assert_eq!(headset_eq_label(0, &en), "Music");
        assert_eq!(headset_eq_label(1, &en), "Game");
        assert_eq!(headset_eq_label(2, &en), "Custom");
        assert_eq!(headset_eq_label(99, &en), "Unknown");
    }

    #[test]
    fn test_apply_suggested_dpi_rect_updates_move_size_windowpos() {
        let mut wp = WINDOWPOS {
            x: 10,
            y: 20,
            cx: 500,
            cy: 400,
            flags: SET_WINDOW_POS_FLAGS(0),
            ..Default::default()
        };
        let suggested = RECT {
            left: 1920,
            top: 100,
            right: 2660,
            bottom: 680,
        };
        assert!(apply_suggested_rect_to_windowpos(&mut wp, suggested));
        assert_eq!((wp.x, wp.y, wp.cx, wp.cy), (1920, 100, 740, 580));
    }

    #[test]
    fn test_apply_suggested_dpi_rect_ignores_nomove_nosize_or_invalid_rect() {
        let mut wp_frame_only = WINDOWPOS {
            x: 10,
            y: 20,
            cx: 500,
            cy: 400,
            flags: SWP_NOMOVE | SWP_NOSIZE,
            ..Default::default()
        };
        let valid = RECT {
            left: 100,
            top: 100,
            right: 840,
            bottom: 680,
        };
        assert!(!apply_suggested_rect_to_windowpos(&mut wp_frame_only, valid));
        assert_eq!((wp_frame_only.x, wp_frame_only.y, wp_frame_only.cx, wp_frame_only.cy), (10, 20, 500, 400));

        let mut wp_move = WINDOWPOS {
            x: 10,
            y: 20,
            cx: 500,
            cy: 400,
            flags: SET_WINDOW_POS_FLAGS(0),
            ..Default::default()
        };
        let invalid = RECT {
            left: 100,
            top: 100,
            right: 100,
            bottom: 680,
        };
        assert!(!apply_suggested_rect_to_windowpos(&mut wp_move, invalid));
        assert_eq!((wp_move.x, wp_move.y, wp_move.cx, wp_move.cy), (10, 20, 500, 400));
    }
}
