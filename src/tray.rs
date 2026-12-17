use crate::i18n;
use crate::protocol::DeviceKind;
use crate::state::{BackendHandle, DeviceRuntime, WorkerCommand};
use eframe::egui;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, KillTimer, SetForegroundWindow, SetTimer, ShowWindow, SW_RESTORE, SW_SHOW,
};

#[derive(Default)]
pub struct TraySharedState {
    pub pending_show: AtomicBool,
    pub draft_dirty: AtomicBool,
}

pub struct AppTray {
    tray: TrayIcon,
    item_show: MenuItem,
    item_refresh: MenuItem,
    item_profiles: [MenuItem; 4],
    item_quit: MenuItem,
    current_lang: String,
    last_tooltip: String,
}

struct TrayHost {
    tray: AppTray,
    backend: BackendHandle,
    timer_id: usize,
}

impl Drop for TrayHost {
    fn drop(&mut self) {
        if self.timer_id != 0 {
            unsafe {
                let _ = KillTimer(None, self.timer_id);
            }
            self.timer_id = 0;
        }
    }
}

thread_local! {
    static TRAY_HOST: RefCell<Option<TrayHost>> = const { RefCell::new(None) };
}

pub fn init(
    lang: &str,
    hwnd_raw: isize,
    ctx: egui::Context,
    backend: BackendHandle,
) -> Result<Arc<TraySharedState>, String> {
    let tray = AppTray::new(lang)?;
    let show_id: MenuId = tray.item_show.id().clone();
    let refresh_id: MenuId = tray.item_refresh.id().clone();
    let quit_id: MenuId = tray.item_quit.id().clone();
    let profile_ids: [MenuId; 4] = [
        tray.item_profiles[0].id().clone(),
        tray.item_profiles[1].id().clone(),
        tray.item_profiles[2].id().clone(),
        tray.item_profiles[3].id().clone(),
    ];

    let shared = Arc::new(TraySharedState::default());

    let shared_menu = Arc::clone(&shared);
    let ctx_menu = ctx.clone();
    let backend_menu = BackendHandle {
        snapshot: Arc::clone(&backend.snapshot),
        cmd_tx: backend.cmd_tx.clone(),
    };
    MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
        if ev.id == show_id {
            restore_window(hwnd_raw);
            shared_menu.pending_show.store(true, Ordering::Release);
            ctx_menu.request_repaint();
            return;
        }
        if ev.id == refresh_id {
            let _ = backend_menu.cmd_tx.send(WorkerCommand::RefreshAll);
            shared_menu.draft_dirty.store(true, Ordering::Release);
            ctx_menu.request_repaint();
            return;
        }
        if ev.id == quit_id {
            shutdown();
            std::process::exit(0);
        }
        for (i, pid) in profile_ids.iter().enumerate() {
            if ev.id == *pid {
                let mouse_path = backend_menu
                    .snapshot
                    .lock()
                    .ok()
                    .and_then(|s| {
                        s.devices
                            .iter()
                            .find(|d| d.info.kind == DeviceKind::Mouse)
                            .map(|m| m.info.path_display.clone())
                    });
                if let Some(path) = mouse_path {
                    let _ = backend_menu.cmd_tx.send(WorkerCommand::SetMouseProfile {
                        path,
                        profile: i as u8,
                    });
                    shared_menu.draft_dirty.store(true, Ordering::Release);
                    ctx_menu.request_repaint();
                }
                return;
            }
        }
    }));

    let shared_icon = Arc::clone(&shared);
    let ctx_icon = ctx;
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
        if let TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } = ev
        {
            restore_window(hwnd_raw);
            shared_icon.pending_show.store(true, Ordering::Release);
            ctx_icon.request_repaint();
        }
    }));

    let timer_id = unsafe { SetTimer(None, 0, 3000, Some(tray_timer_proc)) };
    TRAY_HOST.with(|cell| {
        *cell.borrow_mut() = Some(TrayHost {
            tray,
            backend,
            timer_id,
        });
    });

    Ok(shared)
}

pub fn refresh_labels(lang: &str) {
    TRAY_HOST.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(host) = guard.as_mut() {
                host.tray.refresh_labels(lang);
            }
        }
    });
}

pub fn set_language(lang: &str) {
    TRAY_HOST.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(host) = guard.as_mut() {
                host.tray.set_language(lang);
            }
        }
    });
}

pub fn shutdown() {
    let taken = TRAY_HOST.with(|cell| cell.borrow_mut().take());
    drop(taken);
}

pub fn restore_window(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

unsafe extern "system" fn tray_timer_proc(_hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
    TRAY_HOST.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return;
        };
        let Some(host) = guard.as_mut() else {
            return;
        };
        let Ok(snap) = host.backend.snapshot.try_lock() else {
            return;
        };
        let lang = i18n::normalize_code(&snap.config.language);
        let devices = snap.devices.clone();
        drop(snap);
        host.tray.set_language(&lang);
        host.tray.update_tooltip(&devices, &lang);
    });
}

impl AppTray {
    pub fn new(lang: &str) -> Result<Self, String> {
        let norm_lang = i18n::normalize_code(lang);
        let s = i18n::strings(&norm_lang);
        let menu = Menu::new();
        let item_show = MenuItem::new(&s.tray_open, true, None);
        let item_refresh = MenuItem::new(&s.tray_refresh, true, None);
        let item_p1 = MenuItem::new(s.fmt1(&s.tray_profile_tpl, &1), true, None);
        let item_p2 = MenuItem::new(s.fmt1(&s.tray_profile_tpl, &2), true, None);
        let item_p3 = MenuItem::new(s.fmt1(&s.tray_profile_tpl, &3), true, None);
        let item_p4 = MenuItem::new(s.fmt1(&s.tray_profile_tpl, &4), true, None);
        let item_quit = MenuItem::new(&s.tray_quit, true, None);

        let _ = menu.append(&item_show);
        let _ = menu.append(&item_refresh);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_p1);
        let _ = menu.append(&item_p2);
        let _ = menu.append(&item_p3);
        let _ = menu.append(&item_p4);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let icon = build_icon();
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("OpenATKHUB")
            .with_icon(icon)
            .build()
            .map_err(|e| format!("TrayIconBuilder failed: {e}"))?;

        Ok(Self {
            tray,
            item_show,
            item_refresh,
            item_profiles: [item_p1, item_p2, item_p3, item_p4],
            item_quit,
            current_lang: norm_lang,
            last_tooltip: "OpenATKHUB".to_string(),
        })
    }

    pub fn refresh_labels(&mut self, lang: &str) {
        let norm_lang = i18n::normalize_code(lang);
        let s = i18n::strings(&norm_lang);
        self.item_show.set_text(&s.tray_open);
        self.item_refresh.set_text(&s.tray_refresh);
        for (i, item) in self.item_profiles.iter().enumerate() {
            item.set_text(s.fmt1(&s.tray_profile_tpl, &(i + 1)));
        }
        self.item_quit.set_text(&s.tray_quit);
        self.current_lang = norm_lang;
    }

    pub fn set_language(&mut self, lang: &str) {
        let norm_lang = i18n::normalize_code(lang);
        if self.current_lang == norm_lang {
            return;
        }
        self.refresh_labels(&norm_lang);
    }

    pub fn update_tooltip(&mut self, devices: &[DeviceRuntime], lang: &str) {
        let s = i18n::strings(lang);
        let next = if devices.is_empty() {
            s.tray_tooltip_empty.clone()
        } else {
            let mut lines = Vec::new();
            for d in devices {
                let tag = if d.info.kind == DeviceKind::Mouse { "🖱" } else { "🎧" };
                if let Some(ref b) = d.battery {
                    if b.is_online {
                        let chg = if b.is_charging { " ⚡" } else { "" };
                        lines.push(format!("{tag} {}: {}%{chg}", d.info.name, b.level));
                    } else {
                        lines.push(format!("{tag} {}: {}", d.info.name, s.tray_tooltip_sleeping));
                    }
                } else {
                    lines.push(format!("{tag} {}: {}", d.info.name, s.tray_tooltip_connected));
                }
            }
            lines.join("\n")
        };
        if next != self.last_tooltip {
            let _ = self.tray.set_tooltip(Some(&next));
            self.last_tooltip = next;
        }
    }
}

/// Generate a crisp 32x32 RGBA icon (dark rounded square with cyan 'A' accent).
fn build_icon() -> Icon {
    const W: usize = 32;
    const H: usize = 32;
    let mut rgba = vec![0u8; W * H * 4];
    for y in 0..H {
        for x in 0..W {
            let idx = (y * W + x) * 4;
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let r = (dx * dx + dy * dy).sqrt();
            if r <= 14.5 {
                // Dark slate background with teal ring
                if r >= 12.0 {
                    rgba[idx] = 0x22;
                    rgba[idx + 1] = 0xD3;
                    rgba[idx + 2] = 0xEE;
                    rgba[idx + 3] = 0xFF;
                } else {
                    rgba[idx] = 0x18;
                    rgba[idx + 1] = 0x1E;
                    rgba[idx + 2] = 0x2A;
                    rgba[idx + 3] = 0xFF;
                }
            }
        }
    }
    // Draw a simple bright lightning/ATK chevron inside
    for y in 8..24 {
        let t = (y - 8) as i32;
        let lx = (15 - t / 2).clamp(6, 25) as usize;
        let rx = (16 + t / 2).clamp(6, 25) as usize;
        for &px in &[lx, lx + 1, rx - 1, rx] {
            let idx = (y * W + px) * 4;
            rgba[idx] = 0xFF;
            rgba[idx + 1] = 0xFF;
            rgba[idx + 2] = 0xFF;
            rgba[idx + 3] = 0xFF;
        }
        if y == 18 || y == 19 {
            for px in lx..=rx {
                let idx = (y * W + px) * 4;
                rgba[idx] = 0x22;
                rgba[idx + 1] = 0xD3;
                rgba[idx + 2] = 0xEE;
                rgba[idx + 3] = 0xFF;
            }
        }
    }
    Icon::from_rgba(rgba, W as u32, H as u32).expect("valid tray icon")
}
