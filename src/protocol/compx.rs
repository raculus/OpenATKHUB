use super::{BatteryInfo, DiscoveredDevice, SensorKind};
use hidapi::{HidApi, HidDevice};
use std::time::{Duration, Instant};

pub const COMPX_REPORT_ID: u8 = 0x08;
pub const COMPX_PAYLOAD_LEN: usize = 16;
pub const COMPX_PACKET_LEN: usize = 17; // 1 byte report ID + 16 bytes payload

#[allow(dead_code)]
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandId {
    GetWirelessMouseOnline = 3,
    GetBatteryLevel = 4,
    SetEeprom = 7,
    GetEeprom = 8,
    RestoreFactory = 9,
    ReportMouseStatus = 10,
    GetCurrentConfig = 14,
    SetCurrentConfig = 15,
    GetMouseCidMid = 16,
    GetMouseVersion = 18,
    SetFarDistanceMode = 22,
    GetFarDistanceMode = 23,
    GetDongleVersion = 29,
}

#[allow(dead_code)]
pub mod eeprom {
    pub const REPORT_RATE: u16 = 0; // 10 bytes: rate+crc, maxDpi+crc, curDpi+crc, bhop+crc, btnMode+crc
    pub const SILENT_HEIGHT: u16 = 10; // 2 bytes: lod+crc
    pub const DPI_SLOTS: [u16; 4] = [12, 20, 28, 36]; // 8 bytes each (2 DPI stages * 4 bytes)
    pub const MOUSE_FUNCTION: u16 = 169; // 10 bytes: debounce+crc, motionSync+crc, sleepTime+crc, angleSnap+crc, ripple+crc
    pub const SENSOR_PERF: u16 = 181; // 6 bytes: sleepEn+crc, sleepTime+crc, sensorModel+crc
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MouseSettings {
    pub profile: u8,              // 0..=3
    pub polling_rate_hz: u16,     // 125, 250, 500, 1000, 2000, 4000, 8000
    pub dpi_stages_count: u8,     // 1..=8
    pub current_dpi_stage: u8,    // 0..7
    pub dpi_values: Vec<(u16, u16)>, // (x, y) per stage
    pub lod: u8,                  // silentHeight (0=low/0.7mm, 1=mid/1mm, 2=high/2mm)
    pub debounce_ms: u8,          // stabilizationTime
    pub motion_sync: bool,
    pub angle_snapping: bool,     // linearCorrection
    pub ripple_control: bool,
    pub sleep_time_sec: u16,      // closeLedTime * 10
    pub sensor_mode: u8,          // 0=LP, 1=HP, 2=Corded/Competitive
    pub firmware_version: String,
    pub cid: u8,
    pub mid: u8,
}

impl Default for MouseSettings {
    fn default() -> Self {
        Self {
            profile: 0,
            polling_rate_hz: 1000,
            dpi_stages_count: 4,
            current_dpi_stage: 1,
            dpi_values: vec![(400, 400), (800, 800), (1600, 1600), (3200, 3200)],
            lod: 1,
            debounce_ms: 4,
            motion_sync: true,
            angle_snapping: false,
            ripple_control: false,
            sleep_time_sec: 60,
            sensor_mode: 1,
            firmware_version: String::new(),
            cid: 0,
            mid: 0,
        }
    }
}

/// Compx packet checksum: `85 - ((8 + sum(payload[0..15])) & 0xFF)` (mod 256).
pub fn calc_checksum(payload: &[u8; COMPX_PAYLOAD_LEN]) -> u8 {
    let mut sum: u8 = COMPX_REPORT_ID;
    for &b in &payload[..15] {
        sum = sum.wrapping_add(b);
    }
    85u8.wrapping_sub(sum)
}

/// EEPROM field CRC: `85 - val` (mod 256).
#[inline]
pub fn eeprom_crc(val: u8) -> u8 {
    85u8.wrapping_sub(val)
}

pub fn build_packet(cmd: CommandId, eeprom_addr: u16, data: &[u8]) -> [u8; COMPX_PACKET_LEN] {
    let mut payload = [0u8; COMPX_PAYLOAD_LEN];
    payload[0] = cmd as u8;
    payload[1] = 0; // status
    let [hi, lo] = eeprom_addr.to_be_bytes();
    payload[2] = hi;
    payload[3] = lo;
    let len = data.len().min(10);
    payload[4] = len as u8;
    payload[5..5 + len].copy_from_slice(&data[..len]);
    payload[15] = calc_checksum(&payload);

    let mut packet = [0u8; COMPX_PACKET_LEN];
    packet[0] = COMPX_REPORT_ID;
    packet[1..].copy_from_slice(&payload);
    packet
}

pub fn rate_to_wire(hz: u16) -> u8 {
    match hz {
        125 => 8,
        250 => 4,
        500 => 2,
        1000 => 1,
        2000 => 16,
        4000 => 32,
        8000 => 64,
        _ => 1,
    }
}

pub fn wire_to_rate(code: u8) -> u16 {
    match code {
        8 => 125,
        4 => 250,
        2 => 500,
        1 => 1000,
        16 => 2000,
        32 => 4000,
        64 => 8000,
        _ => 1000,
    }
}

/// Decode Compx DPI hardware bytes `(x_dpi, y_dpi, dpi_ex)` into `(x, y)` DPI values.
pub fn decode_dpi(x_byte: u8, y_byte: u8, ex: u8, sensor: SensorKind) -> (u16, u16) {
    match sensor {
        SensorKind::Paw3950Ultra => {
            let ax = (x_byte as u16) | (((ex & 0x0C) as u16 >> 2) << 8);
            let ay = (y_byte as u16) | (((ex & 0xC0) as u16 >> 6) << 8);
            let mut x = if (ex & 0x02) != 0 {
                50 * ax + 10050
            } else {
                10 * (ax + 1)
            };
            let mut y = if (ex & 0x20) != 0 {
                50 * ay + 10050
            } else {
                10 * (ay + 1)
            };
            if (ex & 0x01) != 0 {
                x = x.saturating_mul(2);
            }
            if (ex & 0x10) != 0 {
                y = y.saturating_mul(2);
            }
            (x, y)
        }
        SensorKind::Paw3950 | SensorKind::Paw3395 => {
            let mut x = 50 * (1 + ((x_byte as u16) | (((ex & 0x0C) as u16 >> 2) << 8)));
            let mut y = 50 * (1 + ((y_byte as u16) | (((ex & 0xC0) as u16 >> 6) << 8)));
            if (ex & 0x01) != 0 {
                x = x.saturating_mul(2);
            }
            if (ex & 0x10) != 0 {
                y = y.saturating_mul(2);
            }
            (x, y)
        }
        _ => {
            let x = 50 * (1 + ((x_byte as u16) | (((ex & 0x0C) as u16 >> 2) << 8)));
            let y = 50 * (1 + ((y_byte as u16) | (((ex & 0xC0) as u16 >> 6) << 8)));
            (x, y)
        }
    }
}

/// Encode `(x, y)` DPI values into Compx hardware bytes `(x_dpi, y_dpi, dpi_ex)`.
pub fn encode_dpi(x: u16, y: u16, sensor: SensorKind) -> (u8, u8, u8) {
    match sensor {
        SensorKind::Paw3950Ultra => {
            let x = x.clamp(10, 42000);
            let y = y.clamp(10, 42000);
            let sx = x > 10000;
            let sy = y > 10000;
            let rx = if sx {
                if x <= 30000 {
                    (x.saturating_sub(10050)) / 50
                } else {
                    ((x / 2).saturating_sub(10050)) / 50
                }
            } else {
                (x / 10).saturating_sub(1)
            };
            let ry = if sy {
                if y <= 30000 {
                    (y.saturating_sub(10050)) / 50
                } else {
                    ((y / 2).saturating_sub(10050)) / 50
                }
            } else {
                (y / 10).saturating_sub(1)
            };
            let mut ex = (((ry >> 8) & 3) << 6 | ((rx >> 8) & 3) << 2) as u8;
            if sx {
                ex |= 2;
                if x > 30000 {
                    ex |= 1;
                }
            }
            if sy {
                ex |= 32;
                if y > 30000 {
                    ex |= 16;
                }
            }
            ((rx & 0xFF) as u8, (ry & 0xFF) as u8, ex)
        }
        SensorKind::Paw3950 | SensorKind::Paw3395 | _ => {
            let x = x.clamp(50, 30000);
            let y = y.clamp(50, 30000);
            let mut flags = 0u8;
            let rx = if x > 30000 {
                flags |= 1;
                (x / 100).saturating_sub(1)
            } else {
                (x / 50).saturating_sub(1)
            };
            let ry = if y > 30000 {
                flags |= 16;
                (y / 100).saturating_sub(1)
            } else {
                (y / 50).saturating_sub(1)
            };
            let ex = ((((ry >> 8) & 3) << 6) | (((rx >> 8) & 3) << 2)) as u8 | flags;
            ((rx & 0xFF) as u8, (ry & 0xFF) as u8, ex)
        }
    }
}

pub struct CompxClient {
    dev: HidDevice,
    sensor: SensorKind,
}

impl CompxClient {
    pub fn open(device: &DiscoveredDevice) -> Result<Self, String> {
        let api = HidApi::new().map_err(|e| format!("HidApi::new failed: {e}"))?;
        let dev = api
            .open_path(&device.path)
            .map_err(|e| format!("Failed to open Compx HID path {}: {e}", device.path_display))?;
        Ok(Self {
            dev,
            sensor: device.sensor,
        })
    }

    /// Send a Compx command and wait for the matching response payload (16 bytes after Report ID 0x08).
    pub fn transfer(
        &self,
        cmd: CommandId,
        eeprom_addr: u16,
        data: &[u8],
        timeout_ms: u64,
    ) -> Result<[u8; COMPX_PAYLOAD_LEN], String> {
        let packet = build_packet(cmd, eeprom_addr, data);
        let expected_cmd = cmd as u8;

        for attempt in 0..3 {
            // Drain any stale queued reports before writing
            let mut drain = [0u8; 64];
            while self.dev.read_timeout(&mut drain, 1).unwrap_or(0) > 0 {}

            if let Err(e) = self.dev.write(&packet) {
                if attempt == 2 {
                    return Err(format!("Compx HID write failed (cmd={expected_cmd}): {e}"));
                }
                continue;
            }

            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let mut buf = [0u8; 64];
            while Instant::now() < deadline {
                let remaining = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, i32::MAX as u128) as i32;

                match self.dev.read_timeout(&mut buf, remaining) {
                    Ok(n) if n >= COMPX_PAYLOAD_LEN => {
                        // Windows hidapi includes report ID 0x08 at buf[0] when n >= 17
                        let payload = if buf[0] == COMPX_REPORT_ID && n >= COMPX_PACKET_LEN {
                            &buf[1..1 + COMPX_PAYLOAD_LEN]
                        } else {
                            &buf[0..COMPX_PAYLOAD_LEN]
                        };
                        if payload[0] == expected_cmd {
                            let mut out = [0u8; COMPX_PAYLOAD_LEN];
                            out.copy_from_slice(payload);
                            return Ok(out);
                        }
                        // Otherwise it was an asynchronous mouse status notification (e.g. cmd 10); keep waiting
                    }
                    Ok(_) => break, // timed out on this attempt
                    Err(e) => {
                        if attempt == 2 {
                            return Err(format!("Compx HID read failed (cmd={expected_cmd}): {e}"));
                        }
                        break;
                    }
                }
            }
        }

        Err(format!("Compx HID command {expected_cmd} timed out after 3 retries"))
    }

    pub fn is_online(&self) -> Result<bool, String> {
        let resp = self.transfer(CommandId::GetWirelessMouseOnline, 0, &[], 300)?;
        Ok(resp[5] == 1)
    }

    pub fn get_battery(&self) -> Result<BatteryInfo, String> {
        let online = self.is_online().unwrap_or(true);
        let resp = self.transfer(CommandId::GetBatteryLevel, 0, &[], 500)?;
        let level = resp[5].min(100);
        let is_charging = resp[6] != 0;
        let voltage_mv = u16::from_be_bytes([resp[7], resp[8]]);
        Ok(BatteryInfo {
            level,
            is_charging,
            is_online: online || level > 0,
            voltage_mv: if voltage_mv > 0 { Some(voltage_mv) } else { None },
        })
    }

    pub fn get_profile(&self) -> Result<u8, String> {
        let resp = self.transfer(CommandId::GetCurrentConfig, 0, &[], 500)?;
        Ok(resp[5])
    }

    pub fn set_profile(&self, profile_id: u8) -> Result<(), String> {
        let resp = self.transfer(CommandId::SetCurrentConfig, 0, &[profile_id.min(3)], 500)?;
        if resp[1] != 0 {
            return Err(format!("SetCurrentConfig returned status {}", resp[1]));
        }
        Ok(())
    }

    pub fn get_version(&self) -> Result<String, String> {
        let resp = self.transfer(CommandId::GetMouseVersion, 0, &[], 500)?;
        Ok(format!("{:x}.{:02x}", resp[5], resp[6]))
    }

    pub fn get_cid_mid(&self) -> Result<(u8, u8), String> {
        let resp = self.transfer(CommandId::GetMouseCidMid, 0, &[], 500)?;
        Ok((resp[5], resp[6]))
    }

    fn get_eeprom(&self, addr: u16, len: u8) -> Result<[u8; COMPX_PAYLOAD_LEN], String> {
        let mut payload = [0u8; COMPX_PAYLOAD_LEN];
        payload[0] = CommandId::GetEeprom as u8;
        let [hi, lo] = addr.to_be_bytes();
        payload[2] = hi;
        payload[3] = lo;
        payload[4] = len;
        payload[15] = calc_checksum(&payload);

        let mut packet = [0u8; COMPX_PACKET_LEN];
        packet[0] = COMPX_REPORT_ID;
        packet[1..].copy_from_slice(&payload);

        for attempt in 0..3 {
            let mut drain = [0u8; 64];
            while self.dev.read_timeout(&mut drain, 1).unwrap_or(0) > 0 {}

            if let Err(e) = self.dev.write(&packet) {
                if attempt == 2 {
                    return Err(format!("GetEEPROM(addr={addr}) write failed: {e}"));
                }
                continue;
            }
            let deadline = Instant::now() + Duration::from_millis(500);
            let mut buf = [0u8; 64];
            while Instant::now() < deadline {
                let remaining = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, i32::MAX as u128) as i32;
                match self.dev.read_timeout(&mut buf, remaining) {
                    Ok(n) if n >= COMPX_PAYLOAD_LEN => {
                        let p = if buf[0] == COMPX_REPORT_ID && n >= COMPX_PACKET_LEN {
                            &buf[1..1 + COMPX_PAYLOAD_LEN]
                        } else {
                            &buf[0..COMPX_PAYLOAD_LEN]
                        };
                        if p[0] == CommandId::GetEeprom as u8 {
                            let mut out = [0u8; COMPX_PAYLOAD_LEN];
                            out.copy_from_slice(p);
                            return Ok(out);
                        }
                    }
                    Ok(_) => break,
                    Err(_) => break,
                }
            }
        }
        Err(format!("GetEEPROM(addr={addr}) timed out"))
    }

    pub fn read_settings(&self) -> Result<MouseSettings, String> {
        let mut s = MouseSettings::default();
        let mut any_ok = false;

        if let Ok(profile) = self.get_profile() {
            s.profile = profile;
            any_ok = true;
        }
        if let Ok(ver) = self.get_version() {
            s.firmware_version = ver;
            any_ok = true;
        }
        if let Ok((cid, mid)) = self.get_cid_mid() {
            s.cid = cid;
            s.mid = mid;
        }

        if let Ok(rr) = self.get_eeprom(eeprom::REPORT_RATE, 10) {
            s.polling_rate_hz = wire_to_rate(rr[5]);
            s.dpi_stages_count = rr[7].clamp(1, 8);
            s.current_dpi_stage = rr[9].min(s.dpi_stages_count.saturating_sub(1));
            any_ok = true;
        }

        if !any_ok {
            return Err("Mouse did not respond to settings read".to_string());
        }

        if let Ok(lod) = self.get_eeprom(eeprom::SILENT_HEIGHT, 2) {
            s.lod = lod[5];
        }

        if let Ok(mf) = self.get_eeprom(eeprom::MOUSE_FUNCTION, 10) {
            s.debounce_ms = mf[5];
            s.motion_sync = mf[7] != 0;
            s.sleep_time_sec = (mf[9] as u16) * 10;
            s.angle_snapping = mf[11] != 0;
            s.ripple_control = mf[13] != 0;
        }

        if let Ok(sp) = self.get_eeprom(eeprom::SENSOR_PERF, 6) {
            s.sensor_mode = sp[9];
            if sp[7] > 0 {
                s.sleep_time_sec = (sp[7] as u16) * 10;
            }
        }

        // Read DPI stages (up to 8 slots across 4 EEPROM blocks)
        let mut dpi_values = Vec::new();
        for &addr in &eeprom::DPI_SLOTS {
            if let Ok(block) = self.get_eeprom(addr, 8) {
                for slot in 0..2 {
                    let off = 5 + slot * 4;
                    let (x, y) = decode_dpi(block[off], block[off + 1], block[off + 2], self.sensor);
                    dpi_values.push((x, y));
                }
            }
        }
        if !dpi_values.is_empty() {
            dpi_values.truncate(s.dpi_stages_count as usize);
            s.dpi_values = dpi_values;
        }

        Ok(s)
    }

    pub fn write_polling_and_dpi_stage(
        &self,
        polling_rate_hz: u16,
        dpi_stages_count: u8,
        current_dpi_stage: u8,
    ) -> Result<(), String> {
        // Preserve bhop & buttonOperationMode bytes by reading current EEPROM[0..10] first
        let cur = self.get_eeprom(eeprom::REPORT_RATE, 10).unwrap_or([0; 16]);
        let rr = rate_to_wire(polling_rate_hz);
        let max_dpi = dpi_stages_count.clamp(1, 8);
        let cur_dpi = current_dpi_stage.min(max_dpi - 1);
        let data = [
            rr,
            eeprom_crc(rr),
            max_dpi,
            eeprom_crc(max_dpi),
            cur_dpi,
            eeprom_crc(cur_dpi),
            cur[11],
            cur[12],
            cur[13],
            cur[14],
        ];
        self.transfer(CommandId::SetEeprom, eeprom::REPORT_RATE, &data, 500)?;
        Ok(())
    }

    pub fn write_dpi_slots(&self, dpi_values: &[(u16, u16)]) -> Result<(), String> {
        for (chunk_idx, &addr) in eeprom::DPI_SLOTS.iter().enumerate() {
            let i0 = chunk_idx * 2;
            if i0 >= dpi_values.len() {
                break;
            }
            let mut data = [0u8; 8];
            for slot in 0..2 {
                if let Some(&(x, y)) = dpi_values.get(i0 + slot) {
                    let (xb, yb, ex) = encode_dpi(x, y, self.sensor);
                    let crc = 85u8.wrapping_sub(xb.wrapping_add(yb).wrapping_add(ex));
                    data[slot * 4] = xb;
                    data[slot * 4 + 1] = yb;
                    data[slot * 4 + 2] = ex;
                    data[slot * 4 + 3] = crc;
                }
            }
            self.transfer(CommandId::SetEeprom, addr, &data, 500)?;
        }
        Ok(())
    }

    pub fn write_lod(&self, lod: u8) -> Result<(), String> {
        let data = [lod, eeprom_crc(lod)];
        self.transfer(CommandId::SetEeprom, eeprom::SILENT_HEIGHT, &data, 500)?;
        Ok(())
    }

    pub fn write_mouse_function(
        &self,
        debounce_ms: u8,
        motion_sync: bool,
        sleep_time_sec: u16,
        angle_snapping: bool,
        ripple_control: bool,
    ) -> Result<(), String> {
        let sleep_unit = (sleep_time_sec / 10).clamp(1, 255) as u8;
        let ms = if motion_sync { 1 } else { 0 };
        let an = if angle_snapping { 1 } else { 0 };
        let rp = if ripple_control { 1 } else { 0 };
        let data = [
            debounce_ms,
            eeprom_crc(debounce_ms),
            ms,
            eeprom_crc(ms),
            sleep_unit,
            eeprom_crc(sleep_unit),
            an,
            eeprom_crc(an),
            rp,
            eeprom_crc(rp),
        ];
        self.transfer(CommandId::SetEeprom, eeprom::MOUSE_FUNCTION, &data, 500)?;
        Ok(())
    }

    pub fn write_sensor_performance(&self, sleep_time_sec: u16, sensor_mode: u8) -> Result<(), String> {
        let sleep_en = 1u8;
        let sleep_unit = (sleep_time_sec / 10).clamp(1, 255) as u8;
        let data = [
            sleep_en,
            eeprom_crc(sleep_en),
            sleep_unit,
            eeprom_crc(sleep_unit),
            sensor_mode,
            eeprom_crc(sensor_mode),
        ];
        self.transfer(CommandId::SetEeprom, eeprom::SENSOR_PERF, &data, 500)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_checksum_get_battery() {
        let pkt = build_packet(CommandId::GetBatteryLevel, 0, &[]);
        assert_eq!(pkt[0], 0x08);
        assert_eq!(pkt[1], 0x04);
        // 85 - (8 + 4) = 73 = 0x49
        assert_eq!(pkt[16], 0x49);
    }

    #[test]
    fn test_checksum_set_profile() {
        let pkt = build_packet(CommandId::SetCurrentConfig, 0, &[2]);
        // 85 - (8 + 15 + 1 + 2) = 85 - 26 = 59
        assert_eq!(pkt[16], 59);
    }

    #[test]
    fn test_dpi_roundtrip_paw3950_ultra() {
        for dpi in [400u16, 800, 1600, 3200, 8000, 12000, 26000] {
            let (xb, yb, ex) = encode_dpi(dpi, dpi, SensorKind::Paw3950Ultra);
            let (dx, dy) = decode_dpi(xb, yb, ex, SensorKind::Paw3950Ultra);
            assert_eq!((dx, dy), (dpi, dpi), "roundtrip failed for {dpi}");
        }
    }
}
