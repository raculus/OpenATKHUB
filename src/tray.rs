use crate::i18n;
use crate::state::{BackendHandle, DeviceRuntime};
use crate::tray_popup;
pub use crate::tray_popup::{
    TraySharedState, TAB_REQ_DEVICES, TAB_REQ_HEADSET, TAB_REQ_MOUSE, TAB_REQ_NONE,
    TAB_REQ_SETTINGS,
};
use eframe::egui;
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, KillTimer, SetForegroundWindow, SetTimer, ShowWindow, SW_RESTORE, SW_SHOW,
};

pub struct AppTray {
    tray: TrayIcon,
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
    _lang: &str,
    hwnd_raw: isize,
    ctx: egui::Context,
    backend: BackendHandle,
) -> Result<Arc<TraySharedState>, String> {
    let tray = AppTray::new()?;
    let shared = Arc::new(TraySharedState::default());

    tray_popup::init(
        hwnd_raw,
        ctx.clone(),
        Arc::clone(&shared),
        BackendHandle {
            snapshot: Arc::clone(&backend.snapshot),
            cmd_tx: backend.cmd_tx.clone(),
        },
    );

    let shared_icon = Arc::clone(&shared);
    let ctx_icon = ctx;
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| match ev {
        TrayIconEvent::Click {
            button: MouseButton::Right,
            button_state: MouseButtonState::Up,
            rect,
            position,
            ..
        } => {
            tray_popup::show_or_toggle(rect, position);
        }
        TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } => {
            restore_window(hwnd_raw);
            shared_icon.pending_show.store(true, Ordering::Release);
            ctx_icon.request_repaint();
        }
        _ => {}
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

pub fn shutdown() {
    tray_popup::shutdown();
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
        host.tray.update_tooltip(&devices, &lang);
    });
}

impl AppTray {
    pub fn new() -> Result<Self, String> {
        let icon = build_icon();
        let tray = TrayIconBuilder::new()
            .with_tooltip("OpenATKHUB")
            .with_icon(icon)
            .build()
            .map_err(|e| format!("TrayIconBuilder failed: {e}"))?;

        Ok(Self {
            tray,
            last_tooltip: "OpenATKHUB".to_string(),
        })
    }

    pub fn update_tooltip(&mut self, devices: &[DeviceRuntime], lang: &str) {
        let s = i18n::strings(lang);
        let next = if devices.is_empty() {
            s.tray_tooltip_empty.clone()
        } else {
            let mut lines = Vec::new();
            for d in devices {
                if let Some(ref b) = d.battery {
                    if b.is_online {
                        let chg = if b.is_charging { " ⚡" } else { "" };
                        lines.push(format!("{}: {}%{chg}", d.info.name, b.level));
                    } else {
                        lines.push(format!("{}: {}", d.info.name, s.tray_tooltip_sleeping));
                    }
                } else {
                    lines.push(format!("{}: {}", d.info.name, s.tray_tooltip_connected));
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

/// Generate a crisp 32x32 RGBA icon (dark rounded circle with ATK orange accent ring & chevron).
pub fn app_icon_rgba() -> (Vec<u8>, u32, u32) {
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
                if r >= 12.0 {
                    rgba[idx] = 0xF9;
                    rgba[idx + 1] = 0x73;
                    rgba[idx + 2] = 0x16;
                    rgba[idx + 3] = 0xFF;
                } else {
                    rgba[idx] = 0x18;
                    rgba[idx + 1] = 0x1A;
                    rgba[idx + 2] = 0x1F;
                    rgba[idx + 3] = 0xFF;
                }
            }
        }
    }
    // Draw a crisp 'A' chevron inside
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
                rgba[idx] = 0xF9;
                rgba[idx + 1] = 0x73;
                rgba[idx + 2] = 0x16;
                rgba[idx + 3] = 0xFF;
            }
        }
    }
    (rgba, W as u32, H as u32)
}

fn build_icon() -> Icon {
    let (rgba, w, h) = app_icon_rgba();
    Icon::from_rgba(rgba, w, h).expect("valid tray icon")
}
