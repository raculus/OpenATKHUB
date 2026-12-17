use crate::app_icon;
use crate::config::BatteryAlertConfig;
use crate::i18n;
use crate::protocol::BatteryInfo;
use std::collections::HashMap;
use winrt_notification::{Duration, IconCrop, Sound, Toast};

#[derive(Default)]
pub struct BatteryNotifier {
    /// Last notified battery level per device path.
    last_notified: HashMap<String, u8>,
}

impl BatteryNotifier {
    pub fn check_and_notify(
        &mut self,
        device_key: &str,
        device_name: &str,
        bat: &BatteryInfo,
        cfg: &BatteryAlertConfig,
        lang: &str,
    ) {
        if !cfg.enabled || !bat.is_online {
            return;
        }
        if bat.is_charging {
            self.last_notified.remove(device_key);
            return;
        }
        if bat.level > cfg.threshold {
            self.last_notified.remove(device_key);
            return;
        }

        let should_notify = match self.last_notified.get(device_key) {
            None => true,
            Some(&prev) => prev.saturating_sub(bat.level) >= cfg.level_span.max(1),
        };

        if should_notify {
            self.last_notified.insert(device_key.to_string(), bat.level);
            let s = i18n::strings(lang);
            send_toast(
                &s.fmt1(&s.notify_low_battery_title_tpl, &device_name),
                &s.fmt1(&s.notify_low_battery_body_tpl, &bat.level),
            );
        }
    }
}

pub fn send_toast(title: &str, body: &str) {
    let mut toast = Toast::new(Toast::POWERSHELL_APP_ID)
        .title(title)
        .text1(body)
        .sound(Some(Sound::Default))
        .duration(Duration::Short);
    if let Some(icon_path) = app_icon::toast_icon_path() {
        toast = toast.icon(&icon_path, IconCrop::Square, "OpenATKHUB");
    }
    let _ = toast.show();
}
