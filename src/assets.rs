//! 运行时字体路径定位器：直接复用当前爬塔目录 `scene-assets/fonts/` 的衬线字体，零 DLL 体积膨胀。

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::core::PCWSTR;

/// 已定位的游戏字体文件路径集合。
#[derive(Debug, Clone, Default)]
pub(crate) struct FontPaths {
    pub title_serif: Option<PathBuf>,
    pub body_serif: Option<PathBuf>,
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
    candidates
        .into_iter()
        .find(|p| p.join("fonts").join("TowerSerif-Regular.otf").is_file())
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
