use eframe::egui;
use std::fs;
use std::path::PathBuf;

const ICON_ICO_BYTES: &[u8] = include_bytes!("../icon.ico");
const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Extract the largest PNG-encoded image payload embedded inside an `.ico` file.
pub fn extract_ico_png(ico: &[u8]) -> Option<&[u8]> {
    if ico.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if reserved != 0 || ico_type != 1 || count == 0 {
        return None;
    }

    let mut best: Option<(u32, &[u8])> = None;
    for i in 0..count {
        let off = 6 + i * 16;
        if off + 16 > ico.len() {
            break;
        }
        let w = match ico[off] {
            0 => 256u32,
            v => v as u32,
        };
        let h = match ico[off + 1] {
            0 => 256u32,
            v => v as u32,
        };
        let size = u32::from_le_bytes([ico[off + 8], ico[off + 9], ico[off + 10], ico[off + 11]]) as usize;
        let img_off = u32::from_le_bytes([ico[off + 12], ico[off + 13], ico[off + 14], ico[off + 15]]) as usize;
        let Some(end) = img_off.checked_add(size) else {
            continue;
        };
        if end > ico.len() || size < PNG_MAGIC.len() {
            continue;
        }
        let payload = &ico[img_off..end];
        if !payload.starts_with(&PNG_MAGIC) {
            continue;
        }
        let area = w * h;
        if best.is_none_or(|(best_area, _)| area > best_area) {
            best = Some((area, payload));
        }
    }
    best.map(|(_, payload)| payload)
}

fn decode_base_rgba() -> Option<(Vec<u8>, u32, u32)> {
    let png = extract_ico_png(ICON_ICO_BYTES)?;
    let icon = eframe::icon_data::from_png_bytes(png).ok()?;
    Some((icon.rgba, icon.width, icon.height))
}

/// Premultiplied-alpha box filter downsampler for crisp small UI and tray icons.
pub fn downsample_rgba(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Vec::new();
    }
    if src_w == dst_w && src_h == dst_h {
        return src.to_vec();
    }

    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];
    for dy in 0..dst_h {
        let sy0 = (dy * src_h) / dst_h;
        let sy1 = (((dy + 1) * src_h) / dst_h).max(sy0 + 1).min(src_h);
        for dx in 0..dst_w {
            let sx0 = (dx * src_w) / dst_w;
            let sx1 = (((dx + 1) * src_w) / dst_w).max(sx0 + 1).min(src_w);

            let mut sum_r = 0.0_f64;
            let mut sum_g = 0.0_f64;
            let mut sum_b = 0.0_f64;
            let mut sum_a = 0.0_f64;
            let mut count = 0.0_f64;

            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let idx = ((sy * src_w + sx) * 4) as usize;
                    let a = src[idx + 3] as f64;
                    sum_r += (src[idx] as f64) * a;
                    sum_g += (src[idx + 1] as f64) * a;
                    sum_b += (src[idx + 2] as f64) * a;
                    sum_a += a;
                    count += 1.0;
                }
            }

            let out_idx = ((dy * dst_w + dx) * 4) as usize;
            if sum_a > 0.0 && count > 0.0 {
                out[out_idx] = (sum_r / sum_a).round().clamp(0.0, 255.0) as u8;
                out[out_idx + 1] = (sum_g / sum_a).round().clamp(0.0, 255.0) as u8;
                out[out_idx + 2] = (sum_b / sum_a).round().clamp(0.0, 255.0) as u8;
                out[out_idx + 3] = (sum_a / count).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Full-resolution window/taskbar icon derived from `icon.ico`.
pub fn window_icon_data() -> egui::IconData {
    let (rgba, width, height) = decode_base_rgba().unwrap_or_else(fallback_icon_rgba);
    egui::IconData {
        rgba,
        width,
        height,
    }
}

/// Crisp 32x32 RGBA icon derived from `icon.ico` for the Windows system tray.
pub fn tray_icon_rgba() -> (Vec<u8>, u32, u32) {
    if let Some((rgba, w, h)) = decode_base_rgba() {
        let target = 32u32;
        if w > target || h > target {
            return (downsample_rgba(&rgba, w, h, target, target), target, target);
        }
        return (rgba, w, h);
    }
    fallback_icon_rgba()
}

/// 64x64 `ColorImage` derived from `icon.ico` for crisp titlebar rendering in `egui`.
pub fn titlebar_color_image() -> Option<egui::ColorImage> {
    let (rgba, w, h) = decode_base_rgba()?;
    let target = 64u32;
    let (pixels, out_w, out_h) = if w > target || h > target {
        (downsample_rgba(&rgba, w, h, target, target), target, target)
    } else {
        (rgba, w, h)
    };
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [out_w as usize, out_h as usize],
        &pixels,
    ))
}

/// Ensure a PNG copy of `icon.ico` exists on disk so Windows Toast notifications can display it.
pub fn toast_icon_path() -> Option<PathBuf> {
    let png = extract_ico_png(ICON_ICO_BYTES)?;
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("OpenATKHUB");
    let path = dir.join("app_icon.png");

    let needs_write = match fs::metadata(&path) {
        Ok(meta) => meta.len() != png.len() as u64,
        Err(_) => true,
    };
    if needs_write {
        fs::create_dir_all(&dir).ok()?;
        fs::write(&path, png).ok()?;
    }
    Some(path)
}

fn fallback_icon_rgba() -> (Vec<u8>, u32, u32) {
    const W: usize = 32;
    const H: usize = 32;
    let mut rgba = vec![0u8; W * H * 4];
    for y in 0..H {
        for x in 0..W {
            let idx = (y * W + x) * 4;
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            if dx * dx + dy * dy <= 14.5 * 14.5 {
                rgba[idx] = 0xF9;
                rgba[idx + 1] = 0x73;
                rgba[idx + 2] = 0x16;
                rgba[idx + 3] = 0xFF;
            }
        }
    }
    (rgba, W as u32, H as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bundled_icon_ico_extracts_and_decodes() {
        let png = extract_ico_png(ICON_ICO_BYTES).expect("icon.ico should contain a PNG payload");
        assert!(png.starts_with(&PNG_MAGIC));
        let (rgba, w, h) = decode_base_rgba().expect("PNG inside icon.ico should decode");
        assert_eq!(w, 256);
        assert_eq!(h, 256);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
    }

    #[test]
    fn test_tray_icon_downsamples_cleanly() {
        let (rgba, w, h) = tray_icon_rgba();
        assert_eq!((w, h), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // Center pixel should be opaque, top-left corner transparent
        assert_eq!(rgba[3], 0);
        let center_idx = ((16 * 32 + 16) * 4) + 3;
        assert_eq!(rgba[center_idx], 255);
    }

    #[test]
    fn test_extract_ico_png_rejects_invalid_headers() {
        assert!(extract_ico_png(&[]).is_none());
        assert!(extract_ico_png(&[0, 0, 2, 0, 1, 0]).is_none());
    }
}
