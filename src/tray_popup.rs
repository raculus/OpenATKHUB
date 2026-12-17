use crate::i18n;
use crate::protocol::DeviceKind;
use crate::state::{BackendHandle, DeviceRuntime, WorkerCommand};
use crate::theme::{self, icons};
use eframe::egui;
use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tray_icon::dpi::PhysicalPosition;
use tray_icon::Rect as TrayRect;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateRoundRectRgn, DeleteDC,
    DeleteObject, DrawTextW, GdiFlush, GetMonitorInfoW, InvalidateRect, MonitorFromPoint,
    SelectObject, SetBkMode, SetTextColor, SetWindowRgn, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE,
    HBITMAP, HFONT, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, IsWindowVisible, LoadCursorW,
    RegisterClassExW, SetCursor, SetForegroundWindow, SetWindowPos, ShowWindow, CS_DROPSHADOW,
    CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_HAND, SWP_SHOWWINDOW, SW_HIDE, WA_INACTIVE,
    WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WNDCLASSEXW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

pub const TAB_REQ_NONE: u8 = 0;
pub const TAB_REQ_DEVICES: u8 = 1;
pub const TAB_REQ_MOUSE: u8 = 2;
pub const TAB_REQ_HEADSET: u8 = 3;
pub const TAB_REQ_SETTINGS: u8 = 4;

#[derive(Default)]
pub struct TraySharedState {
    pub pending_show: AtomicBool,
    pub pending_tab: AtomicU8,
    pub draft_dirty: AtomicBool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitAction {
    OpenDevices,
    OpenMouse(usize),
    OpenHeadset(usize),
    Refresh,
    Quit,
}

#[derive(Clone, Copy)]
struct HitRegion {
    rect: RECT,
    action: HitAction,
}

#[derive(Clone, PartialEq, Eq)]
struct PopupCard {
    name: String,
    kind: DeviceKind,
    battery_level: Option<u8>,
    is_charging: bool,
    is_online: bool,
    subtitle: Option<String>,
}

#[derive(Clone)]
struct PopupMenuRow {
    icon: &'static str,
    label: String,
    action: HitAction,
    is_danger: bool,
}

struct PopupState {
    hwnd: HWND,
    main_hwnd: isize,
    ctx: egui::Context,
    shared: Arc<TraySharedState>,
    backend: BackendHandle,
    cards: Vec<PopupCard>,
    menu_rows: Vec<PopupMenuRow>,
    hit_regions: Vec<HitRegion>,
    hovered_idx: Option<usize>,
    is_dark: bool,
    empty_label: String,
    scale: f32,
    width_px: i32,
    height_px: i32,
    last_hide_at: Option<Instant>,
    tracking_leave: bool,
    use_fluent_icons: bool,
}

thread_local! {
    static POPUP: RefCell<Option<PopupState>> = const { RefCell::new(None) };
    static CLASS_REGISTERED: RefCell<bool> = const { RefCell::new(false) };
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

#[derive(Clone, Copy)]
struct Rgba {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl Rgba {
    const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
    fn to_colorref(self) -> COLORREF {
        COLORREF((self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16))
    }
    fn to_bgra_u32(self) -> u32 {
        (self.b as u32) | ((self.g as u32) << 8) | ((self.r as u32) << 16) | (0xFFu32 << 24)
    }
}

struct PopupColors {
    bg: Rgba,
    card_bg: Rgba,
    card_hover: Rgba,
    card_border: Rgba,
    row_hover: Rgba,
    divider: Rgba,
    text_primary: Rgba,
    text_muted: Rgba,
    ring_track: Rgba,
    accent: Rgba,
    danger: Rgba,
}

impl PopupColors {
    fn for_dark(dark: bool) -> Self {
        if dark {
            Self {
                bg: Rgba::rgb(0x18, 0x1A, 0x1F),
                card_bg: Rgba::rgb(0x23, 0x26, 0x2E),
                card_hover: Rgba::rgb(0x2C, 0x30, 0x3A),
                card_border: Rgba::rgb(0x30, 0x35, 0x41),
                row_hover: Rgba::rgb(0x27, 0x2B, 0x34),
                divider: Rgba::rgb(0x29, 0x2D, 0x37),
                text_primary: Rgba::rgb(0xF3, 0xF4, 0xF6),
                text_muted: Rgba::rgb(0x8E, 0x96, 0xA4),
                ring_track: Rgba::rgb(0x39, 0x3E, 0x4B),
                accent: Rgba::rgb(0xF9, 0x73, 0x16),
                danger: Rgba::rgb(0xEF, 0x44, 0x44),
            }
        } else {
            Self {
                bg: Rgba::rgb(0xFF, 0xFF, 0xFF),
                card_bg: Rgba::rgb(0xF3, 0xF5, 0xF8),
                card_hover: Rgba::rgb(0xE8, 0xEC, 0xF2),
                card_border: Rgba::rgb(0xE2, 0xE6, 0xEE),
                row_hover: Rgba::rgb(0xF0, 0xF2, 0xF6),
                divider: Rgba::rgb(0xEB, 0xEE, 0xF3),
                text_primary: Rgba::rgb(0x11, 0x18, 0x27),
                text_muted: Rgba::rgb(0x6B, 0x72, 0x80),
                ring_track: Rgba::rgb(0xD8, 0xDD, 0xE6),
                accent: Rgba::rgb(0xEA, 0x58, 0x0C),
                danger: Rgba::rgb(0xDC, 0x26, 0x26),
            }
        }
    }
}

pub fn init(
    main_hwnd: isize,
    ctx: egui::Context,
    shared: Arc<TraySharedState>,
    backend: BackendHandle,
) {
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = to_wide("OpenATKHUBTrayPopup");

        CLASS_REGISTERED.with(|reg| {
            if !*reg.borrow() {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
                    lpfnWndProc: Some(popup_wnd_proc),
                    hInstance: hinstance.into(),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                if RegisterClassExW(&wc) != 0 {
                    *reg.borrow_mut() = true;
                }
            }
        });

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(to_wide("OpenATKHUB Tray").as_ptr()),
            WS_POPUP,
            0,
            0,
            280,
            200,
            None,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();

        let use_fluent_icons = std::path::Path::new(r"C:\Windows\Fonts\SegoeIcons.ttf").exists();

        POPUP.with(|cell| {
            *cell.borrow_mut() = Some(PopupState {
                hwnd,
                main_hwnd,
                ctx,
                shared,
                backend,
                cards: Vec::new(),
                menu_rows: Vec::new(),
                hit_regions: Vec::new(),
                hovered_idx: None,
                is_dark: true,
                empty_label: String::new(),
                scale: 1.0,
                width_px: 280,
                height_px: 200,
                last_hide_at: None,
                tracking_leave: false,
                use_fluent_icons,
            });
        });
    }
}

pub fn shutdown() {
    POPUP.with(|cell| {
        if let Some(st) = cell.borrow_mut().take() {
            if !st.hwnd.0.is_null() {
                unsafe {
                    let _ = DestroyWindow(st.hwnd);
                }
            }
        }
    });
}

pub fn show_or_toggle(tray_rect: TrayRect, cursor_pos: PhysicalPosition<f64>) {
    POPUP.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        if st.hwnd.0.is_null() {
            return;
        }

        let recently_hidden = st
            .last_hide_at
            .is_some_and(|t| t.elapsed().as_millis() < 220);
        let already_visible = unsafe { IsWindowVisible(st.hwnd).as_bool() };
        if already_visible || recently_hidden {
            unsafe {
                let _ = ShowWindow(st.hwnd, SW_HIDE);
            }
            return;
        }

        refresh_popup_snapshot(st);
        let _ = st.backend.cmd_tx.send(WorkerCommand::RefreshSoft);

        let dpi = unsafe { GetDpiForWindow(st.hwnd) };
        st.scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };

        let (w, h) = compute_layout(st);
        st.width_px = w;
        st.height_px = h;

        let (x, y) = compute_popup_position(tray_rect, cursor_pos, w, h, st.scale);

        theme::set_dwm_popup_style(st.hwnd.0 as isize, st.is_dark);

        // Fallback rounded region only when Windows 11 DWM rounding is unavailable
        let rgn_radius = (12.0 * st.scale).round() as i32;
        if !is_windows_11_or_newer() {
            unsafe {
                let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, rgn_radius, rgn_radius);
                let _ = SetWindowRgn(st.hwnd, rgn, true);
            }
        }

        unsafe {
            let _ = SetWindowPos(
                st.hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_SHOWWINDOW,
            );
            let _ = SetForegroundWindow(st.hwnd);
            let _ = InvalidateRect(st.hwnd, None, false);
        }
    });
}

pub fn refresh_if_visible() {
    POPUP.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        if st.hwnd.0.is_null() || !unsafe { IsWindowVisible(st.hwnd).as_bool() } {
            return;
        }
        let prev_cards = st.cards.clone();
        let prev_dark = st.is_dark;
        let prev_hovered = st.hovered_idx;
        refresh_popup_snapshot(st);
        st.hovered_idx = prev_hovered;
        if st.cards != prev_cards || st.is_dark != prev_dark {
            let (w, h) = compute_layout(st);
            if w != st.width_px || h != st.height_px {
                st.width_px = w;
                st.height_px = h;
                unsafe {
                    let _ = SetWindowPos(
                        st.hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        w,
                        h,
                        windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                            | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                    );
                }
            }
            unsafe {
                let _ = InvalidateRect(st.hwnd, None, false);
            }
        }
    });
}

fn is_windows_11_or_newer() -> bool {
    // DWMWA_WINDOW_CORNER_PREFERENCE works on Windows 11 (build >= 22000).
    // Check via RtlGetVersion-free heuristic or simply test DwmSetWindowAttribute return in set_dwm_popup_style.
    // Using DWMWA_WINDOW_CORNER_PREFERENCE probe directly on popup hwnd:
    POPUP.with(|cell| {
        if let Ok(guard) = cell.try_borrow() {
            if let Some(st) = guard.as_ref() {
                let mut pref = windows::Win32::Graphics::Dwm::DWMWCP_ROUND.0;
                let ok = unsafe {
                    windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                        st.hwnd,
                        windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE,
                        &mut pref as *mut i32 as *const std::ffi::c_void,
                        std::mem::size_of::<i32>() as u32,
                    )
                    .is_ok()
                };
                return ok;
            }
        }
        true
    })
}

fn refresh_popup_snapshot(st: &mut PopupState) {
    let (devices, cfg) = {
        let Ok(snap) = st.backend.snapshot.lock() else {
            return;
        };
        (snap.devices.clone(), snap.config.clone())
    };

    let lang = i18n::normalize_code(&cfg.language);
    let s = i18n::strings(&lang);
    st.is_dark = theme::resolve_tray_dark(cfg.theme);
    st.empty_label = s.tray_tooltip_empty.clone();
    st.hovered_idx = None;

    st.cards = devices
        .iter()
        .map(|d: &DeviceRuntime| {
            let (battery_level, is_charging, is_online) = match d.battery {
                Some(ref b) => (Some(b.level), b.is_charging, b.is_online),
                None => (None, false, false),
            };
            let subtitle = if d.battery.is_some() && !is_online {
                Some(s.tray_tooltip_sleeping.clone())
            } else {
                None
            };
            PopupCard {
                name: d.info.name.clone(),
                kind: d.info.kind,
                battery_level,
                is_charging,
                is_online,
                subtitle,
            }
        })
        .collect();

    st.menu_rows = vec![
        PopupMenuRow {
            icon: icons::WINDOW,
            label: s.tray_open.clone(),
            action: HitAction::OpenDevices,
            is_danger: false,
        },
        PopupMenuRow {
            icon: icons::REFRESH,
            label: s.tray_refresh.clone(),
            action: HitAction::Refresh,
            is_danger: false,
        },
        PopupMenuRow {
            icon: icons::POWER,
            label: s.tray_quit.clone(),
            action: HitAction::Quit,
            is_danger: true,
        },
    ];
}

fn s_px(dip: f32, scale: f32) -> i32 {
    (dip * scale).round() as i32
}

fn compute_layout(st: &mut PopupState) -> (i32, i32) {
    let sc = st.scale;
    let width = s_px(292.0, sc);
    let pad = s_px(12.0, sc);
    let card_h = s_px(56.0, sc);
    let card_gap = s_px(8.0, sc);
    let empty_h = s_px(44.0, sc);
    let row_h = s_px(36.0, sc);
    let row_gap = s_px(2.0, sc);

    st.hit_regions.clear();
    let mut y = pad;

    if st.cards.is_empty() {
        y += empty_h;
    } else {
        for (idx, card) in st.cards.iter().enumerate() {
            let rect = RECT {
                left: pad,
                top: y,
                right: width - pad,
                bottom: y + card_h,
            };
            let action = match card.kind {
                DeviceKind::Mouse => HitAction::OpenMouse(idx),
                DeviceKind::Headset => HitAction::OpenHeadset(idx),
            };
            st.hit_regions.push(HitRegion { rect, action });
            y += card_h + card_gap;
        }
        y -= card_gap;
    }

    y += s_px(10.0, sc);
    // Divider line at y
    y += s_px(6.0, sc);

    for row in &st.menu_rows {
        let rect = RECT {
            left: pad,
            top: y,
            right: width - pad,
            bottom: y + row_h,
        };
        st.hit_regions.push(HitRegion {
            rect,
            action: row.action,
        });
        y += row_h + row_gap;
    }
    if !st.menu_rows.is_empty() {
        y -= row_gap;
    }

    y += pad;
    (width, y)
}

fn compute_popup_position(
    tray_rect: TrayRect,
    cursor_pos: PhysicalPosition<f64>,
    w: i32,
    h: i32,
    scale: f32,
) -> (i32, i32) {
    let margin = s_px(10.0, scale);
    let anchor_x = if tray_rect.size.width > 0 {
        tray_rect.position.x.round() as i32 + (tray_rect.size.width as i32) / 2
    } else {
        cursor_pos.x.round() as i32
    };
    let anchor_y = if tray_rect.size.height > 0 {
        tray_rect.position.y.round() as i32
    } else {
        cursor_pos.y.round() as i32
    };

    let pt = POINT {
        x: anchor_x,
        y: anchor_y,
    };
    let mut work = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    unsafe {
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            work = mi.rcWork;
        }
    }

    let mut x = anchor_x - w / 2;
    let mon_mid_y = (work.top + work.bottom) / 2;
    let mut y = if anchor_y >= mon_mid_y {
        // Bottom taskbar: appear above tray icon
        anchor_y - h - margin
    } else {
        // Top taskbar: appear below tray icon
        anchor_y + (tray_rect.size.height as i32) + margin
    };

    if x + w + margin > work.right {
        x = work.right - w - margin;
    }
    if x < work.left + margin {
        x = work.left + margin;
    }
    if y + h + margin > work.bottom {
        y = work.bottom - h - margin;
    }
    if y < work.top + margin {
        y = work.top + margin;
    }

    (x, y)
}

unsafe extern "system" fn popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) as u32;
            if active == WA_INACTIVE {
                POPUP.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            st.last_hide_at = Some(Instant::now());
                            st.hovered_idx = None;
                            st.tracking_leave = false;
                        }
                    }
                });
                let _ = ShowWindow(hwnd, SW_HIDE);
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_ESCAPE.0 as usize {
                POPUP.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            st.last_hide_at = Some(Instant::now());
                        }
                    }
                });
                let _ = ShowWindow(hwnd, SW_HIDE);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut needs_redraw = false;
            let mut is_hovering = false;
            POPUP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if !st.tracking_leave {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            if TrackMouseEvent(&mut tme).is_ok() {
                                st.tracking_leave = true;
                            }
                        }
                        let hit = st.hit_regions.iter().position(|r| {
                            x >= r.rect.left
                                && x < r.rect.right
                                && y >= r.rect.top
                                && y < r.rect.bottom
                        });
                        is_hovering = hit.is_some();
                        if st.hovered_idx != hit {
                            st.hovered_idx = hit;
                            needs_redraw = true;
                        }
                    }
                }
            });
            if is_hovering {
                if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                    let _ = SetCursor(cur);
                }
            }
            if needs_redraw {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let mut needs_redraw = false;
            POPUP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.tracking_leave = false;
                        if st.hovered_idx.is_some() {
                            st.hovered_idx = None;
                            needs_redraw = true;
                        }
                    }
                }
            });
            if needs_redraw {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut triggered: Option<(HitAction, isize, egui::Context, Arc<TraySharedState>, BackendHandle)> =
                None;
            POPUP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if let Some(region) = st.hit_regions.iter().find(|r| {
                            x >= r.rect.left
                                && x < r.rect.right
                                && y >= r.rect.top
                                && y < r.rect.bottom
                        }) {
                            triggered = Some((
                                region.action,
                                st.main_hwnd,
                                st.ctx.clone(),
                                Arc::clone(&st.shared),
                                st.backend.clone(),
                            ));
                        }
                        st.last_hide_at = Some(Instant::now());
                    }
                }
            });
            let _ = ShowWindow(hwnd, SW_HIDE);
            if let Some((action, main_hwnd, ctx, shared, backend)) = triggered {
                execute_action(action, main_hwnd, ctx, shared, backend);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_popup(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn execute_action(
    action: HitAction,
    main_hwnd: isize,
    ctx: egui::Context,
    shared: Arc<TraySharedState>,
    backend: BackendHandle,
) {
    match action {
        HitAction::OpenDevices => {
            shared.pending_tab.store(TAB_REQ_DEVICES, Ordering::Release);
            crate::tray::restore_window(main_hwnd);
            shared.pending_show.store(true, Ordering::Release);
            ctx.request_repaint();
        }
        HitAction::OpenMouse(_) => {
            shared.pending_tab.store(TAB_REQ_MOUSE, Ordering::Release);
            crate::tray::restore_window(main_hwnd);
            shared.pending_show.store(true, Ordering::Release);
            ctx.request_repaint();
        }
        HitAction::OpenHeadset(_) => {
            shared.pending_tab.store(TAB_REQ_HEADSET, Ordering::Release);
            crate::tray::restore_window(main_hwnd);
            shared.pending_show.store(true, Ordering::Release);
            ctx.request_repaint();
        }
        HitAction::Refresh => {
            let _ = backend.cmd_tx.send(WorkerCommand::RefreshAll);
            shared.draft_dirty.store(true, Ordering::Release);
            ctx.request_repaint();
        }
        HitAction::Quit => {
            crate::tray::shutdown();
            std::process::exit(0);
        }
    }
}

unsafe fn paint_popup(hwnd: HWND) {
    use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);

    POPUP.with(|cell| {
        let Ok(guard) = cell.try_borrow() else {
            return;
        };
        let Some(st) = guard.as_ref() else {
            return;
        };

        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);

        let mem_dc = CreateCompatibleDC(hdc);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib: HBITMAP = match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) {
            Ok(b) => b,
            Err(_) => {
                let _ = DeleteDC(mem_dc);
                return;
            }
        };
        if bits_ptr.is_null() {
            let _ = DeleteObject(dib);
            let _ = DeleteDC(mem_dc);
            return;
        }

        let old_bmp = SelectObject(mem_dc, dib);
        let pixels = std::slice::from_raw_parts_mut(bits_ptr as *mut u32, (w * h) as usize);

        let colors = PopupColors::for_dark(st.is_dark);
        let sc = st.scale;

        // 1. Fill background
        pixels.fill(colors.bg.to_bgra_u32());

        // 2. Rasterize cards, divider, hover highlights, and battery rings
        let pad = s_px(12.0, sc);
        let card_radius = 13.0 * sc;
        let row_radius = 8.0 * sc;

        if st.cards.is_empty() {
            let empty_rect = RECT {
                left: pad,
                top: pad,
                right: w - pad,
                bottom: pad + s_px(44.0, sc),
            };
            draw_rounded_rect(
                pixels,
                w,
                h,
                empty_rect,
                card_radius,
                colors.card_bg,
                Some((colors.card_border, 1.0)),
            );
        } else {
            for (idx, card) in st.cards.iter().enumerate() {
                let Some(region) = st.hit_regions.get(idx) else {
                    continue;
                };
                let hovered = st.hovered_idx == Some(idx);
                let fill = if hovered { colors.card_hover } else { colors.card_bg };
                draw_rounded_rect(
                    pixels,
                    w,
                    h,
                    region.rect,
                    card_radius,
                    fill,
                    Some((colors.card_border, 1.0)),
                );

                if card.is_online {
                    if let Some(level) = card.battery_level {
                        let cx = region.rect.right as f32 - 30.0 * sc;
                        let cy = (region.rect.top + region.rect.bottom) as f32 * 0.5;
                        let radius = 17.5 * sc;
                        let stroke = 2.8 * sc;
                        let ring_color = if level <= 20 && !card.is_charging {
                            colors.danger
                        } else {
                            colors.accent
                        };
                        draw_ring_arc(pixels, w, h, cx, cy, radius, stroke, 1.0, colors.ring_track);
                        let frac = (level as f32 / 100.0).clamp(0.0, 1.0);
                        if frac > 0.0 {
                            draw_ring_arc(pixels, w, h, cx, cy, radius, stroke, frac, ring_color);
                        }
                    }
                }
            }
        }

        // Divider line above menu rows
        let menu_start_idx = st.cards.len();
        if let Some(first_menu) = st.hit_regions.get(menu_start_idx) {
            let div_y = first_menu.rect.top - s_px(8.0, sc);
            if div_y >= 0 && div_y < h {
                let div_col = colors.divider.to_bgra_u32();
                for x in pad..(w - pad) {
                    pixels[(div_y * w + x) as usize] = div_col;
                }
            }
        }

        // Hover pill for menu items
        for row_idx in 0..st.menu_rows.len() {
            let region_idx = menu_start_idx + row_idx;
            if st.hovered_idx == Some(region_idx) {
                if let Some(region) = st.hit_regions.get(region_idx) {
                    draw_rounded_rect(pixels, w, h, region.rect, row_radius, colors.row_hover, None);
                }
            }
        }

        let _ = GdiFlush();

        // 3. Draw ClearType text & Segoe Fluent Icons on top
        let _ = SetBkMode(mem_dc, TRANSPARENT);
        let icon_font_name = if st.use_fluent_icons {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        };
        let font_icon_lg = create_ui_font(icon_font_name, s_px(21.0, sc), 400);
        let font_icon_sm = create_ui_font(icon_font_name, s_px(15.0, sc), 400);
        let font_icon_bolt = create_ui_font(icon_font_name, s_px(13.5, sc), 400);
        let font_title = create_ui_font("Malgun Gothic", s_px(13.5, sc), 600);
        let font_sub = create_ui_font("Malgun Gothic", s_px(10.5, sc), 400);
        let font_pct = create_ui_font("Malgun Gothic", s_px(10.0, sc), 700);
        let font_menu = create_ui_font("Malgun Gothic", s_px(13.0, sc), 500);

        if st.cards.is_empty() {
            let mut r = RECT {
                left: pad + s_px(12.0, sc),
                top: pad,
                right: w - pad - s_px(12.0, sc),
                bottom: pad + s_px(44.0, sc),
            };
            let _ = SelectObject(mem_dc, font_sub);
            SetTextColor(mem_dc, colors.text_muted.to_colorref());
            draw_text(mem_dc, &st.empty_label, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        } else {
            for (idx, card) in st.cards.iter().enumerate() {
                let Some(region) = st.hit_regions.get(idx) else {
                    continue;
                };
                let r = region.rect;

                // Left monochrome icon
                let icon_str = match card.kind {
                    DeviceKind::Mouse => icons::MOUSE,
                    DeviceKind::Headset => icons::HEADSET,
                };
                let mut icon_rect = RECT {
                    left: r.left + s_px(10.0, sc),
                    top: r.top,
                    right: r.left + s_px(46.0, sc),
                    bottom: r.bottom,
                };
                let _ = SelectObject(mem_dc, font_icon_lg);
                let icon_col = if card.is_online || card.battery_level.is_none() {
                    colors.text_primary
                } else {
                    colors.text_muted
                };
                SetTextColor(mem_dc, icon_col.to_colorref());
                draw_text(mem_dc, icon_str, &mut icon_rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

                // Device name (+ optional offline subtitle)
                let text_right = if card.is_online && card.battery_level.is_some() {
                    if card.is_charging {
                        r.right - s_px(72.0, sc)
                    } else {
                        r.right - s_px(56.0, sc)
                    }
                } else {
                    r.right - s_px(14.0, sc)
                };
                let text_col = if card.is_online || card.battery_level.is_none() {
                    colors.text_primary
                } else {
                    colors.text_muted
                };
                SetTextColor(mem_dc, text_col.to_colorref());
                let _ = SelectObject(mem_dc, font_title);

                if let Some(ref sub) = card.subtitle {
                    let mid_y = (r.top + r.bottom) / 2;
                    let mut name_rect = RECT {
                        left: r.left + s_px(52.0, sc),
                        top: r.top + s_px(9.0, sc),
                        right: text_right,
                        bottom: mid_y + s_px(2.0, sc),
                    };
                    draw_text(mem_dc, &card.name, &mut name_rect, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

                    let mut sub_rect = RECT {
                        left: r.left + s_px(52.0, sc),
                        top: mid_y + s_px(1.0, sc),
                        right: text_right,
                        bottom: r.bottom - s_px(7.0, sc),
                    };
                    let _ = SelectObject(mem_dc, font_sub);
                    SetTextColor(mem_dc, colors.text_muted.to_colorref());
                    draw_text(mem_dc, sub, &mut sub_rect, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                } else {
                    let mut name_rect = RECT {
                        left: r.left + s_px(52.0, sc),
                        top: r.top,
                        right: text_right,
                        bottom: r.bottom,
                    };
                    draw_text(mem_dc, &card.name, &mut name_rect, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                }

                // Battery percentage inside ring & charging bolt to the left of ring
                if card.is_online {
                    if let Some(level) = card.battery_level {
                        let cx = r.right - s_px(30.0, sc);
                        let cy = (r.top + r.bottom) / 2;
                        let pct_str = format!("{level}%");
                        SetTextColor(mem_dc, colors.text_primary.to_colorref());
                        let _ = SelectObject(mem_dc, font_pct);

                        let mut pct_rect = RECT {
                            left: cx - s_px(17.0, sc),
                            top: cy - s_px(14.0, sc),
                            right: cx + s_px(17.0, sc),
                            bottom: cy + s_px(14.0, sc),
                        };
                        draw_text(mem_dc, &pct_str, &mut pct_rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

                        if card.is_charging {
                            let mut bolt_rect = RECT {
                                left: cx - s_px(38.0, sc),
                                top: r.top,
                                right: cx - s_px(21.0, sc),
                                bottom: r.bottom,
                            };
                            let _ = SelectObject(mem_dc, font_icon_bolt);
                            SetTextColor(mem_dc, colors.accent.to_colorref());
                            draw_text(mem_dc, icons::LIGHTNING, &mut bolt_rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                        }
                    }
                }
            }
        }

        // Menu action rows
        for (row_idx, row) in st.menu_rows.iter().enumerate() {
            let Some(region) = st.hit_regions.get(menu_start_idx + row_idx) else {
                continue;
            };
            let r = region.rect;
            let hovered = st.hovered_idx == Some(menu_start_idx + row_idx);
            let fg = if row.is_danger && hovered {
                colors.danger
            } else {
                colors.text_primary
            };
            let icon_fg = if row.is_danger && hovered {
                colors.danger
            } else {
                colors.text_muted
            };

            let mut icon_rect = RECT {
                left: r.left + s_px(10.0, sc),
                top: r.top,
                right: r.left + s_px(32.0, sc),
                bottom: r.bottom,
            };
            let _ = SelectObject(mem_dc, font_icon_sm);
            SetTextColor(mem_dc, icon_fg.to_colorref());
            draw_text(mem_dc, row.icon, &mut icon_rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            let mut label_rect = RECT {
                left: r.left + s_px(38.0, sc),
                top: r.top,
                right: r.right - s_px(10.0, sc),
                bottom: r.bottom,
            };
            let _ = SelectObject(mem_dc, font_menu);
            SetTextColor(mem_dc, fg.to_colorref());
            draw_text(mem_dc, &row.label, &mut label_rect, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }

        let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);

        // Cleanup GDI handles
        for f in [
            font_icon_lg,
            font_icon_sm,
            font_icon_bolt,
            font_title,
            font_sub,
            font_pct,
            font_menu,
        ] {
            if !f.is_invalid() {
                let _ = DeleteObject(f);
            }
        }
        let _ = SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(dib);
        let _ = DeleteDC(mem_dc);
    });

    let _ = EndPaint(hwnd, &ps);
}

unsafe fn create_ui_font(face: &str, height_px: i32, weight: i32) -> HFONT {
    let wide = to_wide(face);
    CreateFontW(
        -height_px.max(8),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
        PCWSTR(wide.as_ptr()),
    )
}

unsafe fn draw_text(hdc: windows::Win32::Graphics::Gdi::HDC, text: &str, rect: &mut RECT, flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT) {
    let mut wide: Vec<u16> = OsStr::new(text).encode_wide().collect();
    if wide.is_empty() {
        return;
    }
    let _ = DrawTextW(hdc, &mut wide, rect, flags | DT_NOPREFIX);
}

fn blend_pixel(dst: u32, src: Rgba, coverage: f32) -> u32 {
    let a = (coverage * (src.a as f32 / 255.0)).clamp(0.0, 1.0);
    if a <= 0.001 {
        return dst;
    }
    if a >= 0.999 {
        return src.to_bgra_u32();
    }
    let db = (dst & 0xFF) as f32;
    let dg = ((dst >> 8) & 0xFF) as f32;
    let dr = ((dst >> 16) & 0xFF) as f32;
    let inv = 1.0 - a;
    let r = (src.r as f32 * a + dr * inv).round().clamp(0.0, 255.0) as u32;
    let g = (src.g as f32 * a + dg * inv).round().clamp(0.0, 255.0) as u32;
    let b = (src.b as f32 * a + db * inv).round().clamp(0.0, 255.0) as u32;
    b | (g << 8) | (r << 16) | (0xFFu32 << 24)
}

fn draw_rounded_rect(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    rect: RECT,
    radius: f32,
    fill: Rgba,
    border: Option<(Rgba, f32)>,
) {
    let x0 = (rect.left - 1).max(0);
    let y0 = (rect.top - 1).max(0);
    let x1 = (rect.right + 1).min(w);
    let y1 = (rect.bottom + 1).min(h);
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let hw = (rect.right - rect.left) as f32 * 0.5;
    let hh = (rect.bottom - rect.top) as f32 * 0.5;
    let r = radius.min(hw).min(hh);

    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let qy = (fy - cy).abs() - (hh - r);
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let qx = (fx - cx).abs() - (hw - r);
            let sd = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
            let outer_cov = (0.5 - sd).clamp(0.0, 1.0);
            if outer_cov <= 0.0 {
                continue;
            }
            let idx = (py * w + px) as usize;
            let mut out = blend_pixel(pixels[idx], fill, outer_cov);
            if let Some((bcol, bthick)) = border {
                let inner_cov = (0.5 - (sd + bthick)).clamp(0.0, 1.0);
                let border_cov = (outer_cov - inner_cov).max(0.0);
                if border_cov > 0.0 {
                    out = blend_pixel(out, bcol, border_cov);
                }
            }
            pixels[idx] = out;
        }
    }
}

fn draw_ring_arc(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    cx: f32,
    cy: f32,
    radius: f32,
    thickness: f32,
    fraction: f32,
    color: Rgba,
) {
    let half_t = thickness * 0.5;
    let bound = (radius + half_t + 2.0).ceil() as i32;
    let x0 = ((cx as i32) - bound).max(0);
    let y0 = ((cy as i32) - bound).max(0);
    let x1 = ((cx as i32) + bound + 1).min(w);
    let y1 = ((cy as i32) + bound + 1).min(h);

    let full = fraction >= 0.999;
    let max_angle = fraction.clamp(0.0, 1.0) * std::f32::consts::TAU;

    let start_cap = (cx, cy - radius);
    let end_angle = max_angle;
    let end_cap = (cx + radius * end_angle.sin(), cy - radius * end_angle.cos());

    for py in y0..y1 {
        let dy = (py as f32 + 0.5) - cy;
        for px in x0..x1 {
            let dx = (px as f32 + 0.5) - cx;
            let dist_r = dx.hypot(dy);
            let ring_sd = (dist_r - radius).abs() - half_t;

            let cov = if full {
                (0.5 - ring_sd).clamp(0.0, 1.0)
            } else {
                // Angle clockwise from 12 o'clock (0..TAU)
                let mut ang = dx.atan2(-dy);
                if ang < 0.0 {
                    ang += std::f32::consts::TAU;
                }
                if ang <= max_angle {
                    (0.5 - ring_sd).clamp(0.0, 1.0)
                } else {
                    // Rounded endcaps
                    let fx = px as f32 + 0.5;
                    let fy = py as f32 + 0.5;
                    let d_start = (fx - start_cap.0).hypot(fy - start_cap.1) - half_t;
                    let d_end = (fx - end_cap.0).hypot(fy - end_cap.1) - half_t;
                    let cap_sd = d_start.min(d_end);
                    (0.5 - cap_sd).clamp(0.0, 1.0)
                }
            };

            if cov > 0.0 {
                let idx = (py * w + px) as usize;
                pixels[idx] = blend_pixel(pixels[idx], color, cov);
            }
        }
    }
}
