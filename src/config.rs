//! 零依赖本地配置持久化（`plugins/combat_damage_meter.toml`）。
//! 支持热键实时切换与跨重启保留用户偏好（显隐、紧凑模式、锁敌异常条、韧性条、偏移、缩放、透明度）。

use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::core::PCWSTR;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OverlayConfig {
    pub visible: bool,
    pub compact: bool,
    pub show_target: bool,
    pub show_poise_bar: bool,
    pub offset_x: i32,
    pub offset_y: i32,
    pub status_offset_x: i32,
    pub status_offset_y: i32,
    pub scale: f32,
    pub opacity: f32,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            visible: true,
            compact: false,
            show_target: true,
            show_poise_bar: false,
            offset_x: 0,
            offset_y: 0,
            status_offset_x: 64,
            status_offset_y: 0,
            scale: 1.0,
            opacity: 1.0,
        }
    }
}

impl OverlayConfig {
    pub(crate) fn sanitize(&mut self) {
        self.offset_x = self.offset_x.clamp(-1600, 1600);
        self.offset_y = self.offset_y.clamp(-1000, 1000);
        self.status_offset_x = self.status_offset_x.clamp(-600, 600);
        self.status_offset_y = self.status_offset_y.clamp(-600, 600);
        if !self.scale.is_finite() {
            self.scale = 1.0;
        }
        self.scale = self.scale.clamp(0.7, 1.5);
        if !self.opacity.is_finite() {
            self.opacity = 1.0;
        }
        self.opacity = self.opacity.clamp(0.35, 1.0);
    }

    pub(crate) fn parse_toml(raw: &str) -> Self {
        let mut cfg = Self::default();
        for line in raw.lines() {
            let trimmed = line.split('#').next().unwrap_or("").trim();
            if trimmed.is_empty() || trimmed.starts_with('[') {
                continue;
            }
            let Some((k, v)) = trimmed.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "visible" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.visible = b;
                    }
                }
                "compact" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.compact = b;
                    }
                }
                "show_target" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.show_target = b;
                    }
                }
                "show_poise_bar" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.show_poise_bar = b;
                    }
                }
                "offset_x" => {
                    if let Ok(n) = val.parse::<i32>() {
                        cfg.offset_x = n;
                    }
                }
                "offset_y" => {
                    if let Ok(n) = val.parse::<i32>() {
                        cfg.offset_y = n;
                    }
                }
                "status_offset_x" => {
                    if let Ok(n) = val.parse::<i32>() {
                        cfg.status_offset_x = n;
                    }
                }
                "status_offset_y" => {
                    if let Ok(n) = val.parse::<i32>() {
                        cfg.status_offset_y = n;
                    }
                }
                "scale" => {
                    if let Ok(f) = val.parse::<f32>() {
                        cfg.scale = f;
                    }
                }
                "opacity" => {
                    if let Ok(f) = val.parse::<f32>() {
                        cfg.opacity = f;
                    }
                }
                _ => {}
            }
        }
        cfg.sanitize();
        cfg
    }

    pub(crate) fn to_toml(&self) -> String {
        format!(
            "# 弱点侦测 & 伤害统计 插件配置 (v2.0)\n\
             # 热键：F8 显示/隐藏 | F9 紧凑/完整模式 | F10 锁敌异常条 | Ctrl+Shift+C 复制战报\n\
             visible = {}\n\
             compact = {}\n\
             show_target = {}\n\
             show_poise_bar = {}\n\
             offset_x = {}\n\
             offset_y = {}\n\
             status_offset_x = {}\n\
             status_offset_y = {}\n\
             scale = {:.2}\n\
             opacity = {:.2}\n",
            self.visible,
            self.compact,
            self.show_target,
            self.show_poise_bar,
            self.offset_x,
            self.offset_y,
            self.status_offset_x,
            self.status_offset_y,
            self.scale,
            self.opacity
        )
    }
}

static CONFIG: OnceLock<Mutex<OverlayConfig>> = OnceLock::new();

fn config_path() -> PathBuf {
    let mut hmod = windows::Win32::Foundation::HMODULE::default();
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(config_path as *const () as *const u16),
            &mut hmod,
        )
    };
    if ok.is_ok() && !hmod.0.is_null() {
        let mut buf = vec![0u16; 512];
        let len = unsafe { GetModuleFileNameW(Some(hmod), &mut buf) } as usize;
        if len > 0 && len < buf.len() {
            let dll_path = PathBuf::from(OsString::from_wide(&buf[..len]));
            if let Some(dir) = dll_path.parent() {
                return dir.join("combat_damage_meter.toml");
            }
        }
    }
    PathBuf::from("plugins").join("combat_damage_meter.toml")
}

fn load_from_disk() -> OverlayConfig {
    let path = config_path();
    match fs::read_to_string(&path) {
        Ok(raw) => OverlayConfig::parse_toml(&raw),
        Err(_) => OverlayConfig::default(),
    }
}

fn save_to_disk(cfg: &OverlayConfig) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, cfg.to_toml());
}

fn config_store() -> &'static Mutex<OverlayConfig> {
    CONFIG.get_or_init(|| Mutex::new(load_from_disk()))
}

pub(crate) fn get() -> OverlayConfig {
    config_store()
        .lock()
        .map(|c| c.clone())
        .unwrap_or_default()
}

pub(crate) fn mutate<F: FnOnce(&mut OverlayConfig)>(f: F) -> OverlayConfig {
    let next = config_store()
        .lock()
        .map(|mut c| {
            f(&mut c);
            c.sanitize();
            c.clone()
        })
        .unwrap_or_default();
    save_to_disk(&next);
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_roundtrip_and_clamp() {
        let raw = r#"
            # comment
            visible = false
            compact = true
            show_target = false
            show_poise_bar = true
            show_sparkline = true
            offset_x = 9999
            offset_y = -40
            status_offset_x = -80
            status_offset_y = 24
            scale = 2.5
            opacity = 0.1
        "#;
        let parsed = OverlayConfig::parse_toml(raw);
        assert!(!parsed.visible);
        assert!(parsed.compact);
        assert!(!parsed.show_target);
        assert!(parsed.show_poise_bar);
        assert_eq!(parsed.offset_x, 1600);
        assert_eq!(parsed.offset_y, -40);
        assert_eq!(parsed.status_offset_x, -80);
        assert_eq!(parsed.status_offset_y, 24);
        assert!((parsed.scale - 1.5).abs() < 0.001);
        assert!((parsed.opacity - 0.35).abs() < 0.001);

        let dumped = parsed.to_toml();
        let reparsed = OverlayConfig::parse_toml(&dumped);
        assert_eq!(parsed, reparsed);
    }
}
