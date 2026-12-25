//! 纯客户端三窗口透明置顶 Direct2D / DirectWrite 渲染器（零 DX12 Hook 冲突、完全鼠标穿透）。
//!
//! - 窗口 1（`ErdtreeCombatHudOverlay`）：右上角与爬塔原生计时卡同宽（`336*s`）紧贴正下方，
//!   支持通过右上角齿轮设置菜单或 `F11` 热键即时切换 3 套半透明 UI：
//!   1. **法环原版 (`vanilla`)**：四周羽化暗橄榄雾面 + 原版选中高亮带 + 黄铜端帽细条（无头像全宽排版）
//!   2. **黑金 (`gilded`)**：半透明黑曜石细金框 + 四角卷花 + 发光渐变占比条（无头像全宽排版）
//!   3. **经典 (`classic`)**：简洁紧凑双栏总伤/秒伤/承伤卡片
//! - 窗口 2（`ErdtreeStatusBarsOverlay`）：削韧（含掉韧残影白条）与异常积蓄条，
//!   默认在锁敌旁以无背景裸条 143Hz 丝滑跟随；也可在设置浮层一键切回「右上角」停靠在 DPS 面板正下方。
//! - 窗口 3（`ErdtreeSettingsOverlay`）：仅在菜单鼠标指针可见且点击齿轮后弹出的可交互设置浮层，
//!   关闭菜单自动隐藏，全程保留 `WS_EX_TRANSPARENT` 零拦截战斗操作。

use std::collections::HashMap;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1LinearGradientBrush,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory5, IDWriteFontCollection,
    IDWriteFontCollection1, IDWriteFontFallback, IDWriteTextFormat, IDWriteTextFormat1,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    ClientToScreen, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_F8, VK_F9, VK_F10, VK_F11, VK_LBUTTON, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows,
    GWL_EXSTYLE, GetClassNameW, GetClientRect, GetCursorInfo, GetCursorPos, GetForegroundWindow,
    GetWindowLongW, GetWindowThreadProcessId, HTTRANSPARENT, HWND_TOPMOST, IsIconic, IsWindow,
    IsWindowVisible, MA_NOACTIVATE, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_MOUSEACTIVATE,
    WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, w};
use windows_numerics::Vector2;

use crate::assets::{self, FontPaths};
use crate::config::{GaugePosition, OverlayConfig, UiStyle};
use crate::smoother::{
    AnchorPacket, AnchorSmoother, BarAnimator, FramePacer, STATUS_TRACKING_ACTIVE,
    active_viewport_rect, rects_overlap, signal_anchor_event,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlayerHudRow {
    pub name: String,
    pub archetype: Option<u8>,
    pub is_local: bool,
    pub is_mvp: bool,
    pub level: Option<u32>,
    pub ping_ms: Option<u32>,
    pub damage: u64,
    pub taken_damage: u64,
    pub deaths: u32,
    pub dps: u64,
    pub share_pct: u8,
    pub color_idx: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MvpHudInfo {
    pub name: String,
    pub title: String,
    pub summary: String,
    pub sub_award: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StatusGaugeHud {
    pub label: String,
    pub kind: u8, // 0=出血, 1=冻伤, 2=腐败, 3=中毒, 4=催眠, 5=发狂, 6=咒死
    pub buildup: i32,
    pub max: i32,
    pub procs: u8,
    pub just_procced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetHudInfo {
    pub is_locked: bool,
    pub poise_cur_tenths: u32,
    pub poise_max_tenths: u32,
    pub poise_recover_tenths: u16,
    pub poise_broken: bool,
    pub status_gauges: Vec<StatusGaugeHud>,
    pub immune_labels: Vec<&'static str>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HudSnapshot {
    pub visible: bool,
    pub in_combat: bool,
    pub player_count: u8,
    pub player_damage: u64,
    pub total_enemy_damage: u64,
    pub other_enemy_damage: u64,
    pub dps: u64,
    pub recent_dps: u64,
    pub peak_dps: u64,
    pub dps_history: Vec<u32>,
    pub boss_hp: i32,
    pub boss_max_hp: i32,
    pub ttk_secs: Option<u32>,
    pub max_hit: u64,
    pub new_max_hit_highlight: bool,
    pub dodges: u32,
    pub taken_damage: u64,
    pub run_player_damage: u64,
    pub duration_ms: u64,
    pub party_rows: Vec<PlayerHudRow>,
    pub mvp: Option<MvpHudInfo>,
    pub target: Option<TargetHudInfo>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct TargetScreenAnchor {
    pub valid: bool,
    pub selector: u32,
    /// Normalized viewport position in `[0..1]` (`0.5, 0.5` = active viewport center).
    pub norm_x: f32,
    pub norm_y: f32,
    /// Rendered camera aspect ratio (e.g. `1.778` for 16:9 inside a 16:10 window).
    pub cam_aspect: f32,
}

static HUD_STATE: OnceLock<Mutex<HudSnapshot>> = OnceLock::new();
static TARGET_ANCHOR: OnceLock<Mutex<AnchorPacket>> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);

fn hud_state() -> &'static Mutex<HudSnapshot> {
    HUD_STATE.get_or_init(|| Mutex::new(HudSnapshot::default()))
}

fn target_anchor_state() -> &'static Mutex<AnchorPacket> {
    TARGET_ANCHOR.get_or_init(|| Mutex::new(AnchorPacket::default()))
}

pub(crate) fn update(snapshot: HudSnapshot) {
    if let Ok(mut slot) = hud_state().lock()
        && *slot != snapshot
    {
        *slot = snapshot;
    }
}

pub(crate) fn update_target_anchor(anchor: TargetScreenAnchor) {
    let should_signal = if let Ok(mut slot) = target_anchor_state().lock() {
        slot.anchor = anchor;
        slot.seq = slot.seq.wrapping_add(1);
        slot.sampled_at = Instant::now();
        anchor.valid
    } else {
        false
    };
    if should_signal {
        signal_anchor_event();
    }
}

pub(crate) fn start() {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = thread::Builder::new()
        .name("tower-combat-hud".into())
        .spawn(|| {
            let _ = catch_unwind(AssertUnwindSafe(run_loop));
        });
}

#[inline]
fn pt(x: f32, y: f32) -> Vector2 {
    Vector2::new(x, y)
}

#[inline]
fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: a.clamp(0.0, 1.0),
    }
}

#[inline]
fn rgba_key(color: D2D1_COLOR_F) -> u32 {
    let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (color.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

/// 黑金头像风格配色（半透明精致金/红/蓝/绿/紫）。
fn gilded_palette(color_idx: u8) -> ((u8, u8, u8), (u8, u8, u8), (u8, u8, u8)) {
    match color_idx {
        0 => ((148, 108, 36), (255, 224, 128), (236, 198, 104)),
        1 => ((128, 30, 26), (222, 74, 62), (218, 86, 74)),
        2 => ((28, 76, 134), (82, 166, 242), (96, 174, 240)),
        3 => ((34, 106, 68), (108, 212, 146), (118, 210, 150)),
        4 => ((92, 54, 138), (192, 142, 240), (186, 142, 232)),
        _ => ((74, 68, 58), (164, 152, 132), (168, 156, 136)),
    }
}

/// 法环原版风格低饱和高级配色（直接取自原版血条/专注条/精力条色调）。
fn vanilla_palette(color_idx: u8) -> ((u8, u8, u8), (u8, u8, u8), (u8, u8, u8)) {
    match color_idx {
        0 => ((126, 102, 50), (206, 178, 114), (218, 196, 140)), // 褪色古金
        1 => ((98, 30, 28), (168, 62, 56), (194, 92, 84)),     // 原版绯红（血条）
        2 => ((34, 68, 98), (76, 126, 168), (114, 158, 194)),   // 原版辉石蓝（专注条）
        3 => ((42, 80, 50), (88, 138, 94), (124, 168, 128)),    // 原版苔绿（精力条）
        4 => ((74, 54, 96), (132, 104, 164), (162, 136, 190)),  // 暮灰紫
        _ => ((72, 68, 58), (138, 130, 112), (156, 148, 132)),  // 骨灰/异常
    }
}

fn status_palette(kind: u8) -> ((u8, u8, u8), (u8, u8, u8)) {
    match kind {
        0 => ((142, 34, 34), (242, 98, 92)),    // 出血
        1 => ((38, 118, 168), (138, 222, 255)), // 冻伤
        2 => ((138, 44, 72), (234, 122, 154)),  // 腐败
        3 => ((58, 118, 44), (150, 226, 122)),  // 中毒
        4 => ((96, 66, 156), (196, 162, 248)),  // 催眠
        5 => ((172, 98, 22), (255, 194, 86)),   // 发狂
        6 => ((92, 82, 58), (198, 184, 148)),   // 咒死
        _ => ((118, 104, 78), (222, 206, 172)),
    }
}

fn ping_color(ms: u32) -> (u8, u8, u8) {
    if ms < 60 {
        (132, 198, 136)
    } else if ms <= 120 {
        (220, 186, 108)
    } else {
        (214, 108, 98)
    }
}

fn format_thousands(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_compact(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn format_clock_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let secs = total_secs % 60;
    let mins = total_secs / 60;
    format!("{mins:02}:{secs:02}")
}

fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..len.min(buf.len())])
}

fn game_window(exclude_a: HWND, exclude_b: HWND) -> Option<HWND> {
    struct Search {
        exclude_a: usize,
        exclude_b: usize,
        best_area: i64,
        best_hwnd: HWND,
    }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
        let state = unsafe { &mut *(param.0 as *mut Search) };
        let raw = hwnd.0 as usize;
        if raw == state.exclude_a || raw == state.exclude_b {
            return TRUE;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == std::process::id()
            && unsafe { IsWindowVisible(hwnd) }.as_bool()
            && !unsafe { IsIconic(hwnd) }.as_bool()
        {
            let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if (ex & (WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0)) != 0 {
                return TRUE;
            }
            let mut rect = RECT::default();
            if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
                let area = i64::from(rect.right) * i64::from(rect.bottom);
                if area > state.best_area {
                    state.best_area = area;
                    state.best_hwnd = hwnd;
                }
            }
        }
        TRUE
    }
    const TRUE: BOOL = BOOL(1);
    let mut search = Search {
        exclude_a: exclude_a.0 as usize,
        exclude_b: exclude_b.0 as usize,
        best_area: 0,
        best_hwnd: HWND::default(),
    };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut _ as isize));
    }
    (search.best_area > 0).then_some(search.best_hwnd)
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn is_cursor_visible() -> bool {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetCursorInfo(&mut info).is_ok() && (info.flags.0 & CURSOR_SHOWING.0) != 0 }
}

fn get_cursor_screen_pos() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    if unsafe { GetCursorPos(&mut p) }.is_err() {
        return None;
    }
    Some((p.x, p.y))
}

fn cursor_in_rect(r: (i32, i32, i32, i32)) -> bool {
    get_cursor_screen_pos()
        .is_some_and(|(px, py)| px >= r.0 && px <= r.0 + r.2 && py >= r.1 && py <= r.1 + r.3)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SettingsAction {
    Close,
    SetStyle(UiStyle),
    SetGaugePos(GaugePosition),
    ToggleCompact,
    TogglePoise,
    ToggleStatus,
    ToggleImmunity,
    ToggleSparkline,
    ToggleTtk,
    ScaleStep(f32),
    OpacityStep(f32),
    ResetPos,
    CopyReport,
}

#[derive(Debug, Clone, Copy)]
struct SettingsHitbox {
    rect: (f32, f32, f32, f32),
    action: SettingsAction,
}

struct CachedSurface {
    mem_dc: HDC,
    hbitmap: HBITMAP,
    old_obj: HGDIOBJ,
    w: i32,
    h: i32,
}

impl Drop for CachedSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(self.hbitmap.into());
            let _ = DeleteDC(self.mem_dc);
        }
    }
}

#[derive(Clone)]
struct CachedFormats {
    scale_key: i32,
    title: IDWriteTextFormat,
    mvp: IDWriteTextFormat,
    mvp_right: IDWriteTextFormat,
    name: IDWriteTextFormat,
    meta: IDWriteTextFormat,
    dps_val: IDWriteTextFormat,
    dps_unit: IDWriteTextFormat,
    share_pct: IDWriteTextFormat,
    footer_left: IDWriteTextFormat,
    footer_right: IDWriteTextFormat,
    classic_lbl: IDWriteTextFormat,
    classic_lbl_r: IDWriteTextFormat,
    classic_big_l: IDWriteTextFormat,
    classic_big_r: IDWriteTextFormat,
    classic_row_l: IDWriteTextFormat,
    classic_row_r: IDWriteTextFormat,
    status_lbl: IDWriteTextFormat,
    status_val: IDWriteTextFormat,
}

struct CachedBarBrush {
    key: (u8, bool, i32), // (color_idx, is_vanilla, quantized_width)
    brush: ID2D1LinearGradientBrush,
}

struct LoadedFonts {
    title_collection: Option<IDWriteFontCollection>,
    title_family: String,
    body_collection: Option<IDWriteFontCollection>,
    body_family: String,
    sys_fallback: Option<IDWriteFontFallback>,
}

fn load_single_font_collection(
    dwrite: &IDWriteFactory,
    path: &Path,
) -> Option<IDWriteFontCollection> {
    let factory5: IDWriteFactory5 = dwrite.cast().ok()?;
    let builder = unsafe { factory5.CreateFontSetBuilder().ok()? };
    let path_h = HSTRING::from(path.as_os_str());
    let file = unsafe { dwrite.CreateFontFileReference(&path_h, None).ok()? };
    unsafe { builder.AddFontFile(&file).ok()? };
    let set = unsafe { builder.CreateFontSet().ok()? };
    let col1: IDWriteFontCollection1 =
        unsafe { factory5.CreateFontCollectionFromFontSet(&set).ok()? };
    col1.cast().ok()
}

fn init_fonts(dwrite: &IDWriteFactory, paths: &FontPaths) -> LoadedFonts {
    let sys_fallback = dwrite
        .cast::<windows::Win32::Graphics::DirectWrite::IDWriteFactory2>()
        .ok()
        .and_then(|f2| unsafe { f2.GetSystemFontFallback().ok() });

    let title_collection = paths
        .title_serif
        .as_deref()
        .and_then(|p| load_single_font_collection(dwrite, p));
    let title_family = if title_collection.is_some() {
        "Tower Title Serif".to_string()
    } else {
        "Palatino Linotype".to_string()
    };

    let body_collection = paths
        .body_serif
        .as_deref()
        .and_then(|p| load_single_font_collection(dwrite, p));
    let body_family = if body_collection.is_some() {
        "Tower Serif".to_string()
    } else {
        "Microsoft YaHei UI".to_string()
    };

    LoadedFonts {
        title_collection,
        title_family,
        body_collection,
        body_family,
        sys_fallback,
    }
}

struct Renderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    dc_rt: ID2D1DCRenderTarget,
    fonts: LoadedFonts,
    formats: Option<CachedFormats>,
    dps_surface: Option<CachedSurface>,
    status_surface: Option<CachedSurface>,
    settings_surface: Option<CachedSurface>,
    solid_brushes: HashMap<u32, ID2D1SolidColorBrush>,
    bar_brushes: Vec<CachedBarBrush>,
}

impl Renderer {
    fn new(font_paths: &FontPaths) -> windows::core::Result<Self> {
        let d2d: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let fonts = init_fonts(&dwrite, font_paths);
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: Default::default(),
        };
        let dc_rt = unsafe { d2d.CreateDCRenderTarget(&rt_props)? };
        Ok(Self {
            d2d,
            dwrite,
            dc_rt,
            fonts,
            formats: None,
            dps_surface: None,
            status_surface: None,
            settings_surface: None,
            solid_brushes: HashMap::with_capacity(48),
            bar_brushes: Vec::with_capacity(16),
        })
    }

    fn ensure_surface_slot(slot: &mut Option<CachedSurface>, w: i32, h: i32) -> windows::core::Result<HDC> {
        let reuse = slot.as_ref().is_some_and(|s| s.w == w && s.h == h);
        if !reuse {
            *slot = None;
            let mem_dc: HDC = unsafe { CreateCompatibleDC(None) };
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbitmap = match unsafe {
                CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            } {
                Ok(bmp) => bmp,
                Err(e) => {
                    unsafe {
                        let _ = DeleteDC(mem_dc);
                    }
                    return Err(e);
                }
            };
            let old_obj = unsafe { SelectObject(mem_dc, hbitmap.into()) };
            *slot = Some(CachedSurface {
                mem_dc,
                hbitmap,
                old_obj,
                w,
                h,
            });
        }
        Ok(slot.as_ref().unwrap().mem_dc)
    }

    fn get_formats(&mut self, s: f32) -> windows::core::Result<CachedFormats> {
        let scale_key = (s * 100.0).round() as i32;
        if let Some(cached) = &self.formats
            && cached.scale_key == scale_key
        {
            return Ok(cached.clone());
        }
        let next = CachedFormats {
            scale_key,
            title: self.make_format(true, 16.0 * s, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            mvp: self.make_format(false, 11.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            mvp_right: self.make_format(false, 10.5 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            name: self.make_format(false, 13.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            meta: self.make_format(false, 9.8 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            dps_val: self.make_format(true, 16.5 * s, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            dps_unit: self.make_format(false, 9.5 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            share_pct: self.make_format(false, 11.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            footer_left: self.make_format(false, 11.0 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            footer_right: self.make_format(false, 11.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            classic_lbl: self.make_format(false, 12.0 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            classic_lbl_r: self.make_format(false, 12.0 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            classic_big_l: self.make_format(false, 19.5 * s, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            classic_big_r: self.make_format(false, 19.5 * s, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            classic_row_l: self.make_format(false, 12.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, true)?,
            classic_row_r: self.make_format(false, 11.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            status_lbl: self.make_format(false, 11.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            status_val: self.make_format(false, 10.5 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        };
        self.formats = Some(next.clone());
        Ok(next)
    }

    fn make_format(
        &self,
        is_title: bool,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        align: DWRITE_TEXT_ALIGNMENT,
        valign: DWRITE_PARAGRAPH_ALIGNMENT,
        ellipsis: bool,
    ) -> windows::core::Result<IDWriteTextFormat> {
        let (family, col) = if is_title {
            (
                self.fonts.title_family.as_str(),
                self.fonts.title_collection.as_ref(),
            )
        } else {
            (
                self.fonts.body_family.as_str(),
                self.fonts.body_collection.as_ref(),
            )
        };
        let family_h = HSTRING::from(family);
        let fmt = unsafe {
            self.dwrite.CreateTextFormat(
                PCWSTR(family_h.as_ptr()),
                col,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size.max(8.0),
                w!("zh-cn"),
            )?
        };
        unsafe {
            fmt.SetTextAlignment(align)?;
            fmt.SetParagraphAlignment(valign)?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            if let Some(fb) = &self.fonts.sys_fallback
                && let Ok(fmt1) = fmt.cast::<IDWriteTextFormat1>()
            {
                let _ = fmt1.SetFontFallback(fb);
            }
            if ellipsis {
                let sign = self.dwrite.CreateEllipsisTrimmingSign(&fmt)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                fmt.SetTrimming(&trimming, Some(&sign))?;
            }
        }
        Ok(fmt)
    }

    fn layout(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        max_w: f32,
        max_h: f32,
    ) -> windows::core::Result<(IDWriteTextLayout, f32)> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let layout = unsafe {
            self.dwrite
                .CreateTextLayout(&wide, fmt, max_w.max(1.0), max_h.max(1.0))?
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe { layout.GetMetrics(&mut metrics)? };
        Ok((layout, metrics.widthIncludingTrailingWhitespace))
    }

    fn brush(&mut self, color: D2D1_COLOR_F) -> windows::core::Result<ID2D1SolidColorBrush> {
        let key = rgba_key(color);
        if let Some(b) = self.solid_brushes.get(&key) {
            return Ok(b.clone());
        }
        if self.solid_brushes.len() > 160 {
            self.solid_brushes.clear();
        }
        let created = unsafe { self.dc_rt.CreateSolidColorBrush(&color, None)? };
        self.solid_brushes.insert(key, created.clone());
        Ok(created)
    }

    fn make_horiz_gradient(
        &self,
        x0: f32,
        x1: f32,
        stops: &[D2D1_GRADIENT_STOP],
    ) -> windows::core::Result<ID2D1LinearGradientBrush> {
        let col = unsafe {
            self.dc_rt
                .CreateGradientStopCollection(stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
        };
        unsafe {
            self.dc_rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt(x0, 0.0),
                    endPoint: pt(x1, 0.0),
                },
                None,
                &col,
            )
        }
    }

    fn make_vert_gradient(
        &self,
        y0: f32,
        y1: f32,
        stops: &[D2D1_GRADIENT_STOP],
    ) -> windows::core::Result<ID2D1LinearGradientBrush> {
        let col = unsafe {
            self.dc_rt
                .CreateGradientStopCollection(stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
        };
        unsafe {
            self.dc_rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt(0.0, y0),
                    endPoint: pt(0.0, y1),
                },
                None,
                &col,
            )
        }
    }

    fn get_bar_gradient(
        &mut self,
        color_idx: u8,
        is_vanilla: bool,
        bar_x: f32,
        bar_fill_w: f32,
    ) -> windows::core::Result<ID2D1LinearGradientBrush> {
        let q_w = (bar_fill_w.round() as i32).max(1);
        let key = (color_idx, is_vanilla, q_w);
        if let Some(entry) = self.bar_brushes.iter().find(|e| e.key == key) {
            unsafe {
                entry.brush.SetStartPoint(pt(bar_x, 0.0));
                entry.brush.SetEndPoint(pt(bar_x + bar_fill_w.max(1.0), 0.0));
            }
            return Ok(entry.brush.clone());
        }
        let (dark, bright, _) = if is_vanilla {
            vanilla_palette(color_idx)
        } else {
            gilded_palette(color_idx)
        };
        let mid = (
            ((u16::from(dark.0) + u16::from(bright.0)) / 2) as u8,
            ((u16::from(dark.1) + u16::from(bright.1)) / 2) as u8,
            ((u16::from(dark.2) + u16::from(bright.2)) / 2) as u8,
        );
        let alpha_end = if is_vanilla { 0.94 } else { 0.96 };
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(dark.0, dark.1, dark.2, 0.88),
            },
            D2D1_GRADIENT_STOP {
                position: 0.65,
                color: rgba(mid.0, mid.1, mid.2, alpha_end),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(bright.0, bright.1, bright.2, alpha_end),
            },
        ];
        let brush = self.make_horiz_gradient(bar_x, bar_x + bar_fill_w.max(1.0), &stops)?;
        if self.bar_brushes.len() > 64 {
            self.bar_brushes.clear();
        }
        self.bar_brushes.push(CachedBarBrush {
            key,
            brush: brush.clone(),
        });
        Ok(brush)
    }

    fn draw_text(
        &self,
        layout: &IDWriteTextLayout,
        x: f32,
        y: f32,
        fg: &ID2D1Brush,
        shadow: &ID2D1Brush,
        s: f32,
    ) {
        unsafe {
            self.dc_rt.DrawTextLayout(
                pt(x + 0.9 * s, y + 1.0 * s),
                layout,
                shadow,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
            self.dc_rt
                .DrawTextLayout(pt(x, y), layout, fg, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }

    fn draw_outlined_text(
        &self,
        layout: &IDWriteTextLayout,
        x: f32,
        y: f32,
        fg: &ID2D1Brush,
        outline: &ID2D1Brush,
        s: f32,
    ) {
        let d = (0.75 * s).max(0.65);
        unsafe {
            for (ox, oy) in [(-d, 0.0), (d, 0.0), (0.0, -d), (0.0, d), (0.9 * s, 1.0 * s)] {
                self.dc_rt.DrawTextLayout(
                    pt(x + ox, y + oy),
                    layout,
                    outline,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
            self.dc_rt
                .DrawTextLayout(pt(x, y), layout, fg, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }

    fn draw_diamond(
        &self,
        cx: f32,
        cy: f32,
        rad: f32,
        brush: &ID2D1Brush,
        filled: bool,
        stroke_w: f32,
    ) -> windows::core::Result<()> {
        let geom = unsafe { self.d2d.CreatePathGeometry()? };
        let sink = unsafe { geom.Open()? };
        let pts = [pt(cx + rad, cy), pt(cx, cy + rad), pt(cx - rad, cy)];
        unsafe {
            sink.BeginFigure(pt(cx, cy - rad), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&pts);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            if filled {
                self.dc_rt.FillGeometry(&geom, brush, None);
            } else {
                self.dc_rt.DrawGeometry(&geom, brush, stroke_w, None);
            }
        }
        Ok(())
    }

    fn draw_gear_icon(&mut self, cx: f32, cy: f32, r: f32, s: f32, color: D2D1_COLOR_F) -> windows::core::Result<()> {
        let b = self.brush(color)?;
        unsafe {
            self.dc_rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: pt(cx, cy),
                    radiusX: r * 0.56,
                    radiusY: r * 0.56,
                },
                &b,
                (1.1 * s).max(0.85),
                None,
            );
            for i in 0..8 {
                let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (sn, cs) = ang.sin_cos();
                self.dc_rt.DrawLine(
                    pt(cx + cs * r * 0.72, cy + sn * r * 0.72),
                    pt(cx + cs * r, cy + sn * r),
                    &b,
                    (1.1 * s).max(0.85),
                    None,
                );
            }
        }
        Ok(())
    }

    fn draw_elden_ring_emblem(&mut self, cx: f32, cy: f32, r: f32, s: f32, muted: bool) -> windows::core::Result<()> {
        let glow_alpha = if muted { 0.12 } else { 0.22 };
        let glow_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(218, 186, 108, glow_alpha),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(218, 186, 108, 0.0),
            },
        ];
        let glow_col = unsafe {
            self.dc_rt
                .CreateGradientStopCollection(&glow_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
        };
        let glow = unsafe {
            self.dc_rt.CreateRadialGradientBrush(
                &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: pt(cx, cy),
                    gradientOriginOffset: pt(0.0, 0.0),
                    radiusX: r * 1.4,
                    radiusY: r * 1.4,
                },
                None,
                &glow_col,
            )?
        };
        unsafe {
            self.dc_rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: pt(cx, cy),
                    radiusX: r * 1.4,
                    radiusY: r * 1.4,
                },
                &glow,
            );
        }
        let b_gold = if muted {
            self.brush(rgba(196, 178, 132, 0.85))?
        } else {
            self.brush(rgba(232, 196, 112, 0.94))?
        };
        let b_dim = if muted {
            self.brush(rgba(162, 148, 112, 0.56))?
        } else {
            self.brush(rgba(198, 160, 82, 0.68))?
        };
        let sw = (1.05 * s).max(0.85);
        unsafe {
            let rr = r * 0.44;
            for (dx, dy) in [(0.0, -r * 0.22), (-r * 0.26, r * 0.20), (r * 0.26, r * 0.20)] {
                self.dc_rt.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: pt(cx + dx, cy + dy),
                        radiusX: rr,
                        radiusY: rr,
                    },
                    &b_gold,
                    sw,
                    None,
                );
            }
            self.dc_rt
                .DrawLine(pt(cx, cy - r * 0.95), pt(cx, cy + r * 0.84), &b_gold, sw, None);
            self.dc_rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: pt(cx, cy - r * 0.60),
                    radiusX: r * 0.55,
                    radiusY: r * 0.16,
                },
                &b_dim,
                sw * 0.8,
                None,
            );
            self.dc_rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: pt(cx, cy + r * 0.04),
                    radiusX: r * 0.86,
                    radiusY: r * 0.86,
                },
                &b_dim,
                sw * 0.6,
                None,
            );
        }
        Ok(())
    }

    /// 进度条（`is_vanilla = true` 为法环原版超细黄铜端帽条；`false` 为黑金发光渐变条）。
    #[allow(clippy::too_many_arguments)]
    fn draw_stat_bar(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        frac: f32,
        color_idx: u8,
        is_vanilla: bool,
        s: f32,
    ) -> windows::core::Result<()> {
        let track_fill = self.brush(rgba(8, 8, 6, if is_vanilla { 0.68 } else { 0.72 }))?;
        let track_border = if is_vanilla {
            self.brush(rgba(164, 152, 122, 0.48))?
        } else {
            self.brush(rgba(154, 126, 76, 0.56))?
        };
        let cap_brush = if is_vanilla {
            self.brush(rgba(196, 178, 134, 0.72))?
        } else {
            self.brush(rgba(192, 160, 96, 0.68))?
        };
        let track_rect = D2D_RECT_F {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        unsafe {
            self.dc_rt.FillRectangle(&track_rect, &track_fill);
        }
        let f = frac.clamp(0.0, 1.0);
        if f > 0.002 {
            let inset = (0.9 * s).max(0.6);
            let fill_w = (w - inset * 2.0).max(1.0) * f;
            let fx = x + inset;
            let fy = y + inset;
            let fh = (h - inset * 2.0).max(1.0);
            let grad = self.get_bar_gradient(color_idx, is_vanilla, fx, fill_w)?;
            let fill_rect = D2D_RECT_F {
                left: fx,
                top: fy,
                right: fx + fill_w,
                bottom: fy + fh,
            };
            unsafe {
                self.dc_rt.FillRectangle(&fill_rect, &grad);
                // 轻微顶部反光线（原版血条质感）
                let sheen = self.brush(rgba(255, 250, 232, if is_vanilla { 0.22 } else { 0.28 }))?;
                self.dc_rt.FillRectangle(
                    &D2D_RECT_F {
                        left: fx,
                        top: fy,
                        right: fx + fill_w,
                        bottom: fy + (fh * 0.42).max(0.8),
                    },
                    &sheen,
                );
            }
            if !is_vanilla {
                let (_, bright, _) = gilded_palette(color_idx);
                let tip = self.brush(rgba(bright.0, bright.1, bright.2, 0.92))?;
                unsafe {
                    self.dc_rt.FillRectangle(
                        &D2D_RECT_F {
                            left: (fx + fill_w - 1.8 * s).max(fx),
                            top: fy,
                            right: fx + fill_w,
                            bottom: fy + fh,
                        },
                        &tip,
                    );
                }
            }
        }
        unsafe {
            self.dc_rt
                .DrawRectangle(&track_rect, &track_border, (0.75 * s).max(0.65), None);
            // 原版精致两端黄铜端帽
            let cap_h = h + if is_vanilla { 2.8 * s } else { 1.6 * s };
            let cap_top = y - (cap_h - h) * 0.5;
            self.dc_rt.FillRectangle(
                &D2D_RECT_F {
                    left: x - 0.8 * s,
                    top: cap_top,
                    right: x + 0.9 * s,
                    bottom: cap_top + cap_h,
                },
                &cap_brush,
            );
            self.dc_rt.FillRectangle(
                &D2D_RECT_F {
                    left: x + w - 0.9 * s,
                    top: cap_top,
                    right: x + w + 0.8 * s,
                    bottom: cap_top + cap_h,
                },
                &cap_brush,
            );
            if is_vanilla {
                // 左端小三角尖饰（呼应法环原版血条左饰）
                let left_tick = self.brush(rgba(196, 178, 134, 0.62))?;
                self.dc_rt.DrawLine(
                    pt(x - 2.6 * s, y + h * 0.5),
                    pt(x - 0.6 * s, y + h * 0.5),
                    &left_tick,
                    (1.0 * s).max(0.8),
                    None,
                );
            }
        }
        Ok(())
    }

    /// 渲染右上角 DPS 面板（返回齿轮设置按钮在窗口内的局部矩形 `(x, y, w, h)`）。
    #[allow(clippy::too_many_arguments)]
    fn render_dps_card(
        &mut self,
        hwnd: HWND,
        snap: &HudSnapshot,
        cfg: &OverlayConfig,
        dst_x: i32,
        dst_y: i32,
        width: i32,
        s: f32,
        gear_hovered: bool,
        settings_open: bool,
    ) -> windows::core::Result<(f32, f32, f32, f32)> {
        match cfg.ui_style {
            UiStyle::Vanilla => {
                self.render_dps_modern(hwnd, snap, cfg, dst_x, dst_y, width, s, true, gear_hovered, settings_open)
            }
            UiStyle::Gilded => {
                self.render_dps_modern(hwnd, snap, cfg, dst_x, dst_y, width, s, false, gear_hovered, settings_open)
            }
            UiStyle::Classic => {
                self.render_dps_classic(hwnd, snap, cfg, dst_x, dst_y, width, s, gear_hovered, settings_open)
            }
        }
    }

    fn draw_sparkline(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        history: &[u32],
        is_vanilla: bool,
        s: f32,
    ) -> windows::core::Result<()> {
        if history.len() < 2 {
            return Ok(());
        }
        let max_v = history.iter().copied().max().unwrap_or(1).max(1) as f32;
        let step_x = w / (history.len() - 1) as f32;
        let base_y = y + h;
        let pts: Vec<Vector2> = history
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let frac = (v as f32 / max_v).clamp(0.0, 1.0);
                pt(x + i as f32 * step_x, base_y - frac * (h - 2.0 * s).max(2.0) - 0.5 * s)
            })
            .collect();

        let area_fill = if is_vanilla {
            self.make_vert_gradient(
                y,
                base_y,
                &[
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(206, 178, 114, 0.24) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(206, 178, 114, 0.02) },
                ],
            )?
        } else {
            self.make_vert_gradient(
                y,
                base_y,
                &[
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(238, 198, 108, 0.30) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(238, 198, 108, 0.02) },
                ],
            )?
        };
        let geom = unsafe { self.d2d.CreatePathGeometry()? };
        let sink = unsafe { geom.Open()? };
        unsafe {
            sink.BeginFigure(pt(pts[0].X, base_y), D2D1_FIGURE_BEGIN_FILLED);
            for p in &pts {
                sink.AddLine(*p);
            }
            sink.AddLine(pt(pts[pts.len() - 1].X, base_y));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            self.dc_rt.FillGeometry(&geom, &area_fill, None);
        }

        let line_brush = self.brush(if is_vanilla {
            rgba(218, 196, 140, 0.78)
        } else {
            rgba(244, 212, 128, 0.88)
        })?;
        let sw = (1.15 * s).max(0.9);
        unsafe {
            for win in pts.windows(2) {
                self.dc_rt.DrawLine(win[0], win[1], &line_brush, sw, None);
            }
            // 当前末端发光点
            let last = pts[pts.len() - 1];
            self.dc_rt.FillEllipse(
                &D2D1_ELLIPSE { point: last, radiusX: 1.8 * s, radiusY: 1.8 * s },
                &line_brush,
            );
        }
        Ok(())
    }

    /// 法环原版风格 (`is_vanilla = true`) 与 黑金头像风格 (`is_vanilla = false`)。
    #[allow(clippy::too_many_arguments)]
    fn render_dps_modern(
        &mut self,
        hwnd: HWND,
        snap: &HudSnapshot,
        cfg: &OverlayConfig,
        dst_x: i32,
        dst_y: i32,
        width: i32,
        s: f32,
        is_vanilla: bool,
        gear_hovered: bool,
        settings_open: bool,
    ) -> windows::core::Result<(f32, f32, f32, f32)> {
        let pad_x = if cfg.compact { 10.0 * s } else { 14.0 * s };
        let pad_top = if cfg.compact { 8.0 * s } else { 10.0 * s };
        let pad_bot = if cfg.compact { 7.0 * s } else { 9.0 * s };
        let inner_w = (width as f32) - pad_x * 2.0;

        let header_h = if cfg.compact { 22.0 * s } else { 26.0 * s };
        let show_mvp = !snap.in_combat && snap.party_rows.len() > 1 && snap.mvp.is_some();
        let mvp_h = if show_mvp {
            let sub = snap
                .mvp
                .as_ref()
                .is_some_and(|m| m.sub_award.is_some() && !cfg.compact);
            if sub { 31.0 * s } else { 18.0 * s }
        } else {
            0.0
        };
        let row_h = if cfg.compact { 33.0 * s } else { 42.0 * s };
        let visible_rows = snap.party_rows.len().min(6);
        let footer_h = if cfg.compact { 18.0 * s } else { 21.0 * s };

        let header_y = pad_top;
        let head_div_y = header_y + header_h + 5.0 * s;
        let mut cursor_y = head_div_y + 6.0 * s;
        let mvp_y = cursor_y;
        if show_mvp {
            cursor_y += mvp_h + 3.0 * s;
        }
        let rows_y = cursor_y;
        cursor_y += (visible_rows.max(1) as f32) * row_h;
        let show_spark = cfg.show_sparkline && !cfg.compact && snap.dps_history.len() >= 2;
        let spark_y = cursor_y + 1.0 * s;
        if show_spark {
            cursor_y += 18.0 * s;
        }
        let foot_div_y = cursor_y + 3.0 * s;
        let foot_y = foot_div_y + 5.0 * s;
        let card_h = (foot_y + footer_h + pad_bot).round();
        let bmp_w = width;
        let bmp_h = (card_h + 4.0 * s).ceil() as i32;

        let fmts = self.get_formats(s)?;
        let mem_dc = Self::ensure_surface_slot(&mut self.dps_surface, bmp_w, bmp_h)?;
        let mut gear_local_rect = (0.0, 0.0, 0.0, 0.0);

        let draw_res = (|| -> windows::core::Result<()> {
            let bind_rect = RECT {
                left: 0,
                top: 0,
                right: bmp_w,
                bottom: bmp_h,
            };
            unsafe {
                self.dc_rt.BindDC(mem_dc, &bind_rect)?;
                self.dc_rt.BeginDraw();
                self.dc_rt.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
            }

            let cw = width as f32 - 2.0 * s;
            let ch = card_h;

            if is_vanilla {
                // 法环原版雾面底板（模仿截图 4 系统菜单：无硬边框、四周柔和暗橄榄烟雾羽化）
                let mist_h = self.make_horiz_gradient(
                    0.0,
                    cw,
                    &[
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(16, 15, 11, 0.08) },
                        D2D1_GRADIENT_STOP { position: 0.09, color: rgba(18, 16, 12, 0.62) },
                        D2D1_GRADIENT_STOP { position: 0.91, color: rgba(16, 14, 10, 0.64) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(14, 13, 10, 0.14) },
                    ],
                )?;
                let mist_v = self.make_vert_gradient(
                    0.0,
                    ch,
                    &[
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(24, 21, 15, 0.34) },
                        D2D1_GRADIENT_STOP { position: 0.18, color: rgba(16, 15, 11, 0.0) },
                        D2D1_GRADIENT_STOP { position: 0.85, color: rgba(12, 11, 8, 0.0) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(10, 9, 7, 0.24) },
                    ],
                )?;
                unsafe {
                    self.dc_rt.FillRectangle(
                        &D2D_RECT_F { left: 0.0, top: 0.0, right: cw, bottom: ch },
                        &mist_h,
                    );
                    self.dc_rt.FillRectangle(
                        &D2D_RECT_F { left: 0.0, top: 0.0, right: cw, bottom: ch },
                        &mist_v,
                    );
                }
                // 标题行：模仿原版菜单「自动切换锁定目标」淡淡的暖金水平渐变高亮带
                let head_wash = self.make_horiz_gradient(
                    0.0,
                    cw,
                    &[
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(168, 148, 104, 0.0) },
                        D2D1_GRADIENT_STOP { position: 0.14, color: rgba(168, 148, 104, 0.18) },
                        D2D1_GRADIENT_STOP { position: 0.72, color: rgba(148, 130, 92, 0.10) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(148, 130, 92, 0.0) },
                    ],
                )?;
                unsafe {
                    self.dc_rt.FillRectangle(
                        &D2D_RECT_F { left: 0.0, top: header_y - 2.0 * s, right: cw, bottom: head_div_y },
                        &head_wash,
                    );
                }
            } else {
                // 黑金头像风格（半透明黑曜石 + 细金框 + 四角微饰）
                let bg = self.make_vert_gradient(
                    0.0,
                    ch,
                    &[
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(20, 16, 11, 0.62) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(10, 8, 6, 0.68) },
                    ],
                )?;
                let wash = self.make_vert_gradient(
                    0.0,
                    (ch * 0.36).max(28.0),
                    &[
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(212, 174, 92, 0.14) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(212, 174, 92, 0.0) },
                    ],
                )?;
                let panel_r = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: 1.0 * s, top: 1.0 * s, right: cw - 1.0 * s, bottom: ch - 1.0 * s },
                    radiusX: 2.5 * s,
                    radiusY: 2.5 * s,
                };
                let outer_bd = self.brush(rgba(168, 138, 82, 0.62))?;
                let corner_dot = self.brush(rgba(232, 198, 118, 0.80))?;
                unsafe {
                    self.dc_rt.FillRoundedRectangle(&panel_r, &bg);
                    self.dc_rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F { left: 1.0 * s, top: 1.0 * s, right: cw - 1.0 * s, bottom: (ch * 0.36).max(28.0) },
                            radiusX: 2.5 * s,
                            radiusY: 2.5 * s,
                        },
                        &wash,
                    );
                    self.dc_rt.DrawRoundedRectangle(&panel_r, &outer_bd, (1.0 * s).max(0.8), None);
                }
                let l = 8.0 * s;
                let (fl, ft, fr, fb) = (1.0 * s, 1.0 * s, cw - 1.0 * s, ch - 1.0 * s);
                unsafe {
                    self.dc_rt.DrawLine(pt(fl, ft), pt(fl + l, ft), &corner_dot, 1.1 * s, None);
                    self.dc_rt.DrawLine(pt(fl, ft), pt(fl, ft + l), &corner_dot, 1.1 * s, None);
                    self.dc_rt.DrawLine(pt(fr - l, ft), pt(fr, ft), &corner_dot, 1.1 * s, None);
                    self.dc_rt.DrawLine(pt(fr, ft), pt(fr, ft + l), &corner_dot, 1.1 * s, None);
                    self.dc_rt.DrawLine(pt(fl, fb), pt(fl + l, fb), &corner_dot, 1.1 * s, None);
                    self.dc_rt.DrawLine(pt(fl, fb - l), pt(fl, fb), &corner_dot, 1.1 * s, None);
                    self.dc_rt.DrawLine(pt(fr - l, fb), pt(fr, fb), &corner_dot, 1.1 * s, None);
                    self.dc_rt.DrawLine(pt(fr, fb - l), pt(fr, fb), &corner_dot, 1.1 * s, None);
                }
            }

            let text_shadow = self.brush(rgba(0, 0, 0, 0.88))?;
            let b_title = if is_vanilla {
                self.brush(rgba(224, 214, 188, 0.96))?
            } else {
                self.brush(rgba(235, 206, 134, 0.98))?
            };
            let b_ivory = self.brush(rgba(232, 224, 202, 0.96))?;
            let b_muted = self.brush(rgba(192, 182, 158, 0.84))?;

            // Header 左侧徽章 + 「DPS 统计」
            let h_cy = header_y + header_h * 0.5;
            let emb_r = if cfg.compact { 8.5 * s } else { 11.0 * s };
            self.draw_elden_ring_emblem(pad_x + emb_r, h_cy, emb_r, s, is_vanilla)?;
            let title_x = pad_x + emb_r * 2.0 + 8.0 * s;
            let (l_title, _) = self.layout("DPS 统计", &fmts.title, (inner_w - emb_r * 2.0 - 40.0 * s).max(50.0), header_h)?;
            self.draw_text(&l_title, title_x, header_y, &b_title, &text_shadow, s);

            // Header 右上角可点击「齿轮设置图标」（打开鼠标菜单时点击弹出设置浮层，悬停高亮反馈）
            let btn_sz = if cfg.compact { 17.0 * s } else { 19.0 * s };
            let btn_x = cw - pad_x - btn_sz;
            let btn_y = h_cy - btn_sz * 0.5;
            gear_local_rect = (btn_x, btn_y, btn_sz, btn_sz);
            let gear_active = gear_hovered || settings_open;
            let btn_bd = self.brush(if gear_active {
                rgba(242, 210, 128, 0.92)
            } else {
                rgba(182, 164, 122, if is_vanilla { 0.36 } else { 0.52 })
            })?;
            let btn_bg = self.brush(if gear_active {
                rgba(182, 146, 72, 0.32)
            } else {
                rgba(16, 14, 10, 0.44)
            })?;
            unsafe {
                let r = D2D_RECT_F { left: btn_x, top: btn_y, right: btn_x + btn_sz, bottom: btn_y + btn_sz };
                self.dc_rt.FillRectangle(&r, &btn_bg);
                self.dc_rt.DrawRectangle(&r, &btn_bd, if gear_active { 1.15 * s } else { 0.75 * s }, None);
            }
            self.draw_gear_icon(
                btn_x + btn_sz * 0.5,
                btn_y + btn_sz * 0.5,
                btn_sz * 0.34,
                s,
                if gear_active {
                    rgba(255, 232, 162, 1.0)
                } else if is_vanilla {
                    rgba(214, 198, 158, 0.90)
                } else {
                    rgba(232, 198, 118, 0.92)
                },
            )?;

            // 分割线
            let div_rgb = if is_vanilla { (194, 180, 142) } else { (186, 152, 88) };
            let div_brush = self.make_horiz_gradient(
                pad_x - 4.0 * s,
                cw - pad_x + 4.0 * s,
                &[
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(div_rgb.0, div_rgb.1, div_rgb.2, 0.02) },
                    D2D1_GRADIENT_STOP { position: 0.14, color: rgba(div_rgb.0, div_rgb.1, div_rgb.2, if is_vanilla { 0.48 } else { 0.68 }) },
                    D2D1_GRADIENT_STOP { position: 0.86, color: rgba(div_rgb.0, div_rgb.1, div_rgb.2, if is_vanilla { 0.44 } else { 0.64 }) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(div_rgb.0, div_rgb.1, div_rgb.2, 0.02) },
                ],
            )?;
            unsafe {
                self.dc_rt.DrawLine(pt(pad_x - 4.0 * s, head_div_y), pt(cw - pad_x + 4.0 * s, head_div_y), &div_brush, (0.85 * s).max(0.7), None);
            }
            if !is_vanilla {
                let d_orn = self.brush(rgba(222, 188, 110, 0.84))?;
                let _ = self.draw_diamond(pad_x + emb_r * 2.0 + 3.0 * s, head_div_y, 1.9 * s, &d_orn, true, 0.0);
                let _ = self.draw_diamond(pad_x + emb_r * 2.0 + 11.0 * s, head_div_y, 1.3 * s, &d_orn, true, 0.0);
            }

            // 战后联机 MVP 细条
            if show_mvp && let Some(mvp) = &snap.mvp {
                let mvp_bg = self.make_horiz_gradient(
                    pad_x,
                    cw - pad_x,
                    &[
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(206, 172, 92, 0.18) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(206, 172, 92, 0.04) },
                    ],
                )?;
                unsafe {
                    self.dc_rt.FillRectangle(
                        &D2D_RECT_F { left: pad_x, top: mvp_y, right: cw - pad_x, bottom: mvp_y + 17.0 * s },
                        &mvp_bg,
                    );
                }
                let (l_ms, sw) = self.layout(&mvp.summary, &fmts.mvp_right, inner_w * 0.44, 17.0 * s)?;
                self.draw_text(&l_ms, cw - pad_x - 4.0 * s - inner_w * 0.44, mvp_y, &b_ivory, &text_shadow, s);
                let left_txt = format!("★ {} · {}", mvp.name, mvp.title);
                let (l_ml, _) = self.layout(&left_txt, &fmts.mvp, (inner_w - sw - 12.0 * s).max(40.0), 17.0 * s)?;
                self.draw_text(&l_ml, pad_x + 4.0 * s, mvp_y, &b_title, &text_shadow, s);
                if let Some(sub) = &mvp.sub_award
                    && !cfg.compact
                {
                    let (l_sub, _) = self.layout(sub, &fmts.meta, inner_w, 13.0 * s)?;
                    self.draw_text(&l_sub, pad_x + 2.0 * s, mvp_y + 18.0 * s, &b_muted, &text_shadow, s);
                }
            }

            // 玩家行（336px 无头像全宽清爽布局）
            let bar_h = if is_vanilla {
                if cfg.compact { 4.4 * s } else { 5.4 * s }
            } else if cfg.compact {
                5.4 * s
            } else {
                6.8 * s
            };
            let pct_w = 34.0 * s;
            let unit_w = 24.0 * s;
            let dps_w = if cfg.compact { 58.0 * s } else { 68.0 * s };
            let stats_total_w = dps_w + unit_w + pct_w + 6.0 * s;

            let max_row_dmg = snap
                .party_rows
                .iter()
                .take(visible_rows)
                .map(|r| r.damage)
                .max()
                .unwrap_or(0)
                .max(1);

            let row_div = self.make_horiz_gradient(
                pad_x,
                cw - pad_x,
                &[
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(178, 162, 126, 0.0) },
                    D2D1_GRADIENT_STOP { position: 0.16, color: rgba(178, 162, 126, 0.16) },
                    D2D1_GRADIENT_STOP { position: 0.84, color: rgba(178, 162, 126, 0.14) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(178, 162, 126, 0.0) },
                ],
            )?;

            let mut ry = rows_y;
            for (idx, row) in snap.party_rows.iter().take(visible_rows).enumerate() {
                if idx > 0 {
                    unsafe {
                        self.dc_rt.DrawLine(pt(pad_x, ry), pt(cw - pad_x, ry), &row_div, 0.65 * s, None);
                    }
                }
                if is_vanilla && row.is_local {
                    // 法环原版选中行淡白水平光带
                    let sel_wash = self.make_horiz_gradient(
                        0.0,
                        cw,
                        &[
                            D2D1_GRADIENT_STOP { position: 0.0, color: rgba(218, 206, 174, 0.0) },
                            D2D1_GRADIENT_STOP { position: 0.12, color: rgba(218, 206, 174, 0.09) },
                            D2D1_GRADIENT_STOP { position: 0.88, color: rgba(218, 206, 174, 0.08) },
                            D2D1_GRADIENT_STOP { position: 1.0, color: rgba(218, 206, 174, 0.0) },
                        ],
                    )?;
                    unsafe {
                        self.dc_rt.FillRectangle(
                            &D2D_RECT_F { left: 0.0, top: ry + 2.0 * s, right: cw, bottom: ry + row_h - 2.0 * s },
                            &sel_wash,
                        );
                    }
                }

                let content_x = pad_x;
                let content_w = inner_w;
                let text_top = ry + (if cfg.compact { 2.5 * s } else { 4.0 * s });
                let text_h = if cfg.compact { 17.0 * s } else { 20.0 * s };

                let pct_x = cw - pad_x - pct_w;
                let unit_x = pct_x - unit_w - 1.5 * s;
                let dps_x = unit_x - dps_w - 3.0 * s;

                let (_, _, accent) = if is_vanilla {
                    vanilla_palette(row.color_idx)
                } else {
                    gilded_palette(row.color_idx)
                };
                let pct_brush = self.brush(rgba(accent.0, accent.1, accent.2, 0.96))?;
                let (l_pct, _) = self.layout(&format!("{}%", row.share_pct), &fmts.share_pct, pct_w, text_h)?;
                self.draw_text(&l_pct, pct_x, text_top + 1.0 * s, &pct_brush, &text_shadow, s);

                let (l_unit, _) = self.layout("DPS", &fmts.dps_unit, unit_w, text_h)?;
                self.draw_text(&l_unit, unit_x, text_top + 2.0 * s, &b_muted, &text_shadow, s);

                let dps_txt = format_thousands(row.dps);
                let (l_dps, _) = self.layout(&dps_txt, &fmts.dps_val, dps_w, text_h)?;
                let dps_brush = if row.is_local || row.is_mvp {
                    &b_title
                } else {
                    &b_ivory
                };
                self.draw_text(&l_dps, dps_x, text_top, dps_brush, &text_shadow, s);

                let name_max_w = (content_w - stats_total_w - 2.0 * s).max(36.0);
                let name_disp = if row.is_mvp {
                    format!("★ {}", row.name)
                } else {
                    row.name.clone()
                };
                let (l_name, name_w) = self.layout(&name_disp, &fmts.name, name_max_w, text_h)?;
                self.draw_text(&l_name, content_x, text_top + 0.5 * s, if row.is_mvp { &b_title } else { &b_ivory }, &text_shadow, s);

                if !cfg.compact && row.color_idx != 255 {
                    let mut mx = content_x + name_w + 5.0 * s;
                    let m_limit = dps_x - 3.0 * s;
                    if snap.party_rows.len() > 1 {
                        if let Some(lvl) = row.level
                            && mx + 26.0 * s <= m_limit
                        {
                            let (l, lw) = self.layout(&format!("Lv.{lvl}"), &fmts.meta, m_limit - mx, text_h)?;
                            self.draw_text(&l, mx, text_top + 1.8 * s, &b_muted, &text_shadow, s);
                            mx += lw + 3.0 * s;
                        }
                        if let Some(ms) = row.ping_ms
                            && mx + 24.0 * s <= m_limit
                        {
                            let prgb = ping_color(ms);
                            let pb = self.brush(rgba(prgb.0, prgb.1, prgb.2, 0.90))?;
                            let (l, lw) = self.layout(&format!("{ms}ms"), &fmts.meta, m_limit - mx, text_h)?;
                            self.draw_text(&l, mx, text_top + 1.8 * s, &pb, &text_shadow, s);
                            mx += lw + 3.0 * s;
                        }
                        if row.deaths > 0 && mx + 18.0 * s <= m_limit {
                            let db = self.brush(rgba(224, 108, 98, 0.95))?;
                            let (l, _) = self.layout(&format!("倒{}", row.deaths), &fmts.meta, m_limit - mx, text_h)?;
                            self.draw_text(&l, mx, text_top + 1.8 * s, &db, &text_shadow, s);
                        }
                    } else if snap.max_hit > 0 && mx + 32.0 * s <= m_limit {
                        let txt = if snap.new_max_hit_highlight {
                            format!("★{}", format_thousands(snap.max_hit))
                        } else {
                            format!("最高{}", format_thousands(snap.max_hit))
                        };
                        let mb = if snap.new_max_hit_highlight { &b_title } else { &b_muted };
                        let (l, _) = self.layout(&txt, &fmts.meta, m_limit - mx, text_h)?;
                        self.draw_text(&l, mx, text_top + 1.8 * s, mb, &text_shadow, s);
                    }
                }

                let frac = row.damage as f32 / max_row_dmg as f32;
                let bar_y = ry + row_h - bar_h - (if cfg.compact { 6.5 * s } else { 8.0 * s });
                self.draw_stat_bar(content_x, bar_y, content_w, bar_h, frac, row.color_idx, is_vanilla, s)?;
                ry += row_h;
            }

            // 可选极细实时 DPS 趋势曲线（左侧独立峰值列 + 右侧曲线，零文字压线）
            if show_spark {
                let pk_col = if snap.peak_dps > 0 { 54.0 * s } else { 0.0 };
                if snap.peak_dps > 0 {
                    let pk_txt = format!("峰{}", format_compact(snap.peak_dps));
                    let (l_pk, _) = self.layout(&pk_txt, &fmts.meta, pk_col - 4.0 * s, 15.0 * s)?;
                    self.draw_text(&l_pk, pad_x, spark_y, &b_muted, &text_shadow, s);
                }
                let _ = self.draw_sparkline(
                    pad_x + pk_col,
                    spark_y,
                    (inner_w - pk_col).max(36.0),
                    15.0 * s,
                    &snap.dps_history,
                    is_vanilla,
                    s,
                );
            }

            // 底栏
            unsafe {
                self.dc_rt.DrawLine(pt(pad_x - 4.0 * s, foot_div_y), pt(cw - pad_x + 4.0 * s, foot_div_y), &div_brush, (0.8 * s).max(0.65), None);
            }
            let ttk_part = if cfg.show_ttk && snap.in_combat {
                snap.ttk_secs.map(|sec| format!(" · 剩{}", format_clock_ms(u64::from(sec) * 1000)))
            } else {
                None
            };
            let right_txt = if snap.player_count > 1 {
                if cfg.compact {
                    format!("{}人", snap.player_count)
                } else if let Some(tp) = ttk_part {
                    format!("{}{} {}人", format_clock_ms(snap.duration_ms), tp, snap.player_count)
                } else {
                    format!("{}  {}人", format_clock_ms(snap.duration_ms), snap.player_count)
                }
            } else if let Some(tp) = ttk_part {
                format!("{}{}", format_clock_ms(snap.duration_ms), tp)
            } else {
                format_clock_ms(snap.duration_ms)
            };
            let right_w = 116.0 * s;
            let (l_fr, fr_w) = self.layout(&right_txt, &fmts.footer_right, right_w, footer_h)?;
            self.draw_text(&l_fr, cw - pad_x - right_w, foot_y, &b_muted, &text_shadow, s);

            let total_all = snap.total_enemy_damage.max(snap.player_damage);
            let foot_left_txt = if cfg.compact {
                format!("总伤 {}", format_thousands(total_all))
            } else if snap.player_count <= 1 && (snap.taken_damage > 0 || snap.dodges > 0) {
                format!(
                    "总伤 {} | 闪{} 承{}",
                    format_thousands(total_all),
                    snap.dodges,
                    format_compact(snap.taken_damage)
                )
            } else {
                format!(
                    "总 DPS {} | 总伤 {}",
                    format_thousands(snap.dps),
                    format_compact(total_all)
                )
            };
            let (l_fl, _) = self.layout(&foot_left_txt, &fmts.footer_left, (cw - pad_x * 2.0 - fr_w - 8.0 * s).max(40.0), footer_h)?;
            self.draw_text(&l_fl, pad_x, foot_y, &b_ivory, &text_shadow, s);

            unsafe { self.dc_rt.EndDraw(None, None) }
        })();

        if draw_res.is_ok() {
            Self::present_layered(hwnd, mem_dc, dst_x, dst_y, bmp_w, bmp_h, cfg.opacity);
        }
        draw_res.map(|()| gear_local_rect)
    }

    /// 经典风格（复刻 `v1.6` 简洁紧凑卡片，半透明 `336*s` 对齐 + 右上角齿轮设置浮层）。
    #[allow(clippy::too_many_arguments)]
    fn render_dps_classic(
        &mut self,
        hwnd: HWND,
        snap: &HudSnapshot,
        cfg: &OverlayConfig,
        dst_x: i32,
        dst_y: i32,
        width: i32,
        s: f32,
        gear_hovered: bool,
        settings_open: bool,
    ) -> windows::core::Result<(f32, f32, f32, f32)> {
        let pad_x = 13.0 * s;
        let pad_y = 10.0 * s;
        let inner_w = (width as f32) - pad_x * 2.0;
        let coop_mode = snap.party_rows.len() > 1;
        let visible_rows = snap.party_rows.len().min(6);
        let show_mvp = coop_mode && !snap.in_combat && snap.mvp.is_some();

        let mut cy = pad_y;
        let head_y = cy;
        cy += 22.0 * s;
        let mvp_y = cy;
        if show_mvp {
            cy += 20.0 * s;
        }
        let body_y = cy;
        if coop_mode {
            cy += 20.0 * s;
            for r in snap.party_rows.iter().take(visible_rows) {
                cy += if r.color_idx == 255 { 24.0 * s } else { 39.0 * s };
            }
        } else {
            cy += 16.0 * s + 24.0 * s + 18.0 * s;
        }
        let show_spark = cfg.show_sparkline && !cfg.compact && snap.dps_history.len() >= 2;
        let spark_y = cy + 1.0 * s;
        if show_spark {
            cy += 14.0 * s;
        }
        let meta_y = cy + 2.0 * s;
        let has_meta = snap.run_player_damage > 0 || snap.taken_damage > 0 || snap.dodges > 0;
        if has_meta {
            cy += 19.0 * s;
        }
        let card_h = (cy + pad_y - 2.0 * s).round();
        let bmp_w = width;
        let bmp_h = (card_h + 4.0 * s).ceil() as i32;

        let fmts = self.get_formats(s)?;
        let mem_dc = Self::ensure_surface_slot(&mut self.dps_surface, bmp_w, bmp_h)?;
        let mut gear_local_rect = (0.0, 0.0, 0.0, 0.0);

        let draw_res = (|| -> windows::core::Result<()> {
            let bind_rect = RECT { left: 0, top: 0, right: bmp_w, bottom: bmp_h };
            unsafe {
                self.dc_rt.BindDC(mem_dc, &bind_rect)?;
                self.dc_rt.BeginDraw();
                self.dc_rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            }

            let cw = width as f32 - 2.0 * s;
            let ch = card_h;
            let bg = self.make_vert_gradient(
                0.0,
                ch,
                &[
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(16, 13, 10, 0.56) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(8, 7, 6, 0.64) },
                ],
            )?;
            let panel = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: 0.5, top: 0.5, right: cw, bottom: ch },
                radiusX: 3.5 * s,
                radiusY: 3.5 * s,
            };
            let border = self.brush(rgba(186, 152, 88, 0.48))?;
            let accent = self.brush(rgba(222, 182, 96, if snap.in_combat { 0.85 } else { 0.58 }))?;
            unsafe {
                self.dc_rt.FillRoundedRectangle(&panel, &bg);
                self.dc_rt.DrawRoundedRectangle(&panel, &border, 0.9 * s, None);
                self.dc_rt.FillRectangle(
                    &D2D_RECT_F { left: 0.5, top: 2.0 * s, right: 2.8 * s, bottom: ch - 2.0 * s },
                    &accent,
                );
            }

            let shadow = self.brush(rgba(0, 0, 0, 0.86))?;
            let b_gold = self.brush(rgba(232, 198, 120, 0.96))?;
            let b_ivory = self.brush(rgba(244, 234, 208, 0.96))?;
            let b_muted = self.brush(rgba(184, 174, 152, 0.90))?;

            let _ = self.draw_diamond(pad_x + 3.5 * s, head_y + 9.0 * s, 3.0 * s, &b_gold, snap.in_combat, 1.1 * s);
            let head_txt = if coop_mode {
                format!("DPS 统计 ({}人)", snap.player_count)
            } else {
                "DPS 统计".to_string()
            };
            let (l_h, _) = self.layout(&head_txt, &fmts.classic_row_l, inner_w * 0.60, 18.0 * s)?;
            self.draw_text(&l_h, pad_x + 11.0 * s, head_y + 1.0 * s, &b_gold, &shadow, s);

            // 齿轮按钮（右上，悬停高亮）+ 时钟紧邻左侧
            let btn_sz = 16.0 * s;
            let btn_x = cw - pad_x - btn_sz;
            let btn_y = head_y + 1.0 * s;
            gear_local_rect = (btn_x, btn_y, btn_sz, btn_sz);
            let gear_active = gear_hovered || settings_open;
            let btn_bd = self.brush(if gear_active {
                rgba(242, 210, 128, 0.92)
            } else {
                rgba(186, 152, 88, 0.42)
            })?;
            let btn_bg = self.brush(rgba(182, 146, 72, if gear_active { 0.30 } else { 0.0 }))?;
            unsafe {
                let r = D2D_RECT_F { left: btn_x, top: btn_y, right: btn_x + btn_sz, bottom: btn_y + btn_sz };
                if gear_active {
                    self.dc_rt.FillRectangle(&r, &btn_bg);
                }
                self.dc_rt.DrawRectangle(&r, &btn_bd, if gear_active { 1.1 * s } else { 0.7 * s }, None);
            }
            self.draw_gear_icon(
                btn_x + btn_sz * 0.5,
                btn_y + btn_sz * 0.5,
                btn_sz * 0.34,
                s,
                if gear_active { rgba(255, 232, 162, 1.0) } else { rgba(228, 196, 118, 0.88) },
            )?;
            let clk_txt = if cfg.show_ttk && snap.in_combat && let Some(ttk) = snap.ttk_secs {
                format!("{} · 剩{}", format_clock_ms(snap.duration_ms), format_clock_ms(u64::from(ttk) * 1000))
            } else {
                format_clock_ms(snap.duration_ms)
            };
            let (l_clk, _) = self.layout(&clk_txt, &fmts.classic_row_r, 112.0 * s, 18.0 * s)?;
            self.draw_text(&l_clk, btn_x - 116.0 * s, head_y + 1.0 * s, &b_gold, &shadow, s);

            if show_mvp && let Some(mvp) = &snap.mvp {
                let (l_m, _) = self.layout(&format!("★ MVP · {} · {}", mvp.name, mvp.title), &fmts.classic_row_l, inner_w, 16.0 * s)?;
                self.draw_text(&l_m, pad_x, mvp_y, &b_gold, &shadow, s);
            }

            if coop_mode {
                let total_team = snap.total_enemy_damage.max(snap.player_damage);
                let (l_td, _) = self.layout(&format!("队伍总伤 {}", format_thousands(total_team)), &fmts.classic_lbl, inner_w * 0.56, 16.0 * s)?;
                self.draw_text(&l_td, pad_x, body_y, &b_ivory, &shadow, s);
                let (l_tp, _) = self.layout(&format!("秒伤 {}/s", format_thousands(snap.dps)), &fmts.classic_lbl_r, inner_w * 0.44, 16.0 * s)?;
                self.draw_text(&l_tp, cw - pad_x - inner_w * 0.44, body_y, &b_gold, &shadow, s);

                let max_d = snap.party_rows.iter().take(visible_rows).map(|r| r.damage).max().unwrap_or(0).max(1);
                let track = self.brush(rgba(22, 18, 15, 0.72))?;
                let mut ry = body_y + 20.0 * s;
                for row in snap.party_rows.iter().take(visible_rows) {
                    let (_, _, rgb) = gilded_palette(row.color_idx);
                    let fill = self.brush(rgba(rgb.0, rgb.1, rgb.2, if row.is_local { 0.92 } else { 0.76 }))?;
                    let frac = (row.damage as f32 / max_d as f32).clamp(0.0, 1.0);
                    let bar_y = if row.color_idx == 255 {
                        let (ln, _) = self.layout(&row.name, &fmts.classic_row_l, inner_w * 0.45, 16.0 * s)?;
                        self.draw_text(&ln, pad_x, ry, &b_muted, &shadow, s);
                        let (ls, _) = self.layout(&format!("{} · {}%", format_thousands(row.damage), row.share_pct), &fmts.classic_row_r, inner_w * 0.55, 16.0 * s)?;
                        self.draw_text(&ls, cw - pad_x - inner_w * 0.55, ry, &b_ivory, &shadow, s);
                        let by = ry + 18.0 * s;
                        ry += 24.0 * s;
                        by
                    } else {
                        let (ln, _) = self.layout(&row.name, &fmts.classic_row_l, inner_w * 0.56, 15.0 * s)?;
                        self.draw_text(&ln, pad_x, ry, if row.is_local { &b_ivory } else { &b_muted }, &shadow, s);
                        if let Some(ms) = row.ping_ms {
                            let pr = ping_color(ms);
                            let pb = self.brush(rgba(pr.0, pr.1, pr.2, 0.92))?;
                            let (lp, _) = self.layout(&format!("{ms}ms"), &fmts.classic_row_r, 52.0 * s, 15.0 * s)?;
                            self.draw_text(&lp, cw - pad_x - 52.0 * s, ry, &pb, &shadow, s);
                        }
                        let (ld, _) = self.layout(&format!("{} · {}%", format_thousands(row.damage), row.share_pct), &fmts.classic_lbl, inner_w * 0.62, 15.0 * s)?;
                        self.draw_text(&ld, pad_x, ry + 15.5 * s, if row.is_local { &b_gold } else { &b_ivory }, &shadow, s);
                        let (lp2, _) = self.layout(&format!("{}/s", format_thousands(row.dps)), &fmts.classic_lbl_r, inner_w * 0.36, 15.0 * s)?;
                        self.draw_text(&lp2, cw - pad_x - inner_w * 0.36, ry + 15.5 * s, &b_muted, &shadow, s);
                        let by = ry + 32.5 * s;
                        ry += 39.0 * s;
                        by
                    };
                    unsafe {
                        self.dc_rt.FillRectangle(&D2D_RECT_F { left: pad_x, top: bar_y, right: pad_x + inner_w, bottom: bar_y + 2.8 * s }, &track);
                        if frac > 0.0 {
                            self.dc_rt.FillRectangle(&D2D_RECT_F { left: pad_x, top: bar_y, right: pad_x + inner_w * frac, bottom: bar_y + 2.8 * s }, &fill);
                        }
                    }
                }
            } else {
                let half_w = inner_w * 0.5;
                let (l1, _) = self.layout("总伤害", &fmts.classic_lbl, half_w, 15.0 * s)?;
                self.draw_text(&l1, pad_x, body_y, &b_muted, &shadow, s);
                let (l2, _) = self.layout("秒伤 DPS", &fmts.classic_lbl_r, half_w, 15.0 * s)?;
                self.draw_text(&l2, cw - pad_x - half_w, body_y, &b_muted, &shadow, s);
                let (v1, _) = self.layout(&format_thousands(snap.player_damage), &fmts.classic_big_l, half_w + 16.0 * s, 24.0 * s)?;
                self.draw_text(&v1, pad_x, body_y + 15.0 * s, &b_ivory, &shadow, s);
                let (v2, _) = self.layout(&format_thousands(snap.dps), &fmts.classic_big_r, half_w + 16.0 * s, 24.0 * s)?;
                self.draw_text(&v2, cw - pad_x - half_w - 16.0 * s, body_y + 15.0 * s, &b_gold, &shadow, s);
                let (lm, _) = self.layout(&format!("最高单次 {}", format_thousands(snap.max_hit)), &fmts.classic_lbl, inner_w * 0.65, 15.0 * s)?;
                self.draw_text(&lm, pad_x, body_y + 40.0 * s, &b_muted, &shadow, s);
            }

            if show_spark {
                let _ = self.draw_sparkline(pad_x, spark_y, inner_w, 12.0 * s, &snap.dps_history, false, s);
            }

            if has_meta {
                if snap.run_player_damage > 0 {
                    let lbl = if coop_mode { "本人累计" } else { "本局累计" };
                    let (lr, _) = self.layout(&format!("{lbl} {}", format_thousands(snap.run_player_damage)), &fmts.classic_lbl, inner_w * 0.60, 15.0 * s)?;
                    self.draw_text(&lr, pad_x, meta_y, &b_muted, &shadow, s);
                }
                let rtxt = match (snap.taken_damage > 0, snap.dodges > 0) {
                    (true, true) => format!("闪{} · 承{}", snap.dodges, format_compact(snap.taken_damage)),
                    (true, false) => format!("承伤 {}", format_thousands(snap.taken_damage)),
                    (false, true) => format!("闪避 {}", snap.dodges),
                    (false, false) => String::new(),
                };
                if !rtxt.is_empty() {
                    let rb = if snap.taken_damage > 0 {
                        self.brush(rgba(218, 128, 118, 0.90))?
                    } else {
                        self.brush(rgba(148, 212, 168, 0.90))?
                    };
                    let (lr, _) = self.layout(&rtxt, &fmts.classic_lbl_r, inner_w * 0.45, 15.0 * s)?;
                    self.draw_text(&lr, cw - pad_x - inner_w * 0.45, meta_y, &rb, &shadow, s);
                }
            }

            unsafe { self.dc_rt.EndDraw(None, None) }
        })();

        if draw_res.is_ok() {
            Self::present_layered(hwnd, mem_dc, dst_x, dst_y, bmp_w, bmp_h, cfg.opacity);
        }
        draw_res.map(|()| gear_local_rect)
    }

    /// 渲染削韧条（带白条残影）与异常积蓄条（可选免疫提示单行）。
    /// `docked_style = None`：锁敌旁裸浮动条（零背景、零边框、零多余空条）；
    /// `docked_style = Some(style)`：右上角停靠在 DPS 面板正下方的旧版经典位置，随当前主题换肤。
    #[allow(clippy::too_many_arguments)]
    fn render_status_bars(
        &mut self,
        hwnd: HWND,
        bars: &[(StatusGaugeHud, f32)],
        poise: Option<(u32, u32, u16, bool, f32, f32)>,
        immune_labels: &[&'static str],
        docked_style: Option<UiStyle>,
        dst_x: i32,
        dst_y: i32,
        bar_w_i32: i32,
        s: f32,
        opacity: f32,
    ) -> windows::core::Result<()> {
        let is_docked = docked_style.is_some();
        let pad_x = match docked_style {
            Some(UiStyle::Classic) => 13.0 * s,
            Some(_) => 14.0 * s,
            None => (4.0 * s).ceil(),
        };
        let pad_y = if is_docked { 8.0 * s } else { (4.0 * s).ceil() };
        let row_h = 23.0 * s;
        let row_gap = 5.0 * s;
        let show_imm = !immune_labels.is_empty();
        let imm_h = if show_imm { 15.0 * s } else { 0.0 };
        let total_rows = bars.len() + usize::from(poise.is_some());
        let bmp_w = bar_w_i32;
        let card_h = (pad_y * 2.0
            + imm_h
            + total_rows as f32 * row_h
            + total_rows.saturating_sub(1) as f32 * row_gap)
            .ceil()
            .max(12.0);
        let bmp_h = (card_h + if is_docked { 2.0 * s } else { 0.0 }).ceil() as i32;

        let fmts = self.get_formats(s)?;
        let mem_dc = Self::ensure_surface_slot(&mut self.status_surface, bmp_w, bmp_h)?;

        let draw_res = (|| -> windows::core::Result<()> {
            let bind_rect = RECT { left: 0, top: 0, right: bmp_w, bottom: bmp_h };
            unsafe {
                self.dc_rt.BindDC(mem_dc, &bind_rect)?;
                self.dc_rt.BeginDraw();
                self.dc_rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            }

            if let Some(style) = docked_style {
                let cw = bmp_w as f32 - 2.0 * s;
                let ch = card_h;
                match style {
                    UiStyle::Vanilla => {
                        let mist_h = self.make_horiz_gradient(
                            0.0,
                            cw,
                            &[
                                D2D1_GRADIENT_STOP { position: 0.0, color: rgba(16, 15, 11, 0.08) },
                                D2D1_GRADIENT_STOP { position: 0.09, color: rgba(18, 16, 12, 0.62) },
                                D2D1_GRADIENT_STOP { position: 0.91, color: rgba(16, 14, 10, 0.64) },
                                D2D1_GRADIENT_STOP { position: 1.0, color: rgba(14, 13, 10, 0.14) },
                            ],
                        )?;
                        let div = self.make_horiz_gradient(
                            pad_x,
                            cw - pad_x,
                            &[
                                D2D1_GRADIENT_STOP { position: 0.0, color: rgba(194, 180, 142, 0.0) },
                                D2D1_GRADIENT_STOP { position: 0.2, color: rgba(194, 180, 142, 0.36) },
                                D2D1_GRADIENT_STOP { position: 0.8, color: rgba(194, 180, 142, 0.32) },
                                D2D1_GRADIENT_STOP { position: 1.0, color: rgba(194, 180, 142, 0.0) },
                            ],
                        )?;
                        unsafe {
                            self.dc_rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: cw, bottom: ch }, &mist_h);
                            self.dc_rt.DrawLine(pt(pad_x, 0.8 * s), pt(cw - pad_x, 0.8 * s), &div, (0.8 * s).max(0.65), None);
                        }
                    }
                    UiStyle::Gilded => {
                        let bg = self.make_vert_gradient(
                            0.0,
                            ch,
                            &[
                                D2D1_GRADIENT_STOP { position: 0.0, color: rgba(20, 16, 11, 0.62) },
                                D2D1_GRADIENT_STOP { position: 1.0, color: rgba(10, 8, 6, 0.68) },
                            ],
                        )?;
                        let rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F { left: 1.0 * s, top: 1.0 * s, right: cw - 1.0 * s, bottom: ch - 1.0 * s },
                            radiusX: 2.5 * s,
                            radiusY: 2.5 * s,
                        };
                        let bd = self.brush(rgba(168, 138, 82, 0.58))?;
                        unsafe {
                            self.dc_rt.FillRoundedRectangle(&rr, &bg);
                            self.dc_rt.DrawRoundedRectangle(&rr, &bd, (0.95 * s).max(0.75), None);
                        }
                    }
                    UiStyle::Classic => {
                        let bg = self.make_vert_gradient(
                            0.0,
                            ch,
                            &[
                                D2D1_GRADIENT_STOP { position: 0.0, color: rgba(16, 13, 10, 0.56) },
                                D2D1_GRADIENT_STOP { position: 1.0, color: rgba(8, 7, 6, 0.64) },
                            ],
                        )?;
                        let rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F { left: 0.5, top: 0.5, right: cw, bottom: ch },
                            radiusX: 3.5 * s,
                            radiusY: 3.5 * s,
                        };
                        let bd = self.brush(rgba(186, 152, 88, 0.48))?;
                        let acc = self.brush(rgba(222, 182, 96, 0.72))?;
                        unsafe {
                            self.dc_rt.FillRoundedRectangle(&rr, &bg);
                            self.dc_rt.DrawRoundedRectangle(&rr, &bd, 0.9 * s, None);
                            self.dc_rt.FillRectangle(
                                &D2D_RECT_F { left: 0.5, top: 2.0 * s, right: 2.8 * s, bottom: ch - 2.0 * s },
                                &acc,
                            );
                        }
                    }
                }
            }

            let outline = self.brush(rgba(0, 0, 0, 0.86))?;
            let track_bg = self.brush(rgba(8, 6, 5, 0.72))?;
            let inner_w = (bmp_w as f32) - pad_x * 2.0;
            let bar_h = (5.0 * s).max(3.6);
            let mut cy = pad_y;

            if show_imm {
                let imm_txt = format!("免疫 · {}", immune_labels.join("/"));
                let imm_brush = self.brush(rgba(198, 186, 158, 0.86))?;
                let (l_imm, _) = self.layout(&imm_txt, &fmts.meta, inner_w, 13.0 * s)?;
                self.draw_outlined_text(&l_imm, pad_x + 1.0 * s, cy, &imm_brush, &outline, s);
                cy += imm_h;
            }

            if let Some((cur_t, max_t, rec_t, broken, disp_frac, trail_frac)) = poise {
                let (drgb, brgb) = if broken {
                    ((196, 98, 28), (255, 198, 92))
                } else {
                    ((158, 122, 46), (242, 206, 118))
                };
                let lbl_txt = if broken { "失衡!" } else { "韧性" };
                let val_txt = if broken {
                    "可处决".to_string()
                } else if rec_t > 0 {
                    format!("{}/{} · {}.{}s", (cur_t + 5) / 10, ((max_t + 5) / 10).max(1), rec_t / 10, rec_t % 10)
                } else {
                    format!("{}/{}", (cur_t + 5) / 10, ((max_t + 5) / 10).max(1))
                };
                self.draw_bare_bar_row(
                    pad_x,
                    cy,
                    inner_w,
                    bar_h,
                    disp_frac,
                    trail_frac,
                    lbl_txt,
                    &val_txt,
                    drgb,
                    brgb,
                    broken,
                    &fmts,
                    &outline,
                    &track_bg,
                    s,
                )?;
                cy += row_h + row_gap;
            }

            for (g, disp_frac) in bars {
                let (drgb, brgb) = status_palette(g.kind);
                let near_proc = g.just_procced || *disp_frac >= 0.80;
                let lbl_txt = if g.procs > 0 {
                    format!("{}×{}", g.label, g.procs)
                } else {
                    g.label.clone()
                };
                let val_txt = if g.just_procced && g.buildup == 0 {
                    "触发!".to_string()
                } else {
                    format!("{}/{}", g.buildup, g.max)
                };
                self.draw_bare_bar_row(
                    pad_x,
                    cy,
                    inner_w,
                    bar_h,
                    *disp_frac,
                    *disp_frac,
                    &lbl_txt,
                    &val_txt,
                    drgb,
                    brgb,
                    near_proc,
                    &fmts,
                    &outline,
                    &track_bg,
                    s,
                )?;
                cy += row_h + row_gap;
            }

            unsafe { self.dc_rt.EndDraw(None, None) }
        })();

        if draw_res.is_ok() {
            Self::present_layered(hwnd, mem_dc, dst_x, dst_y, bmp_w, bmp_h, opacity);
        }
        draw_res
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bare_bar_row(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        bar_h: f32,
        frac: f32,
        trail_frac: f32,
        label: &str,
        val: &str,
        dark_rgb: (u8, u8, u8),
        bright_rgb: (u8, u8, u8),
        highlight: bool,
        fmts: &CachedFormats,
        outline: &ID2D1SolidColorBrush,
        track_bg: &ID2D1SolidColorBrush,
        s: f32,
    ) -> windows::core::Result<()> {
        let lbl_brush = self.brush(rgba(bright_rgb.0, bright_rgb.1, bright_rgb.2, 0.98))?;
        let val_brush = if highlight {
            self.brush(rgba(255, 232, 168, 0.98))?
        } else {
            self.brush(rgba(238, 230, 212, 0.94))?
        };
        let dot_x = x + 3.0 * s;
        let dot_y = y + 7.0 * s;
        self.draw_diamond(dot_x, dot_y, 3.4 * s, outline, true, 0.0)?;
        self.draw_diamond(dot_x, dot_y, 2.4 * s, &lbl_brush, true, 0.0)?;

        let (l_lbl, _) = self.layout(label, &fmts.status_lbl, w * 0.42, 14.0 * s)?;
        self.draw_outlined_text(&l_lbl, x + 9.5 * s, y, &lbl_brush, outline, s);

        let (l_val, _) = self.layout(val, &fmts.status_val, w * 0.58, 14.0 * s)?;
        self.draw_outlined_text(&l_val, x + w * 0.42, y, &val_brush, outline, s);

        let bar_top = y + 16.0 * s;
        let bar_rect = D2D_RECT_F {
            left: x,
            top: bar_top,
            right: x + w,
            bottom: bar_top + bar_h,
        };
        let border_brush = if highlight {
            self.brush(rgba(255, 224, 146, 0.92))?
        } else {
            self.brush(rgba(0, 0, 0, 0.88))?
        };
        unsafe {
            self.dc_rt.FillRectangle(&bar_rect, track_bg);
        }
        // 掉韧残影白条（类似法环原生血条/韧性条打击缓冲感）
        if trail_frac > frac + 0.004 {
            let tw = w * trail_frac.clamp(0.0, 1.0);
            let trail_brush = self.brush(rgba(246, 232, 198, 0.72))?;
            unsafe {
                self.dc_rt.FillRectangle(
                    &D2D_RECT_F { left: x, top: bar_top, right: x + tw, bottom: bar_top + bar_h },
                    &trail_brush,
                );
            }
        }
        if frac > 0.002 {
            let fill_w = w * frac.clamp(0.0, 1.0);
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: rgba(dark_rgb.0, dark_rgb.1, dark_rgb.2, 0.96) },
                D2D1_GRADIENT_STOP { position: 1.0, color: rgba(bright_rgb.0, bright_rgb.1, bright_rgb.2, 1.0) },
            ];
            let fill_grad = self.make_horiz_gradient(x, x + fill_w.max(1.0), &stops)?;
            unsafe {
                self.dc_rt.FillRectangle(
                    &D2D_RECT_F { left: x, top: bar_top, right: x + fill_w, bottom: bar_top + bar_h },
                    &fill_grad,
                );
            }
        }
        unsafe {
            self.dc_rt.DrawRectangle(&bar_rect, &border_brush, (0.9 * s).max(0.75), None);
        }
        Ok(())
    }

    /// 渲染菜单内交互式设置浮层（随主题换肤，返回局部命中热区列表）。
    #[allow(clippy::too_many_arguments)]
    fn render_settings_popover(
        &mut self,
        hwnd: HWND,
        cfg: &OverlayConfig,
        hovered: Option<SettingsAction>,
        dst_x: i32,
        dst_y: i32,
        width: i32,
        s: f32,
    ) -> windows::core::Result<Vec<SettingsHitbox>> {
        let pad_x = 12.0 * s;
        let pad_y = 10.0 * s;
        let cw = width as f32 - 2.0 * s;
        let inner_w = cw - pad_x * 2.0;
        let head_h = 20.0 * s;
        let style_h = 22.0 * s;
        let row_h = 21.0 * s;
        let btn_h = 22.0 * s;
        let total_h = pad_y
            + head_h
            + 7.0 * s
            + style_h
            + 5.0 * s
            + style_h
            + 7.0 * s
            + 6.0 * row_h
            + 6.0 * s
            + 2.0 * row_h
            + 6.0 * s
            + btn_h
            + 16.0 * s
            + pad_y;
        let bmp_w = width;
        let bmp_h = (total_h + 2.0 * s).ceil() as i32;

        let fmts = self.get_formats(s)?;
        let mem_dc = Self::ensure_surface_slot(&mut self.settings_surface, bmp_w, bmp_h)?;
        let mut hitboxes: Vec<SettingsHitbox> = Vec::with_capacity(18);
        let is_vanilla = cfg.ui_style == UiStyle::Vanilla;

        let draw_res = (|| -> windows::core::Result<()> {
            let bind_rect = RECT { left: 0, top: 0, right: bmp_w, bottom: bmp_h };
            unsafe {
                self.dc_rt.BindDC(mem_dc, &bind_rect)?;
                self.dc_rt.BeginDraw();
                self.dc_rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            }

            let ch = total_h;
            let bg = self.make_vert_gradient(
                0.0,
                ch,
                &[
                    D2D1_GRADIENT_STOP {
                        position: 0.0,
                        color: if is_vanilla { rgba(22, 20, 15, 0.88) } else { rgba(18, 15, 11, 0.90) },
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.0,
                        color: if is_vanilla { rgba(14, 13, 10, 0.92) } else { rgba(10, 8, 6, 0.94) },
                    },
                ],
            )?;
            let panel = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: 1.0 * s, top: 1.0 * s, right: cw - 1.0 * s, bottom: ch - 1.0 * s },
                radiusX: 3.0 * s,
                radiusY: 3.0 * s,
            };
            let bd = self.brush(rgba(196, 166, 98, if is_vanilla { 0.45 } else { 0.65 }))?;
            unsafe {
                self.dc_rt.FillRoundedRectangle(&panel, &bg);
                self.dc_rt.DrawRoundedRectangle(&panel, &bd, (0.95 * s).max(0.8), None);
            }

            let shadow = self.brush(rgba(0, 0, 0, 0.85))?;
            let b_gold = self.brush(rgba(235, 206, 134, 0.98))?;
            let b_ivory = self.brush(rgba(232, 224, 202, 0.95))?;
            let b_muted = self.brush(rgba(182, 172, 148, 0.82))?;
            let b_on_bg = self.brush(rgba(196, 160, 78, 0.34))?;
            let b_on_bd = self.brush(rgba(234, 202, 122, 0.88))?;
            let b_off_bg = self.brush(rgba(36, 32, 26, 0.56))?;
            let b_off_bd = self.brush(rgba(140, 128, 102, 0.36))?;
            let b_hov_bg = self.brush(rgba(218, 184, 102, 0.28))?;
            let b_hov_bd = self.brush(rgba(255, 232, 162, 0.96))?;

            let mut cy = pad_y;
            // 标题 + 关闭 ×
            let (lt, _) = self.layout("界面设置", &fmts.mvp, inner_w - 28.0 * s, head_h)?;
            self.draw_text(&lt, pad_x, cy, &b_gold, &shadow, s);
            let close_sz = 18.0 * s;
            let close_x = cw - pad_x - close_sz;
            let close_rect = (close_x, cy + 1.0 * s, close_sz, close_sz);
            let close_hov = hovered == Some(SettingsAction::Close);
            unsafe {
                let r = D2D_RECT_F {
                    left: close_rect.0,
                    top: close_rect.1,
                    right: close_rect.0 + close_rect.2,
                    bottom: close_rect.1 + close_rect.3,
                };
                self.dc_rt.FillRectangle(&r, if close_hov { &b_hov_bg } else { &b_off_bg });
                self.dc_rt.DrawRectangle(&r, if close_hov { &b_hov_bd } else { &b_off_bd }, 0.8 * s, None);
            }
            let (lx, lxw) = self.layout("×", &fmts.meta, close_sz, close_sz)?;
            self.draw_text(&lx, close_rect.0 + (close_sz - lxw) * 0.5, close_rect.1, &b_ivory, &shadow, s);
            hitboxes.push(SettingsHitbox { rect: close_rect, action: SettingsAction::Close });

            cy += head_h + 2.0 * s;
            let div = self.brush(rgba(186, 158, 98, 0.32))?;
            unsafe {
                self.dc_rt.DrawLine(pt(pad_x, cy), pt(cw - pad_x, cy), &div, 0.8 * s, None);
            }
            cy += 5.0 * s;

            // UI 风格三段切换
            let gap = 5.0 * s;
            let pill_w = (inner_w - gap * 2.0) / 3.0;
            for (i, (st, lbl)) in [
                (UiStyle::Vanilla, "原版"),
                (UiStyle::Gilded, "黑金"),
                (UiStyle::Classic, "经典"),
            ]
            .into_iter()
            .enumerate()
            {
                let px = pad_x + i as f32 * (pill_w + gap);
                let rect = (px, cy, pill_w, style_h);
                let action = SettingsAction::SetStyle(st);
                let active = cfg.ui_style == st;
                let hov = hovered == Some(action);
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: rect.0, top: rect.1, right: rect.0 + rect.2, bottom: rect.1 + rect.3 },
                    radiusX: 2.0 * s,
                    radiusY: 2.0 * s,
                };
                unsafe {
                    self.dc_rt.FillRoundedRectangle(&rr, if hov { &b_hov_bg } else if active { &b_on_bg } else { &b_off_bg });
                    self.dc_rt.DrawRoundedRectangle(&rr, if hov { &b_hov_bd } else if active { &b_on_bd } else { &b_off_bd }, 0.85 * s, None);
                }
                let (ll, lw) = self.layout(lbl, &fmts.meta, pill_w, style_h)?;
                self.draw_text(&ll, px + (pill_w - lw) * 0.5, cy, if active || hov { &b_gold } else { &b_ivory }, &shadow, s);
                hitboxes.push(SettingsHitbox { rect, action });
            }
            cy += style_h + 5.0 * s;

            // 量表位置切换：锁敌旁（裸浮动条） / 右上角（旧版停靠位置）
            let (l_gp, _) = self.layout("量表位置", &fmts.meta, 62.0 * s, style_h)?;
            self.draw_text(&l_gp, pad_x, cy, &b_muted, &shadow, s);
            let gp_area_x = pad_x + 60.0 * s;
            let gp_pill_w = (inner_w - 60.0 * s - gap) * 0.5;
            for (i, (gp, lbl)) in [
                (GaugePosition::Target, "锁敌旁"),
                (GaugePosition::Panel, "右上角"),
            ]
            .into_iter()
            .enumerate()
            {
                let px = gp_area_x + i as f32 * (gp_pill_w + gap);
                let rect = (px, cy, gp_pill_w, style_h);
                let action = SettingsAction::SetGaugePos(gp);
                let active = cfg.gauge_pos == gp;
                let hov = hovered == Some(action);
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: rect.0, top: rect.1, right: rect.0 + rect.2, bottom: rect.1 + rect.3 },
                    radiusX: 2.0 * s,
                    radiusY: 2.0 * s,
                };
                unsafe {
                    self.dc_rt.FillRoundedRectangle(&rr, if hov { &b_hov_bg } else if active { &b_on_bg } else { &b_off_bg });
                    self.dc_rt.DrawRoundedRectangle(&rr, if hov { &b_hov_bd } else if active { &b_on_bd } else { &b_off_bd }, 0.85 * s, None);
                }
                let (ll, lw) = self.layout(lbl, &fmts.meta, gp_pill_w, style_h)?;
                self.draw_text(&ll, px + (gp_pill_w - lw) * 0.5, cy, if active || hov { &b_gold } else { &b_ivory }, &shadow, s);
                hitboxes.push(SettingsHitbox { rect, action });
            }
            cy += style_h + 7.0 * s;

            // 开关行
            let toggles: [(&str, bool, SettingsAction); 6] = [
                ("紧凑布局 (F9)", cfg.compact, SettingsAction::ToggleCompact),
                ("锁敌削韧条", cfg.show_poise_bar, SettingsAction::TogglePoise),
                ("异常积蓄条", cfg.show_status_bars, SettingsAction::ToggleStatus),
                ("目标免疫提示", cfg.show_immunity_hint, SettingsAction::ToggleImmunity),
                ("DPS 曲线", cfg.show_sparkline, SettingsAction::ToggleSparkline),
                ("击杀预估 TTK", cfg.show_ttk, SettingsAction::ToggleTtk),
            ];
            for (lbl, on, action) in toggles {
                let row_rect = (pad_x, cy, inner_w, row_h);
                let hov = hovered == Some(action);
                if hov {
                    unsafe {
                        self.dc_rt.FillRectangle(
                            &D2D_RECT_F { left: row_rect.0 - 2.0 * s, top: cy + 1.0 * s, right: row_rect.0 + row_rect.2 + 2.0 * s, bottom: cy + row_h - 1.0 * s },
                            &b_hov_bg,
                        );
                    }
                }
                let (ll, _) = self.layout(lbl, &fmts.meta, inner_w - 42.0 * s, row_h)?;
                self.draw_text(&ll, pad_x, cy, if hov { &b_gold } else { &b_ivory }, &shadow, s);

                let sw_w = 34.0 * s;
                let sw_h = 15.0 * s;
                let sx = cw - pad_x - sw_w;
                let sy = cy + (row_h - sw_h) * 0.5;
                let sr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: sx, top: sy, right: sx + sw_w, bottom: sy + sw_h },
                    radiusX: 2.0 * s,
                    radiusY: 2.0 * s,
                };
                unsafe {
                    self.dc_rt.FillRoundedRectangle(&sr, if on { &b_on_bg } else { &b_off_bg });
                    self.dc_rt.DrawRoundedRectangle(&sr, if hov { &b_hov_bd } else if on { &b_on_bd } else { &b_off_bd }, 0.8 * s, None);
                }
                let (ls, lsw) = self.layout(if on { "开" } else { "关" }, &fmts.meta, sw_w, sw_h)?;
                self.draw_text(&ls, sx + (sw_w - lsw) * 0.5, sy, if on { &b_gold } else { &b_muted }, &shadow, s);
                hitboxes.push(SettingsHitbox { rect: row_rect, action });
                cy += row_h;
            }

            cy += 6.0 * s;
            // 数值步进：缩放 / 透明度
            let steppers: [(&str, String, SettingsAction, SettingsAction); 2] = [
                ("界面缩放", format!("{:.0}%", cfg.scale * 100.0), SettingsAction::ScaleStep(-0.05), SettingsAction::ScaleStep(0.05)),
                ("透明度", format!("{:.0}%", cfg.opacity * 100.0), SettingsAction::OpacityStep(-0.05), SettingsAction::OpacityStep(0.05)),
            ];
            for (lbl, val, act_dec, act_inc) in steppers {
                let (ll, _) = self.layout(lbl, &fmts.meta, inner_w - 88.0 * s, row_h)?;
                self.draw_text(&ll, pad_x, cy, &b_ivory, &shadow, s);
                let bsz = 18.0 * s;
                let inc_x = cw - pad_x - bsz;
                let val_w = 38.0 * s;
                let dec_x = inc_x - val_w - bsz;
                let by = cy + (row_h - bsz) * 0.5;
                for (bx, txt, act) in [(dec_x, "−", act_dec), (inc_x, "+", act_inc)] {
                    let h = hovered == Some(act);
                    let br = D2D_RECT_F { left: bx, top: by, right: bx + bsz, bottom: by + bsz };
                    unsafe {
                        self.dc_rt.FillRectangle(&br, if h { &b_hov_bg } else { &b_off_bg });
                        self.dc_rt.DrawRectangle(&br, if h { &b_hov_bd } else { &b_off_bd }, 0.8 * s, None);
                    }
                    let (lt2, lw2) = self.layout(txt, &fmts.meta, bsz, bsz)?;
                    self.draw_text(&lt2, bx + (bsz - lw2) * 0.5, by, if h { &b_gold } else { &b_ivory }, &shadow, s);
                    hitboxes.push(SettingsHitbox { rect: (bx, by, bsz, bsz), action: act });
                }
                let (lv, lvw) = self.layout(&val, &fmts.meta, val_w, row_h)?;
                self.draw_text(&lv, dec_x + bsz + (val_w - lvw) * 0.5, cy, &b_gold, &shadow, s);
                cy += row_h;
            }

            cy += 6.0 * s;
            // 底部按钮：重置位置 / 复制战报
            let ab_w = (inner_w - gap) * 0.5;
            for (i, (lbl, act)) in [
                ("重置位置", SettingsAction::ResetPos),
                ("复制战报", SettingsAction::CopyReport),
            ]
            .into_iter()
            .enumerate()
            {
                let bx = pad_x + i as f32 * (ab_w + gap);
                let rect = (bx, cy, ab_w, btn_h);
                let h = hovered == Some(act);
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: rect.0, top: rect.1, right: rect.0 + rect.2, bottom: rect.1 + rect.3 },
                    radiusX: 2.0 * s,
                    radiusY: 2.0 * s,
                };
                unsafe {
                    self.dc_rt.FillRoundedRectangle(&rr, if h { &b_hov_bg } else { &b_off_bg });
                    self.dc_rt.DrawRoundedRectangle(&rr, if h { &b_hov_bd } else { &b_off_bd }, 0.85 * s, None);
                }
                let (ll, lw) = self.layout(lbl, &fmts.meta, ab_w, btn_h)?;
                self.draw_text(&ll, bx + (ab_w - lw) * 0.5, cy, if h { &b_gold } else { &b_ivory }, &shadow, s);
                hitboxes.push(SettingsHitbox { rect, action: act });
            }
            cy += btn_h + 5.0 * s;
            let (l_hint, _) = self.layout("菜单内按住主面板可拖拽位置", &fmts.meta, inner_w, 12.0 * s)?;
            self.draw_text(&l_hint, pad_x, cy, &b_muted, &shadow, s);

            unsafe { self.dc_rt.EndDraw(None, None) }
        })();

        if draw_res.is_ok() {
            Self::present_layered(hwnd, mem_dc, dst_x, dst_y, bmp_w, bmp_h, 1.0);
        }
        draw_res.map(|()| hitboxes)
    }

    fn present_layered(hwnd: HWND, mem_dc: HDC, dst_x: i32, dst_y: i32, w: i32, h: i32, opacity: f32) {
        let dst_pt = POINT { x: dst_x, y: dst_y };
        let src_pt = POINT { x: 0, y: 0 };
        let win_size = SIZE { cx: w, cy: h };
        let alpha_u8 = (opacity.clamp(0.35, 1.0) * 255.0).round() as u8;
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha_u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&dst_pt),
                Some(&win_size),
                Some(mem_dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

fn is_key_down(vk: i32) -> bool {
    (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
}

fn show_topmost(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

fn hide_window(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

fn move_layered_window(hwnd: HWND, dst_x: i32, dst_y: i32) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            dst_x,
            dst_y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
        );
    }
}

fn run_loop() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let scene_assets = assets::find_scene_assets_dir();
    let font_paths = assets::load_font_paths(scene_assets.as_deref());
    crate::emit_log(format!(
        "assets scene_dir={} title_font={} body_font={}",
        scene_assets.as_deref().and_then(Path::to_str).unwrap_or("-"),
        font_paths.title_serif.is_some(),
        font_paths.body_serif.is_some()
    ));

    let pacer = FramePacer::new();
    let mut renderer = match Renderer::new(&font_paths) {
        Ok(r) => {
            crate::emit_log(format!(
                "overlay_init ok (tri-window v2.4 hires={})",
                pacer.is_high_res()
            ));
            r
        }
        Err(e) => {
            crate::emit_log(format!("overlay_init_err={e:?}"));
            unsafe { CoUninitialize() };
            return;
        }
    };

    let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let dps_class = w!("ErdtreeCombatHudOverlay");
    let status_class = w!("ErdtreeStatusBarsOverlay");
    let settings_class = w!("ErdtreeSettingsOverlay");
    for cls in [dps_class, status_class, settings_class] {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        unsafe { RegisterClassW(&wc) };
    }

    let ex_style =
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let Ok(dps_hwnd) = (unsafe {
        CreateWindowExW(
            ex_style,
            dps_class,
            w!("Erdtree Combat HUD"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }) else {
        crate::emit_log("overlay_create_dps_window failed".to_string());
        unsafe { CoUninitialize() };
        return;
    };

    let status_hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            status_class,
            w!("Erdtree Status Bars"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }
    .unwrap_or_default();

    let settings_hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            settings_class,
            w!("Erdtree Settings Popover"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }
    .unwrap_or_default();

    let mut game_hwnd = HWND::default();
    let mut logged_hwnd: Option<usize> = None;
    let mut logged_first_frame = false;
    let mut logged_render_err = false;
    let mut last_dps_snap: Option<HudSnapshot> = None;
    let mut last_dps_geom: Option<(i32, i32, i32, bool, UiStyle, u8, i32, bool, bool, bool, bool)> = None;
    let mut dps_shown = false;
    let mut dps_screen_rect: Option<(i32, i32, i32, i32)> = None;
    let mut gear_screen_rect: Option<(i32, i32, i32, i32)> = None;
    let mut gear_hovered;
    let mut settings_open = false;
    let mut settings_shown = false;
    let mut settings_hitboxes: Vec<SettingsHitbox> = Vec::new();
    let mut settings_origin: (i32, i32) = (0, 0);
    let mut settings_hovered: Option<SettingsAction>;
    let mut last_settings_state: Option<(OverlayConfig, Option<SettingsAction>, i32, i32, i32)> = None;
    let mut drag_state: Option<(i32, i32, i32, i32)> = None; // (cursor_x0, cursor_y0, off_x0, off_y0)

    let mut last_status_bars: Vec<StatusGaugeHud> = Vec::new();
    let mut last_status_poise: Option<(u32, u32, u16, bool)> = None;
    let mut last_status_imm: Vec<&'static str> = Vec::new();
    let mut last_status_docked: Option<UiStyle> = None;
    let mut last_status_geom: Option<(i32, i32, i32, u8, i32)> = None;
    let mut status_shown = false;
    let mut status_flipped_left = false;
    let mut smoother = AnchorSmoother::default();
    let mut bar_anim = BarAnimator::default();
    let mut last_cfg_check = Instant::now();

    let mut prev_f8 = false;
    let mut prev_f9 = false;
    let mut prev_f10 = false;
    let mut prev_f11 = false;
    let mut prev_lmb = false;
    let mut prev_copy = false;

    loop {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, Some(dps_hwnd), 0, 0, PM_REMOVE) }.as_bool() {}
        if !status_hwnd.0.is_null() {
            while unsafe { PeekMessageW(&mut msg, Some(status_hwnd), 0, 0, PM_REMOVE) }.as_bool() {}
        }
        if !settings_hwnd.0.is_null() {
            while unsafe { PeekMessageW(&mut msg, Some(settings_hwnd), 0, 0, PM_REMOVE) }.as_bool() {}
        }

        if game_hwnd.0.is_null() || !unsafe { IsWindow(Some(game_hwnd)) }.as_bool() {
            game_hwnd = game_window(dps_hwnd, status_hwnd).unwrap_or_default();
            if !game_hwnd.0.is_null() && logged_hwnd != Some(game_hwnd.0 as usize) {
                logged_hwnd = Some(game_hwnd.0 as usize);
                let mut rect = RECT::default();
                let _ = unsafe { GetClientRect(game_hwnd, &mut rect) };
                crate::emit_log(format!(
                    "overlay_game_hwnd=0x{:x} class={} rect={}x{}",
                    game_hwnd.0 as usize,
                    window_class_name(game_hwnd),
                    rect.right,
                    rect.bottom
                ));
            }
        }

        let now = Instant::now();
        if now.saturating_duration_since(last_cfg_check) >= Duration::from_secs(1) {
            last_cfg_check = now;
            if let Some(reloaded) = crate::config::reload_if_changed() {
                crate::emit_notice_short(&format!("配置已热重载 · {}", reloaded.ui_style.label()));
            }
        }

        let snap = hud_state().lock().map(|s| s.clone()).unwrap_or_default();
        let anchor_pkt = target_anchor_state().lock().map(|a| *a).unwrap_or_default();
        let anchor = anchor_pkt.anchor;

        let fg = unsafe { GetForegroundWindow() };
        let mut fg_pid = 0u32;
        if !fg.0.is_null() {
            unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)) };
        }
        let is_fg = fg == game_hwnd || fg_pid == std::process::id();
        let cursor_vis = is_fg && is_cursor_visible();

        let mut cfg = crate::config::get();
        if is_fg {
            let f8 = is_key_down(VK_F8.0 as i32);
            if f8 && !prev_f8 {
                cfg = crate::config::mutate(|c| c.visible = !c.visible);
                crate::emit_notice_short(if cfg.visible {
                    "伤害统计浮窗：已显示 (F8)"
                } else {
                    "伤害统计浮窗：已隐藏 (F8)"
                });
            }
            prev_f8 = f8;

            let f9 = is_key_down(VK_F9.0 as i32);
            if f9 && !prev_f9 {
                cfg = crate::config::mutate(|c| c.compact = !c.compact);
                crate::emit_notice_short(if cfg.compact {
                    "DPS 统计：紧凑模式 (F9)"
                } else {
                    "DPS 统计：完整模式 (F9)"
                });
            }
            prev_f9 = f9;

            let f10 = is_key_down(VK_F10.0 as i32);
            if f10 && !prev_f10 {
                cfg = crate::config::mutate(|c| c.show_target = !c.show_target);
                crate::emit_notice_short(if cfg.show_target {
                    "锁敌削韧/异常条：已开启 (F10)"
                } else {
                    "锁敌削韧/异常条：已关闭 (F10)"
                });
            }
            prev_f10 = f10;

            let f11 = is_key_down(VK_F11.0 as i32);
            if f11 && !prev_f11 {
                cfg = crate::config::mutate(|c| c.ui_style = c.ui_style.next());
                crate::emit_notice_short(&format!("UI 风格：{} (F11 / 点击齿轮打开设置)", cfg.ui_style.label()));
            }
            prev_f11 = f11;

            // 仅在鼠标指针可见时计算悬停、点击齿轮/设置浮层与主面板拖拽（零战斗误触、零拦截输入）
            let lmb = is_key_down(VK_LBUTTON.0 as i32);
            if cursor_vis && dps_shown {
                gear_hovered = gear_screen_rect.is_some_and(cursor_in_rect);
                settings_hovered = if settings_shown {
                    get_cursor_screen_pos().and_then(|(cx, cy)| {
                        let lx = (cx - settings_origin.0) as f32;
                        let ly = (cy - settings_origin.1) as f32;
                        settings_hitboxes
                            .iter()
                            .find(|h| {
                                lx >= h.rect.0
                                    && lx <= h.rect.0 + h.rect.2
                                    && ly >= h.rect.1
                                    && ly <= h.rect.1 + h.rect.3
                            })
                            .map(|h| h.action)
                    })
                } else {
                    None
                };

                if lmb && !prev_lmb {
                    if gear_hovered {
                        settings_open = !settings_open;
                    } else if settings_open && let Some(act) = settings_hovered {
                        match act {
                            SettingsAction::Close => settings_open = false,
                            SettingsAction::SetStyle(st) => {
                                cfg = crate::config::mutate(|c| c.ui_style = st);
                            }
                            SettingsAction::SetGaugePos(gp) => {
                                cfg = crate::config::mutate(|c| c.gauge_pos = gp);
                                crate::emit_notice_short(match gp {
                                    GaugePosition::Target => "量表位置：锁敌旁",
                                    GaugePosition::Panel => "量表位置：右上角面板下方",
                                });
                            }
                            SettingsAction::ToggleCompact => {
                                cfg = crate::config::mutate(|c| c.compact = !c.compact);
                            }
                            SettingsAction::TogglePoise => {
                                cfg = crate::config::mutate(|c| c.show_poise_bar = !c.show_poise_bar);
                            }
                            SettingsAction::ToggleStatus => {
                                cfg = crate::config::mutate(|c| c.show_status_bars = !c.show_status_bars);
                            }
                            SettingsAction::ToggleImmunity => {
                                cfg = crate::config::mutate(|c| c.show_immunity_hint = !c.show_immunity_hint);
                            }
                            SettingsAction::ToggleSparkline => {
                                cfg = crate::config::mutate(|c| c.show_sparkline = !c.show_sparkline);
                            }
                            SettingsAction::ToggleTtk => {
                                cfg = crate::config::mutate(|c| c.show_ttk = !c.show_ttk);
                            }
                            SettingsAction::ScaleStep(delta) => {
                                cfg = crate::config::mutate(|c| {
                                    c.scale = ((c.scale + delta) * 20.0).round() / 20.0;
                                });
                            }
                            SettingsAction::OpacityStep(delta) => {
                                cfg = crate::config::mutate(|c| {
                                    c.opacity = ((c.opacity + delta) * 20.0).round() / 20.0;
                                });
                            }
                            SettingsAction::ResetPos => {
                                cfg = crate::config::mutate(|c| {
                                    c.offset_x = 0;
                                    c.offset_y = 0;
                                    c.status_offset_x = 52;
                                    c.status_offset_y = 0;
                                });
                                crate::emit_notice_short("界面位置已重置");
                            }
                            SettingsAction::CopyReport => {
                                crate::copy_latest_report_to_clipboard();
                            }
                        }
                    } else if settings_open
                        && dps_screen_rect.is_some_and(cursor_in_rect)
                        && let Some((cx, cy)) = get_cursor_screen_pos()
                    {
                        drag_state = Some((cx, cy, cfg.offset_x, cfg.offset_y));
                    }
                } else if lmb
                    && let Some((x0, y0, ox0, oy0)) = drag_state
                    && let Some((cx, cy)) = get_cursor_screen_pos()
                {
                    cfg = crate::config::update_transient(|c| {
                        c.offset_x = ox0 + (cx - x0);
                        c.offset_y = oy0 + (cy - y0);
                    });
                } else if !lmb && drag_state.take().is_some() {
                    crate::config::save();
                }
            } else {
                gear_hovered = false;
                settings_hovered = None;
                settings_open = false;
                if drag_state.take().is_some() {
                    crate::config::save();
                }
            }
            prev_lmb = lmb;

            let copy_chord = is_key_down(VK_CONTROL.0 as i32)
                && is_key_down(VK_SHIFT.0 as i32)
                && is_key_down(b'C' as i32);
            if copy_chord && !prev_copy {
                crate::copy_latest_report_to_clipboard();
            }
            prev_copy = copy_chord;
        } else {
            prev_f8 = false;
            prev_f9 = false;
            prev_f10 = false;
            prev_f11 = false;
            prev_lmb = false;
            prev_copy = false;
            gear_hovered = false;
            settings_hovered = None;
            settings_open = false;
            if drag_state.take().is_some() {
                crate::config::save();
            }
        }

        let mut client_rect = RECT::default();
        let has_game_rect = !game_hwnd.0.is_null()
            && cfg.visible
            && is_fg
            && !unsafe { IsIconic(game_hwnd) }.as_bool()
            && unsafe { GetClientRect(game_hwnd, &mut client_rect) }.is_ok()
            && client_rect.right > 200
            && client_rect.bottom > 200;

        if !has_game_rect {
            STATUS_TRACKING_ACTIVE.store(false, Ordering::Relaxed);
            settings_open = false;
            if dps_shown {
                hide_window(dps_hwnd);
                dps_shown = false;
                dps_screen_rect = None;
                gear_screen_rect = None;
            }
            if settings_shown && !settings_hwnd.0.is_null() {
                hide_window(settings_hwnd);
                settings_shown = false;
            }
            if status_shown && !status_hwnd.0.is_null() {
                hide_window(status_hwnd);
                status_shown = false;
                status_flipped_left = false;
                smoother.reset();
                bar_anim.reset();
            }
            pacer.wait_ms(80, false);
            continue;
        }

        let client_w = client_rect.right;
        let client_h = client_rect.bottom;
        let s = ((client_h as f32 / 1080.0) * cfg.scale).clamp(0.60, 2.2);
        let alpha_u8 = (cfg.opacity.clamp(0.35, 1.0) * 255.0).round() as u8;
        let scale_key = (s * 100.0).round() as i32;

        let mut origin = POINT { x: 0, y: 0 };
        unsafe {
            let _ = ClientToScreen(game_hwnd, &mut origin);
        }

        // 先计算右上角 DPS 面板几何，确保锁敌条先完成高精度平移，不被 DPS 面板重绘拖慢。
        let dps_card_w = (if cfg.compact { 268.0 } else { 336.0 } * s).round() as i32;
        let margin_r = (24.0 * s).max(client_w as f32 * 0.016);
        let top_y = (22.0 * s).max(client_h as f32 * 0.02) + 108.0 * s;
        let dps_x = origin.x + client_w - margin_r.round() as i32 - dps_card_w + cfg.offset_x;
        let dps_y = origin.y + top_y.round() as i32 + cfg.offset_y;
        let dps_est_h = (240.0 * s).round() as i32;
        let dps_rect = (dps_x, dps_y, dps_card_w, dps_est_h);
        let show_dps = snap.visible && !snap.party_rows.is_empty();

        // ---- 窗口 2：锁定敌人身边的无 UI 裸削韧条（含掉韧白条残影）与异常积蓄条 ----
        let active_bars: Vec<StatusGaugeHud> = if cfg.show_target && cfg.show_status_bars {
            snap.target
                .as_ref()
                .filter(|t| t.is_locked)
                .map(|t| {
                    t.status_gauges
                        .iter()
                        .filter(|g| g.buildup > 0 || g.just_procced)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let poise_bar: Option<(u32, u32, u16, bool)> = if cfg.show_target && cfg.show_poise_bar {
            snap.target.as_ref().and_then(|t| {
                if t.is_locked
                    && t.poise_max_tenths > 0
                    && (t.poise_broken || t.poise_cur_tenths < t.poise_max_tenths)
                {
                    Some((
                        t.poise_cur_tenths,
                        t.poise_max_tenths,
                        t.poise_recover_tenths,
                        t.poise_broken,
                    ))
                } else {
                    None
                }
            })
        } else {
            None
        };

        let immune_labels: Vec<&'static str> = if cfg.show_target && cfg.show_immunity_hint {
            snap.target
                .as_ref()
                .filter(|t| t.is_locked)
                .map(|t| t.immune_labels.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let is_docked = cfg.gauge_pos == GaugePosition::Panel;
        let docked_style = is_docked.then_some(cfg.ui_style);
        let should_show_status = !status_hwnd.0.is_null()
            && (is_docked || anchor.valid)
            && (!active_bars.is_empty() || poise_bar.is_some() || !immune_labels.is_empty());
        STATUS_TRACKING_ACTIVE.store(should_show_status && !is_docked, Ordering::Relaxed);

        if !should_show_status {
            if status_shown && !status_hwnd.0.is_null() {
                hide_window(status_hwnd);
                status_shown = false;
                status_flipped_left = false;
                smoother.reset();
                bar_anim.reset();
            }
        } else {
            let track_sel = if is_docked { 0 } else { anchor.selector };
            let dt_anim = bar_anim.prepare_target(track_sel, now);
            let poise_anim = poise_bar.map(|(cur_t, max_t, rec_t, broken)| {
                let target_frac = if broken {
                    1.0
                } else {
                    (cur_t as f32 / max_t.max(1) as f32).clamp(0.0, 1.0)
                };
                let (df, tf) = bar_anim.step_poise(target_frac, dt_anim, now);
                (cur_t, max_t, rec_t, broken, df, tf)
            });
            let animated_bars: Vec<(StatusGaugeHud, f32)> = active_bars
                .iter()
                .map(|g| {
                    let target_frac = if g.just_procced {
                        1.0
                    } else {
                        (g.buildup as f32 / g.max.max(1) as f32).clamp(0.0, 1.0)
                    };
                    let (df, _) = bar_anim.step_status(g.kind, target_frac, dt_anim, now);
                    (g.clone(), df)
                })
                .collect();
            let anim_poise_sig = poise_anim.map(|(_, _, _, _, df, tf)| (df, tf));
            let anim_bars_sig: Vec<(u8, f32)> = animated_bars.iter().map(|(g, df)| (g.kind, *df)).collect();
            let anim_changed = bar_anim.animation_changed(anim_poise_sig, &anim_bars_sig);

            let (st_x, st_y, bar_w) = if is_docked {
                let actual_dps_h = dps_screen_rect.map_or(dps_est_h, |r| r.3);
                let dy = if show_dps || dps_shown {
                    dps_y + actual_dps_h + (5.0 * s).round() as i32
                } else {
                    dps_y
                };
                (dps_x, dy, dps_card_w)
            } else {
                let bar_w = (146.0 * s).round() as i32;
                let est_rows = active_bars.len() + usize::from(poise_bar.is_some());
                let imm_est = if immune_labels.is_empty() { 0.0 } else { 15.0 };
                let est_h = ((8.0 + imm_est + est_rows as f32 * 28.0) * s).ceil() as i32;

                let (vp_x, vp_y, vp_w, vp_h) = active_viewport_rect(client_w, client_h, anchor.cam_aspect);
                let raw_target_x = vp_x + anchor.norm_x.clamp(-0.1, 1.1) * vp_w;
                let raw_target_y = vp_y + anchor.norm_y.clamp(-0.1, 1.1) * vp_h;
                let prev_sel = smoother.selector;
                let (sm_x, sm_y) = smoother.step(&anchor_pkt, raw_target_x, raw_target_y, s, now);
                if prev_sel != anchor.selector {
                    status_flipped_left = false;
                }

                let right_x = origin.x + (sm_x + cfg.status_offset_x as f32 * s).round() as i32;
                let mut st_y =
                    origin.y + (sm_y - est_h as f32 * 0.5 + cfg.status_offset_y as f32 * s).round() as i32;

                let min_x = origin.x + (14.0 * s).round() as i32;
                let max_x = origin.x + client_w - bar_w - (14.0 * s).round() as i32;
                let min_y = origin.y + (14.0 * s).round() as i32;
                let max_y = origin.y + client_h - est_h - (14.0 * s).round() as i32;

                let flip_pad = (24.0 * s).round() as i32;
                let dps_active_for_flip = show_dps || dps_shown;
                let want_flip = if status_flipped_left {
                    right_x > max_x - flip_pad
                        || (dps_active_for_flip
                            && rects_overlap(
                                (right_x - flip_pad, st_y, bar_w + flip_pad * 2, est_h),
                                dps_rect,
                            ))
                } else {
                    right_x > max_x
                        || (dps_active_for_flip && rects_overlap((right_x, st_y, bar_w, est_h), dps_rect))
                };
                status_flipped_left = want_flip;

                let mut st_x = if want_flip {
                    origin.x + (sm_x - cfg.status_offset_x.abs() as f32 * s).round() as i32 - bar_w
                } else {
                    right_x
                };
                st_x = st_x.clamp(min_x, max_x.max(min_x));
                st_y = st_y.clamp(min_y, max_y.max(min_y));
                (st_x, st_y, bar_w)
            };

            let status_geom = (st_x, st_y, bar_w, alpha_u8, scale_key);
            let status_style_changed = last_status_docked != docked_style
                || last_status_geom
                    .is_none_or(|(_, _, w, a, sk)| (w, a, sk) != (bar_w, alpha_u8, scale_key));
            let status_content_changed = last_status_bars != active_bars
                || last_status_poise != poise_bar
                || last_status_imm != immune_labels
                || anim_changed;
            if !status_shown || status_content_changed || status_style_changed {
                match renderer.render_status_bars(
                    status_hwnd,
                    &animated_bars,
                    poise_anim,
                    &immune_labels,
                    docked_style,
                    st_x,
                    st_y,
                    bar_w,
                    s,
                    cfg.opacity,
                ) {
                    Ok(()) => {
                        if !status_shown {
                            show_topmost(status_hwnd);
                            status_shown = true;
                        }
                        last_status_bars = active_bars;
                        last_status_poise = poise_bar;
                        last_status_imm = immune_labels;
                        last_status_docked = docked_style;
                        last_status_geom = Some(status_geom);
                    }
                    Err(e) => {
                        if !logged_render_err {
                            logged_render_err = true;
                            crate::emit_log(format!("status_overlay_render_err={e:?}"));
                        }
                    }
                }
            } else if last_status_geom != Some(status_geom) {
                move_layered_window(status_hwnd, st_x, st_y);
                last_status_geom = Some(status_geom);
            }
        }

        // ---- 窗口 1：右上角 DPS 统计卡（与 run_clock 同宽 336*s 严丝对齐） ----
        if !show_dps {
            if dps_shown {
                hide_window(dps_hwnd);
                dps_shown = false;
                dps_screen_rect = None;
                gear_screen_rect = None;
                settings_open = false;
            }
        } else {
            let dps_geom = (
                dps_x,
                dps_y,
                dps_card_w,
                cfg.compact,
                cfg.ui_style,
                alpha_u8,
                scale_key,
                gear_hovered,
                settings_open,
                cfg.show_sparkline,
                cfg.show_ttk,
            );
            let dps_changed = last_dps_geom != Some(dps_geom)
                || last_dps_snap.as_ref().is_none_or(|prev| {
                    prev.visible != snap.visible
                        || prev.in_combat != snap.in_combat
                        || prev.player_count != snap.player_count
                        || prev.player_damage != snap.player_damage
                        || prev.total_enemy_damage != snap.total_enemy_damage
                        || prev.dps != snap.dps
                        || prev.peak_dps != snap.peak_dps
                        || prev.dps_history != snap.dps_history
                        || prev.ttk_secs != snap.ttk_secs
                        || prev.max_hit != snap.max_hit
                        || prev.new_max_hit_highlight != snap.new_max_hit_highlight
                        || prev.dodges != snap.dodges
                        || prev.taken_damage != snap.taken_damage
                        || prev.run_player_damage != snap.run_player_damage
                        || prev.duration_ms != snap.duration_ms
                        || prev.party_rows != snap.party_rows
                        || prev.mvp != snap.mvp
                });
            if !dps_shown || dps_changed {
                match renderer.render_dps_card(
                    dps_hwnd,
                    &snap,
                    &cfg,
                    dps_x,
                    dps_y,
                    dps_card_w,
                    s,
                    gear_hovered,
                    settings_open,
                ) {
                    Ok((gx, gy, gw, gh)) => {
                        let actual_h = renderer.dps_surface.as_ref().map_or(dps_est_h, |sf| sf.h);
                        dps_screen_rect = Some((dps_x, dps_y, dps_card_w, actual_h));
                        gear_screen_rect = Some((
                            dps_x + gx.round() as i32 - 4,
                            dps_y + gy.round() as i32 - 4,
                            gw.round() as i32 + 8,
                            gh.round() as i32 + 8,
                        ));
                        if !dps_shown {
                            show_topmost(dps_hwnd);
                            dps_shown = true;
                        }
                        if !logged_first_frame {
                            logged_first_frame = true;
                            crate::emit_log(format!(
                                "overlay_first_frame style={} dst=({dps_x},{dps_y}) width={dps_card_w} client={client_w}x{client_h} rows={}",
                                cfg.ui_style.as_str(),
                                snap.party_rows.len()
                            ));
                        }
                        last_dps_snap = Some(snap.clone());
                        last_dps_geom = Some(dps_geom);
                    }
                    Err(e) => {
                        if !logged_render_err {
                            logged_render_err = true;
                            crate::emit_log(format!("overlay_render_err={e:?}"));
                        }
                    }
                }
            }
        }

        // ---- 窗口 3：设置浮层（仅在菜单鼠标指针可见且点击齿轮后显示） ----
        if !settings_open || !dps_shown || !cursor_vis || settings_hwnd.0.is_null() {
            if settings_shown && !settings_hwnd.0.is_null() {
                hide_window(settings_hwnd);
                settings_shown = false;
                last_settings_state = None;
            }
        } else {
            let sp_w = (268.0 * s).round() as i32;
            let actual_dps_h = dps_screen_rect.map_or(dps_est_h, |r| r.3);
            let docked_extra_h = if is_docked && status_shown {
                renderer
                    .status_surface
                    .as_ref()
                    .map_or(0, |sf| sf.h + (5.0 * s).round() as i32)
            } else {
                0
            };
            let mut sp_x = dps_x + dps_card_w - sp_w;
            let mut sp_y = dps_y + actual_dps_h + docked_extra_h + (6.0 * s).round() as i32;
            let sp_est_h = (310.0 * s).round() as i32;
            if sp_y + sp_est_h > origin.y + client_h - 10 {
                sp_y = (dps_y - sp_est_h - (6.0 * s).round() as i32).max(origin.y + 10);
            }
            sp_x = sp_x.clamp(origin.x + 10, (origin.x + client_w - sp_w - 10).max(origin.x + 10));
            settings_origin = (sp_x, sp_y);

            let sp_state = (cfg.clone(), settings_hovered, sp_x, sp_y, scale_key);
            if !settings_shown || last_settings_state.as_ref() != Some(&sp_state) {
                if let Ok(hbs) = renderer.render_settings_popover(
                    settings_hwnd,
                    &cfg,
                    settings_hovered,
                    sp_x,
                    sp_y,
                    sp_w,
                    s,
                ) {
                    settings_hitboxes = hbs;
                    if !settings_shown {
                        show_topmost(settings_hwnd);
                        settings_shown = true;
                    }
                    last_settings_state = Some(sp_state);
                }
            }
        }

        if status_shown && !is_docked {
            pacer.wait_ms(7, true);
        } else if status_shown || settings_shown {
            pacer.wait_ms(16, false);
        } else {
            pacer.wait_ms(if dps_shown { 33 } else { 80 }, false);
        }
    }

    #[allow(unreachable_code)]
    unsafe {
        let _ = DestroyWindow(dps_hwnd);
        if !status_hwnd.0.is_null() {
            let _ = DestroyWindow(status_hwnd);
        }
        if !settings_hwnd.0.is_null() {
            let _ = DestroyWindow(settings_hwnd);
        }
        CoUninitialize();
    }
}
