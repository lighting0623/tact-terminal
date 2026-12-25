use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use gpui::{Image, ImageFormat, ObjectFit};
use image::imageops::FilterType;
use image::{GenericImageView, ImageEncoder, RgbaImage};
use serde::{Deserialize, Serialize};

/// Top-level window background style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundMode {
    /// Classic solid theme background (default).
    #[default]
    Solid,
    /// Custom local image wallpaper (PNG / JPEG / WebP).
    Image,
    /// One of the [`GRADIENT_PRESETS`].
    Gradient,
}

impl BackgroundMode {
    pub const ALL: [Self; 3] = [Self::Solid, Self::Image, Self::Gradient];

    pub fn label(self) -> &'static str {
        match self {
            Self::Solid => "无",
            Self::Image => "图片",
            Self::Gradient => "渐变",
        }
    }
}

/// How the wallpaper image scales inside the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperFit {
    #[default]
    Cover,
    Contain,
    Fill,
}

impl WallpaperFit {
    pub const ALL: [Self; 3] = [Self::Cover, Self::Contain, Self::Fill];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cover => "填满",
            Self::Contain => "适合",
            Self::Fill => "拉伸",
        }
    }

    pub fn to_gpui(self) -> ObjectFit {
        match self {
            Self::Cover => ObjectFit::Cover,
            Self::Contain => ObjectFit::Contain,
            Self::Fill => ObjectFit::Fill,
        }
    }
}

/// Which surfaces become translucent to reveal the background wallpaper.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperScope {
    /// Entire window (tab bar, sidebar, SFTP, monitor & terminal) uses translucent glass surfaces.
    #[default]
    FullWindow,
    /// Only the terminal canvas shows the wallpaper; chrome & sidebars stay solid theme color.
    TerminalOnly,
}

impl WallpaperScope {
    pub const ALL: [Self; 2] = [Self::FullWindow, Self::TerminalOnly];

    pub fn label(self) -> &'static str {
        match self {
            Self::FullWindow => "整个窗口",
            Self::TerminalOnly => "只在终端",
        }
    }
}

/// A soft gradient, with colours for the light and the dark look.
#[derive(Clone, Copy, Debug)]
pub struct GradientPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub dark_stops: [(u8, u8, u8); 3],
    pub light_stops: [(u8, u8, u8); 3],
}

pub const GRADIENT_PRESETS: [GradientPreset; 4] = [
    GradientPreset {
        id: "slate_mist",
        name: "石墨",
        dark_stops: [(18, 25, 42), (44, 62, 92), (16, 20, 32)],
        light_stops: [(222, 231, 246), (249, 250, 253), (216, 226, 242)],
    },
    GradientPreset {
        id: "deep_ocean",
        name: "深蓝",
        dark_stops: [(10, 36, 54), (24, 78, 98), (12, 24, 42)],
        light_stops: [(210, 236, 246), (246, 251, 253), (206, 228, 242)],
    },
    GradientPreset {
        id: "warm_linen",
        name: "暖白",
        dark_stops: [(44, 32, 26), (76, 56, 44), (26, 21, 22)],
        light_stops: [(246, 232, 214), (254, 250, 244), (236, 220, 198)],
    },
    GradientPreset {
        id: "pine_shadow",
        name: "墨绿",
        dark_stops: [(18, 40, 36), (38, 72, 62), (16, 28, 28)],
        light_stops: [(214, 238, 224), (247, 251, 248), (208, 230, 218)],
    },
];

/// Persistent background / wallpaper preferences inside `AppSettings`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundSettings {
    pub mode: BackgroundMode,
    /// Shared wallpaper image path (used when `separate_by_appearance == false`, or as fallback).
    pub image_path: String,
    /// Optional separate wallpaper path for Light themes.
    pub light_image_path: String,
    /// Optional separate wallpaper path for Dark themes.
    pub dark_image_path: String,
    /// When enabled, Light and Dark themes each use their own wallpaper path.
    pub separate_by_appearance: bool,
    /// Selected ambient gradient preset ID (`slate_mist`, `deep_ocean`, `warm_linen`, `pine_shadow`).
    pub gradient_preset: String,
    pub fit: WallpaperFit,
    /// Wallpaper visibility (`0.10..=0.90`). Higher = brighter wallpaper, lower = stronger theme scrim.
    pub opacity: f32,
    /// Gaussian blur radius in pixels (`0..=28`), pre-computed asynchronously on a worker thread.
    pub blur_radius: u8,
    pub scope: WallpaperScope,
    /// Translucent surface opacity (`0.50..=0.95`) for sidebars/tabbar/blocks in `FullWindow` mode.
    pub panel_opacity: f32,
}

impl Default for BackgroundSettings {
    fn default() -> Self {
        Self {
            mode: BackgroundMode::Solid,
            image_path: String::new(),
            light_image_path: String::new(),
            dark_image_path: String::new(),
            separate_by_appearance: false,
            gradient_preset: "slate_mist".to_string(),
            fit: WallpaperFit::Cover,
            opacity: 0.42,
            blur_radius: 6,
            scope: WallpaperScope::FullWindow,
            panel_opacity: 0.78,
        }
    }
}

impl BackgroundSettings {
    pub fn sanitize(&mut self) {
        self.opacity = self.opacity.clamp(0.10, 0.90);
        self.blur_radius = self.blur_radius.min(28);
        self.panel_opacity = self.panel_opacity.clamp(0.50, 0.95);
        if !GRADIENT_PRESETS
            .iter()
            .any(|g| g.id == self.gradient_preset)
        {
            self.gradient_preset = "slate_mist".to_string();
        }
    }

    /// Resolve the active wallpaper image path for the current Light/Dark appearance.
    pub fn active_image_path(&self, is_light: bool) -> Option<&str> {
        if self.mode != BackgroundMode::Image {
            return None;
        }
        if self.separate_by_appearance {
            let preferred = if is_light {
                self.light_image_path.trim()
            } else {
                self.dark_image_path.trim()
            };
            if !preferred.is_empty() {
                return Some(preferred);
            }
        }
        let shared = self.image_path.trim();
        (!shared.is_empty()).then_some(shared)
    }

    /// Whether a non-solid background (image or ambient gradient) is actively rendered right now.
    pub fn has_visual_background(&self, is_light: bool) -> bool {
        match self.mode {
            BackgroundMode::Solid => false,
            BackgroundMode::Gradient => true,
            BackgroundMode::Image => self.active_image_path(is_light).is_some(),
        }
    }

    /// Scrim alpha layered over the wallpaper using the active theme's solid `app_bg`
    /// so terminal text remains crisp and readable on any image.
    pub fn scrim_alpha(&self) -> f32 {
        (1.0 - self.opacity).clamp(0.10, 0.90)
    }

    /// Stable cache key representing the exact rasterized wallpaper texture needed right now.
    pub fn cache_key(&self, is_light: bool) -> Option<String> {
        match self.mode {
            BackgroundMode::Solid => None,
            BackgroundMode::Gradient => Some(format!(
                "grad:{}:{}",
                self.gradient_preset,
                if is_light { "light" } else { "dark" }
            )),
            BackgroundMode::Image => self
                .active_image_path(is_light)
                .map(|p| format!("img:{p}:blur={}", self.blur_radius)),
        }
    }
}

/// Directory storing copied user wallpapers so moving/deleting source files never breaks setup.
pub fn wallpapers_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("my-terminal")
        .join("wallpapers")
}

/// Copy a chosen local image into the managed `wallpapers/` folder and return its stable path.
pub fn copy_wallpaper_to_library(src: &Path) -> Result<PathBuf> {
    let dir = wallpapers_dir();
    std::fs::create_dir_all(&dir)?;
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp"))
        .unwrap_or_else(|| "png".to_string());
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(36)
        .collect::<String>();
    let mut hasher = DefaultHasher::new();
    src.hash(&mut hasher);
    if let Ok(meta) = std::fs::metadata(src) {
        meta.len().hash(&mut hasher);
        if let Ok(mod_t) = meta.modified() {
            mod_t.hash(&mut hasher);
        }
    }
    let hash = hasher.finish();
    let dst = dir.join(format!("{stem}_{:08x}.{ext}", (hash & 0xffff_ffff) as u32));
    std::fs::copy(src, &dst)
        .with_context(|| format!("无法复制壁纸文件 {} -> {}", src.display(), dst.display()))?;
    Ok(dst)
}

/// Decode, cap resolution (<= 2560px), apply optional 3-pass separable Gaussian blur, and encode
/// to a GPUI `Image` on a background thread (zero frame drops at 120fps).
pub fn load_and_process_wallpaper(path: &Path, blur_radius: u8) -> Result<Arc<Image>> {
    let dyn_img =
        image::open(path).with_context(|| format!("无法读取壁纸图片：{}", path.display()))?;
    let (w, h) = dyn_img.dimensions();
    let max_dim: u32 = if blur_radius >= 6 { 1600 } else { 2560 };
    let resized = if w > max_dim || h > max_dim {
        dyn_img.resize(max_dim, max_dim, FilterType::Triangle)
    } else {
        dyn_img
    };
    let mut rgba = resized.to_rgba8();
    if blur_radius > 0 {
        let scaled_r = if w > max_dim || h > max_dim {
            let scale = max_dim as f32 / w.max(h) as f32;
            ((blur_radius as f32 * scale).round() as usize).max(1)
        } else {
            blur_radius as usize
        };
        blur_rgba_3pass(&mut rgba, scaled_r);
    }
    encode_rgba_to_gpui_image(&rgba)
}

/// Generate a silky, subtly dithered studio ambient gradient texture for GPU rendering.
pub fn render_gradient_wallpaper(preset_id: &str, is_light: bool) -> Arc<Image> {
    let preset = GRADIENT_PRESETS
        .iter()
        .find(|g| g.id == preset_id)
        .unwrap_or(&GRADIENT_PRESETS[0]);
    let stops = if is_light {
        preset.light_stops
    } else {
        preset.dark_stops
    };
    let (w, h) = (640u32, 360u32);
    let mut img = RgbaImage::new(w, h);
    let c0 = stops[0];
    let c1 = stops[1];
    let c2 = stops[2];

    for y in 0..h {
        let ny = y as f32 / (h - 1) as f32;
        for x in 0..w {
            let nx = x as f32 / (w - 1) as f32;
            // Diagonal main sweep + soft top-left studio light pool
            let t = (0.58 * nx + 0.42 * ny).clamp(0.0, 1.0);
            let glow = (-(((nx - 0.28).powi(2) + (ny - 0.24).powi(2)) * 3.8)).exp() * 0.45;
            let blend_base = |a: u8, b: u8, c: u8| -> u8 {
                let linear = if t < 0.5 {
                    let k = t * 2.0;
                    a as f32 * (1.0 - k) + b as f32 * k
                } else {
                    let k = (t - 0.5) * 2.0;
                    b as f32 * (1.0 - k) + c as f32 * k
                };
                let lifted = linear * (1.0 - glow) + b as f32 * glow;
                // Deterministic 1-LSB ordered dither prevents 8-bit gradient banding
                let dither = (((x.wrapping_mul(37) ^ y.wrapping_mul(17)) & 3) as f32 - 1.5) * 0.35;
                (lifted + dither).clamp(0.0, 255.0).round() as u8
            };
            let px = img.get_pixel_mut(x, y);
            px.0 = [
                blend_base(c0.0, c1.0, c2.0),
                blend_base(c0.1, c1.1, c2.1),
                blend_base(c0.2, c1.2, c2.2),
                255,
            ];
        }
    }
    encode_rgba_to_gpui_image(&img)
        .unwrap_or_else(|_| Arc::new(Image::from_bytes(ImageFormat::Png, Vec::new())))
}

fn encode_rgba_to_gpui_image(img: &RgbaImage) -> Result<Arc<Image>> {
    let mut png_bytes = Vec::with_capacity((img.width() * img.height()) as usize);
    {
        let encoder = image::codecs::png::PngEncoder::new_with_quality(
            Cursor::new(&mut png_bytes),
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Sub,
        );
        encoder.write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgba8,
        )?;
    }
    Ok(Arc::new(Image::from_bytes(ImageFormat::Png, png_bytes)))
}

/// Fast $O(W \cdot H)$ 3-pass separable box blur approximating a true Gaussian kernel.
pub fn blur_rgba_3pass(img: &mut RgbaImage, radius: usize) {
    let w = img.width() as usize;
    let h = img.height() as usize;
    if radius == 0 || w < 2 || h < 2 {
        return;
    }
    let r = radius.min(w.max(h) / 2).max(1);
    let mut src = img.as_raw().clone();
    let mut tmp = vec![0u8; src.len()];

    for _ in 0..3 {
        // Horizontal pass: src -> tmp
        let window_len = (2 * r + 1) as u32;
        for y in 0..h {
            let row_off = y * w * 4;
            let mut sum = [0u32; 4];
            for dx in -(r as isize)..=(r as isize) {
                let sx = dx.clamp(0, (w - 1) as isize) as usize;
                let idx = row_off + sx * 4;
                for c in 0..4 {
                    sum[c] += src[idx + c] as u32;
                }
            }
            for x in 0..w {
                let dst_idx = row_off + x * 4;
                for c in 0..4 {
                    tmp[dst_idx + c] = (sum[c] / window_len) as u8;
                }
                let out_x = (x as isize - r as isize).clamp(0, (w - 1) as isize) as usize;
                let in_x = (x as isize + r as isize + 1).clamp(0, (w - 1) as isize) as usize;
                let out_idx = row_off + out_x * 4;
                let in_idx = row_off + in_x * 4;
                for c in 0..4 {
                    sum[c] = sum[c] + src[in_idx + c] as u32 - src[out_idx + c] as u32;
                }
            }
        }
        // Vertical pass: tmp -> src
        for x in 0..w {
            let mut sum = [0u32; 4];
            for dy in -(r as isize)..=(r as isize) {
                let sy = dy.clamp(0, (h - 1) as isize) as usize;
                let idx = (sy * w + x) * 4;
                for c in 0..4 {
                    sum[c] += tmp[idx + c] as u32;
                }
            }
            for y in 0..h {
                let dst_idx = (y * w + x) * 4;
                for c in 0..4 {
                    src[dst_idx + c] = (sum[c] / window_len) as u8;
                }
                let out_y = (y as isize - r as isize).clamp(0, (h - 1) as isize) as usize;
                let in_y = (y as isize + r as isize + 1).clamp(0, (h - 1) as isize) as usize;
                let out_idx = (out_y * w + x) * 4;
                let in_idx = (in_y * w + x) * 4;
                for c in 0..4 {
                    sum[c] = sum[c] + tmp[in_idx + c] as u32 - tmp[out_idx + c] as u32;
                }
            }
        }
    }

    img.as_mut().copy_from_slice(&src);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_settings_sanitize_and_resolve_separate_paths() {
        let mut bg = BackgroundSettings {
            mode: BackgroundMode::Image,
            image_path: "/tmp/shared.png".into(),
            light_image_path: "/tmp/light.jpg".into(),
            dark_image_path: String::new(),
            separate_by_appearance: true,
            gradient_preset: "nonexistent".into(),
            fit: WallpaperFit::Cover,
            opacity: 2.5,
            blur_radius: 99,
            scope: WallpaperScope::FullWindow,
            panel_opacity: 0.1,
        };
        bg.sanitize();
        assert!((bg.opacity - 0.90).abs() < 1e-4);
        assert_eq!(bg.blur_radius, 28);
        assert!((bg.panel_opacity - 0.50).abs() < 1e-4);
        assert_eq!(bg.gradient_preset, "slate_mist");
        assert_eq!(bg.active_image_path(true), Some("/tmp/light.jpg"));
        // Falls back to shared path when dark_image_path is empty
        assert_eq!(bg.active_image_path(false), Some("/tmp/shared.png"));

        let json = serde_json::to_string(&bg).expect("serialize");
        let parsed: BackgroundSettings = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, bg);
    }

    #[test]
    fn three_pass_blur_smooths_step_edge_and_preserves_size() {
        let mut img = RgbaImage::new(32, 16);
        for y in 0..16 {
            for x in 0..32 {
                let v = if x < 16 { 0 } else { 255 };
                img.put_pixel(x, y, image::Rgba([v, v, v, 255]));
            }
        }
        blur_rgba_3pass(&mut img, 4);
        assert_eq!(img.dimensions(), (32, 16));
        let left = img.get_pixel(0, 8).0[0];
        let mid = img.get_pixel(16, 8).0[0];
        let right = img.get_pixel(31, 8).0[0];
        assert!(
            left < mid && mid < right,
            "expected smooth ramp: {left} < {mid} < {right}"
        );
    }

    #[test]
    fn gradient_presets_generate_valid_png_images() {
        for preset in GRADIENT_PRESETS {
            for light in [true, false] {
                let img = render_gradient_wallpaper(preset.id, light);
                assert!(!img.bytes().is_empty());
                assert_eq!(&img.bytes()[0..4], b"\x89PNG");
            }
        }
    }
}
