use super::{BatteryInfo, DiscoveredDevice};
use hidapi::{HidApi, HidDevice};
use std::time::{Duration, Instant};

pub const BOLUTEK_REPORT_ID: u8 = 0x55; // 85
pub const BOLUTEK_PAYLOAD_LEN: usize = 63;
pub const BOLUTEK_PACKET_LEN: usize = 64; // 1 byte report ID + 63 bytes payload

#[allow(dead_code)]
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BolutekCmd {
    Sidetone = 7,
    Surround71 = 8,
    SpatialSound = 9,
    HeadsetDisconnect = 10,
    Eq = 33,
    FactoryReset = 34,
    AutoPowerOff = 35,
    PromptVolume = 36,
    GetBattery = 101,
    GetVersion = 170,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadsetStatus {
    pub battery: BatteryInfo,
    pub eq_mode: u8,         // 0=Game1, 1=Game2, 2=Custom
    pub surround_71: bool,
    pub spatial_sound: bool,
    pub auto_power_off: u8,  // minutes
    pub sidetone_on: bool,
    pub sidetone_volume: u8,
    pub dongle_version: String,
    pub headset_version: String,
}

impl Default for HeadsetStatus {
    fn default() -> Self {
        Self {
            battery: BatteryInfo {
                level: 0,
                is_charging: false,
                is_online: false,
                voltage_mv: None,
            },
            eq_mode: 0,
            surround_71: false,
            spatial_sound: false,
            auto_power_off: 10,
            sidetone_on: false,
            sidetone_volume: 5,
            dongle_version: String::new(),
            headset_version: String::new(),
        }
    }
}

impl HeadsetStatus {
    pub fn offline() -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TransferError {
    Timeout(u8),
    Io(String),
}

pub fn parse_status_payload(payload: &[u8]) -> Result<HeadsetStatus, String> {
    if payload.len() < 21 || payload[0] != BolutekCmd::GetBattery as u8 {
        return Err(format!(
            "Invalid Bolutek status report (len={}, cmd={})",
            payload.len(),
            payload.first().copied().unwrap_or(0)
        ));
    }
    let level = payload[1].min(100);
    let bat_status = payload[2];
    // 2=Discharge, 3=Charging, 4=Full, 26=Unknown/Offline
    let is_online = bat_status != 26 && matches!(bat_status, 2 | 3 | 4);
    let is_charging = bat_status == 3;

    Ok(HeadsetStatus {
        battery: BatteryInfo {
            level,
            is_charging,
            is_online,
            voltage_mv: None,
        },
        eq_mode: payload[3],
        surround_71: payload[4] == 1,
        spatial_sound: payload[5] == 1,
        auto_power_off: payload[6],
        sidetone_on: payload[7] == 1,
        sidetone_volume: payload[8],
        dongle_version: format!("{}.{}.{}.{}", payload[9], payload[10], payload[11], payload[12]),
        headset_version: format!("{}.{}.{}.{}", payload[13], payload[14], payload[15], payload[16]),
    })
}

pub struct BolutekClient {
    dev: HidDevice,
}

impl BolutekClient {
    pub fn open(device: &DiscoveredDevice) -> Result<Self, String> {
        let api = HidApi::new().map_err(|e| format!("HidApi::new failed: {e}"))?;
        let dev = api
            .open_path(&device.path)
            .map_err(|e| format!("Failed to open Bolutek HID path {}: {e}", device.path_display))?;
        Ok(Self { dev })
    }

    fn make_packet(cmd: BolutekCmd, args: &[u8]) -> [u8; BOLUTEK_PACKET_LEN] {
        let mut pkt = [0u8; BOLUTEK_PACKET_LEN];
        pkt[0] = BOLUTEK_REPORT_ID;
        pkt[1] = cmd as u8;
        let len = args.len().min(BOLUTEK_PAYLOAD_LEN - 1);
        pkt[2..2 + len].copy_from_slice(&args[..len]);
        pkt
    }

    fn send_no_response(&self, cmd: BolutekCmd, args: &[u8]) -> Result<(), String> {
        let pkt = Self::make_packet(cmd, args);
        self.dev
            .write(&pkt)
            .map_err(|e| format!("Bolutek HID write failed (cmd={}): {e}", cmd as u8))?;
        Ok(())
    }

    fn transfer(&self, cmd: BolutekCmd, args: &[u8], timeout_ms: u64) -> Result<[u8; BOLUTEK_PAYLOAD_LEN], TransferError> {
        let pkt = Self::make_packet(cmd, args);
        let expected_cmd = cmd as u8;

        for attempt in 0..3 {
            let mut drain = [0u8; 64];
            while self.dev.read_timeout(&mut drain, 1).unwrap_or(0) > 0 {}

            if let Err(e) = self.dev.write(&pkt) {
                if attempt == 2 {
                    return Err(TransferError::Io(format!(
                        "Bolutek HID write failed (cmd={expected_cmd}): {e}"
                    )));
                }
                continue;
            }

            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let mut buf = [0u8; 65];
            while Instant::now() < deadline {
                let remaining = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, i32::MAX as u128) as i32;
                match self.dev.read_timeout(&mut buf, remaining) {
                    Ok(n) if n >= 21 => {
                        let payload = if buf[0] == BOLUTEK_REPORT_ID && n >= BOLUTEK_PACKET_LEN {
                            &buf[1..1 + BOLUTEK_PAYLOAD_LEN]
                        } else {
                            &buf[0..n.min(BOLUTEK_PAYLOAD_LEN)]
                        };
                        if payload[0] == expected_cmd {
                            let mut out = [0u8; BOLUTEK_PAYLOAD_LEN];
                            out[..payload.len()].copy_from_slice(payload);
                            return Ok(out);
                        }
                    }
                    Ok(_) => break,
                    Err(e) => {
                        if attempt == 2 {
                            return Err(TransferError::Io(format!(
                                "Bolutek HID read failed (cmd={expected_cmd}): {e}"
                            )));
                        }
                        break;
                    }
                }
            }
        }

        Err(TransferError::Timeout(expected_cmd))
    }

    pub fn get_status(&self) -> Result<HeadsetStatus, String> {
        match self.transfer(BolutekCmd::GetBattery, &[1], 400) {
            Ok(resp) => parse_status_payload(&resp),
            // Wireless Bolutek dongles do not reply to cmd 101 while the headset is sleeping/off.
            Err(TransferError::Timeout(_)) => Ok(HeadsetStatus::offline()),
            Err(TransferError::Io(e)) => Err(e),
        }
    }

    pub fn set_eq_mode(&self, mode: u8) -> Result<(), String> {
        // [1 = Write, mode (0=Game1, 1=Game2, 2=Custom)]
        self.send_no_response(BolutekCmd::Eq, &[1, mode.min(2)])
    }

    pub fn set_surround_71(&self, enable: bool) -> Result<(), String> {
        self.send_no_response(BolutekCmd::Surround71, &[if enable { 1 } else { 0 }])
    }

    pub fn set_spatial_sound(&self, enable: bool) -> Result<(), String> {
        self.send_no_response(BolutekCmd::SpatialSound, &[if enable { 1 } else { 0 }])
    }

    pub fn set_sidetone(&self, on: bool, volume: u8) -> Result<(), String> {
        self.send_no_response(BolutekCmd::Sidetone, &[1, if on { 1 } else { 0 }, volume])
    }

    pub fn set_auto_power_off(&self, minutes: u8) -> Result<(), String> {
        self.send_no_response(BolutekCmd::AutoPowerOff, &[1, minutes])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_bolutek_status() {
        let mut payload = [0u8; 63];
        payload[0] = 101;
        payload[1] = 85; // 85%
        payload[2] = 2;  // Discharge (online)
        payload[3] = 1;  // Game2
        payload[4] = 1;  // Surround 7.1 on
        payload[5] = 0;  // Spatial off
        payload[6] = 15; // 15 min
        payload[7] = 1;  // Sidetone on
        payload[8] = 7;  // Sidetone vol
        payload[9..13].copy_from_slice(&[1, 0, 2, 3]);
        payload[13..17].copy_from_slice(&[2, 1, 0, 4]);

        let st = parse_status_payload(&payload).unwrap();
        assert_eq!(st.battery.level, 85);
        assert!(st.battery.is_online);
        assert!(!st.battery.is_charging);
        assert_eq!(st.eq_mode, 1);
        assert!(st.surround_71);
        assert_eq!(st.dongle_version, "1.0.2.3");
        assert_eq!(st.headset_version, "2.1.0.4");
    }

    #[test]
    fn test_bolutek_offline_status_defaults() {
        let st = HeadsetStatus::offline();
        assert!(!st.battery.is_online);
        assert!(!st.battery.is_charging);
        assert_eq!(st.battery.level, 0);
        assert!(st.headset_version.is_empty());
    }

    #[test]
    fn test_bolutek_status_byte_26_is_offline() {
        let mut payload = [0u8; 63];
        payload[0] = 101;
        payload[1] = 0;
        payload[2] = 26;
        let st = parse_status_payload(&payload).unwrap();
        assert!(!st.battery.is_online);
        assert!(!st.battery.is_charging);
    }
}
