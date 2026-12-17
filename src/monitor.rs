use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::OnceLock;
use std::thread;
use std::time::Instant;
use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EnumWindows, GetClassNameW, GetForegroundWindow, GetMessageW, GetWindow, GetWindowLongW,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    RegisterClassExW, RegisterDeviceNotificationW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, UnregisterDeviceNotification, DBT_DEVICEARRIVAL,
    DBT_DEVICEREMOVECOMPLETE, DBT_DEVNODES_CHANGED, DBT_DEVTYP_DEVICEINTERFACE,
    DEVICE_NOTIFY_WINDOW_HANDLE, DEV_BROADCAST_DEVICEINTERFACE_W, EVENT_SYSTEM_FOREGROUND,
    GWL_EXSTYLE, GW_OWNER, HDEVNOTIFY, HHOOK, MSG, PBT_APMRESUMEAUTOMATIC,
    PBT_APMRESUMESUSPEND, WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WM_DEVICECHANGE, WM_POWERBROADCAST, WNDCLASSEXW, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    WS_OVERLAPPED,
};

const GUID_DEVINTERFACE_HID: GUID = GUID::from_u128(0x4D1E55B2_F16F_11CF_88CB_001111000030);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveWindowInfo {
    pub title: String,
    pub exe_name: String,
    pub exe_path: String,
}

#[derive(Debug, Clone)]
pub enum MonitorEvent {
    ForegroundChanged(String),
    MouseActivity,
    DeviceChanged,
}

static MONITOR_TX: OnceLock<Sender<MonitorEvent>> = OnceLock::new();
static LAST_MOUSE_NOTIFY: OnceLock<std::sync::Mutex<Instant>> = OnceLock::new();

pub fn get_foreground_exe_path() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        hwnd_to_exe_path(hwnd)
    }
}

/// Enumerate visible, non-cloaked top-level application windows in Z-order (most recent first),
/// deduplicated by executable path.
pub fn list_active_windows() -> Vec<ActiveWindowInfo> {
    let mut state = EnumWindowsState {
        self_pid: std::process::id(),
        seen_exes: HashSet::new(),
        windows: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_windows_proc),
            LPARAM(&mut state as *mut EnumWindowsState as isize),
        );
    }
    state.windows
}

struct EnumWindowsState {
    self_pid: u32,
    seen_exes: HashSet<String>,
    windows: Vec<ActiveWindowInfo>,
}

fn extract_exe_name(exe_path: &str) -> String {
    Path::new(exe_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(exe_path)
        .to_string()
}

unsafe fn hwnd_to_exe_path(hwnd: HWND) -> Option<String> {
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    pid_to_exe_path(pid)
}

unsafe fn pid_to_exe_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
    let _ = CloseHandle(handle);
    if ok && len > 0 {
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    } else {
        None
    }
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }

    let mut cloaked: u32 = 0;
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut std::ffi::c_void,
        std::mem::size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0
    {
        return BOOL(1);
    }

    let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return BOOL(1);
    }
    let has_owner = GetWindow(hwnd, GW_OWNER)
        .map(|owner| !owner.0.is_null())
        .unwrap_or(false);
    if has_owner && (ex_style & WS_EX_APPWINDOW.0) == 0 {
        return BOOL(1);
    }

    let title_len = GetWindowTextLengthW(hwnd);
    if title_len <= 0 {
        return BOOL(1);
    }
    let mut title_buf = vec![0u16; title_len as usize + 1];
    let copied = GetWindowTextW(hwnd, &mut title_buf);
    if copied <= 0 {
        return BOOL(1);
    }
    let title = String::from_utf16_lossy(&title_buf[..copied as usize])
        .trim()
        .to_string();
    if title.is_empty() {
        return BOOL(1);
    }

    let mut class_buf = [0u16; 64];
    let class_len = GetClassNameW(hwnd, &mut class_buf);
    if class_len > 0 {
        let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);
        if class_name == "Progman" || class_name == "WorkerW" {
            return BOOL(1);
        }
    }

    let state = &mut *(lparam.0 as *mut EnumWindowsState);
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == state.self_pid {
        return BOOL(1);
    }

    if let Some(exe_path) = pid_to_exe_path(pid) {
        let exe_name = extract_exe_name(&exe_path);
        let key = exe_path.to_ascii_lowercase();
        if state.seen_exes.insert(key) {
            state.windows.push(ActiveWindowInfo {
                title,
                exe_name,
                exe_path,
            });
        }
    }

    BOOL(1)
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if !hwnd.0.is_null() {
        if let Some(path) = hwnd_to_exe_path(hwnd) {
            if let Some(tx) = MONITOR_TX.get() {
                let _ = tx.send(MonitorEvent::ForegroundChanged(path));
            }
        }
    }
}

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        if let Some(lock) = LAST_MOUSE_NOTIFY.get() {
            if let Ok(mut last) = lock.try_lock() {
                if last.elapsed().as_millis() >= 1000 {
                    *last = Instant::now();
                    if let Some(tx) = MONITOR_TX.get() {
                        let _ = tx.send(MonitorEvent::MouseActivity);
                    }
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

unsafe extern "system" fn device_listener_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_DEVICECHANGE => {
            let code = wparam.0 as u32;
            if matches!(
                code,
                DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE | DBT_DEVNODES_CHANGED
            ) {
                if let Some(tx) = MONITOR_TX.get() {
                    let _ = tx.send(MonitorEvent::DeviceChanged);
                }
            }
            LRESULT(1)
        }
        WM_POWERBROADCAST => {
            let code = wparam.0 as u32;
            if matches!(code, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) {
                if let Some(tx) = MONITOR_TX.get() {
                    let _ = tx.send(MonitorEvent::DeviceChanged);
                }
            }
            LRESULT(1)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn create_device_listener_window() -> (HWND, Option<HDEVNOTIFY>) {
    let hinstance = GetModuleHandleW(None).unwrap_or_default();
    let class_name: Vec<u16> = OsStr::new("OpenATKHUBDeviceListener")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(device_listener_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    if RegisterClassExW(&wc) == 0 {
        return (HWND::default(), None);
    }

    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        PCWSTR(class_name.as_ptr()),
        PCWSTR(class_name.as_ptr()),
        WS_OVERLAPPED,
        0,
        0,
        0,
        0,
        None,
        None,
        hinstance,
        None,
    )
    .unwrap_or_default();

    if hwnd.0.is_null() {
        return (HWND::default(), None);
    }

    let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
        dbcc_size: std::mem::size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
        dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
        dbcc_reserved: 0,
        dbcc_classguid: GUID_DEVINTERFACE_HID,
        dbcc_name: [0],
    };

    let notify = RegisterDeviceNotificationW(
        windows::Win32::Foundation::HANDLE(hwnd.0),
        &filter as *const DEV_BROADCAST_DEVICEINTERFACE_W as *const std::ffi::c_void,
        DEVICE_NOTIFY_WINDOW_HANDLE,
    )
    .ok();

    (hwnd, notify)
}

/// Start Win32 foreground window, mouse activity, and HID device-change monitor on a lightweight thread.
pub fn spawn_monitor(tx: Sender<MonitorEvent>) {
    let _ = MONITOR_TX.set(tx.clone());
    let _ = LAST_MOUSE_NOTIFY.set(std::sync::Mutex::new(Instant::now()));

    // Emit initial foreground process immediately
    if let Some(path) = get_foreground_exe_path() {
        let _ = tx.send(MonitorEvent::ForegroundChanged(path));
    }

    thread::Builder::new()
        .name("win32-monitor".into())
        .spawn(move || unsafe {
            let (listener_hwnd, dev_notify) = create_device_listener_window();

            let event_hook = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );

            let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0).ok();

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if let Some(notify) = dev_notify {
                let _ = UnregisterDeviceNotification(notify);
            }
            if !listener_hwnd.0.is_null() {
                let _ = DestroyWindow(listener_hwnd);
            }
            if !event_hook.is_invalid() {
                let _ = UnhookWinEvent(event_hook);
            }
            if let Some(mh) = mouse_hook {
                let _ = UnhookWindowsHookEx(mh);
            }
        })
        .expect("Failed to spawn Win32 monitor thread");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_exe_name() {
        assert_eq!(
            extract_exe_name(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            "chrome.exe"
        );
        assert_eq!(extract_exe_name("notepad.exe"), "notepad.exe");
    }

    #[test]
    fn test_list_active_windows_smoke() {
        let windows = list_active_windows();
        for w in &windows {
            assert!(!w.title.is_empty());
            assert!(!w.exe_name.is_empty());
            assert!(!w.exe_path.is_empty());
        }
    }

    #[test]
    fn test_create_device_listener_window_succeeds() {
        unsafe {
            let (hwnd, notify) = create_device_listener_window();
            assert!(!hwnd.0.is_null(), "device listener hwnd should be created");
            assert!(notify.is_some(), "RegisterDeviceNotificationW should succeed");
            if let Some(n) = notify {
                let _ = UnregisterDeviceNotification(n);
            }
            let _ = DestroyWindow(hwnd);
        }
    }
}
