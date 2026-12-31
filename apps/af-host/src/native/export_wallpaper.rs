//! 离屏导出共享的背景壁纸与 48 DIP 任务栏底托。
//!
//! 常规深/浅皮肤优先在运行期只读加载本机 Windows 11 官方壁纸（严禁将微软壁纸提交进 Git），
//! 等比裁切铺满画布并做轻度缩放采样；`HighContrast` 维持纯黑；
//! 若系统壁纸文件缺失或解码失败（如无头 CI 环境），自动回退至确定性程序化 Mesh Gradient 抽象壁纸。

use std::{path::PathBuf, sync::OnceLock};

use af_render::{Frame, Gradient, Image, Paint, Rect as DipRect, Renderer};
use af_skin::Skin;
use image::{RgbaImage, imageops};

/// 抽象壁纸明暗主题类别。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(in crate::native) enum WallpaperTheme {
    Dark,
    Light,
    HighContrast,
}

impl WallpaperTheme {
    /// 根据当前解析后的皮肤选择匹配的壁纸主题。
    pub(in crate::native) const fn from_skin(skin: &Skin) -> Self {
        if skin.high_contrast {
            Self::HighContrast
        } else if skin.is_dark {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

struct MeshLobe {
    center: [f32; 2],
    radii: [f32; 2],
    color: [f32; 3],
    weight: f32,
}

const DARK_BASE: [[f32; 3]; 3] = [
    [10.0, 15.0, 32.0], // 午夜深靛
    [13.0, 20.0, 46.0], // 藏蓝中调
    [8.0, 12.0, 26.0],  // 墨蓝暗角
];

const DARK_LOBES: [MeshLobe; 5] = [
    MeshLobe {
        center: [0.18, 0.28],
        radii: [0.48, 0.55],
        color: [24.0, 74.0, 178.0], // 深钴蓝
        weight: 0.78,
    },
    MeshLobe {
        center: [0.76, 0.24],
        radii: [0.44, 0.50],
        color: [18.0, 134.0, 198.0], // 电光青蓝
        weight: 0.62,
    },
    MeshLobe {
        center: [0.48, 0.58],
        radii: [0.52, 0.56],
        color: [74.0, 48.0, 158.0], // 靛紫
        weight: 0.70,
    },
    MeshLobe {
        center: [0.84, 0.78],
        radii: [0.46, 0.52],
        color: [142.0, 56.0, 136.0], // 微醺玫紫
        weight: 0.48,
    },
    MeshLobe {
        center: [0.26, 0.80],
        radii: [0.42, 0.46],
        color: [54.0, 162.0, 214.0], // 柔和天青高光
        weight: 0.38,
    },
];

const LIGHT_BASE: [[f32; 3]; 3] = [
    [238.0, 242.0, 249.0], // 雾白高光
    [229.0, 235.0, 245.0], // 冷灰蓝中调
    [223.0, 230.0, 242.0], // 柔和云灰
];

const LIGHT_LOBES: [MeshLobe; 5] = [
    MeshLobe {
        center: [0.18, 0.26],
        radii: [0.50, 0.58],
        color: [176.0, 208.0, 248.0], // 粉彩冷蓝
        weight: 0.78,
    },
    MeshLobe {
        center: [0.78, 0.24],
        radii: [0.48, 0.54],
        color: [172.0, 228.0, 240.0], // 冰青
        weight: 0.72,
    },
    MeshLobe {
        center: [0.52, 0.64],
        radii: [0.52, 0.58],
        color: [208.0, 194.0, 244.0], // 浅薰衣草
        weight: 0.66,
    },
    MeshLobe {
        center: [0.86, 0.78],
        radii: [0.46, 0.52],
        color: [236.0, 212.0, 234.0], // 浅雾玫紫
        weight: 0.56,
    },
    MeshLobe {
        center: [0.30, 0.76],
        radii: [0.44, 0.48],
        color: [248.0, 250.0, 255.0], // 柔珠白高光
        weight: 0.70,
    },
];

/// 按半分辨率网格计算流体极光颜色并双线性插值回目标尺寸，再在目标像素施加确定性抖动。
pub(in crate::native) fn generate_mesh_wallpaper_rgba(
    width_px: u32,
    height_px: u32,
    theme: WallpaperTheme,
) -> Vec<u8> {
    if width_px == 0 || height_px == 0 {
        return Vec::new();
    }
    let Some(pixel_count) = (width_px as usize).checked_mul(height_px as usize) else {
        return Vec::new();
    };
    let Some(byte_len) = pixel_count.checked_mul(4) else {
        return Vec::new();
    };

    if theme == WallpaperTheme::HighContrast {
        let mut rgba = vec![0u8; byte_len];
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        return rgba;
    }

    // 覆盖 [0..=1] 完整边界的半分辨率网格，兼顾 Debug 生成速度与平滑渐变。
    let grid_w = (width_px as usize).div_ceil(2).saturating_add(1).max(2);
    let grid_h = (height_px as usize).div_ceil(2).saturating_add(1).max(2);
    let denom_x = (grid_w - 1) as f32;
    let denom_y = (grid_h - 1) as f32;

    let mut grid = Vec::with_capacity(grid_w * grid_h);
    for gy in 0..grid_h {
        let v = gy as f32 / denom_y;
        for gx in 0..grid_w {
            let u = gx as f32 / denom_x;
            grid.push(sample_mesh_rgb(u, v, theme));
        }
    }

    let mut rgba = Vec::with_capacity(byte_len);
    let step_x = if width_px <= 1 {
        0.0
    } else {
        denom_x / (width_px - 1) as f32
    };
    let step_y = if height_px <= 1 {
        0.0
    } else {
        denom_y / (height_px - 1) as f32
    };
    let max_gx = grid_w - 2;
    let max_gy = grid_h - 2;

    for y in 0..height_px {
        let fy = if height_px <= 1 {
            0.5 * denom_y
        } else {
            y as f32 * step_y
        };
        let y0 = (fy.floor() as usize).min(max_gy);
        let ty = (fy - y0 as f32).clamp(0.0, 1.0);
        let row0 = y0 * grid_w;
        let row1 = (y0 + 1) * grid_w;

        for x in 0..width_px {
            let fx = if width_px <= 1 {
                0.5 * denom_x
            } else {
                x as f32 * step_x
            };
            let x0 = (fx.floor() as usize).min(max_gx);
            let tx = (fx - x0 as f32).clamp(0.0, 1.0);

            let c00 = grid[row0 + x0];
            let c10 = grid[row0 + x0 + 1];
            let c01 = grid[row1 + x0];
            let c11 = grid[row1 + x0 + 1];

            let mut out = [0u8; 4];
            for ch in 0..3 {
                let top = lerp(c00[ch], c10[ch], tx);
                let bot = lerp(c01[ch], c11[ch], tx);
                let val = lerp(top, bot, ty) + dither_lsb(x, y, ch as u32);
                out[ch] = val.round().clamp(0.0, 255.0) as u8;
            }
            out[3] = 255;
            rgba.extend_from_slice(&out);
        }
    }

    rgba
}

/// 返回运行期只读的 Windows 11 官方壁纸路径（`HighContrast` 返回 `None`）。
fn windows_wallpaper_path(theme: WallpaperTheme) -> Option<PathBuf> {
    let filename = match theme {
        WallpaperTheme::Dark => "img19.jpg",
        WallpaperTheme::Light => "img0.jpg",
        WallpaperTheme::HighContrast => return None,
    };
    let root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    Some(
        root.join("Web")
            .join("Wallpaper")
            .join("Windows")
            .join(filename),
    )
}

fn load_cached_windows_wallpaper(theme: WallpaperTheme) -> Option<&'static RgbaImage> {
    static DARK_WALLPAPER: OnceLock<Option<RgbaImage>> = OnceLock::new();
    static LIGHT_WALLPAPER: OnceLock<Option<RgbaImage>> = OnceLock::new();
    let cache = match theme {
        WallpaperTheme::Dark => &DARK_WALLPAPER,
        WallpaperTheme::Light => &LIGHT_WALLPAPER,
        WallpaperTheme::HighContrast => return None,
    };
    cache
        .get_or_init(|| {
            let path = windows_wallpaper_path(theme)?;
            image::open(path).ok().map(image::DynamicImage::into_rgba8)
        })
        .as_ref()
}

/// 将源图像按中心等比裁切铺满目标尺寸并做抗锯齿缩放采样，返回直通 RGBA8 像素。
fn crop_and_scale_rgba(src: &RgbaImage, width_px: u32, height_px: u32) -> Vec<u8> {
    if width_px == 0 || height_px == 0 || src.width() == 0 || src.height() == 0 {
        return Vec::new();
    }
    let src_w = src.width();
    let src_h = src.height();
    let lhs = u64::from(src_w) * u64::from(height_px);
    let rhs = u64::from(width_px) * u64::from(src_h);
    let (crop_x, crop_y, crop_w, crop_h) = if lhs > rhs {
        let cw = ((u64::from(src_h) * u64::from(width_px)) / u64::from(height_px))
            .clamp(1, u64::from(src_w)) as u32;
        ((src_w - cw) / 2, 0, cw, src_h)
    } else if lhs < rhs {
        let ch = ((u64::from(src_w) * u64::from(height_px)) / u64::from(width_px))
            .clamp(1, u64::from(src_h)) as u32;
        (0, (src_h - ch) / 2, src_w, ch)
    } else {
        (0, 0, src_w, src_h)
    };
    let cropped = imageops::crop_imm(src, crop_x, crop_y, crop_w, crop_h);
    imageops::resize(
        &*cropped,
        width_px,
        height_px,
        imageops::FilterType::Triangle,
    )
    .into_raw()
}

#[cfg(test)]
fn load_wallpaper_from_path_rgba(
    path: &std::path::Path,
    width_px: u32,
    height_px: u32,
) -> Option<Vec<u8>> {
    if width_px == 0 || height_px == 0 {
        return None;
    }
    let img = image::open(path).ok()?.into_rgba8();
    Some(crop_and_scale_rgba(&img, width_px, height_px))
}

/// 生成离屏背景像素：高对比纯黑；深/浅优先运行期只读 Windows 11 官方壁纸，缺失或解码失败回退程序化 Mesh Gradient。
pub(in crate::native) fn generate_wallpaper_rgba(
    width_px: u32,
    height_px: u32,
    theme: WallpaperTheme,
) -> Vec<u8> {
    if width_px == 0 || height_px == 0 {
        return Vec::new();
    }
    if theme == WallpaperTheme::HighContrast {
        return generate_mesh_wallpaper_rgba(width_px, height_px, theme);
    }
    if let Some(src) = load_cached_windows_wallpaper(theme) {
        return crop_and_scale_rgba(src, width_px, height_px);
    }
    generate_mesh_wallpaper_rgba(width_px, height_px, theme)
}

/// 生成并上传离屏背景纹理（优先本机 Windows 11 官方壁纸，回退程序化 Mesh Gradient）。
pub(in crate::native) fn build_wallpaper_image(
    renderer: &Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size_px: [u32; 2],
    theme: WallpaperTheme,
) -> Result<Image, String> {
    let rgba = generate_wallpaper_rgba(size_px[0], size_px[1], theme);
    renderer.image(device, queue, size_px, &rgba)
}

/// 绘制导出画布背景：高对比纯黑，常规优先使用离屏壁纸纹理，缺省回退归一化线性渐变。
pub(in crate::native) fn draw_wallpaper<'a>(
    frame: &mut Frame<'a>,
    rect: DipRect,
    image: Option<&'a Image>,
    skin: &Skin,
) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    if skin.high_contrast {
        frame.quad(rect, 0.0, Paint::Solid([0, 0, 0, 255]));
        return;
    }
    if let Some(img) = image {
        frame.quad(rect, 0.0, Paint::Image(img));
        return;
    }
    let stops = if skin.is_dark {
        Gradient {
            colors: [[12, 18, 38, 255], [22, 42, 92, 255], [16, 22, 48, 255]],
            middle: 0.48,
        }
    } else {
        Gradient {
            colors: [
                [232, 238, 248, 255],
                [212, 224, 244, 255],
                [236, 230, 245, 255],
            ],
            middle: 0.50,
        }
    };
    frame.quad(
        rect,
        0.0,
        Paint::Linear {
            from: [0.0, 0.0],
            to: [1.0, 1.0],
            stops,
        },
    );
}

/// 绘制统一的 48 DIP Win11 物理比例任务栏底托（克制半透明底 + 顶边柔和高光 + 底边微暗托边）。
pub(in crate::native) fn draw_taskbar_dock_strip(
    frame: &mut Frame<'_>,
    rect: DipRect,
    skin: &Skin,
) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    if skin.high_contrast {
        frame.quad(rect, 0.0, Paint::Solid([0, 0, 0, 255]));
        frame.quad(
            rect,
            0.0,
            Paint::Outline {
                color: skin.colors.border,
                width_dip: skin.radius.border_width_dip.max(1.0),
            },
        );
        return;
    }

    let bg = skin.colors.background;
    let fg = skin.colors.foreground;
    let fill = if skin.is_dark {
        [bg[0], bg[1], bg[2], 184]
    } else {
        [bg[0], bg[1], bg[2], 196]
    };
    frame.quad(rect, 0.0, Paint::Solid(fill));

    let top_highlight = if skin.is_dark {
        [fg[0], fg[1], fg[2], 34]
    } else {
        [255, 255, 255, 180]
    };
    frame.quad(
        DipRect::new(rect.x, rect.y, rect.w, 1.0_f32.min(rect.h)),
        0.0,
        Paint::Solid(top_highlight),
    );

    if rect.h >= 2.0 {
        let bottom_shadow = if skin.is_dark {
            [0, 0, 0, 72]
        } else {
            [fg[0], fg[1], fg[2], 28]
        };
        frame.quad(
            DipRect::new(rect.x, rect.y + rect.h - 1.0, rect.w, 1.0),
            0.0,
            Paint::Solid(bottom_shadow),
        );
    }
}

fn sample_mesh_rgb(u: f32, v: f32, theme: WallpaperTheme) -> [f32; 3] {
    let (base, lobes) = match theme {
        WallpaperTheme::Light => (&LIGHT_BASE, &LIGHT_LOBES),
        WallpaperTheme::Dark | WallpaperTheme::HighContrast => (&DARK_BASE, &DARK_LOBES),
    };

    // 轻微域扭曲营造有机流体极光走势，避免规则同心椭圆感。
    let wx = u + 0.065 * (v * 4.2 + 0.6).sin() + 0.032 * ((u * 3.1 - v * 2.7) + 1.1).cos();
    let wy = v + 0.060 * (u * 3.8 - 0.5).cos() + 0.028 * ((u * 2.5 + v * 3.4) - 0.8).sin();

    let diag = (0.45 * u + 0.55 * v).clamp(0.0, 1.0);
    let mut rgb = if diag < 0.5 {
        lerp_rgb(base[0], base[1], diag * 2.0)
    } else {
        lerp_rgb(base[1], base[2], (diag - 0.5) * 2.0)
    };

    for lobe in lobes {
        let dx = (wx - lobe.center[0]) / lobe.radii[0];
        let dy = (wy - lobe.center[1]) / lobe.radii[1];
        let falloff = (-(dx * dx + dy * dy) * 1.45).exp();
        let strength = (lobe.weight * falloff).clamp(0.0, 1.0);
        rgb = lerp_rgb(rgb, lobe.color, strength);
    }

    if theme == WallpaperTheme::Dark {
        let vx = u - 0.5;
        let vy = v - 0.5;
        let vignette = (1.0 - 0.22 * (vx * vx + vy * vy)).clamp(0.84, 1.0);
        rgb = [rgb[0] * vignette, rgb[1] * vignette, rgb[2] * vignette];
    }

    rgb
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        lerp(a[0], b[0], t),
        lerp(a[1], b[1], t),
        lerp(a[2], b[2], t),
    ]
}

#[inline]
fn hash_u32(mut x: u32) -> u32 {
    x = x.wrapping_add(0x9E37_79B9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    x
}

/// 返回 `[-1.2, 1.2]` LSB 的确定性三角分布抖动，消除 8-bit 大面积渐变断层。
#[inline]
fn dither_lsb(x: u32, y: u32, channel: u32) -> f32 {
    let seed = x.wrapping_mul(0x1F12_3BB5)
        ^ y.wrapping_mul(0x59B3_D7E3)
        ^ channel.wrapping_mul(0x27D4_EB2D);
    let a = (hash_u32(seed) & 0xFFFF) as f32 / 65535.0;
    let b = (hash_u32(seed.wrapping_add(0x6D2B_79F5)) & 0xFFFF) as f32 / 65535.0;
    (a - b) * 1.2
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_skin::BuiltinSkinId;
    use std::{collections::HashSet, path::Path};

    fn channel_stats(rgba: &[u8]) -> ([u8; 3], [u8; 3], f64, f64, usize) {
        let mut mins = [u8::MAX; 3];
        let mut maxs = [u8::MIN; 3];
        let mut sum = 0.0_f64;
        let mut sum_sq = 0.0_f64;
        let mut unique = HashSet::new();
        let count = rgba.len() / 4;
        for px in rgba.as_chunks::<4>().0 {
            assert_eq!(px[3], 255);
            for ch in 0..3 {
                mins[ch] = mins[ch].min(px[ch]);
                maxs[ch] = maxs[ch].max(px[ch]);
            }
            unique.insert([px[0], px[1], px[2]]);
            let luma =
                0.2126 * f64::from(px[0]) + 0.7152 * f64::from(px[1]) + 0.0722 * f64::from(px[2]);
            sum += luma;
            sum_sq += luma * luma;
        }
        let mean = sum / count as f64;
        let variance = (sum_sq / count as f64 - mean * mean).max(0.0);
        (mins, maxs, mean, variance.sqrt(), unique.len())
    }

    #[test]
    fn from_skin_maps_builtin_themes() {
        assert_eq!(
            WallpaperTheme::from_skin(&Skin::builtin(BuiltinSkinId::DarkFrosted)),
            WallpaperTheme::Dark
        );
        assert_eq!(
            WallpaperTheme::from_skin(&Skin::builtin(BuiltinSkinId::LightMinimal)),
            WallpaperTheme::Light
        );
        assert_eq!(
            WallpaperTheme::from_skin(&Skin::builtin(BuiltinSkinId::HighContrast)),
            WallpaperTheme::HighContrast
        );
    }

    #[test]
    fn high_contrast_wallpaper_is_pure_black_and_handles_edge_sizes() {
        assert!(generate_mesh_wallpaper_rgba(0, 16, WallpaperTheme::Dark).is_empty());
        assert!(generate_mesh_wallpaper_rgba(16, 0, WallpaperTheme::Light).is_empty());

        let single = generate_mesh_wallpaper_rgba(1, 1, WallpaperTheme::Dark);
        assert_eq!(single.len(), 4);
        assert_eq!(single[3], 255);

        let hc = generate_mesh_wallpaper_rgba(32, 20, WallpaperTheme::HighContrast);
        assert_eq!(hc.len(), 32 * 20 * 4);
        assert!(hc.as_chunks::<4>().0.iter().all(|px| px == &[0, 0, 0, 255]));
    }

    #[test]
    fn mesh_wallpaper_is_deterministic_byte_for_byte() {
        for theme in [WallpaperTheme::Dark, WallpaperTheme::Light] {
            let first = generate_mesh_wallpaper_rgba(95, 53, theme);
            let second = generate_mesh_wallpaper_rgba(95, 53, theme);
            assert_eq!(first, second);
        }
    }

    #[test]
    fn mesh_wallpaper_has_rich_color_variance_and_expected_luminance() {
        let dark = generate_mesh_wallpaper_rgba(128, 72, WallpaperTheme::Dark);
        let (d_min, d_max, d_mean, d_std, d_unique) = channel_stats(&dark);
        assert!(d_mean < 90.0, "dark mean luma too high: {d_mean}");
        assert!(d_std > 8.0, "dark luma std too low: {d_std}");
        assert!(d_unique > 500, "dark unique colors too low: {d_unique}");
        for ch in 0..3 {
            assert!(
                d_max[ch] - d_min[ch] > 30,
                "dark channel {ch} range too flat: {}..{}",
                d_min[ch],
                d_max[ch]
            );
        }

        let light = generate_mesh_wallpaper_rgba(128, 72, WallpaperTheme::Light);
        let (l_min, l_max, l_mean, l_std, l_unique) = channel_stats(&light);
        assert!(l_mean > 195.0, "light mean luma too low: {l_mean}");
        assert!(l_std > 5.0, "light luma std too low: {l_std}");
        assert!(l_unique > 500, "light unique colors too low: {l_unique}");
        assert!(l_max[0] - l_min[0] > 30, "light R range too flat");
        assert!(l_max[1] - l_min[1] > 20, "light G range too flat");
        assert!(l_max[2] - l_min[2] > 10, "light B range too flat");
    }

    #[test]
    fn windows_wallpaper_path_maps_expected_files() {
        let dark = windows_wallpaper_path(WallpaperTheme::Dark).expect("dark path");
        assert!(
            dark.ends_with(
                Path::new("Web")
                    .join("Wallpaper")
                    .join("Windows")
                    .join("img19.jpg")
            )
        );
        let light = windows_wallpaper_path(WallpaperTheme::Light).expect("light path");
        assert!(
            light.ends_with(
                Path::new("Web")
                    .join("Wallpaper")
                    .join("Windows")
                    .join("img0.jpg")
            )
        );
        assert!(windows_wallpaper_path(WallpaperTheme::HighContrast).is_none());
    }

    #[test]
    fn crop_and_scale_rgba_handles_aspect_fill_and_edge_cases() {
        // 4×2 图像：左右边为红，中间 2×2 为绿；裁切为 2×2 应仅保留中心绿色。
        let mut wide = RgbaImage::new(4, 2);
        for y in 0..2 {
            for x in 0..4 {
                let px = if (1..=2).contains(&x) {
                    image::Rgba([0, 220, 40, 255])
                } else {
                    image::Rgba([220, 20, 20, 255])
                };
                wide.put_pixel(x, y, px);
            }
        }
        assert!(crop_and_scale_rgba(&wide, 0, 4).is_empty());
        assert!(crop_and_scale_rgba(&wide, 4, 0).is_empty());
        let cropped_wide = crop_and_scale_rgba(&wide, 2, 2);
        assert_eq!(cropped_wide.len(), 2 * 2 * 4);
        assert!(
            cropped_wide
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| px[1] > 180 && px[0] < 40 && px[3] == 255)
        );

        // 2×4 图像：上下边为蓝，中间 2×2 为黄；裁切为 2×2 应仅保留中心黄色。
        let mut tall = RgbaImage::new(2, 4);
        for y in 0..4 {
            for x in 0..2 {
                let px = if (1..=2).contains(&y) {
                    image::Rgba([240, 220, 20, 255])
                } else {
                    image::Rgba([20, 40, 220, 255])
                };
                tall.put_pixel(x, y, px);
            }
        }
        let cropped_tall = crop_and_scale_rgba(&tall, 2, 2);
        assert_eq!(cropped_tall.len(), 2 * 2 * 4);
        assert!(
            cropped_tall
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| px[0] > 180 && px[1] > 180 && px[2] < 40 && px[3] == 255)
        );

        let exact = crop_and_scale_rgba(&wide, 4, 2);
        let exact_2 = crop_and_scale_rgba(&wide, 4, 2);
        assert_eq!(exact, exact_2);
        assert_eq!(crop_and_scale_rgba(&wide, 1, 1).len(), 4);
    }

    #[test]
    fn load_wallpaper_from_path_falls_back_cleanly_on_missing_or_corrupt_files() {
        let dir = std::env::temp_dir().join(format!("afd-wp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let missing = dir.join("does-not-exist.jpg");
        assert!(load_wallpaper_from_path_rgba(&missing, 16, 9).is_none());

        let corrupt = dir.join("corrupt.jpg");
        std::fs::write(&corrupt, b"not an image").expect("write corrupt file");
        assert!(load_wallpaper_from_path_rgba(&corrupt, 16, 9).is_none());

        let valid = dir.join("valid.png");
        let img = RgbaImage::from_pixel(8, 8, image::Rgba([30, 90, 180, 255]));
        img.save(&valid).expect("save valid png");
        let loaded = load_wallpaper_from_path_rgba(&valid, 6, 4).expect("load valid png");
        assert_eq!(loaded.len(), 6 * 4 * 4);
        assert!(loaded.as_chunks::<4>().0.iter().all(|px| px[3] == 255));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn generate_wallpaper_rgba_is_deterministic_and_high_contrast_black() {
        let hc = generate_wallpaper_rgba(24, 16, WallpaperTheme::HighContrast);
        assert_eq!(hc.len(), 24 * 16 * 4);
        assert!(hc.as_chunks::<4>().0.iter().all(|px| px == &[0, 0, 0, 255]));

        for theme in [WallpaperTheme::Dark, WallpaperTheme::Light] {
            let a = generate_wallpaper_rgba(64, 36, theme);
            let b = generate_wallpaper_rgba(64, 36, theme);
            assert_eq!(a.len(), 64 * 36 * 4);
            assert_eq!(a, b);
            assert!(a.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
        }
    }
}
