//! 轻量本地配置持久化与热重载（`<插件目录>/combat_damage_meter.toml`），零额外依赖。

use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::core::PCWSTR;

/// 可实时切换的三套 DPS 面板 UI 风格（齿轮设置菜单 / `F11` 热键）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UiStyle {
    /// 法环原版雾面羽化风格（默认，呼应系统菜单与左上角细条）
    Vanilla,
    /// 半透明黑金细框风格
    Gilded,
    /// 复刻 `v1.6` 简洁紧凑经典风格
    Classic,
}

/// 削韧与异常积蓄量表的停靠位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GaugePosition {
    /// 跟随在锁定敌人身边的无底板裸浮动条（143Hz 平滑插值）
    Target,
    /// 停靠在右上角 DPS 面板正下方（旧版经典位置）
    Panel,
}

impl GaugePosition {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Target => "target",
            Self::Panel => "panel",
        }
    }

    pub(crate) fn from_str(raw: &str) -> Self {
        match raw.trim().trim_matches('"').trim_matches('\'').to_ascii_lowercase().as_str() {
            "panel" | "docked" | "corner" | "old" | "top_right" => Self::Panel,
            _ => Self::Target,
        }
    }
}

impl UiStyle {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Vanilla => Self::Gilded,
            Self::Gilded => Self::Classic,
            Self::Classic => Self::Vanilla,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Vanilla => "vanilla",
            Self::Gilded => "gilded",
            Self::Classic => "classic",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Vanilla => "法环原版",
            Self::Gilded => "黑金",
            Self::Classic => "经典",
        }
    }

    pub(crate) fn from_str(raw: &str) -> Self {
        match raw.trim().trim_matches('"').trim_matches('\'').to_ascii_lowercase().as_str() {
            "gilded" | "ornate" | "new" | "gold" => Self::Gilded,
            "classic" | "old" | "legacy" => Self::Classic,
            _ => Self::Vanilla,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OverlayConfig {
    pub visible: bool,
    pub compact: bool,
    pub show_target: bool,
    pub show_poise_bar: bool,
    pub show_status_bars: bool,
    pub show_immunity_hint: bool,
    pub show_sparkline: bool,
    pub show_ttk: bool,
    pub ui_style: UiStyle,
    pub gauge_pos: GaugePosition,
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
            show_poise_bar: true,
            show_status_bars: true,
            show_immunity_hint: false,
            show_sparkline: true,
            show_ttk: true,
            ui_style: UiStyle::Vanilla,
            gauge_pos: GaugePosition::Target,
            offset_x: 0,
            offset_y: 0,
            status_offset_x: 52,
            status_offset_y: 0,
            scale: 1.0,
            opacity: 1.0,
        }
    }
}

impl OverlayConfig {
    fn sanitize(&mut self) {
        self.offset_x = self.offset_x.clamp(-1600, 1600);
        self.offset_y = self.offset_y.clamp(-1000, 1000);
        self.status_offset_x = self.status_offset_x.clamp(-600, 600);
        self.status_offset_y = self.status_offset_y.clamp(-600, 600);
        self.scale = if self.scale.is_finite() {
            self.scale.clamp(0.60, 1.50)
        } else {
            1.0
        };
        self.opacity = if self.opacity.is_finite() {
            self.opacity.clamp(0.35, 1.0)
        } else {
            1.0
        };
    }

    pub(crate) fn parse_toml(raw: &str) -> Self {
        let mut cfg = Self::default();
        for line in raw.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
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
                "show_status_bars" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.show_status_bars = b;
                    }
                }
                "show_immunity_hint" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.show_immunity_hint = b;
                    }
                }
                "show_sparkline" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.show_sparkline = b;
                    }
                }
                "show_ttk" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.show_ttk = b;
                    }
                }
                "ui_style" => cfg.ui_style = UiStyle::from_str(val),
                "gauge_pos" => cfg.gauge_pos = GaugePosition::from_str(val),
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
            "# 弱点侦测 & 伤害统计 插件配置 (v2.4)\n\
             # ui_style 可选：vanilla（法环原版）| gilded（黑金）| classic（经典）\n\
             # gauge_pos 可选：target（锁敌旁浮动裸条）| panel（停靠右上角 DPS 面板下方）\n\
             # 热键：F8 显示/隐藏 | F9 紧凑/完整 | F10 锁敌削韧/异常条 | F11 切换UI风格 | Ctrl+Shift+C 复制战报\n\
             # 修改本文件后约 1 秒内自动热重载；也可在菜单中点击面板右上角齿轮直接调节或拖拽面板\n\
             visible = {}\n\
             compact = {}\n\
             show_target = {}\n\
             show_poise_bar = {}\n\
             show_status_bars = {}\n\
             show_immunity_hint = {}\n\
             show_sparkline = {}\n\
             show_ttk = {}\n\
             ui_style = \"{}\"\n\
             gauge_pos = \"{}\"\n\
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
            self.show_status_bars,
            self.show_immunity_hint,
            self.show_sparkline,
            self.show_ttk,
            self.ui_style.as_str(),
            self.gauge_pos.as_str(),
            self.offset_x,
            self.offset_y,
            self.status_offset_x,
            self.status_offset_y,
            self.scale,
            self.opacity
        )
    }
}

struct ConfigStore {
    cfg: OverlayConfig,
    last_mtime: Option<SystemTime>,
}

static CONFIG: OnceLock<Mutex<ConfigStore>> = OnceLock::new();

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

fn read_mtime(path: &PathBuf) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

fn load_from_disk() -> ConfigStore {
    let path = config_path();
    let mtime = read_mtime(&path);
    let cfg = match fs::read_to_string(&path) {
        Ok(raw) => OverlayConfig::parse_toml(&raw),
        Err(_) => OverlayConfig::default(),
    };
    ConfigStore {
        cfg,
        last_mtime: mtime,
    }
}

fn save_to_disk(cfg: &OverlayConfig) -> Option<SystemTime> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::write(&path, cfg.to_toml()).is_ok() {
        read_mtime(&path)
    } else {
        None
    }
}

fn config_store() -> &'static Mutex<ConfigStore> {
    CONFIG.get_or_init(|| Mutex::new(load_from_disk()))
}

pub(crate) fn get() -> OverlayConfig {
    config_store()
        .lock()
        .map(|s| s.cfg.clone())
        .unwrap_or_default()
}

pub(crate) fn mutate<F: FnOnce(&mut OverlayConfig)>(f: F) -> OverlayConfig {
    let next = config_store()
        .lock()
        .map(|mut s| {
            f(&mut s.cfg);
            s.cfg.sanitize();
            s.cfg.clone()
        })
        .unwrap_or_default();
    let new_mtime = save_to_disk(&next);
    if let Some(mt) = new_mtime
        && let Ok(mut s) = config_store().lock()
    {
        s.last_mtime = Some(mt);
    }
    next
}

/// 仅更新内存配置（用于拖拽过程中的实时 60Hz 跟手位移，松手后再调用 `save()` 落盘）。
pub(crate) fn update_transient<F: FnOnce(&mut OverlayConfig)>(f: F) -> OverlayConfig {
    config_store()
        .lock()
        .map(|mut s| {
            f(&mut s.cfg);
            s.cfg.sanitize();
            s.cfg.clone()
        })
        .unwrap_or_default()
}

pub(crate) fn save() {
    let cfg = get();
    let new_mtime = save_to_disk(&cfg);
    if let Some(mt) = new_mtime
        && let Ok(mut s) = config_store().lock()
    {
        s.last_mtime = Some(mt);
    }
}

/// 外部编辑 `combat_damage_meter.toml` 后自动热重载，返回新配置。
pub(crate) fn reload_if_changed() -> Option<OverlayConfig> {
    let path = config_path();
    let disk_mtime = read_mtime(&path)?;
    let mut store = config_store().lock().ok()?;
    if store.last_mtime == Some(disk_mtime) {
        return None;
    }
    let raw = fs::read_to_string(&path).ok()?;
    let parsed = OverlayConfig::parse_toml(&raw);
    store.last_mtime = Some(disk_mtime);
    if store.cfg == parsed {
        return None;
    }
    store.cfg = parsed.clone();
    Some(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_roundtrip_styles_and_clamp() {
        let raw = r#"
            # comment
            visible = false
            compact = true
            show_target = false
            show_poise_bar = false
            show_status_bars = false
            show_immunity_hint = true
            show_sparkline = false
            show_ttk = false
            ui_style = "gilded"
            gauge_pos = "panel"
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
        assert!(!parsed.show_poise_bar);
        assert!(!parsed.show_status_bars);
        assert!(parsed.show_immunity_hint);
        assert!(!parsed.show_sparkline);
        assert!(!parsed.show_ttk);
        assert_eq!(parsed.ui_style, UiStyle::Gilded);
        assert_eq!(parsed.gauge_pos, GaugePosition::Panel);
        assert_eq!(parsed.offset_x, 1600);
        assert_eq!(parsed.offset_y, -40);
        assert_eq!(parsed.status_offset_x, -80);
        assert_eq!(parsed.status_offset_y, 24);
        assert!((parsed.scale - 1.5).abs() < 0.001);
        assert!((parsed.opacity - 0.35).abs() < 0.001);

        let dumped = parsed.to_toml();
        assert!(dumped.contains("(v2.4)"));
        let reparsed = OverlayConfig::parse_toml(&dumped);
        assert_eq!(parsed, reparsed);
        assert_eq!(GaugePosition::from_str("panel"), GaugePosition::Panel);
        assert_eq!(GaugePosition::from_str("unknown"), GaugePosition::Target);

        assert_eq!(UiStyle::Vanilla.next(), UiStyle::Gilded);
        assert_eq!(UiStyle::Gilded.next(), UiStyle::Classic);
        assert_eq!(UiStyle::Classic.next(), UiStyle::Vanilla);
        assert_eq!(UiStyle::from_str("classic"), UiStyle::Classic);
        assert_eq!(UiStyle::from_str("unknown"), UiStyle::Vanilla);
    }
}
