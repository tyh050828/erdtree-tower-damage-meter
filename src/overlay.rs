//! 纯客户端双窗口透明置顶 Direct2D / DirectWrite 渲染器（零 DX12 Hook 冲突、完全鼠标穿透）。
//!
//! - 窗口 1（`ErdtreeCombatHudOverlay`）：右上角「本局用时」正下方，采用艾尔登法环古铜金浮雕风格
//!   大修 UI（官方职业头像框、发光渐变占比条、衬线字体、角花边框、顶部微徽章与底栏总计）。
//! - 窗口 2（`ErdtreeStatusBarsOverlay`）：无背景、无边框、无标题的裸浮动异常积蓄条，
//!   实时世界坐标投影贴靠在锁定的敌人旁边；BOSS 累计了什么异常属性才显示什么条，绝不显示多余空条。

use std::collections::HashMap;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Bitmap,
    ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1LinearGradientBrush,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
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
    GetAsyncKeyState, VK_CONTROL, VK_F8, VK_F9, VK_F10, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, GWL_EXSTYLE, GetClassNameW,
    GetClientRect, GetForegroundWindow, GetWindowLongW, GetWindowThreadProcessId, HTTRANSPARENT,
    HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, MA_NOACTIVATE, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, w};
use windows_numerics::Vector2;

use crate::assets::{self, FontPaths, PortraitImage};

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
    /// Normalized viewport position in `[0..1]` (`0.5, 0.5` = screen center).
    pub norm_x: f32,
    pub norm_y: f32,
}

static HUD_STATE: OnceLock<Mutex<HudSnapshot>> = OnceLock::new();
static TARGET_ANCHOR: OnceLock<Mutex<TargetScreenAnchor>> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);

fn hud_state() -> &'static Mutex<HudSnapshot> {
    HUD_STATE.get_or_init(|| Mutex::new(HudSnapshot::default()))
}

fn target_anchor_state() -> &'static Mutex<TargetScreenAnchor> {
    TARGET_ANCHOR.get_or_init(|| Mutex::new(TargetScreenAnchor::default()))
}

pub(crate) fn update(snapshot: HudSnapshot) {
    if let Ok(mut slot) = hud_state().lock()
        && *slot != snapshot
    {
        *slot = snapshot;
    }
}

pub(crate) fn update_target_anchor(anchor: TargetScreenAnchor) {
    if let Ok(mut slot) = target_anchor_state().lock() {
        *slot = anchor;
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

/// 玩家槽位配色（严格参考设计图：本人古铜金 / 队友1猩红 / 队友2辉石蓝 / 队友3苔翠 / 队友4暮紫）。
fn player_palette(color_idx: u8) -> ((u8, u8, u8), (u8, u8, u8), (u8, u8, u8)) {
    // (bar_dark, bar_bright, accent_text_and_frame)
    match color_idx {
        0 => ((148, 108, 36), (255, 224, 128), (236, 198, 104)), // 金
        1 => ((128, 30, 26), (222, 74, 62), (218, 86, 74)),     // 红
        2 => ((28, 76, 134), (82, 166, 242), (96, 174, 240)),   // 蓝
        3 => ((34, 106, 68), (108, 212, 146), (118, 210, 150)), // 绿
        4 => ((92, 54, 138), (192, 142, 240), (186, 142, 232)), // 紫
        _ => ((74, 68, 58), (164, 152, 132), (168, 156, 136)),  // 骨灰/异常
    }
}

fn status_palette(kind: u8) -> ((u8, u8, u8), (u8, u8, u8)) {
    // (dark, bright)
    match kind {
        0 => ((142, 34, 34), (242, 98, 92)),   // 出血
        1 => ((38, 118, 168), (138, 222, 255)), // 冻伤
        2 => ((138, 44, 72), (234, 122, 154)), // 腐败
        3 => ((58, 118, 44), (150, 226, 122)), // 中毒
        4 => ((96, 66, 156), (196, 162, 248)), // 催眠
        5 => ((172, 98, 22), (255, 194, 86)),  // 发狂
        6 => ((92, 82, 58), (198, 184, 148)),  // 咒死
        _ => ((118, 104, 78), (222, 206, 172)),
    }
}

fn ping_color(ms: u32) -> (u8, u8, u8) {
    if ms < 60 {
        (132, 206, 138)
    } else if ms <= 120 {
        (234, 196, 108)
    } else {
        (228, 114, 106)
    }
}

fn archetype_monogram(archetype: Option<u8>) -> &'static str {
    match archetype {
        Some(0) => "骑",
        Some(2) => "勇",
        Some(3) => "瞳",
        Some(4) => "星",
        Some(5) => "预",
        Some(6) => "密",
        Some(7) => "影",
        Some(8) => "愚",
        _ => "褪",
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
    monogram: IDWriteTextFormat,
    status_lbl: IDWriteTextFormat,
    status_val: IDWriteTextFormat,
}

struct CachedBarBrush {
    key: (u8, i32), // (color_idx, quantized_width)
    brush: ID2D1LinearGradientBrush,
}

struct PanelGradients {
    size_key: (i32, i32),
    bg: ID2D1LinearGradientBrush,
    top_wash: ID2D1LinearGradientBrush,
    gloss: ID2D1LinearGradientBrush,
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
    solid_brushes: HashMap<u32, ID2D1SolidColorBrush>,
    panel_grads: Option<PanelGradients>,
    bar_brushes: Vec<CachedBarBrush>,
    portrait_bitmaps: HashMap<u8, ID2D1Bitmap>,
    portraits_raw: HashMap<u8, PortraitImage>,
}

impl Renderer {
    fn new(font_paths: &FontPaths, portraits_raw: HashMap<u8, PortraitImage>) -> windows::core::Result<Self> {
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
            solid_brushes: HashMap::with_capacity(48),
            panel_grads: None,
            bar_brushes: Vec::with_capacity(12),
            portrait_bitmaps: HashMap::new(),
            portraits_raw,
        })
    }

    fn ensure_portraits_uploaded(&mut self) {
        if !self.portrait_bitmaps.is_empty() || self.portraits_raw.is_empty() {
            return;
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        for (&archetype, img) in &self.portraits_raw {
            let size = D2D_SIZE_U {
                width: img.width,
                height: img.height,
            };
            let pitch = img.width * 4;
            if let Ok(bmp) = unsafe {
                self.dc_rt
                    .CreateBitmap(size, Some(img.bgra_premul.as_ptr().cast()), pitch, &props)
            } {
                self.portrait_bitmaps.insert(archetype, bmp);
            }
        }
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
            title: self.make_format(true, 19.5 * s, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            mvp: self.make_format(false, 11.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            mvp_right: self.make_format(false, 11.0 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            name: self.make_format(false, 15.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            meta: self.make_format(false, 10.5 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            dps_val: self.make_format(true, 19.5 * s, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            dps_unit: self.make_format(false, 10.5 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            share_pct: self.make_format(false, 13.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            footer_left: self.make_format(false, 12.0 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            footer_right: self.make_format(false, 12.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            monogram: self.make_format(true, 17.5 * s, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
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

    fn get_panel_grads(&mut self, w: f32, h: f32) -> windows::core::Result<(ID2D1LinearGradientBrush, ID2D1LinearGradientBrush, ID2D1LinearGradientBrush)> {
        let key = (w.round() as i32, h.round() as i32);
        if let Some(cached) = &self.panel_grads
            && cached.size_key == key
        {
            return Ok((cached.bg.clone(), cached.top_wash.clone(), cached.gloss.clone()));
        }
        let bg_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(24, 19, 13, 0.90),
            },
            D2D1_GRADIENT_STOP {
                position: 0.52,
                color: rgba(16, 13, 9, 0.92),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(10, 8, 6, 0.95),
            },
        ];
        let bg_col = unsafe {
            self.dc_rt
                .CreateGradientStopCollection(&bg_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
        };
        let bg = unsafe {
            self.dc_rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt(0.0, 0.0),
                    endPoint: pt(0.0, h),
                },
                None,
                &bg_col,
            )?
        };

        let wash_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(210, 170, 88, 0.14),
            },
            D2D1_GRADIENT_STOP {
                position: 0.6,
                color: rgba(188, 146, 68, 0.04),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(188, 146, 68, 0.0),
            },
        ];
        let wash_col = unsafe {
            self.dc_rt
                .CreateGradientStopCollection(&wash_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
        };
        let top_wash = unsafe {
            self.dc_rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt(0.0, 0.0),
                    endPoint: pt(0.0, (h * 0.34).max(32.0)),
                },
                None,
                &wash_col,
            )?
        };

        let gloss_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(255, 248, 224, 0.32),
            },
            D2D1_GRADIENT_STOP {
                position: 0.55,
                color: rgba(255, 244, 212, 0.06),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(0, 0, 0, 0.24),
            },
        ];
        let gloss_col = unsafe {
            self.dc_rt
                .CreateGradientStopCollection(&gloss_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
        };
        let gloss = unsafe {
            self.dc_rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt(0.0, 0.0),
                    endPoint: pt(0.0, 1.0),
                },
                None,
                &gloss_col,
            )?
        };
        self.panel_grads = Some(PanelGradients {
            size_key: key,
            bg: bg.clone(),
            top_wash: top_wash.clone(),
            gloss: gloss.clone(),
        });
        Ok((bg, top_wash, gloss))
    }

    fn get_bar_gradient(
        &mut self,
        color_idx: u8,
        bar_x: f32,
        bar_fill_w: f32,
    ) -> windows::core::Result<ID2D1LinearGradientBrush> {
        let q_w = (bar_fill_w.round() as i32).max(1);
        let key = (color_idx, q_w);
        if let Some(entry) = self.bar_brushes.iter().find(|e| e.key == key) {
            unsafe {
                entry.brush.SetStartPoint(pt(bar_x, 0.0));
                entry.brush.SetEndPoint(pt(bar_x + bar_fill_w.max(1.0), 0.0));
            }
            return Ok(entry.brush.clone());
        }
        let (dark, bright, _) = player_palette(color_idx);
        let mid = (
            ((u16::from(dark.0) + u16::from(bright.0)) / 2) as u8,
            ((u16::from(dark.1) + u16::from(bright.1)) / 2) as u8,
            ((u16::from(dark.2) + u16::from(bright.2)) / 2) as u8,
        );
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(dark.0, dark.1, dark.2, 0.90),
            },
            D2D1_GRADIENT_STOP {
                position: 0.65,
                color: rgba(mid.0, mid.1, mid.2, 0.98),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(bright.0, bright.1, bright.2, 1.0),
            },
        ];
        let col = unsafe {
            self.dc_rt
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
        };
        let brush = unsafe {
            self.dc_rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt(bar_x, 0.0),
                    endPoint: pt(bar_x + bar_fill_w.max(1.0), 0.0),
                },
                None,
                &col,
            )?
        };
        if self.bar_brushes.len() > 48 {
            self.bar_brushes.clear();
        }
        self.bar_brushes.push(CachedBarBrush {
            key,
            brush: brush.clone(),
        });
        Ok(brush)
    }

    fn make_horiz_fade_brush(
        &self,
        x0: f32,
        x1: f32,
        rgb: (u8, u8, u8),
        edge_a: f32,
        mid_a: f32,
    ) -> windows::core::Result<ID2D1LinearGradientBrush> {
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(rgb.0, rgb.1, rgb.2, edge_a),
            },
            D2D1_GRADIENT_STOP {
                position: 0.12,
                color: rgba(rgb.0, rgb.1, rgb.2, mid_a),
            },
            D2D1_GRADIENT_STOP {
                position: 0.88,
                color: rgba(rgb.0, rgb.1, rgb.2, mid_a),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(rgb.0, rgb.1, rgb.2, edge_a),
            },
        ];
        let col = unsafe {
            self.dc_rt
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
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
                pt(x + 1.0 * s, y + 1.2 * s),
                layout,
                shadow,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
            self.dc_rt
                .DrawTextLayout(pt(x, y), layout, fg, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }

    /// 4向描边阴影文字，用于无背景盒子的裸浮动抗性条，保证在任何雪地/金光/火焰场景都清晰锐利。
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

    /// 绘制艾尔登法环黄金树微徽章（Header 左侧主徽记）。
    fn draw_elden_ring_emblem(&mut self, cx: f32, cy: f32, r: f32, s: f32) -> windows::core::Result<()> {
        let glow_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(238, 198, 102, 0.28),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(238, 198, 102, 0.0),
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
                    radiusX: r * 1.45,
                    radiusY: r * 1.45,
                },
                None,
                &glow_col,
            )?
        };
        unsafe {
            self.dc_rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: pt(cx, cy),
                    radiusX: r * 1.45,
                    radiusY: r * 1.45,
                },
                &glow,
            );
        }

        let b_gold = self.brush(rgba(232, 196, 110, 0.94))?;
        let b_dim = self.brush(rgba(198, 160, 82, 0.72))?;
        let sw = (1.15 * s).max(0.9);
        unsafe {
            // 三个交错大环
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
            // 中轴卢恩竖线
            self.dc_rt
                .DrawLine(pt(cx, cy - r * 0.96), pt(cx, cy + r * 0.86), &b_gold, sw * 1.05, None);
            // 顶部弧形花冠
            self.dc_rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: pt(cx, cy - r * 0.60),
                    radiusX: r * 0.56,
                    radiusY: r * 0.16,
                },
                &b_dim,
                sw * 0.85,
                None,
            );
            // 外圈微弱符文圆环
            self.dc_rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: pt(cx, cy + r * 0.04),
                    radiusX: r * 0.86,
                    radiusY: r * 0.86,
                },
                &b_dim,
                sw * 0.65,
                None,
            );
        }
        Ok(())
    }

    /// 绘制右上角两个精致方框提示徽章（设置/异常条开关 + 展开/紧凑模式指示）。
    fn draw_header_badges(
        &mut self,
        right_x: f32,
        cy: f32,
        s: f32,
        cfg: &crate::config::OverlayConfig,
    ) -> windows::core::Result<()> {
        let box_sz = 20.0 * s;
        let gap = 5.0 * s;
        let top = cy - box_sz * 0.5;
        let bg = self.brush(rgba(18, 14, 10, 0.72))?;
        let bd_dim = self.brush(rgba(156, 130, 80, 0.42))?;
        let bd_on = self.brush(rgba(222, 186, 102, 0.78))?;

        // 右侧：展开/紧凑箭头徽章（反映 F9 compact 状态）
        let bx2 = right_x - box_sz;
        let bd2 = if cfg.compact { &bd_on } else { &bd_dim };
        let icon2 = if cfg.compact {
            self.brush(rgba(238, 206, 126, 0.96))?
        } else {
            self.brush(rgba(202, 182, 142, 0.80))?
        };
        unsafe {
            let r2 = D2D_RECT_F {
                left: bx2,
                top,
                right: bx2 + box_sz,
                bottom: top + box_sz,
            };
            self.dc_rt.FillRectangle(&r2, &bg);
            self.dc_rt.DrawRectangle(&r2, bd2, 0.9 * s, None);
            let p1 = pt(bx2 + box_sz * 0.28, top + box_sz * 0.72);
            let p2 = pt(bx2 + box_sz * 0.72, top + box_sz * 0.28);
            self.dc_rt.DrawLine(p1, p2, &icon2, 1.2 * s, None);
            self.dc_rt.DrawLine(p2, pt(p2.X - 4.5 * s, p2.Y), &icon2, 1.15 * s, None);
            self.dc_rt.DrawLine(p2, pt(p2.X, p2.Y + 4.5 * s), &icon2, 1.15 * s, None);
        }

        // 左侧：齿轮/太阳徽章（反映 F10 锁敌异常条状态）
        let bx1 = bx2 - gap - box_sz;
        let bd1 = if cfg.show_target { &bd_on } else { &bd_dim };
        let icon1 = if cfg.show_target {
            self.brush(rgba(232, 196, 114, 0.92))?
        } else {
            self.brush(rgba(156, 142, 120, 0.56))?
        };
        let gx = bx1 + box_sz * 0.5;
        let gy = top + box_sz * 0.5;
        unsafe {
            let r1 = D2D_RECT_F {
                left: bx1,
                top,
                right: bx1 + box_sz,
                bottom: top + box_sz,
            };
            self.dc_rt.FillRectangle(&r1, &bg);
            self.dc_rt.DrawRectangle(&r1, bd1, 0.9 * s, None);
            self.dc_rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: pt(gx, gy),
                    radiusX: 3.6 * s,
                    radiusY: 3.6 * s,
                },
                &icon1,
                1.15 * s,
                None,
            );
            for i in 0..8 {
                let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (sn, cs) = ang.sin_cos();
                self.dc_rt.DrawLine(
                    pt(gx + cs * 4.5 * s, gy + sn * 4.5 * s),
                    pt(gx + cs * 6.3 * s, gy + sn * 6.3 * s),
                    &icon1,
                    1.1 * s,
                    None,
                );
            }
        }
        Ok(())
    }

    /// 四角艾尔登法环古典金属卷角装饰。
    fn draw_corner_flourishes(&mut self, left: f32, top: f32, right: f32, bottom: f32, s: f32) -> windows::core::Result<()> {
        let col = self.brush(rgba(218, 184, 108, 0.72))?;
        let dot = self.brush(rgba(240, 212, 140, 0.85))?;
        let l1 = 10.0 * s;
        let l2 = 4.5 * s;
        let sw = (1.2 * s).max(0.9);
        unsafe {
            // Top-left
            self.dc_rt.DrawLine(pt(left, top), pt(left + l1, top), &col, sw, None);
            self.dc_rt.DrawLine(pt(left, top), pt(left, top + l1), &col, sw, None);
            self.dc_rt.DrawLine(pt(left + 3.0 * s, top + 3.0 * s), pt(left + 3.0 * s + l2, top + 3.0 * s), &col, 0.75 * s, None);
            self.dc_rt.DrawLine(pt(left + 3.0 * s, top + 3.0 * s), pt(left + 3.0 * s, top + 3.0 * s + l2), &col, 0.75 * s, None);
            // Top-right
            self.dc_rt.DrawLine(pt(right - l1, top), pt(right, top), &col, sw, None);
            self.dc_rt.DrawLine(pt(right, top), pt(right, top + l1), &col, sw, None);
            self.dc_rt.DrawLine(pt(right - 3.0 * s - l2, top + 3.0 * s), pt(right - 3.0 * s, top + 3.0 * s), &col, 0.75 * s, None);
            self.dc_rt.DrawLine(pt(right - 3.0 * s, top + 3.0 * s), pt(right - 3.0 * s, top + 3.0 * s + l2), &col, 0.75 * s, None);
            // Bottom-left
            self.dc_rt.DrawLine(pt(left, bottom), pt(left + l1, bottom), &col, sw, None);
            self.dc_rt.DrawLine(pt(left, bottom - l1), pt(left, bottom), &col, sw, None);
            // Bottom-right
            self.dc_rt.DrawLine(pt(right - l1, bottom), pt(right, bottom), &col, sw, None);
            self.dc_rt.DrawLine(pt(right, bottom - l1), pt(right, bottom), &col, sw, None);
        }
        for (cx, cy) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
            let _ = self.draw_diamond(cx, cy, 1.8 * s, &dot, true, 0.0);
        }
        Ok(())
    }

    /// 底部汇总区左侧微型弧弓/刃徽章。
    fn draw_footer_glyph(&mut self, cx: f32, cy: f32, s: f32) -> windows::core::Result<()> {
        let gold = self.brush(rgba(218, 184, 108, 0.85))?;
        let sw = (1.1 * s).max(0.85);
        unsafe {
            self.dc_rt.DrawLine(pt(cx - 5.5 * s, cy + 4.0 * s), pt(cx + 5.5 * s, cy - 4.0 * s), &gold, sw, None);
            self.dc_rt.DrawLine(pt(cx - 4.5 * s, cy - 4.0 * s), pt(cx + 5.5 * s, cy + 4.0 * s), &gold, sw * 0.85, None);
            self.dc_rt.DrawLine(pt(cx - 3.5 * s, cy + 1.0 * s), pt(cx - 1.5 * s, cy + 3.5 * s), &gold, sw * 0.85, None);
            self.dc_rt.DrawLine(pt(cx + 2.0 * s, cy + 3.0 * s), pt(cx + 4.0 * s, cy + 0.8 * s), &gold, sw * 0.85, None);
        }
        Ok(())
    }

    fn draw_portrait_box(
        &mut self,
        x: f32,
        y: f32,
        size: f32,
        row: &PlayerHudRow,
        fmts: &CachedFormats,
        s: f32,
    ) -> windows::core::Result<()> {
        let (bar_dark, bar_bright, accent) = player_palette(row.color_idx);
        let rect = D2D_RECT_F {
            left: x,
            top: y,
            right: x + size,
            bottom: y + size,
        };

        // 三层柔化彩色外光晕（参考图金/红/蓝发光边框质感）
        for (expand, alpha) in [(4.6 * s, 0.06), (3.0 * s, 0.14), (1.5 * s, 0.28)] {
            let glow_b = self.brush(rgba(bar_bright.0, bar_bright.1, bar_bright.2, alpha))?;
            unsafe {
                self.dc_rt.FillRectangle(
                    &D2D_RECT_F {
                        left: x - expand,
                        top: y - expand,
                        right: x + size + expand,
                        bottom: y + size + expand,
                    },
                    &glow_b,
                );
            }
        }

        let inner_bg = self.brush(rgba(16, 13, 10, 0.96))?;
        unsafe { self.dc_rt.FillRectangle(&rect, &inner_bg) };

        if row.color_idx == 255 {
            // 骨灰/异常：灵火菱形徽章
            let c_x = x + size * 0.5;
            let c_y = y + size * 0.5;
            let flame = self.brush(rgba(176, 166, 146, 0.90))?;
            let inner = self.brush(rgba(222, 212, 188, 0.82))?;
            self.draw_diamond(c_x, c_y, size * 0.26, &flame, false, 1.3 * s)?;
            self.draw_diamond(c_x, c_y, size * 0.11, &inner, true, 0.0)?;
        } else if let Some(bmp) = row
            .archetype
            .and_then(|arch| self.portrait_bitmaps.get(&arch))
            .cloned()
        {
            unsafe {
                self.dc_rt.DrawBitmap(
                    &bmp,
                    Some(&rect),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
            // 轻微底部暗角压边提升层次
            let shade = self.brush(rgba(8, 6, 4, 0.18))?;
            unsafe {
                self.dc_rt.FillRectangle(
                    &D2D_RECT_F {
                        left: x,
                        top: y + size * 0.72,
                        right: x + size,
                        bottom: y + size,
                    },
                    &shade,
                );
            }
        } else {
            // 无头像素材时的优雅衬线职业单字回退
            let mono_bg = self.brush(rgba(bar_dark.0, bar_dark.1, bar_dark.2, 0.34))?;
            unsafe { self.dc_rt.FillRectangle(&rect, &mono_bg) };
            let txt = archetype_monogram(row.archetype);
            let fg = self.brush(rgba(accent.0, accent.1, accent.2, 0.96))?;
            let shadow = self.brush(rgba(0, 0, 0, 0.88))?;
            let (l, _) = self.layout(txt, &fmts.monogram, size, size)?;
            self.draw_text(&l, x, y, &fg, &shadow, s);
        }

        // 双层金属框（外亮色 + 内微暗）
        let frame_outer = self.brush(rgba(accent.0, accent.1, accent.2, 0.88))?;
        let frame_inner = self.brush(rgba(255, 244, 214, 0.30))?;
        unsafe {
            self.dc_rt.DrawRectangle(&rect, &frame_outer, (1.3 * s).max(1.0), None);
            self.dc_rt.DrawRectangle(
                &D2D_RECT_F {
                    left: x + 1.5 * s,
                    top: y + 1.5 * s,
                    right: x + size - 1.5 * s,
                    bottom: y + size - 1.5 * s,
                },
                &frame_inner,
                0.7 * s,
                None,
            );
        }

        if row.is_mvp {
            let star_bg = self.brush(rgba(24, 18, 10, 0.92))?;
            let star_fg = self.brush(rgba(248, 214, 118, 1.0))?;
            let sx = x + 3.0 * s;
            let sy = y + 3.0 * s;
            self.draw_diamond(sx, sy, 5.5 * s, &star_bg, true, 0.0)?;
            self.draw_diamond(sx, sy, 3.8 * s, &star_fg, true, 0.0)?;
        }
        Ok(())
    }

    fn draw_metallic_bar(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        frac: f32,
        color_idx: u8,
        gloss_brush: &ID2D1LinearGradientBrush,
        s: f32,
    ) -> windows::core::Result<()> {
        let track_fill = self.brush(rgba(8, 6, 5, 0.92))?;
        let track_border = self.brush(rgba(134, 110, 68, 0.72))?;
        let end_cap = self.brush(rgba(182, 152, 92, 0.78))?;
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
            let fill_w = (w - 2.0 * s).max(1.0) * f;
            let fx = x + 1.0 * s;
            let fy = y + 1.0 * s;
            let fh = (h - 2.0 * s).max(1.0);
            let grad = self.get_bar_gradient(color_idx, fx, fill_w)?;
            let fill_rect = D2D_RECT_F {
                left: fx,
                top: fy,
                right: fx + fill_w,
                bottom: fy + fh,
            };
            unsafe {
                self.dc_rt.FillRectangle(&fill_rect, &grad);
                // 垂直光泽斜切高光
                gloss_brush.SetStartPoint(pt(0.0, fy));
                gloss_brush.SetEndPoint(pt(0.0, fy + fh));
                self.dc_rt.FillRectangle(&fill_rect, gloss_brush);
            }
            // 末端微光亮点
            let (_, bright, _) = player_palette(color_idx);
            let tip = self.brush(rgba(bright.0, bright.1, bright.2, 0.96))?;
            unsafe {
                self.dc_rt.FillRectangle(
                    &D2D_RECT_F {
                        left: (fx + fill_w - 2.2 * s).max(fx),
                        top: fy,
                        right: fx + fill_w,
                        bottom: fy + fh,
                    },
                    &tip,
                );
            }
        }
        unsafe {
            self.dc_rt.DrawRectangle(&track_rect, &track_border, (0.95 * s).max(0.8), None);
            // 左右金属端帽刻痕
            self.dc_rt.FillRectangle(
                &D2D_RECT_F {
                    left: x - 0.5 * s,
                    top: y - 1.0 * s,
                    right: x + 1.5 * s,
                    bottom: y + h + 1.0 * s,
                },
                &end_cap,
            );
            self.dc_rt.FillRectangle(
                &D2D_RECT_F {
                    left: x + w - 1.5 * s,
                    top: y - 1.0 * s,
                    right: x + w + 0.5 * s,
                    bottom: y + h + 1.0 * s,
                },
                &end_cap,
            );
        }
        Ok(())
    }

    fn render_dps_card(
        &mut self,
        hwnd: HWND,
        snap: &HudSnapshot,
        cfg: &crate::config::OverlayConfig,
        dst_x: i32,
        dst_y: i32,
        width: i32,
        s: f32,
    ) -> windows::core::Result<()> {
        let pad_x = if cfg.compact { 12.0 * s } else { 18.0 * s };
        let pad_top = if cfg.compact { 9.0 * s } else { 12.0 * s };
        let pad_bot = if cfg.compact { 8.0 * s } else { 11.0 * s };
        let inner_w = (width as f32) - pad_x * 2.0;

        let header_h = if cfg.compact { 24.0 * s } else { 32.0 * s };
        let show_mvp = !snap.in_combat && snap.party_rows.len() > 1 && snap.mvp.is_some();
        let mvp_h = if show_mvp {
            let sub = snap
                .mvp
                .as_ref()
                .is_some_and(|m| m.sub_award.is_some() && !cfg.compact);
            if sub { 34.0 * s } else { 20.0 * s }
        } else {
            0.0
        };
        let row_h = if cfg.compact { 44.0 * s } else { 58.0 * s };
        let visible_rows = snap.party_rows.len().min(6);
        let footer_h = if cfg.compact { 20.0 * s } else { 25.0 * s };

        let header_y = pad_top;
        let head_div_y = header_y + header_h + 6.0 * s;
        let mut cursor_y = head_div_y + 8.0 * s;

        let mvp_y = cursor_y;
        if show_mvp {
            cursor_y += mvp_h + 4.0 * s;
        }
        let rows_y = cursor_y;
        cursor_y += (visible_rows.max(1) as f32) * row_h;
        let foot_div_y = cursor_y + 4.0 * s;
        let foot_y = foot_div_y + 6.0 * s;
        let card_h = (foot_y + footer_h + pad_bot).round();
        let bmp_w = width;
        let bmp_h = (card_h + 6.0 * s).ceil() as i32;

        let fmts = self.get_formats(s)?;
        let mem_dc = Self::ensure_surface_slot(&mut self.dps_surface, bmp_w, bmp_h)?;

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
            self.ensure_portraits_uploaded();

            let cw = width as f32 - 3.0 * s;
            let ch = card_h;
            let frame_l = 1.0 * s;
            let frame_t = 1.0 * s;
            let frame_r = cw - 1.0 * s;
            let frame_b = ch - 1.0 * s;
            let rad = 3.0 * s;

            // 外投影
            let shadow_fill = self.brush(rgba(0, 0, 0, 0.56))?;
            unsafe {
                self.dc_rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: frame_l + 2.0 * s,
                            top: frame_t + 3.0 * s,
                            right: frame_r + 2.0 * s,
                            bottom: frame_b + 3.0 * s,
                        },
                        radiusX: rad,
                        radiusY: rad,
                    },
                    &shadow_fill,
                );
            }

            // 黑曜石背景与顶部暖金微光（缓存渐变）
            let (bg_brush, top_wash, gloss_brush) = self.get_panel_grads(cw, ch)?;
            let panel_r = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: frame_l,
                    top: frame_t,
                    right: frame_r,
                    bottom: frame_b,
                },
                radiusX: rad,
                radiusY: rad,
            };
            unsafe {
                self.dc_rt.FillRoundedRectangle(&panel_r, &bg_brush);
                self.dc_rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: frame_l,
                            top: frame_t,
                            right: frame_r,
                            bottom: (ch * 0.34).max(32.0),
                        },
                        radiusX: rad,
                        radiusY: rad,
                    },
                    &top_wash,
                );
            }

            // 双层古典金框 + 四角卷花
            let outer_bd = self.brush(rgba(154, 126, 72, 0.80))?;
            let inner_bd = self.brush(rgba(218, 184, 108, 0.22))?;
            unsafe {
                self.dc_rt.DrawRoundedRectangle(&panel_r, &outer_bd, (1.15 * s).max(0.9), None);
                self.dc_rt.DrawRectangle(
                    &D2D_RECT_F {
                        left: frame_l + 3.0 * s,
                        top: frame_t + 3.0 * s,
                        right: frame_r - 3.0 * s,
                        bottom: frame_b - 3.0 * s,
                    },
                    &inner_bd,
                    0.7 * s,
                    None,
                );
            }
            self.draw_corner_flourishes(frame_l, frame_t, frame_r, frame_b, s)?;

            let text_shadow = self.brush(rgba(0, 0, 0, 0.90))?;
            let b_gold_title = self.brush(rgba(235, 206, 134, 0.98))?;
            let b_gold_dim = self.brush(rgba(206, 178, 114, 0.90))?;
            let b_ivory = self.brush(rgba(238, 228, 204, 0.98))?;
            let b_muted = self.brush(rgba(196, 182, 156, 0.86))?;

            // Header: 艾尔登法环徽记 + 「DPS 统计」 + 右侧两枚方框徽章
            let h_cy = header_y + header_h * 0.5;
            let emb_r = if cfg.compact { 10.0 * s } else { 14.0 * s };
            self.draw_elden_ring_emblem(pad_x + emb_r, h_cy, emb_r, s)?;
            let title_x = pad_x + emb_r * 2.0 + (10.0 * s);
            let title_max_w = (inner_w - emb_r * 2.0 - 62.0 * s).max(60.0);
            let (l_title, _) = self.layout("DPS 统计", &fmts.title, title_max_w, header_h)?;
            self.draw_text(&l_title, title_x, header_y, &b_gold_title, &text_shadow, s);
            if !cfg.compact {
                self.draw_header_badges(cw - pad_x, h_cy, s, cfg)?;
            }

            // Header 下方渐变金线 + 左侧双菱形饰点（参考图标志细节）
            let div_brush = self.make_horiz_fade_brush(pad_x - 2.0 * s, cw - pad_x + 2.0 * s, (182, 148, 86), 0.14, 0.72)?;
            unsafe {
                self.dc_rt.DrawLine(
                    pt(pad_x - 2.0 * s, head_div_y),
                    pt(cw - pad_x + 2.0 * s, head_div_y),
                    &div_brush,
                    (1.0 * s).max(0.8),
                    None,
                );
            }
            let d_orn = self.brush(rgba(222, 186, 108, 0.88))?;
            self.draw_diamond(pad_x + emb_r * 2.0 + 4.0 * s, head_div_y, 2.2 * s, &d_orn, true, 0.0)?;
            self.draw_diamond(pad_x + emb_r * 2.0 + 14.0 * s, head_div_y, 1.5 * s, &d_orn, true, 0.0)?;

            // 可选：联机战后 MVP 细条
            if show_mvp && let Some(mvp) = &snap.mvp {
                let mvp_bg = self.brush(rgba(212, 170, 82, 0.14))?;
                let mvp_bd = self.brush(rgba(228, 192, 112, 0.56))?;
                unsafe {
                    let mr = D2D_RECT_F {
                        left: pad_x,
                        top: mvp_y,
                        right: cw - pad_x,
                        bottom: mvp_y + 18.0 * s,
                    };
                    self.dc_rt.FillRectangle(&mr, &mvp_bg);
                    self.dc_rt.DrawRectangle(&mr, &mvp_bd, 0.75 * s, None);
                }
                let (l_ms, sw) = self.layout(&mvp.summary, &fmts.mvp_right, inner_w * 0.44, 18.0 * s)?;
                self.draw_text(&l_ms, cw - pad_x - 6.0 * s - inner_w * 0.44, mvp_y, &b_ivory, &text_shadow, s);
                let left_txt = format!("★ MVP · {} · {}", mvp.name, mvp.title);
                let (l_ml, _) = self.layout(&left_txt, &fmts.mvp, (inner_w - sw - 16.0 * s).max(40.0), 18.0 * s)?;
                self.draw_text(&l_ml, pad_x + 6.0 * s, mvp_y, &b_gold_title, &text_shadow, s);
                if let Some(sub) = &mvp.sub_award
                    && !cfg.compact
                {
                    let (l_sub, _) = self.layout(sub, &fmts.meta, inner_w, 14.0 * s)?;
                    self.draw_text(&l_sub, pad_x + 2.0 * s, mvp_y + 20.0 * s, &b_muted, &text_shadow, s);
                }
            }

            // 玩家输出排行行（单人 & 联机统一使用参考图布局）
            let portrait_sz = if cfg.compact { 33.0 * s } else { 44.0 * s };
            let bar_h = if cfg.compact { 6.0 * s } else { 8.5 * s };
            let col_gap = if cfg.compact { 9.0 * s } else { 12.0 * s };
            let pct_w = 34.0 * s;
            let unit_w = 27.0 * s;
            let dps_w = if cfg.compact { 66.0 * s } else { 80.0 * s };
            let stats_total_w = dps_w + unit_w + pct_w + 8.0 * s;

            let max_row_dmg = snap
                .party_rows
                .iter()
                .take(visible_rows)
                .map(|r| r.damage)
                .max()
                .unwrap_or(0)
                .max(1);

            let row_div_brush = self.make_horiz_fade_brush(pad_x, cw - pad_x, (160, 134, 84), 0.04, 0.24)?;
            let mut ry = rows_y;
            for (idx, row) in snap.party_rows.iter().take(visible_rows).enumerate() {
                if idx > 0 {
                    unsafe {
                        self.dc_rt.DrawLine(
                            pt(pad_x, ry),
                            pt(cw - pad_x, ry),
                            &row_div_brush,
                            0.7 * s,
                            None,
                        );
                    }
                }

                let p_y = ry + (row_h - portrait_sz) * 0.5;
                self.draw_portrait_box(pad_x, p_y, portrait_sz, row, &fmts, s)?;

                let content_x = pad_x + portrait_sz + col_gap;
                let content_w = (cw - pad_x - content_x).max(60.0);
                let text_top = p_y + (if cfg.compact { -1.0 * s } else { 1.0 * s });
                let text_h = if cfg.compact { 19.0 * s } else { 24.0 * s };

                // 右侧三列固定锚点：[4,821] [DPS] [38%]
                let pct_x = cw - pad_x - pct_w;
                let unit_x = pct_x - unit_w - 2.0 * s;
                let dps_x = unit_x - dps_w - 4.0 * s;

                let (_, _, accent) = player_palette(row.color_idx);
                let pct_brush = self.brush(rgba(accent.0, accent.1, accent.2, 0.96))?;
                let pct_txt = format!("{}%", row.share_pct);
                let (l_pct, _) = self.layout(&pct_txt, &fmts.share_pct, pct_w, text_h)?;
                self.draw_text(&l_pct, pct_x, text_top + 1.5 * s, &pct_brush, &text_shadow, s);

                let (l_unit, _) = self.layout("DPS", &fmts.dps_unit, unit_w, text_h)?;
                self.draw_text(&l_unit, unit_x, text_top + 2.5 * s, &b_muted, &text_shadow, s);

                let dps_txt = format_thousands(row.dps);
                let (l_dps, _) = self.layout(&dps_txt, &fmts.dps_val, dps_w, text_h)?;
                let dps_brush = if row.is_local || row.is_mvp {
                    &b_gold_title
                } else {
                    &b_ivory
                };
                self.draw_text(&l_dps, dps_x, text_top, dps_brush, &text_shadow, s);

                // 左侧玩家名 + 可选迷你等级/延迟/倒地标
                let name_max_w = (content_w - stats_total_w - 4.0 * s).max(40.0);
                let (l_name, name_w) = self.layout(&row.name, &fmts.name, name_max_w, text_h)?;
                self.draw_text(&l_name, content_x, text_top + 0.5 * s, &b_ivory, &text_shadow, s);

                if !cfg.compact && row.color_idx != 255 {
                    let mut mx = content_x + name_w + 6.0 * s;
                    let m_limit = dps_x - 4.0 * s;
                    if snap.party_rows.len() > 1 {
                        if let Some(lvl) = row.level
                            && mx + 30.0 * s <= m_limit
                        {
                            let txt = format!("Lv.{lvl}");
                            let (l, lw) = self.layout(&txt, &fmts.meta, m_limit - mx, text_h)?;
                            self.draw_text(&l, mx, text_top + 2.0 * s, &b_muted, &text_shadow, s);
                            mx += lw + 4.0 * s;
                        }
                        if let Some(ms) = row.ping_ms
                            && mx + 26.0 * s <= m_limit
                        {
                            let prgb = ping_color(ms);
                            let pb = self.brush(rgba(prgb.0, prgb.1, prgb.2, 0.92))?;
                            let txt = format!("{ms}ms");
                            let (l, lw) = self.layout(&txt, &fmts.meta, m_limit - mx, text_h)?;
                            self.draw_text(&l, mx, text_top + 2.0 * s, &pb, &text_shadow, s);
                            mx += lw + 4.0 * s;
                        }
                        if row.deaths > 0 && mx + 22.0 * s <= m_limit {
                            let db = self.brush(rgba(232, 108, 98, 0.95))?;
                            let txt = format!("倒{}", row.deaths);
                            let (l, _) = self.layout(&txt, &fmts.meta, m_limit - mx, text_h)?;
                            self.draw_text(&l, mx, text_top + 2.0 * s, &db, &text_shadow, s);
                        }
                    } else if snap.max_hit > 0 && mx + 36.0 * s <= m_limit {
                        let txt = if snap.new_max_hit_highlight {
                            format!("★{}", format_thousands(snap.max_hit))
                        } else {
                            format!("最高{}", format_thousands(snap.max_hit))
                        };
                        let mb = if snap.new_max_hit_highlight {
                            &b_gold_title
                        } else {
                            &b_muted
                        };
                        let (l, _) = self.layout(&txt, &fmts.meta, m_limit - mx, text_h)?;
                        self.draw_text(&l, mx, text_top + 2.0 * s, mb, &text_shadow, s);
                    }
                }

                // 下行金属发光渐变占比条
                let frac = row.damage as f32 / max_row_dmg as f32;
                let bar_y = p_y + portrait_sz - bar_h - (if cfg.compact { 2.0 * s } else { 5.0 * s });
                self.draw_metallic_bar(
                    content_x,
                    bar_y,
                    content_w,
                    bar_h,
                    frac,
                    row.color_idx,
                    &gloss_brush,
                    s,
                )?;

                ry += row_h;
            }

            // Footer 分割线与总计栏
            unsafe {
                self.dc_rt.DrawLine(
                    pt(pad_x - 2.0 * s, foot_div_y),
                    pt(cw - pad_x + 2.0 * s, foot_div_y),
                    &div_brush,
                    0.9 * s,
                    None,
                );
            }
            let f_cy = foot_y + footer_h * 0.5;
            let right_txt = if snap.player_count > 1 {
                if cfg.compact {
                    format!("{} 人", snap.player_count)
                } else {
                    format!("{}  {} 人", format_clock_ms(snap.duration_ms), snap.player_count)
                }
            } else {
                format_clock_ms(snap.duration_ms)
            };
            let (l_fr, fr_w) = self.layout(&right_txt, &fmts.footer_right, 110.0 * s, footer_h)?;
            self.draw_text(&l_fr, cw - pad_x - 110.0 * s, foot_y, &b_gold_dim, &text_shadow, s);

            let mut fl_x = pad_x;
            if !cfg.compact {
                self.draw_footer_glyph(pad_x + 6.0 * s, f_cy, s)?;
                fl_x += 17.0 * s;
            }
            let total_all = snap.total_enemy_damage.max(snap.player_damage);
            let foot_left_txt = if cfg.compact {
                format!("总伤 {}", format_thousands(total_all))
            } else if snap.player_count <= 1 && (snap.taken_damage > 0 || snap.dodges > 0) {
                format!(
                    "总伤害 {}  |  闪{}  承{}",
                    format_thousands(total_all),
                    snap.dodges,
                    format_thousands(snap.taken_damage)
                )
            } else {
                format!(
                    "总 DPS {}  |  总伤害 {}",
                    format_thousands(snap.dps),
                    format_thousands(total_all)
                )
            };
            let fl_max_w = (cw - pad_x - fr_w - 10.0 * s - fl_x).max(40.0);
            let (l_fl, _) = self.layout(&foot_left_txt, &fmts.footer_left, fl_max_w, footer_h)?;
            self.draw_text(&l_fl, fl_x, foot_y, &b_ivory, &text_shadow, s);

            unsafe { self.dc_rt.EndDraw(None, None) }
        })();

        if draw_res.is_ok() {
            Self::present_layered(hwnd, mem_dc, dst_x, dst_y, bmp_w, bmp_h, cfg.opacity);
        }
        draw_res
    }

    /// 渲染锁定敌人身边的**无 UI 裸浮动异常积蓄条**。
    /// 绝不绘制底板、边框、标题或空条：BOSS 累计了什么异常属性，就只显示什么属性。
    fn render_status_bars(
        &mut self,
        hwnd: HWND,
        bars: &[StatusGaugeHud],
        poise: Option<(u32, u32, bool)>,
        dst_x: i32,
        dst_y: i32,
        bar_w_i32: i32,
        s: f32,
        opacity: f32,
    ) -> windows::core::Result<()> {
        let pad = (4.0 * s).ceil();
        let row_h = 23.0 * s;
        let row_gap = 5.0 * s;
        let total_rows = bars.len() + usize::from(poise.is_some());
        let bmp_w = bar_w_i32;
        let bmp_h = (pad * 2.0 + total_rows as f32 * row_h + total_rows.saturating_sub(1) as f32 * row_gap)
            .ceil()
            .max(12.0) as i32;

        let fmts = self.get_formats(s)?;
        let mem_dc = Self::ensure_surface_slot(&mut self.status_surface, bmp_w, bmp_h)?;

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

            let outline = self.brush(rgba(0, 0, 0, 0.86))?;
            let track_bg = self.brush(rgba(8, 6, 5, 0.74))?;
            let inner_w = (bmp_w as f32) - pad * 2.0;
            let bar_h = (5.0 * s).max(3.6);
            let mut cy = pad;

            if let Some((cur_t, max_t, broken)) = poise {
                let frac = if broken {
                    1.0
                } else {
                    (cur_t as f32 / max_t.max(1) as f32).clamp(0.0, 1.0)
                };
                let (drgb, brgb) = if broken {
                    ((196, 98, 28), (255, 198, 92))
                } else {
                    ((158, 122, 46), (242, 206, 118))
                };
                let lbl_txt = if broken { "失衡!" } else { "韧性" };
                let val_txt = format!("{}/{}", (cur_t + 5) / 10, ((max_t + 5) / 10).max(1));
                self.draw_bare_bar_row(
                    pad,
                    cy,
                    inner_w,
                    bar_h,
                    frac,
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

            for g in bars {
                let (drgb, brgb) = status_palette(g.kind);
                let frac = if g.just_procced {
                    1.0
                } else {
                    (g.buildup as f32 / g.max.max(1) as f32).clamp(0.0, 1.0)
                };
                let near_proc = g.just_procced || frac >= 0.80;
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
                    pad,
                    cy,
                    inner_w,
                    bar_h,
                    frac,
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

        let (l_lbl, _) = self.layout(label, &fmts.status_lbl, w * 0.50, 14.0 * s)?;
        self.draw_outlined_text(&l_lbl, x + 9.5 * s, y, &lbl_brush, outline, s);

        let (l_val, _) = self.layout(val, &fmts.status_val, w * 0.50, 14.0 * s)?;
        self.draw_outlined_text(&l_val, x + w * 0.50, y, &val_brush, outline, s);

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
        if frac > 0.002 {
            let fill_w = w * frac.clamp(0.0, 1.0);
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: rgba(dark_rgb.0, dark_rgb.1, dark_rgb.2, 0.96),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: rgba(bright_rgb.0, bright_rgb.1, bright_rgb.2, 1.0),
                },
            ];
            let col = unsafe {
                self.dc_rt
                    .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
            };
            let fill_grad = unsafe {
                self.dc_rt.CreateLinearGradientBrush(
                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: pt(x, bar_top),
                        endPoint: pt(x + fill_w.max(1.0), bar_top),
                    },
                    None,
                    &col,
                )?
            };
            unsafe {
                self.dc_rt.FillRectangle(
                    &D2D_RECT_F {
                        left: x,
                        top: bar_top,
                        right: x + fill_w,
                        bottom: bar_top + bar_h,
                    },
                    &fill_grad,
                );
            }
        }
        unsafe {
            self.dc_rt.DrawRectangle(&bar_rect, &border_brush, (0.9 * s).max(0.75), None);
        }
        Ok(())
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

fn rects_overlap(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    a.0 < b.0 + b.2 && a.0 + a.2 > b.0 && a.1 < b.1 + b.3 && a.1 + a.3 > b.1
}

fn run_loop() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let scene_assets = assets::find_scene_assets_dir();
    let font_paths = assets::load_font_paths(scene_assets.as_deref());
    let portraits_raw = assets::load_class_portraits(scene_assets.as_deref());
    crate::emit_log(format!(
        "assets scene_dir={} portraits={} title_font={} body_font={}",
        scene_assets
            .as_deref()
            .and_then(Path::to_str)
            .unwrap_or("-"),
        portraits_raw.len(),
        font_paths.title_serif.is_some(),
        font_paths.body_serif.is_some()
    ));

    let mut renderer = match Renderer::new(&font_paths, portraits_raw) {
        Ok(r) => {
            crate::emit_log("overlay_init ok (dual-window v2.0)".to_string());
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
    for cls in [dps_class, status_class] {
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

    let mut game_hwnd = HWND::default();
    let mut logged_hwnd: Option<usize> = None;
    let mut logged_first_frame = false;
    let mut logged_render_err = false;
    let mut last_dps_snap: Option<HudSnapshot> = None;
    let mut last_dps_geom: Option<(i32, i32, i32, bool, bool, u8, i32)> = None;
    let mut dps_shown = false;

    let mut last_status_bars: Vec<StatusGaugeHud> = Vec::new();
    let mut last_status_poise: Option<(u32, u32, bool)> = None;
    let mut last_status_geom: Option<(i32, i32, i32, u8, i32)> = None;
    let mut status_shown = false;
    let mut smooth_pos: Option<(f32, f32, u32)> = None;

    let mut prev_f8 = false;
    let mut prev_f9 = false;
    let mut prev_f10 = false;
    let mut prev_copy = false;

    loop {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, Some(dps_hwnd), 0, 0, PM_REMOVE) }.as_bool() {}
        if !status_hwnd.0.is_null() {
            while unsafe { PeekMessageW(&mut msg, Some(status_hwnd), 0, 0, PM_REMOVE) }.as_bool() {}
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

        let snap = hud_state()
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        let anchor = target_anchor_state()
            .lock()
            .map(|a| *a)
            .unwrap_or_default();

        let fg = unsafe { GetForegroundWindow() };
        let mut fg_pid = 0u32;
        if !fg.0.is_null() {
            unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)) };
        }
        let is_fg = fg == game_hwnd || fg_pid == std::process::id();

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
                    "锁敌异常条：已开启 (F10)"
                } else {
                    "锁敌异常条：已关闭 (F10)"
                });
            }
            prev_f10 = f10;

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
            prev_copy = false;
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
            if dps_shown {
                hide_window(dps_hwnd);
                dps_shown = false;
            }
            if status_shown && !status_hwnd.0.is_null() {
                hide_window(status_hwnd);
                status_shown = false;
                smooth_pos = None;
            }
            thread::sleep(Duration::from_millis(80));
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

        // ---- 窗口 1：右上角 DPS 统计卡（位置不变，紧贴 run_clock 正下方） ----
        let dps_card_w = (if cfg.compact { 306.0 } else { 404.0 } * s).round() as i32;
        let margin_r = (24.0 * s).max(client_w as f32 * 0.016);
        let top_y = (22.0 * s).max(client_h as f32 * 0.02) + 108.0 * s;
        let dps_x = origin.x + client_w - margin_r.round() as i32 - dps_card_w + cfg.offset_x;
        let dps_y = origin.y + top_y.round() as i32 + cfg.offset_y;
        let dps_rect = (dps_x, dps_y, dps_card_w, (260.0 * s).round() as i32);

        let show_dps = snap.visible && !snap.party_rows.is_empty();
        if !show_dps {
            if dps_shown {
                hide_window(dps_hwnd);
                dps_shown = false;
            }
        } else {
            // 过滤出仅与 DPS 窗口相关的字段，避免锁敌异常条每帧变动触发 DPS 窗口重绘
            let dps_geom = (
                dps_x,
                dps_y,
                dps_card_w,
                cfg.compact,
                cfg.show_target,
                alpha_u8,
                scale_key,
            );
            let dps_changed = last_dps_geom != Some(dps_geom)
                || last_dps_snap.as_ref().is_none_or(|prev| {
                    prev.visible != snap.visible
                        || prev.in_combat != snap.in_combat
                        || prev.player_count != snap.player_count
                        || prev.player_damage != snap.player_damage
                        || prev.total_enemy_damage != snap.total_enemy_damage
                        || prev.dps != snap.dps
                        || prev.max_hit != snap.max_hit
                        || prev.new_max_hit_highlight != snap.new_max_hit_highlight
                        || prev.dodges != snap.dodges
                        || prev.taken_damage != snap.taken_damage
                        || prev.duration_ms != snap.duration_ms
                        || prev.party_rows != snap.party_rows
                        || prev.mvp != snap.mvp
                });
            if !dps_shown || dps_changed {
                match renderer.render_dps_card(dps_hwnd, &snap, &cfg, dps_x, dps_y, dps_card_w, s) {
                    Ok(()) => {
                        if !dps_shown {
                            show_topmost(dps_hwnd);
                            dps_shown = true;
                        }
                        if !logged_first_frame {
                            logged_first_frame = true;
                            crate::emit_log(format!(
                                "overlay_first_frame dst=({dps_x},{dps_y}) width={dps_card_w} client={client_w}x{client_h} rows={}",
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

        // ---- 窗口 2：锁定敌人身边的无 UI 裸异常积蓄条 ----
        let active_bars: Vec<StatusGaugeHud> = snap
            .target
            .as_ref()
            .filter(|t| cfg.show_target && t.is_locked)
            .map(|t| {
                t.status_gauges
                    .iter()
                    .filter(|g| g.buildup > 0 || g.just_procced)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let poise_bar: Option<(u32, u32, bool)> = if cfg.show_target && cfg.show_poise_bar {
            snap.target.as_ref().and_then(|t| {
                if t.is_locked
                    && t.poise_max_tenths > 0
                    && (t.poise_broken || t.poise_cur_tenths < t.poise_max_tenths)
                {
                    Some((t.poise_cur_tenths, t.poise_max_tenths, t.poise_broken))
                } else {
                    None
                }
            })
        } else {
            None
        };

        let should_show_status = !status_hwnd.0.is_null()
            && anchor.valid
            && (!active_bars.is_empty() || poise_bar.is_some());

        if !should_show_status {
            if status_shown && !status_hwnd.0.is_null() {
                hide_window(status_hwnd);
                status_shown = false;
                smooth_pos = None;
            }
            thread::sleep(Duration::from_millis(if dps_shown { 33 } else { 80 }));
            continue;
        }

        let bar_w = (146.0 * s).round() as i32;
        let est_rows = active_bars.len() + usize::from(poise_bar.is_some());
        let est_h = ((8.0 + est_rows as f32 * 28.0) * s).ceil() as i32;

        let target_px_x = anchor.norm_x.clamp(-0.1, 1.1) * client_w as f32;
        let target_px_y = anchor.norm_y.clamp(-0.1, 1.1) * client_h as f32;

        let mut st_x = origin.x + (target_px_x + cfg.status_offset_x as f32 * s).round() as i32;
        let mut st_y = origin.y + (target_px_y - est_h as f32 * 0.5 + cfg.status_offset_y as f32 * s).round() as i32;

        let min_x = origin.x + (14.0 * s).round() as i32;
        let max_x = origin.x + client_w - bar_w - (14.0 * s).round() as i32;
        let min_y = origin.y + (14.0 * s).round() as i32;
        let max_y = origin.y + client_h - est_h - (14.0 * s).round() as i32;

        // 靠近右边缘或与 DPS 面板重叠时自动翻到锁定目标左侧
        let right_edge_hit = st_x > max_x;
        let overlaps_dps = dps_shown && rects_overlap((st_x, st_y, bar_w, est_h), dps_rect);
        if right_edge_hit || overlaps_dps {
            st_x = origin.x
                + (target_px_x - cfg.status_offset_x.abs() as f32 * s).round() as i32
                - bar_w;
        }
        st_x = st_x.clamp(min_x, max_x.max(min_x));
        st_y = st_y.clamp(min_y, max_y.max(min_y));

        // 平滑插值跟随移动中的 Boss，切换目标或跳变过大时直接吸附避免拖影
        let (final_x, final_y) = match smooth_pos {
            Some((px, py, sel))
                if sel == anchor.selector
                    && (st_x as f32 - px).hypot(st_y as f32 - py) < 260.0 * s =>
            {
                let nx = px + (st_x as f32 - px) * 0.44;
                let ny = py + (st_y as f32 - py) * 0.44;
                smooth_pos = Some((nx, ny, sel));
                (nx.round() as i32, ny.round() as i32)
            }
            _ => {
                smooth_pos = Some((st_x as f32, st_y as f32, anchor.selector));
                (st_x, st_y)
            }
        };

        let status_geom = (final_x, final_y, bar_w, alpha_u8, scale_key);
        let status_style_changed = last_status_geom
            .is_none_or(|(_, _, w, a, sk)| (w, a, sk) != (bar_w, alpha_u8, scale_key));
        let status_content_changed =
            last_status_bars != active_bars || last_status_poise != poise_bar;
        if !status_shown || status_content_changed || status_style_changed {
            match renderer.render_status_bars(
                status_hwnd,
                &active_bars,
                poise_bar,
                final_x,
                final_y,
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
            // 位置变化但数值未变：直接平移 LayeredWindow，零重新绘制！
            let dst_pt = POINT {
                x: final_x,
                y: final_y,
            };
            unsafe {
                let _ = UpdateLayeredWindow(
                    status_hwnd,
                    None,
                    Some(&dst_pt),
                    None,
                    None,
                    None,
                    COLORREF(0),
                    None,
                    ULW_ALPHA,
                );
            }
            last_status_geom = Some(status_geom);
        }

        // 有锁敌异常条时 60Hz 跟手；仅显示 DPS 卡时低功耗运行
        thread::sleep(Duration::from_millis(16));
    }

    #[allow(unreachable_code)]
    unsafe {
        let _ = DestroyWindow(dps_hwnd);
        if !status_hwnd.0.is_null() {
            let _ = DestroyWindow(status_hwnd);
        }
        CoUninitialize();
    }
}
