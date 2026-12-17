pub mod bolutek;
pub mod compx;
pub mod registry;

use hidapi::HidApi;
use std::collections::HashSet;
use std::ffi::CString;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Mouse,
    Headset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolKind {
    Compx,
    Bolutek,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorKind {
    None,
    Paw3950Ultra,
    Paw3950,
    Paw3395,
    Paw3395Se,
    Paw3955Master,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    pub path: CString,
    pub path_display: String,
    pub vid: u16,
    pub pid: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub name: String,
    pub product_string: String,
    pub kind: DeviceKind,
    pub protocol: ProtocolKind,
    pub sensor: SensorKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatteryInfo {
    pub level: u8,
    pub is_charging: bool,
    pub is_online: bool,
    pub voltage_mv: Option<u16>,
}

const ATK_VIDS: &[u16] = &[0x373B, 0x3554, 0x1D57, 0x1A81];

/// Discover all supported ATK HUB HID control endpoints.
pub fn discover_devices() -> Result<Vec<DiscoveredDevice>, String> {
    let api = HidApi::new().map_err(|e| format!("HidApi::new failed: {e}"))?;
    Ok(discover_devices_with_api(&api))
}

pub fn discover_devices_with_api(api: &HidApi) -> Vec<DiscoveredDevice> {
    let mut found = Vec::new();
    let mut seen_paths = HashSet::new();

    for info in api.device_list() {
        let vid = info.vendor_id();
        let pid = info.product_id();
        let up = info.usage_page();
        let u = info.usage();
        let path_cstr = info.path().to_owned();
        let path_display = path_cstr.to_string_lossy().into_owned();

        if !seen_paths.insert(path_display.clone()) {
            continue;
        }

        let product_string = info
            .product_string()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        if let Some(entry) = registry::lookup_by_vid_pid(vid, pid) {
            let is_control_col = match entry.protocol {
                // On Windows, WebHID's 0xFF04 filter matches the interface, while the actual
                // 17-byte Report ID 0x08 I/O collection is UsagePage 0xFF02, Usage 2.
                ProtocolKind::Compx => up == 0xFF02 && u == 0x0002,
                // On Windows, Bolutek's 64-byte Report ID 0x55 I/O collection is on UsagePage 0xFF90, Usage 1.
                ProtocolKind::Bolutek => up == 0xFF90 && u == 0x0001,
            };
            if is_control_col {
                found.push(DiscoveredDevice {
                    path: path_cstr,
                    path_display,
                    vid,
                    pid,
                    usage_page: up,
                    usage: u,
                    name: entry.name.to_string(),
                    product_string,
                    kind: entry.kind,
                    protocol: entry.protocol,
                    sensor: entry.sensor,
                });
            }
            continue;
        }

        // Fallback for newer/unlisted ATK Compx mice using standard 17-byte control collection 0xFF02 / usage 2
        if ATK_VIDS.contains(&vid) && up == 0xFF02 && u == 0x0002 {
            let name = if !product_string.is_empty() {
                product_string.clone()
            } else {
                format!("ATK Mouse ({vid:04X}:{pid:04X})")
            };
            found.push(DiscoveredDevice {
                path: path_cstr,
                path_display,
                vid,
                pid,
                usage_page: up,
                usage: u,
                name,
                product_string,
                kind: DeviceKind::Mouse,
                protocol: ProtocolKind::Compx,
                sensor: SensorKind::Paw3950Ultra,
            });
        }
    }

    // Stable ordering: Mice first, then Headsets, then by name
    found.sort_by(|a, b| {
        let ka = if a.kind == DeviceKind::Mouse { 0 } else { 1 };
        let kb = if b.kind == DeviceKind::Mouse { 0 } else { 1 };
        ka.cmp(&kb).then_with(|| a.name.cmp(&b.name))
    });

    found
}
