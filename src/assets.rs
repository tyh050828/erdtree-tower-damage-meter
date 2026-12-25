//! 运行时资源加载器：零 DLL 体积膨胀、零第三方素材打包。
//! 自动定位当前爬塔目录的 `scene-assets/class-art/` 与 `scene-assets/fonts/`，
//! 将官方职业立绘裁切为 96×96 预乘 BGRA8 头像，并解析衬线字体文件路径。

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::core::PCWSTR;

pub(crate) const PORTRAIT_SIZE: u32 = 96;

const ATLAS_W: usize = 1536;
const ATLAS_H: usize = 1024;
const ATLAS_BYTES: usize = ATLAS_W * ATLAS_H * 4;
const CELL_SIZE: usize = 512;
const STANDALONE_BYTES: usize = CELL_SIZE * CELL_SIZE * 4;

/// 预乘 Alpha 的 BGRA8 像素缓冲（直接喂给 `ID2D1RenderTarget::CreateBitmap`）。
pub(crate) struct PortraitImage {
    pub width: u32,
    pub height: u32,
    pub bgra_premul: Vec<u8>,
}

/// 已定位的游戏字体文件路径集合。
#[derive(Debug, Clone, Default)]
pub(crate) struct FontPaths {
    pub title_serif: Option<PathBuf>,
    pub body_serif: Option<PathBuf>,
}

/// 根据 `PlayerGameData::archetype` 返回对应的爬塔职业中文名（兼容 v142–v152）。
#[cfg(test)]
pub(crate) fn archetype_label(archetype: u8) -> Option<&'static str> {
    match archetype {
        0 => Some("守誓骑士"),
        2 => Some("勇者"),
        3 => Some("死瞳"),
        4 => Some("观星者"),
        5 => Some("预言家"),
        6 => Some("密使"),
        7 => Some("影刃"),
        8 => Some("愚者"),
        _ => None,
    }
}

/// 定位当前爬塔根目录的 `scene-assets/` 目录。
pub(crate) fn find_scene_assets_dir() -> Option<PathBuf> {
    let mut candidates = Vec::with_capacity(4);
    if let Some(dll_dir) = current_dll_dir() {
        // 标准工坊目录：<tower>/plugins/combat_damage_meter/combat_damage_meter.dll
        if let Some(p1) = dll_dir.parent().and_then(Path::parent) {
            candidates.push(p1.join("scene-assets"));
        }
        // 手动平铺目录：<tower>/plugins/combat_damage_meter.dll
        if let Some(p2) = dll_dir.parent() {
            candidates.push(p2.join("scene-assets"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("scene-assets"));
    }
    candidates.into_iter().find(|p| {
        p.join("class-art").join("classes.rgba").is_file()
            || p.join("fonts").join("TowerSerif-Regular.otf").is_file()
    })
}

fn current_dll_dir() -> Option<PathBuf> {
    let mut hmod = windows::Win32::Foundation::HMODULE::default();
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(current_dll_dir as *const () as *const u16),
            &mut hmod,
        )
    };
    if ok.is_err() || hmod.0.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 512];
    let len = unsafe { GetModuleFileNameW(Some(hmod), &mut buf) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    PathBuf::from(OsString::from_wide(&buf[..len]))
        .parent()
        .map(Path::to_path_buf)
}

pub(crate) fn load_font_paths(scene_assets: Option<&Path>) -> FontPaths {
    let Some(root) = scene_assets else {
        return FontPaths::default();
    };
    let dir = root.join("fonts");
    let pick = |name: &str| {
        let p = dir.join(name);
        p.is_file().then_some(p)
    };
    FontPaths {
        title_serif: pick("TowerTitleSerif-Bold.otf"),
        body_serif: pick("TowerSerif-Regular.otf"),
    }
}

/// 从 `scene-assets/class-art/` 加载并裁切全部 8 职业头像（缺失时跳过，渲染端优雅回退）。
///
/// 映射关系已从 `erdtree_tower_preview_v149.dll` 与 `v152.dll` 实测确认（`[0, 7, 4, 5, 2, 6, 3, 8]`）：
/// - `0` Vagabond（守誓骑士）-> `classes.rgba` (0, 0)
/// - `2` Hero（勇者）         -> `classes.rgba` (1, 0)
/// - `7` Samurai（影刃）      -> `classes.rgba` (2, 0)
/// - `4` Astrologer（观星者） -> `classes.rgba` (0, 1)
/// - `5` Prophet（预言家）    -> `classes.rgba` (1, 1)
/// - `6` Confessor（密使）    -> `classes.rgba` (2, 1)
/// - `3` DeadEye（死瞳）      -> `deadeye.rgba`
/// - `8` Fool（愚者）         -> `fool.rgba`
pub(crate) fn load_class_portraits(scene_assets: Option<&Path>) -> HashMap<u8, PortraitImage> {
    let mut out = HashMap::new();
    let Some(root) = scene_assets else {
        return out;
    };
    let dir = root.join("class-art");

    let classes_path = dir.join("classes.rgba");
    if let Ok(atlas) = fs::read(&classes_path)
        && atlas.len() == ATLAS_BYTES
    {
        let cells: [(u8, usize, usize, (usize, usize, usize, usize)); 6] = [
            (0, 0, 0, (110, 0, 260, 260)),  // Vagabond 守誓骑士
            (2, 1, 0, (145, 25, 220, 220)), // Hero 勇者
            (7, 2, 0, (195, 18, 220, 220)), // Samurai 影刃
            (4, 0, 1, (95, 10, 240, 240)),  // Astrologer 观星者
            (5, 1, 1, (130, 50, 250, 250)), // Prophet 预言家
            (6, 2, 1, (125, 15, 230, 230)), // Confessor 密使
        ];
        for (archetype, col, row, crop) in cells {
            let ox = col * CELL_SIZE;
            let oy = row * CELL_SIZE;
            let img = crop_box_to_bgra_premul(
                &atlas,
                ATLAS_W,
                ATLAS_H,
                ox + crop.0,
                oy + crop.1,
                crop.2,
                crop.3,
                PORTRAIT_SIZE as usize,
            );
            out.insert(archetype, img);
        }
    }

    let standalone: [(u8, &str, (usize, usize, usize, usize)); 2] = [
        (3, "deadeye.rgba", (95, 48, 240, 240)), // DeadEye 死瞳
        (8, "fool.rgba", (175, 55, 220, 220)),   // Fool 愚者
    ];
    for (archetype, file, crop) in standalone {
        let path = dir.join(file);
        if let Ok(data) = fs::read(&path)
            && data.len() == STANDALONE_BYTES
        {
            let img = crop_box_to_bgra_premul(
                &data,
                CELL_SIZE,
                CELL_SIZE,
                crop.0,
                crop.1,
                crop.2,
                crop.3,
                PORTRAIT_SIZE as usize,
            );
            out.insert(archetype, img);
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn crop_box_to_bgra_premul(
    src_rgba: &[u8],
    src_w: usize,
    src_h: usize,
    cx: usize,
    cy: usize,
    cw: usize,
    ch: usize,
    dst_size: usize,
) -> PortraitImage {
    let mut bgra = vec![0u8; dst_size * dst_size * 4];
    for dy in 0..dst_size {
        let y0 = cy + (dy * ch) / dst_size;
        let y1 = (cy + ((dy + 1) * ch) / dst_size).max(y0 + 1).min(src_h);
        let y0 = y0.min(src_h.saturating_sub(1));
        for dx in 0..dst_size {
            let x0 = cx + (dx * cw) / dst_size;
            let x1 = (cx + ((dx + 1) * cw) / dst_size).max(x0 + 1).min(src_w);
            let x0 = x0.min(src_w.saturating_sub(1));
            let mut r = 0u32;
            let mut g = 0u32;
            let mut b = 0u32;
            let mut a = 0u32;
            let mut count = 0u32;
            for yy in y0..y1 {
                let row = yy * src_w * 4;
                for xx in x0..x1 {
                    let i = row + xx * 4;
                    r += u32::from(src_rgba[i]);
                    g += u32::from(src_rgba[i + 1]);
                    b += u32::from(src_rgba[i + 2]);
                    a += u32::from(src_rgba[i + 3]);
                    count += 1;
                }
            }
            let c = count.max(1);
            let rv = (r / c).min(255) as f32;
            let gv = (g / c).min(255) as f32;
            let bv = (b / c).min(255) as f32;
            let av = (a / c).min(255) as f32 / 255.0;
            // 圆形径向羽化遮罩：中心完全清晰，边缘平滑渐隐融入半透明背景
            let nx = ((dx as f32 + 0.5) / dst_size as f32) - 0.5;
            let ny = ((dy as f32 + 0.5) / dst_size as f32) - 0.5;
            let dist = (nx * nx + ny * ny).sqrt();
            let mask = if dist <= 0.30 {
                1.0
            } else if dist >= 0.49 {
                0.0
            } else {
                let t = (dist - 0.30) / (0.49 - 0.30);
                // Smoothstep falloff (1 -> 0)
                1.0 - t * t * (3.0 - 2.0 * t)
            };
            let eff_a = (av * mask).clamp(0.0, 1.0);
            let di = (dy * dst_size + dx) * 4;
            // BGRA8 premultiplied
            bgra[di] = (bv * eff_a).round().clamp(0.0, 255.0) as u8;
            bgra[di + 1] = (gv * eff_a).round().clamp(0.0, 255.0) as u8;
            bgra[di + 2] = (rv * eff_a).round().clamp(0.0, 255.0) as u8;
            bgra[di + 3] = (eff_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    PortraitImage {
        width: dst_size as u32,
        height: dst_size as u32,
        bgra_premul: bgra,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archetype_labels_cover_v149_classes() {
        assert_eq!(archetype_label(0), Some("守誓骑士"));
        assert_eq!(archetype_label(2), Some("勇者"));
        assert_eq!(archetype_label(3), Some("死瞳"));
        assert_eq!(archetype_label(4), Some("观星者"));
        assert_eq!(archetype_label(5), Some("预言家"));
        assert_eq!(archetype_label(6), Some("密使"));
        assert_eq!(archetype_label(7), Some("影刃"));
        assert_eq!(archetype_label(8), Some("愚者"));
        assert_eq!(archetype_label(9), None);
    }

    #[test]
    fn crop_box_premultiplies_swaps_rb_and_feathers_corners() {
        // 4x4 RGBA: solid (200, 100, 50, 128)
        let rgba = [200u8, 100, 50, 128].repeat(16);
        let out = crop_box_to_bgra_premul(&rgba, 4, 4, 0, 0, 4, 4, 8);
        assert_eq!(out.width, 8);
        assert_eq!(out.height, 8);
        // Center pixel (3,3) is fully inside feather radius (mask=1.0)
        let ci = (3 * 8 + 3) * 4;
        assert_eq!(&out.bgra_premul[ci..ci + 4], &[25, 50, 100, 128]);
        // Far corner (0,0) is outside circle radius (mask=0.0 -> transparent)
        assert_eq!(out.bgra_premul[3], 0);
    }
}
