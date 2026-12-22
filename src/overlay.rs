//! 纯客户端透明置顶 Direct2D / DirectWrite 实战浮窗（零 DX12 Hook 冲突）。
//! 采用与黄金树爬塔原生 HUD（run_clock.rs）一致的黑曜石与古铜金视觉风格，
//! 对齐在右上角「本局用时 / 本场用时」计时卡正下方。

use std::collections::HashMap;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use windows_numerics::Vector2;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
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
use windows::core::{BOOL, w};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlayerHudRow {
    pub name: String,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetHudInfo {
    pub name: String,
    pub is_locked: bool,
    pub hp: i32,
    pub max_hp: i32,
    pub ttk_secs: Option<u32>,
    pub poise_cur_tenths: u32,
    pub poise_max_tenths: u32,
    pub poise_recover_tenths: u16,
    pub poise_broken: bool,
    pub weak_tags: Vec<(String, u8)>,
    pub weak_is_true_vuln: bool,
    pub balanced_text: Option<String>,
    pub resist_tags: Vec<String>,
    pub status_vuln: Vec<(String, u8)>,
    pub status_immune: Vec<String>,
    pub status_gauges: Vec<StatusGaugeHud>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HudSnapshot {
    pub visible: bool,
    pub in_combat: bool,
    pub header_label: String,
    pub player_damage: u64,
    pub total_enemy_damage: u64,
    pub other_enemy_damage: u64,
    pub dps: u64,
    pub recent_dps: u64,
    pub peak_dps: u64,
    pub max_hit: u64,
    pub new_max_hit_highlight: bool,
    pub hits: u32,
    pub dodges: u32,
    pub taken_damage: u64,
    pub taken_hits: u32,
    pub run_player_damage: u64,
    pub duration_ms: u64,
    pub weak_change_note: Option<String>,
    pub dps_history: Vec<u32>,
    pub party_rows: Vec<PlayerHudRow>,
    pub mvp: Option<MvpHudInfo>,
    pub target: Option<TargetHudInfo>,
}

static HUD_STATE: OnceLock<Mutex<HudSnapshot>> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);

fn hud_state() -> &'static Mutex<HudSnapshot> {
    HUD_STATE.get_or_init(|| Mutex::new(HudSnapshot::default()))
}

pub(crate) fn update(snapshot: HudSnapshot) {
    if let Ok(mut slot) = hud_state().lock()
        && *slot != snapshot
    {
        *slot = snapshot;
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

fn pt(x: f32, y: f32) -> Vector2 {
    Vector2::new(x, y)
}

fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: a.clamp(0.0, 1.0),
    }
}

fn element_color(kind: u8) -> (u8, u8, u8) {
    match kind {
        5 => (236, 138, 86),  // 火
        6 => (234, 208, 114), // 雷
        4 => (126, 186, 234), // 魔力
        7 => (240, 223, 155), // 圣
        _ => (224, 214, 192), // 物理（标准/斩击/打击/突刺）
    }
}

fn status_color(kind: u8) -> (u8, u8, u8) {
    match kind {
        0 => (226, 92, 92),  // 出血
        1 => (124, 206, 240), // 冻伤
        2 => (214, 114, 142), // 腐败
        3 => (136, 208, 118), // 中毒
        4 => (182, 148, 232), // 催眠
        5 => (242, 178, 72),  // 发狂
        6 => (174, 162, 134), // 咒死
        _ => (216, 206, 186),
    }
}

fn player_row_color(color_idx: u8) -> (u8, u8, u8) {
    match color_idx {
        0 => (228, 190, 108), // 本人：古铜金
        1 => (126, 178, 224), // 队友1：辉石蓝
        2 => (218, 146, 98),  // 队友2：古铜琥珀
        3 => (144, 198, 142), // 队友3：苔翠绿
        4 => (182, 148, 218), // 队友4：暮紫
        _ => (154, 146, 134), // 其他（骨灰/异常）：石灰
    }
}

fn ping_color(ms: u32) -> (u8, u8, u8) {
    if ms < 60 {
        (132, 206, 138) // 良好：翠绿
    } else if ms <= 120 {
        (234, 196, 108) // 一般：古铜金
    } else {
        (228, 114, 106) // 偏高：珊瑚红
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
    let total_tenths = ms / 100;
    let tenths = total_tenths % 10;
    let total_secs = total_tenths / 10;
    let secs = total_secs % 60;
    let mins = total_secs / 60;
    format!("{mins:02}:{secs:02}.{tenths}")
}

fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..len.min(buf.len())])
}

fn game_window(exclude_hwnd: HWND) -> Option<HWND> {
    struct Search {
        exclude: usize,
        best_area: i64,
        best_hwnd: HWND,
    }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
        let state = unsafe { &mut *(param.0 as *mut Search) };
        if hwnd.0 as usize == state.exclude {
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
        exclude: exclude_hwnd.0 as usize,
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

#[derive(Clone)]
struct CachedFormats {
    scale_key: i32,
    header: IDWriteTextFormat,
    time: IDWriteTextFormat,
    label: IDWriteTextFormat,
    label_right: IDWriteTextFormat,
    val_dmg: IDWriteTextFormat,
    val_dps: IDWriteTextFormat,
    target_name: IDWriteTextFormat,
    hp: IDWriteTextFormat,
    pill: IDWriteTextFormat,
    party_name: IDWriteTextFormat,
    party_stat: IDWriteTextFormat,
    gauge_lbl: IDWriteTextFormat,
    gauge_val: IDWriteTextFormat,
}

fn rgba_key(color: D2D1_COLOR_F) -> u32 {
    let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (color.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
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

struct CachedGradients {
    height_key: i32,
    bg: windows::Win32::Graphics::Direct2D::ID2D1LinearGradientBrush,
    wash: windows::Win32::Graphics::Direct2D::ID2D1LinearGradientBrush,
}

struct Renderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    dc_rt: ID2D1DCRenderTarget,
    formats: Option<CachedFormats>,
    surface: Option<CachedSurface>,
    solid_brushes: HashMap<u32, ID2D1SolidColorBrush>,
    gradients: Option<CachedGradients>,
}

impl Renderer {
    fn new() -> windows::core::Result<Self> {
        let d2d: ID2D1Factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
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
            formats: None,
            surface: None,
            solid_brushes: HashMap::with_capacity(32),
            gradients: None,
        })
    }

    fn ensure_surface(&mut self, w: i32, h: i32) -> windows::core::Result<HDC> {
        let reuse = self
            .surface
            .as_ref()
            .is_some_and(|surf| surf.w == w && surf.h == h);
        if !reuse {
            self.surface = None;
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
            self.surface = Some(CachedSurface {
                mem_dc,
                hbitmap,
                old_obj,
                w,
                h,
            });
        }
        Ok(self.surface.as_ref().unwrap().mem_dc)
    }

    fn get_gradients(&mut self, ch: f32) -> windows::core::Result<(windows::Win32::Graphics::Direct2D::ID2D1LinearGradientBrush, windows::Win32::Graphics::Direct2D::ID2D1LinearGradientBrush)> {
        let h_key = ch.round() as i32;
        if let Some(cached) = &self.gradients
            && cached.height_key == h_key
        {
            return Ok((cached.bg.clone(), cached.wash.clone()));
        }
        let bg_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(16, 13, 10, 0.88),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(8, 7, 6, 0.94),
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
                    endPoint: pt(0.0, ch),
                },
                None,
                &bg_col,
            )?
        };
        let wash_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(218, 178, 96, 0.12),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(218, 178, 96, 0.0),
            },
        ];
        let wash_col = unsafe {
            self.dc_rt
                .CreateGradientStopCollection(&wash_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
        };
        let wash = unsafe {
            self.dc_rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt(0.0, 0.0),
                    endPoint: pt(0.0, ch * 0.36),
                },
                None,
                &wash_col,
            )?
        };
        self.gradients = Some(CachedGradients {
            height_key: h_key,
            bg: bg.clone(),
            wash: wash.clone(),
        });
        Ok((bg, wash))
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
            header: self.make_format(13.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            time: self.make_format(13.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            label: self.make_format(12.5 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            label_right: self.make_format(12.5 * s, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            val_dmg: self.make_format(20.5 * s, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            val_dps: self.make_format(20.5 * s, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            target_name: self.make_format(14.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            hp: self.make_format(12.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            pill: self.make_format(12.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            party_name: self.make_format(12.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, true)?,
            party_stat: self.make_format(12.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            gauge_lbl: self.make_format(11.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, true)?,
            gauge_val: self.make_format(11.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
        };
        self.formats = Some(next.clone());
        Ok(next)
    }

    fn make_format(
        &self,
        size: f32,
        weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
        align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
        valign: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT,
        ellipsis: bool,
    ) -> windows::core::Result<IDWriteTextFormat> {
        let fmt = unsafe {
            self.dwrite.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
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

    fn layout(&self, text: &str, fmt: &IDWriteTextFormat, max_w: f32, max_h: f32) -> windows::core::Result<(IDWriteTextLayout, f32, f32)> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let layout = unsafe { self.dwrite.CreateTextLayout(&wide, fmt, max_w.max(1.0), max_h.max(1.0))? };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe { layout.GetMetrics(&mut metrics)? };
        Ok((layout, metrics.widthIncludingTrailingWhitespace, metrics.height))
    }

    fn brush(&mut self, color: D2D1_COLOR_F) -> windows::core::Result<ID2D1SolidColorBrush> {
        let key = rgba_key(color);
        if let Some(b) = self.solid_brushes.get(&key) {
            return Ok(b.clone());
        }
        if self.solid_brushes.len() > 128 {
            self.solid_brushes.clear();
        }
        let created = unsafe { self.dc_rt.CreateSolidColorBrush(&color, None)? };
        self.solid_brushes.insert(key, created.clone());
        Ok(created)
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
                pt(x + 1.0 * s, y + 1.1 * s),
                layout,
                shadow,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
            self.dc_rt.DrawTextLayout(
                pt(x, y),
                layout,
                fg,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
    }

    fn draw_diamond(&self, cx: f32, cy: f32, rad: f32, brush: &ID2D1Brush, filled: bool, stroke_w: f32) -> windows::core::Result<()> {
        let geom = unsafe { self.d2d.CreatePathGeometry()? };
        let sink = unsafe { geom.Open()? };
        let pts = [
            pt(cx + rad, cy),
            pt(cx, cy + rad),
            pt(cx - rad, cy),
        ];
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

    fn draw_sparkline(
        &mut self,
        points: &[u32],
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: f32,
    ) -> windows::core::Result<()> {
        if points.len() < 2 || w < 10.0 || h < 6.0 {
            return Ok(());
        }
        let max_v = points.iter().copied().max().unwrap_or(0).max(1) as f32;
        let bg = self.brush(rgba(22, 18, 14, 0.55))?;
        let grid = self.brush(rgba(186, 152, 88, 0.14))?;
        let line_brush = self.brush(rgba(232, 194, 112, 0.90))?;
        let dot_brush = self.brush(rgba(250, 228, 162, 0.98))?;
        unsafe {
            self.dc_rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + w,
                        bottom: y + h,
                    },
                    radiusX: 2.0 * s,
                    radiusY: 2.0 * s,
                },
                &bg,
            );
            let mid_y = y + h * 0.5;
            self.dc_rt.DrawLine(pt(x + 2.0 * s, mid_y), pt(x + w - 2.0 * s, mid_y), &grid, 0.7 * s, None);
        }

        let inner_l = x + 3.0 * s;
        let inner_w = (w - 6.0 * s).max(1.0);
        let inner_b = y + h - 3.0 * s;
        let inner_h = (h - 6.0 * s).max(1.0);
        let step = inner_w / ((points.len() - 1) as f32);

        let geom = unsafe { self.d2d.CreatePathGeometry()? };
        let sink = unsafe { geom.Open()? };
        let fill_geom = unsafe { self.d2d.CreatePathGeometry()? };
        let fill_sink = unsafe { fill_geom.Open()? };

        let first_y = inner_b - (points[0] as f32 / max_v).clamp(0.0, 1.0) * inner_h;
        let mut last_pt = pt(inner_l, first_y);
        unsafe {
            sink.BeginFigure(pt(inner_l, first_y), windows::Win32::Graphics::Direct2D::Common::D2D1_FIGURE_BEGIN_HOLLOW);
            fill_sink.BeginFigure(pt(inner_l, inner_b), D2D1_FIGURE_BEGIN_FILLED);
            fill_sink.AddLine(pt(inner_l, first_y));
            for (i, &val) in points.iter().enumerate().skip(1) {
                let px = inner_l + i as f32 * step;
                let py = inner_b - (val as f32 / max_v).clamp(0.0, 1.0) * inner_h;
                let cur = pt(px, py);
                sink.AddLine(cur);
                fill_sink.AddLine(cur);
                last_pt = cur;
            }
            fill_sink.AddLine(pt(last_pt.X, inner_b));
            sink.EndFigure(windows::Win32::Graphics::Direct2D::Common::D2D1_FIGURE_END_OPEN);
            fill_sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            fill_sink.Close()?;
        }
        let area_brush = self.brush(rgba(222, 182, 96, 0.16))?;
        unsafe {
            self.dc_rt.FillGeometry(&fill_geom, &area_brush, None);
            self.dc_rt.DrawGeometry(&geom, &line_brush, 1.25 * s, None);
            self.dc_rt.FillEllipse(
                &windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                    point: last_pt,
                    radiusX: 2.0 * s,
                    radiusY: 2.0 * s,
                },
                &dot_brush,
            );
        }
        Ok(())
    }

    fn render_card(
        &mut self,
        overlay_hwnd: HWND,
        snap: &HudSnapshot,
        cfg: &crate::config::OverlayConfig,
        dst_x: i32,
        dst_y: i32,
        width: i32,
        s: f32,
    ) -> windows::core::Result<()> {
        let pad_x = 14.0 * s;
        let pad_y = 11.0 * s;
        let inner_w = (width as f32) - pad_x * 2.0;

        let fmts = self.get_formats(s)?;

        // Measure dynamic content height first
        let mut cursor_y = pad_y;
        let header_h = 20.0 * s;
        let header_y = cursor_y;
        cursor_y += header_h + 6.0 * s;

        let coop_mode = snap.party_rows.len() > 1;
        let visible_party_rows = snap.party_rows.len().min(6);
        let col_gap = 10.0 * s;
        let mut label_y = 0.0;
        let mut val_y = 0.0;
        let mut sub_y = 0.0;
        let mut has_share = false;
        let mut share_y = 0.0;
        let mut team_sum_y = 0.0;
        let mut party_rows_y = 0.0;
        let mut mvp_box_y = 0.0;
        let mut mvp_sub_y = 0.0;
        let show_mvp = coop_mode && !snap.in_combat && snap.mvp.is_some();

        let has_sparkline = !cfg.compact && cfg.show_sparkline && snap.dps_history.len() >= 2;
        let mut sparkline_y = 0.0;
        let sparkline_h = 22.0 * s;

        let has_weak_note = !cfg.compact && snap.weak_change_note.is_some();
        let mut weak_note_y = 0.0;

        if coop_mode {
            if let Some(mvp) = snap.mvp.as_ref().filter(|_| !snap.in_combat) {
                mvp_box_y = cursor_y;
                cursor_y += 22.0 * s + 4.0 * s;
                if mvp.sub_award.is_some() && !cfg.compact {
                    mvp_sub_y = cursor_y;
                    cursor_y += 15.0 * s + 3.0 * s;
                }
            }
            team_sum_y = cursor_y;
            cursor_y += 20.0 * s;
            party_rows_y = cursor_y;
            for row in snap.party_rows.iter().take(visible_party_rows) {
                cursor_y += if row.color_idx == 255 {
                    24.0 * s
                } else if cfg.compact {
                    31.0 * s
                } else {
                    37.5 * s
                };
            }
            if has_sparkline {
                sparkline_y = cursor_y + 2.0 * s;
                cursor_y += sparkline_h + 5.0 * s;
            }
        } else {
            label_y = cursor_y;
            cursor_y += 16.0 * s;
            val_y = cursor_y;
            cursor_y += 24.0 * s;
            sub_y = cursor_y;
            cursor_y += 17.0 * s;

            if has_sparkline {
                sparkline_y = cursor_y + 1.0 * s;
                cursor_y += sparkline_h + 5.0 * s;
            }

            has_share = !cfg.compact && snap.other_enemy_damage > 0;
            share_y = cursor_y;
            if has_share {
                cursor_y += 17.0 * s;
            }
        }

        let has_meta = !cfg.compact
            && (snap.taken_damage > 0
                || snap.dodges > 0
                || (coop_mode && snap.run_player_damage > 0)
                || (!coop_mode
                    && snap.run_player_damage > 0
                    && snap.run_player_damage > snap.player_damage));
        let meta_y = cursor_y;
        if has_meta {
            cursor_y += 16.0 * s;
        }
        if has_weak_note {
            weak_note_y = cursor_y;
            cursor_y += 16.0 * s;
        }

        // Precompute pill rows if target exists
        struct LaidPill {
            text: String,
            rgb: (u8, u8, u8),
            x: f32,
            y_offset: f32,
            w: f32,
        }
        let pill_h = 20.0 * s;
        let pill_pad_x = 7.0 * s;
        let pill_gap_x = 5.0 * s;
        let pill_gap_y = 4.0 * s;
        let tag_label_w = 34.0 * s;
        let pills_start_x = pad_x + tag_label_w;
        let pills_max_x = pad_x + inner_w;

        let layout_pills = |items: &[(String, (u8, u8, u8))]| -> windows::core::Result<(Vec<LaidPill>, f32)> {
            let mut out = Vec::with_capacity(items.len());
            let mut x = pills_start_x;
            let mut y_off = 0.0_f32;
            for (text, rgb) in items {
                let (_, tw, _) = self.layout(text, &fmts.pill, inner_w, pill_h)?;
                let pw = (tw + pill_pad_x * 2.0).min(inner_w - tag_label_w);
                if x > pills_start_x && x + pw > pills_max_x + 0.5 {
                    x = pills_start_x;
                    y_off += pill_h + pill_gap_y;
                }
                out.push(LaidPill {
                    text: text.clone(),
                    rgb: *rgb,
                    x,
                    y_offset: y_off,
                    w: pw,
                });
                x += pw + pill_gap_x;
            }
            let total_h = if out.is_empty() { 0.0 } else { y_off + pill_h };
            Ok((out, total_h))
        };

        let mut divider_y = 0.0;
        let mut t_header_y = 0.0;
        let mut hp_bar_y = 0.0;
        let mut poise_row_y = 0.0;
        let mut poise_bar_y = 0.0;
        let mut weak_row_y = 0.0;
        let mut resist_row_y = 0.0;
        let mut status_row_y = 0.0;
        let mut gauge_grid_y = 0.0;
        let gauge_row_h = 22.0 * s;
        let gauge_row_gap = 5.0 * s;
        let gauge_cell_w = (inner_w - col_gap) / 2.0;

        let mut weak_pills = Vec::new();
        let mut weak_row_h = 0.0;
        let mut resist_pills = Vec::new();
        let mut resist_row_h = 0.0;
        let mut status_items: Vec<(String, (u8, u8, u8), bool)> = Vec::new();

        let effective_target = if cfg.show_target {
            snap.target.as_ref()
        } else {
            None
        };
        if let Some(t) = effective_target {
            cursor_y += 6.0 * s;
            divider_y = cursor_y;
            cursor_y += 8.0 * s;

            t_header_y = cursor_y;
            cursor_y += 20.0 * s + 4.0 * s;

            hp_bar_y = cursor_y;
            cursor_y += 4.5 * s + 8.0 * s;

            if t.poise_max_tenths > 0 {
                poise_row_y = cursor_y;
                cursor_y += 14.0 * s + 2.5 * s;
                poise_bar_y = cursor_y;
                cursor_y += 3.5 * s + 7.0 * s;
            }

            let weak_inputs: Vec<(String, (u8, u8, u8))> = if let Some(bal) = &t.balanced_text {
                vec![(bal.clone(), (216, 204, 178))]
            } else {
                t.weak_tags
                    .iter()
                    .map(|(lbl, k)| (lbl.clone(), element_color(*k)))
                    .collect()
            };
            let (wp, wh) = layout_pills(&weak_inputs)?;
            weak_pills = wp;
            weak_row_h = wh;
            if weak_row_h > 0.0 {
                weak_row_y = cursor_y;
                cursor_y += weak_row_h + 6.0 * s;
            }

            if !cfg.compact {
                let res_inputs: Vec<(String, (u8, u8, u8))> = t
                    .resist_tags
                    .iter()
                    .map(|lbl| (lbl.clone(), (158, 150, 138)))
                    .collect();
                let (rp, rh) = layout_pills(&res_inputs)?;
                resist_pills = rp;
                resist_row_h = rh;
                if resist_row_h > 0.0 {
                    resist_row_y = cursor_y;
                    cursor_y += resist_row_h + 6.0 * s;
                }

                if !t.status_vuln.is_empty() || !t.status_immune.is_empty() {
                    status_row_y = cursor_y;
                    for (lbl, idx) in &t.status_vuln {
                        status_items.push((lbl.clone(), status_color(*idx), true));
                    }
                    if !t.status_immune.is_empty() {
                        let imm = if t.status_immune.len() >= 5 {
                            "全异常免疫".to_string()
                        } else {
                            format!("免:{}", t.status_immune.join("·"))
                        };
                        status_items.push((imm, (140, 132, 122), false));
                    }
                    cursor_y += 18.0 * s;
                }
            }

            if !t.status_gauges.is_empty() && (!cfg.compact || t.status_gauges.iter().any(|g| g.buildup > 0 || g.procs > 0)) {
                if !status_items.is_empty() {
                    cursor_y += 4.0 * s;
                }
                gauge_grid_y = cursor_y;
                let gauge_rows = t.status_gauges.len().div_ceil(2);
                cursor_y += gauge_rows as f32 * gauge_row_h
                    + (gauge_rows.saturating_sub(1) as f32) * gauge_row_gap
                    + 2.0 * s;
            }
        }

        let card_h = (cursor_y + pad_y - 2.0 * s).round();
        let height = (card_h + 6.0 * s).ceil() as i32;
        let bmp_w = width;
        let bmp_h = height;

        // Reuse top-down 32bpp DIB when card dimensions are unchanged
        let mem_dc = self.ensure_surface(bmp_w, bmp_h)?;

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

            let r = 4.0 * s;
            let cw = width as f32 - 3.0 * s;
            let ch = card_h;

            // Shadow
            let shadow_rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 2.0 * s,
                    top: 3.0 * s,
                    right: cw + 2.0 * s,
                    bottom: ch + 3.0 * s,
                },
                radiusX: r,
                radiusY: r,
            };
            let shadow_fill = self.brush(rgba(0, 0, 0, 0.50))?;
            unsafe { self.dc_rt.FillRoundedRectangle(&shadow_rect, &shadow_fill) };

            // Cached obsidian panel background & top gold wash gradients
            let (bg_brush, wash_brush) = self.get_gradients(ch)?;
            let panel_rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: cw,
                    bottom: ch,
                },
                radiusX: r,
                radiusY: r,
            };
            unsafe { self.dc_rt.FillRoundedRectangle(&panel_rect, &bg_brush) };

            let wash_rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: cw,
                    bottom: ch * 0.36,
                },
                radiusX: r,
                radiusY: r,
            };
            unsafe { self.dc_rt.FillRoundedRectangle(&wash_rect, &wash_brush) };

            // Gold hairline border + left accent bar + top-right L tick
            let border_brush = self.brush(rgba(186, 152, 88, 0.56))?;
            unsafe { self.dc_rt.DrawRoundedRectangle(&panel_rect, &border_brush, 1.0 * s, None) };

            let accent_brush = self.brush(rgba(222, 182, 96, if snap.in_combat { 0.88 } else { 0.65 }))?;
            unsafe {
                self.dc_rt.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.5,
                        top: 2.5 * s,
                        right: 3.0 * s,
                        bottom: ch - 2.5 * s,
                    },
                    &accent_brush,
                );
            }
            let corner_brush = self.brush(rgba(232, 198, 124, 0.78))?;
            let tick = 6.0 * s;
            unsafe {
                self.dc_rt.DrawLine(pt(cw - tick, 0.5), pt(cw, 0.5), &corner_brush, 1.4 * s, None);
                self.dc_rt.DrawLine(pt(cw, 0.5), pt(cw, 0.5 + tick), &corner_brush, 1.4 * s, None);
            }

            // Brushes for text
            let text_shadow = self.brush(rgba(0, 0, 0, 0.88))?;
            let b_gold = self.brush(rgba(232, 198, 120, 0.96))?;
            let b_parchment = self.brush(rgba(244, 234, 208, 0.98))?;
            let b_muted = self.brush(rgba(184, 174, 152, 0.94))?;
            let b_subtle = self.brush(rgba(164, 154, 134, 0.88))?;

            // Row 1: Header + Timer
            let cy_head = header_y + header_h * 0.5;
            self.draw_diamond(pad_x + 4.0 * s, cy_head, 3.3 * s, &b_gold, snap.in_combat, 1.2 * s)?;
            let time_str = format_clock_ms(snap.duration_ms);
            let (l_time, time_w, _) = self.layout(&time_str, &fmts.time, 92.0 * s, header_h)?;
            self.draw_text(&l_time, cw - pad_x - 92.0 * s, header_y, &b_gold, &text_shadow, s);
            let head_max_w = (inner_w - 14.0 * s - time_w - 8.0 * s).max(40.0);
            let (l_head, _, _) = self.layout(&snap.header_label, &fmts.header, head_max_w, header_h)?;
            self.draw_text(&l_head, pad_x + 12.0 * s, header_y, &b_gold, &text_shadow, s);

            if coop_mode {
                if show_mvp && let Some(mvp) = &snap.mvp {
                    let mvp_rect = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: pad_x,
                            top: mvp_box_y,
                            right: cw - pad_x,
                            bottom: mvp_box_y + 22.0 * s,
                        },
                        radiusX: 3.0 * s,
                        radiusY: 3.0 * s,
                    };
                    let mvp_bg = self.brush(rgba(222, 182, 96, 0.16))?;
                    let mvp_bd = self.brush(rgba(232, 198, 120, 0.64))?;
                    unsafe {
                        self.dc_rt.FillRoundedRectangle(&mvp_rect, &mvp_bg);
                        self.dc_rt.DrawRoundedRectangle(&mvp_rect, &mvp_bd, 0.9 * s, None);
                    }
                    let inner_pad = 7.0 * s;
                    let (l_sum, sum_w, _) =
                        self.layout(&mvp.summary, &fmts.gauge_lbl, inner_w * 0.45, 16.0 * s)?;
                    let sum_x = cw - pad_x - inner_pad - sum_w;
                    self.draw_text(&l_sum, sum_x, mvp_box_y + 3.5 * s, &b_parchment, &text_shadow, s);

                    let left_txt = format!("★ MVP · {} · {}", mvp.name, mvp.title);
                    let left_max_w = (sum_x - (pad_x + inner_pad) - 6.0 * s).max(40.0);
                    let (l_left, _, _) =
                        self.layout(&left_txt, &fmts.gauge_lbl, left_max_w, 16.0 * s)?;
                    self.draw_text(&l_left, pad_x + inner_pad, mvp_box_y + 3.5 * s, &b_gold, &text_shadow, s);

                    if let Some(sub) = &mvp.sub_award
                        && !cfg.compact
                    {
                        let (l_sub, _, _) = self.layout(sub, &fmts.gauge_lbl, inner_w, 15.0 * s)?;
                        self.draw_text(&l_sub, pad_x + 2.0 * s, mvp_sub_y, &b_subtle, &text_shadow, s);
                    }
                }

                let total_team = snap.total_enemy_damage.max(snap.player_damage);
                let team_dmg_str = format!("队伍总伤 {}", format_thousands(total_team));
                let team_dps_str = format!("队伍秒伤 {}/s", format_thousands(snap.dps));
                let half_w = (inner_w - col_gap) * 0.5;
                let (l_tdmg, _, _) = self.layout(&team_dmg_str, &fmts.label, half_w + 20.0 * s, 18.0 * s)?;
                self.draw_text(&l_tdmg, pad_x, team_sum_y, &b_parchment, &text_shadow, s);
                let (l_tdps, _, _) = self.layout(&team_dps_str, &fmts.label_right, half_w + 20.0 * s, 18.0 * s)?;
                self.draw_text(&l_tdps, cw - pad_x - half_w - 20.0 * s, team_sum_y, &b_gold, &text_shadow, s);

                let max_row_dmg = snap
                    .party_rows
                    .iter()
                    .take(visible_party_rows)
                    .map(|r| r.damage)
                    .max()
                    .unwrap_or(0)
                    .max(1);
                let track_brush = self.brush(rgba(28, 22, 19, 0.90))?;

                let mut ry = party_rows_y;
                for row in snap.party_rows.iter().take(visible_party_rows) {
                    let bar_h = 3.0 * s;
                    let bar_w = cw - pad_x * 2.0;
                    let frac = (row.damage as f32 / max_row_dmg as f32).clamp(0.0, 1.0);
                    let rgb = player_row_color(row.color_idx);
                    let fill_brush = self.brush(rgba(rgb.0, rgb.1, rgb.2, if row.is_local { 0.92 } else { 0.78 }))?;

                    let bar_y = if row.color_idx == 255 {
                        // 骨灰/异常：保持单行紧凑展示
                        let stat_text = format!(
                            "{} · {}/s · {}%",
                            format_thousands(row.damage),
                            format_thousands(row.dps),
                            row.share_pct
                        );
                        let (l_stat, stat_w, _) = self.layout(&stat_text, &fmts.party_stat, inner_w * 0.72, 17.0 * s)?;
                        self.draw_text(&l_stat, cw - pad_x - inner_w * 0.72, ry, &b_parchment, &text_shadow, s);

                        let name_max_w = (inner_w - stat_w - 8.0 * s).max(40.0);
                        let (l_name, _, _) = self.layout(&row.name, &fmts.party_name, name_max_w, 17.0 * s)?;
                        self.draw_text(&l_name, pad_x, ry, &b_subtle, &text_shadow, s);

                        let by = ry + 17.5 * s;
                        ry += 24.0 * s;
                        by
                    } else {
                        // 玩家行：两行紧凑排版（上行：名字 + 等级/延迟；下行：总伤·占比 + 秒伤）
                        let mut meta_left_x = cw - pad_x;
                        if let Some(ms) = row.ping_ms {
                            let ping_txt = format!("{ms}ms");
                            let (l_ping, pw, _) = self.layout(&ping_txt, &fmts.gauge_lbl, inner_w * 0.4, 15.0 * s)?;
                            meta_left_x -= pw;
                            let prgb = ping_color(ms);
                            let p_brush = self.brush(rgba(prgb.0, prgb.1, prgb.2, 0.96))?;
                            self.draw_text(&l_ping, meta_left_x, ry + 1.0 * s, &p_brush, &text_shadow, s);
                        }
                        if let Some(lvl) = row.level {
                            let lvl_txt = if row.ping_ms.is_some() {
                                format!("Lv.{lvl} · ")
                            } else {
                                format!("Lv.{lvl}")
                            };
                            let (l_lvl, lw, _) = self.layout(&lvl_txt, &fmts.gauge_lbl, inner_w * 0.45, 15.0 * s)?;
                            meta_left_x -= lw;
                            self.draw_text(&l_lvl, meta_left_x, ry + 1.0 * s, &b_muted, &text_shadow, s);
                        }

                        let name_max_w = (meta_left_x - pad_x - 6.0 * s).max(40.0);
                        let name_brush = if row.is_mvp {
                            &b_gold
                        } else if row.is_local {
                            &b_parchment
                        } else {
                            &b_muted
                        };
                        let display_name = if row.is_mvp {
                            format!("★ {}", row.name)
                        } else {
                            row.name.clone()
                        };
                        let (l_name, _, _) = self.layout(&display_name, &fmts.party_name, name_max_w, 17.0 * s)?;
                        self.draw_text(&l_name, pad_x, ry, name_brush, &text_shadow, s);

                        let sub_row_y = ry + 15.5 * s;
                        let dmg_share = format!("{} · {}%", format_thousands(row.damage), row.share_pct);
                        let dps_txt = format!("{}/s", format_thousands(row.dps));
                        let dmg_brush = if row.is_local { &b_gold } else { &b_parchment };
                        let dps_brush = if row.is_local { &b_gold } else { &b_muted };
                        let (l_dmg, dmg_w, _) = self.layout(&dmg_share, &fmts.gauge_lbl, inner_w * 0.55, 15.0 * s)?;
                        self.draw_text(&l_dmg, pad_x, sub_row_y, dmg_brush, &text_shadow, s);
                        let (l_dps, dps_w, _) = self.layout(&dps_txt, &fmts.gauge_val, inner_w * 0.35, 15.0 * s)?;
                        self.draw_text(&l_dps, cw - pad_x - inner_w * 0.35, sub_row_y, dps_brush, &text_shadow, s);

                        // Compact taken damage & death badges between damage/share and DPS
                        let mut badge_x = pad_x + dmg_w + 5.0 * s;
                        let badge_max_x = cw - pad_x - dps_w - 6.0 * s;
                        if row.taken_damage > 0 && badge_x + 28.0 * s <= badge_max_x {
                            let taken_txt = format!("承{}", format_compact(row.taken_damage));
                            let (l_tk, tk_w, _) = self.layout(&taken_txt, &fmts.gauge_lbl, badge_max_x - badge_x, 15.0 * s)?;
                            if badge_x + tk_w <= badge_max_x + 1.0 {
                                let tk_brush = self.brush(rgba(196, 150, 140, 0.88))?;
                                self.draw_text(&l_tk, badge_x, sub_row_y, &tk_brush, &text_shadow, s);
                                badge_x += tk_w + 5.0 * s;
                            }
                        }
                        if row.deaths > 0 && badge_x + 18.0 * s <= badge_max_x {
                            let death_txt = format!("倒{}", row.deaths);
                            let (l_d, d_w, _) = self.layout(&death_txt, &fmts.gauge_lbl, badge_max_x - badge_x, 15.0 * s)?;
                            if badge_x + d_w <= badge_max_x + 1.0 {
                                let d_brush = self.brush(rgba(228, 114, 106, 0.95))?;
                                self.draw_text(&l_d, badge_x, sub_row_y, &d_brush, &text_shadow, s);
                            }
                        }

                        let by = ry + if cfg.compact { 25.5 * s } else { 30.5 * s };
                        ry += if cfg.compact { 31.0 * s } else { 37.5 * s };
                        by
                    };

                    unsafe {
                        self.dc_rt.FillRectangle(
                            &D2D_RECT_F {
                                left: pad_x,
                                top: bar_y,
                                right: pad_x + bar_w,
                                bottom: bar_y + bar_h,
                            },
                            &track_brush,
                        );
                        if frac > 0.0 {
                            self.dc_rt.FillRectangle(
                                &D2D_RECT_F {
                                    left: pad_x,
                                    top: bar_y,
                                    right: pad_x + bar_w * frac,
                                    bottom: bar_y + bar_h,
                                },
                                &fill_brush,
                            );
                        }
                    }
                }
                if has_sparkline {
                    self.draw_sparkline(&snap.dps_history, pad_x, sparkline_y, inner_w, sparkline_h, s)?;
                }
            } else {
                // Row 2: Total Damage + Live DPS (with recent 5s DPS indicator when available)
                let half_w = (inner_w - col_gap) * 0.5;
                let (l_dmg_lbl, _, _) = self.layout("总伤害", &fmts.label, half_w, 16.0 * s)?;
                self.draw_text(&l_dmg_lbl, pad_x, label_y, &b_muted, &text_shadow, s);

                let dps_lbl = if !cfg.compact && snap.recent_dps > 0 && snap.in_combat {
                    format!("秒伤 · 近5s {}", format_compact(snap.recent_dps))
                } else {
                    "秒伤 DPS".to_string()
                };
                let (l_dps_lbl, _, _) = self.layout(&dps_lbl, &fmts.label_right, half_w + 30.0 * s, 16.0 * s)?;
                self.draw_text(&l_dps_lbl, cw - pad_x - half_w - 30.0 * s, label_y, &b_muted, &text_shadow, s);

                let dmg_str = format_thousands(snap.player_damage);
                let (l_dmg_val, _, _) = self.layout(&dmg_str, &fmts.val_dmg, half_w + 16.0 * s, 26.0 * s)?;
                self.draw_text(&l_dmg_val, pad_x, val_y, &b_parchment, &text_shadow, s);

                let dps_str = format_thousands(snap.dps);
                let (l_dps_val, _, _) = self.layout(&dps_str, &fmts.val_dps, half_w + 16.0 * s, 26.0 * s)?;
                self.draw_text(&l_dps_val, cw - pad_x - half_w - 16.0 * s, val_y, &b_gold, &text_shadow, s);

                // Row 3: Max single hit (gold flash when newly broken) + hits
                let max_str = if snap.new_max_hit_highlight {
                    format!("★ 新纪录 {}", format_thousands(snap.max_hit))
                } else if !cfg.compact && snap.peak_dps > snap.dps && snap.peak_dps > 0 {
                    format!("最高 {} · 峰值 {}/s", format_compact(snap.max_hit), format_compact(snap.peak_dps))
                } else {
                    format!("最高单次 {}", format_thousands(snap.max_hit))
                };
                let max_brush = if snap.new_max_hit_highlight { &b_gold } else { &b_subtle };
                let hits_str = format!("{}击", snap.hits);
                let (l_max, _, _) = self.layout(&max_str, &fmts.label, inner_w * 0.78, 16.0 * s)?;
                self.draw_text(&l_max, pad_x, sub_y, max_brush, &text_shadow, s);
                let (l_hits, _, _) = self.layout(&hits_str, &fmts.label_right, inner_w * 0.25, 16.0 * s)?;
                self.draw_text(&l_hits, cw - pad_x - inner_w * 0.25, sub_y, &b_subtle, &text_shadow, s);

                if has_sparkline {
                    self.draw_sparkline(&snap.dps_history, pad_x, sparkline_y, inner_w, sparkline_h, s)?;
                }

                if has_share {
                    let share = if snap.total_enemy_damage > 0 {
                        (snap.player_damage as f64) * 100.0 / (snap.total_enemy_damage as f64)
                    } else {
                        0.0
                    };
                    let share_str = format!(
                        "敌方总掉血 {} · 本人占比 {share:.1}%",
                        format_thousands(snap.total_enemy_damage)
                    );
                    let (l_share, _, _) = self.layout(&share_str, &fmts.label, inner_w, 16.0 * s)?;
                    self.draw_text(&l_share, pad_x, share_y, &b_muted, &text_shadow, s);
                }
            }

            if has_meta {
                if snap.run_player_damage > 0 {
                    let run_lbl = if coop_mode { "本人累计" } else { "本局累计" };
                    let run_str = format!("{run_lbl} {}", format_thousands(snap.run_player_damage));
                    let (l_run, _, _) = self.layout(&run_str, &fmts.label, inner_w * 0.56, 16.0 * s)?;
                    self.draw_text(&l_run, pad_x, meta_y, &b_muted, &text_shadow, s);
                }
                let right_meta = match (snap.taken_damage > 0, snap.dodges > 0) {
                    (true, true) => format!("闪{} · 承{}", snap.dodges, format_compact(snap.taken_damage)),
                    (true, false) => format!("承伤 {}", format_thousands(snap.taken_damage)),
                    (false, true) => format!("闪避 {}", snap.dodges),
                    (false, false) => String::new(),
                };
                if !right_meta.is_empty() {
                    let brush_col = if snap.taken_damage > 0 {
                        rgba(218, 128, 118, 0.90)
                    } else {
                        rgba(148, 212, 168, 0.92)
                    };
                    let right_brush = self.brush(brush_col)?;
                    let (l_right, _, _) = self.layout(&right_meta, &fmts.label_right, inner_w * 0.50, 16.0 * s)?;
                    self.draw_text(&l_right, cw - pad_x - inner_w * 0.50, meta_y, &right_brush, &text_shadow, s);
                }
            }

            if has_weak_note && let Some(note) = &snap.weak_change_note {
                let note_brush = self.brush(rgba(242, 198, 112, 0.95))?;
                let (l_note, _, _) = self.layout(note, &fmts.gauge_lbl, inner_w, 15.0 * s)?;
                self.draw_text(&l_note, pad_x, weak_note_y, &note_brush, &text_shadow, s);
            }

            // Target Weakness Section
            if let Some(t) = effective_target {
                let div_brush = self.brush(rgba(186, 152, 88, 0.28))?;
                unsafe {
                    self.dc_rt.DrawLine(
                        pt(pad_x, divider_y),
                        pt(cw - pad_x, divider_y),
                        &div_brush,
                        1.0 * s,
                        None,
                    );
                }

                let t_cy = t_header_y + 10.0 * s;
                self.draw_diamond(pad_x + 4.0 * s, t_cy, 3.0 * s, &b_gold, t.is_locked, 1.1 * s)?;

                let hp_str = match (t.max_hp > 0, t.ttk_secs.filter(|_| !cfg.compact)) {
                    (true, Some(ttk)) => format!(
                        "{}/{} · ≈{}s",
                        format_compact(t.hp.max(0) as u64),
                        format_compact(t.max_hp as u64),
                        ttk
                    ),
                    (true, None) => format!(
                        "{} / {}",
                        format_thousands(t.hp.max(0) as u64),
                        format_thousands(t.max_hp as u64)
                    ),
                    (false, _) => format!("HP {}", format_thousands(t.hp.max(0) as u64)),
                };
                let hp_box_w = if t.ttk_secs.is_some() && !cfg.compact {
                    152.0 * s
                } else {
                    128.0 * s
                };
                let (l_hp, hp_w, _) = self.layout(&hp_str, &fmts.hp, hp_box_w, 20.0 * s)?;
                self.draw_text(&l_hp, cw - pad_x - hp_box_w, t_header_y, &b_muted, &text_shadow, s);

                let name_max_w = (inner_w - 14.0 * s - hp_w - 8.0 * s).max(50.0);
                let (l_name, _, _) = self.layout(&t.name, &fmts.target_name, name_max_w, 20.0 * s)?;
                self.draw_text(&l_name, pad_x + 12.0 * s, t_header_y, &b_parchment, &text_shadow, s);

                // Crimson HP Bar
                let hp_frac = if t.max_hp > 0 {
                    (t.hp as f32 / t.max_hp as f32).clamp(0.0, 1.0)
                } else if t.hp > 0 {
                    1.0
                } else {
                    0.0
                };
                let track_brush = self.brush(rgba(28, 22, 19, 0.92))?;
                let fill_brush = self.brush(rgba(168, 46, 46, 0.92))?;
                let bar_border = self.brush(rgba(186, 152, 88, 0.42))?;
                let bar_w = cw - pad_x * 2.0;
                unsafe {
                    self.dc_rt.FillRectangle(
                        &D2D_RECT_F {
                            left: pad_x,
                            top: hp_bar_y,
                            right: pad_x + bar_w,
                            bottom: hp_bar_y + 4.5 * s,
                        },
                        &track_brush,
                    );
                    if hp_frac > 0.0 {
                        self.dc_rt.FillRectangle(
                            &D2D_RECT_F {
                                left: pad_x,
                                top: hp_bar_y,
                                right: pad_x + bar_w * hp_frac,
                                bottom: hp_bar_y + 4.5 * s,
                            },
                            &fill_brush,
                        );
                    }
                    self.dc_rt.DrawRectangle(
                        &D2D_RECT_F {
                            left: pad_x,
                            top: hp_bar_y,
                            right: pad_x + bar_w,
                            bottom: hp_bar_y + 4.5 * s,
                        },
                        &bar_border,
                        0.8 * s,
                        None,
                    );
                }

                // Stance / Poise Bar
                if t.poise_max_tenths > 0 {
                    let is_broken = t.poise_broken || t.poise_cur_tenths == 0;
                    let poise_frac = if is_broken {
                        0.0
                    } else {
                        (t.poise_cur_tenths as f32 / t.poise_max_tenths as f32).clamp(0.0, 1.0)
                    };
                    let (l_plbl, _, _) = self.layout("韧性", &fmts.gauge_lbl, 60.0 * s, 15.0 * s)?;
                    self.draw_text(&l_plbl, pad_x, poise_row_y, &b_gold, &text_shadow, s);

                    let (poise_text, val_brush) = if is_broken {
                        ("失衡!".to_string(), self.brush(rgba(245, 168, 76, 0.98))?)
                    } else {
                        let cur = (t.poise_cur_tenths + 5) / 10;
                        let max = ((t.poise_max_tenths + 5) / 10).max(1);
                        let txt = if t.poise_cur_tenths < t.poise_max_tenths && t.poise_recover_tenths > 0 {
                            format!(
                                "{cur} / {max} · {}.{}s",
                                t.poise_recover_tenths / 10,
                                t.poise_recover_tenths % 10
                            )
                        } else {
                            format!("{cur} / {max}")
                        };
                        (txt, self.brush(rgba(232, 220, 194, 0.96))?)
                    };
                    let (l_pval, _, _) = self.layout(&poise_text, &fmts.gauge_val, inner_w - 50.0 * s, 15.0 * s)?;
                    self.draw_text(&l_pval, pad_x + 50.0 * s, poise_row_y, &val_brush, &text_shadow, s);

                    let p_fill = if is_broken {
                        self.brush(rgba(255, 162, 68, 0.98))?
                    } else {
                        self.brush(rgba(224, 184, 96, 0.94))?
                    };
                    let p_border = if is_broken {
                        self.brush(rgba(255, 198, 108, 0.85))?
                    } else {
                        self.brush(rgba(186, 152, 88, 0.38))?
                    };
                    unsafe {
                        self.dc_rt.FillRectangle(
                            &D2D_RECT_F {
                                left: pad_x,
                                top: poise_bar_y,
                                right: pad_x + bar_w,
                                bottom: poise_bar_y + 3.5 * s,
                            },
                            &track_brush,
                        );
                        if poise_frac > 0.0 {
                            self.dc_rt.FillRectangle(
                                &D2D_RECT_F {
                                    left: pad_x,
                                    top: poise_bar_y,
                                    right: pad_x + bar_w * poise_frac,
                                    bottom: poise_bar_y + 3.5 * s,
                                },
                                &p_fill,
                            );
                        }
                        self.dc_rt.DrawRectangle(
                            &D2D_RECT_F {
                                left: pad_x,
                                top: poise_bar_y,
                                right: pad_x + bar_w,
                                bottom: poise_bar_y + 3.5 * s,
                            },
                            &p_border,
                            0.7 * s,
                            None,
                        );
                    }
                }

                // Weaknesses row
                if weak_row_h > 0.0 {
                    let row_lbl = if t.balanced_text.is_some() {
                        "耐性"
                    } else if t.weak_is_true_vuln {
                        "弱点"
                    } else {
                        "最弱"
                    };
                    let (l_rlbl, _, _) = self.layout(row_lbl, &fmts.label, tag_label_w, pill_h)?;
                    self.draw_text(&l_rlbl, pad_x, weak_row_y + 1.5 * s, &b_gold, &text_shadow, s);
                    for pill in &weak_pills {
                        let py = weak_row_y + pill.y_offset;
                        let rect = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: pill.x,
                                top: py,
                                right: pill.x + pill.w,
                                bottom: py + pill_h,
                            },
                            radiusX: 2.5 * s,
                            radiusY: 2.5 * s,
                        };
                        let p_bg = self.brush(rgba(pill.rgb.0, pill.rgb.1, pill.rgb.2, 0.14))?;
                        let p_bd = self.brush(rgba(pill.rgb.0, pill.rgb.1, pill.rgb.2, 0.48))?;
                        let p_fg = self.brush(rgba(pill.rgb.0, pill.rgb.1, pill.rgb.2, 0.98))?;
                        unsafe {
                            self.dc_rt.FillRoundedRectangle(&rect, &p_bg);
                            self.dc_rt.DrawRoundedRectangle(&rect, &p_bd, 0.9 * s, None);
                        }
                        let (l_p, _, _) = self.layout(&pill.text, &fmts.pill, pill.w, pill_h)?;
                        self.draw_text(&l_p, pill.x + pill_pad_x, py, &p_fg, &text_shadow, s);
                    }
                }

                // High resist row
                if resist_row_h > 0.0 {
                    let (l_rlbl, _, _) = self.layout("高抗", &fmts.label, tag_label_w, pill_h)?;
                    self.draw_text(&l_rlbl, pad_x, resist_row_y + 1.5 * s, &b_subtle, &text_shadow, s);
                    for pill in &resist_pills {
                        let py = resist_row_y + pill.y_offset;
                        let rect = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: pill.x,
                                top: py,
                                right: pill.x + pill.w,
                                bottom: py + pill_h,
                            },
                            radiusX: 2.5 * s,
                            radiusY: 2.5 * s,
                        };
                        let p_bg = self.brush(rgba(96, 90, 82, 0.22))?;
                        let p_bd = self.brush(rgba(148, 140, 128, 0.42))?;
                        let p_fg = self.brush(rgba(196, 188, 174, 0.94))?;
                        unsafe {
                            self.dc_rt.FillRoundedRectangle(&rect, &p_bg);
                            self.dc_rt.DrawRoundedRectangle(&rect, &p_bd, 0.8 * s, None);
                        }
                        let (l_p, _, _) = self.layout(&pill.text, &fmts.pill, pill.w, pill_h)?;
                        self.draw_text(&l_p, pill.x + pill_pad_x, py, &p_fg, &text_shadow, s);
                    }
                }

                // Status row
                if !status_items.is_empty() {
                    let (l_slbl, _, _) = self.layout("异常", &fmts.label, tag_label_w, 18.0 * s)?;
                    self.draw_text(&l_slbl, pad_x, status_row_y, &b_subtle, &text_shadow, s);
                    let mut sx = pills_start_x;
                    for (idx, (txt, rgb, _is_vuln)) in status_items.iter().enumerate() {
                        let label = if idx > 0 { format!("· {txt}") } else { txt.clone() };
                        let (l_st, sw, _) = self.layout(&label, &fmts.label, pills_max_x - sx, 18.0 * s)?;
                        if sx + sw > pills_max_x + 2.0 {
                            break;
                        }
                        let st_brush = self.brush(rgba(rgb.0, rgb.1, rgb.2, 0.95))?;
                        self.draw_text(&l_st, sx, status_row_y, &st_brush, &text_shadow, s);
                        sx += sw + 5.0 * s;
                    }
                }

                // Live Status Buildup Gauges (2-column grid, near-proc highlight + proc counter badge)
                if gauge_grid_y > 0.0 && !t.status_gauges.is_empty() {
                    let g_track = self.brush(rgba(26, 22, 19, 0.92))?;
                    for (idx, g) in t.status_gauges.iter().enumerate() {
                        let col = idx % 2;
                        let row = idx / 2;
                        let cx = pad_x + col as f32 * (gauge_cell_w + col_gap);
                        let cy = gauge_grid_y + row as f32 * (gauge_row_h + gauge_row_gap);
                        let rgb = status_color(g.kind);
                        let active = g.buildup > 0;
                        let frac = (g.buildup as f32 / g.max.max(1) as f32).clamp(0.0, 1.0);
                        let near_proc = frac >= 0.80;

                        let lbl_alpha = if active || g.procs > 0 { 0.98 } else { 0.78 };
                        let lbl_brush = self.brush(rgba(rgb.0, rgb.1, rgb.2, lbl_alpha))?;
                        let val_brush = if near_proc { &b_gold } else if active { &b_parchment } else { &b_muted };

                        let g_label_txt = if g.procs > 0 {
                            format!("{}×{}", g.label, g.procs)
                        } else {
                            g.label.clone()
                        };
                        let (l_glbl, _, _) = self.layout(&g_label_txt, &fmts.gauge_lbl, 64.0 * s, 15.0 * s)?;
                        self.draw_text(&l_glbl, cx, cy, &lbl_brush, &text_shadow, s);

                        let val_txt = format!("{}/{}", g.buildup, g.max);
                        let (l_gval, _, _) = self.layout(&val_txt, &fmts.gauge_val, gauge_cell_w - 50.0 * s, 15.0 * s)?;
                        self.draw_text(&l_gval, cx + 50.0 * s, cy, val_brush, &text_shadow, s);

                        let bar_top = cy + 15.5 * s;
                        let bar_bot = bar_top + 3.5 * s;
                        let g_fill = self.brush(rgba(rgb.0, rgb.1, rgb.2, if near_proc { 1.0 } else { 0.95 }))?;
                        let g_border = if near_proc {
                            self.brush(rgba(255, 224, 152, 0.88))?
                        } else if active {
                            self.brush(rgba(rgb.0, rgb.1, rgb.2, 0.48))?
                        } else {
                            self.brush(rgba(148, 136, 114, 0.25))?
                        };
                        unsafe {
                            self.dc_rt.FillRectangle(
                                &D2D_RECT_F {
                                    left: cx,
                                    top: bar_top,
                                    right: cx + gauge_cell_w,
                                    bottom: bar_bot,
                                },
                                &g_track,
                            );
                            if frac > 0.0 {
                                self.dc_rt.FillRectangle(
                                    &D2D_RECT_F {
                                        left: cx,
                                        top: bar_top,
                                        right: cx + gauge_cell_w * frac,
                                        bottom: bar_bot,
                                    },
                                    &g_fill,
                                );
                            }
                            self.dc_rt.DrawRectangle(
                                &D2D_RECT_F {
                                    left: cx,
                                    top: bar_top,
                                    right: cx + gauge_cell_w,
                                    bottom: bar_bot,
                                },
                                &g_border,
                                0.7 * s,
                                None,
                            );
                        }
                    }
                }
            }

            unsafe { self.dc_rt.EndDraw(None, None) }
        })();

        if draw_res.is_ok() {
            let dst_pt = POINT { x: dst_x, y: dst_y };
            let src_pt = POINT { x: 0, y: 0 };
            let win_size = SIZE { cx: bmp_w, cy: bmp_h };
            let alpha_u8 = (cfg.opacity.clamp(0.35, 1.0) * 255.0).round() as u8;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha_u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            unsafe {
                let _ = UpdateLayeredWindow(
                    overlay_hwnd,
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

        draw_res
    }
}

fn is_key_down(vk: i32) -> bool {
    (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
}

fn run_loop() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let mut renderer = match Renderer::new() {
        Ok(r) => {
            crate::emit_log("overlay_init ok".to_string());
            r
        }
        Err(e) => {
            crate::emit_log(format!("overlay_init_err={e:?}"));
            unsafe { CoUninitialize() };
            return;
        }
    };

    let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let class_name = w!("ErdtreeCombatHudOverlay");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(overlay_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) };

    let Ok(overlay_hwnd) = (unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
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
        crate::emit_log("overlay_create_window failed".to_string());
        unsafe { CoUninitialize() };
        return;
    };

    let mut game_hwnd = HWND::default();
    let mut logged_hwnd: Option<usize> = None;
    let mut logged_first_frame = false;
    let mut logged_render_err = false;
    let mut last_snap: Option<HudSnapshot> = None;
    let mut last_geom: Option<(i32, i32, i32, bool, bool, bool, u8, i32)> = None;
    let mut shown = false;
    let mut prev_f8 = false;
    let mut prev_f9 = false;
    let mut prev_f10 = false;
    let mut prev_copy = false;

    loop {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, Some(overlay_hwnd), 0, 0, PM_REMOVE) }.as_bool() {}

        if game_hwnd.0.is_null() || !unsafe { IsWindow(Some(game_hwnd)) }.as_bool() {
            game_hwnd = game_window(overlay_hwnd).unwrap_or_default();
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
                    "伤害统计：紧凑模式 (F9)"
                } else {
                    "伤害统计：完整模式 (F9)"
                });
            }
            prev_f9 = f9;

            let f10 = is_key_down(VK_F10.0 as i32);
            if f10 && !prev_f10 {
                cfg = crate::config::mutate(|c| c.show_target = !c.show_target);
                crate::emit_notice_short(if cfg.show_target {
                    "目标弱点面板：已开启 (F10)"
                } else {
                    "目标弱点面板：已关闭 (F10)"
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

        let can_show = !game_hwnd.0.is_null()
            && cfg.visible
            && snap.visible
            && is_fg
            && !unsafe { IsIconic(game_hwnd) }.as_bool();

        let mut client_rect = RECT::default();
        let has_rect = can_show && unsafe { GetClientRect(game_hwnd, &mut client_rect) }.is_ok()
            && client_rect.right > 200
            && client_rect.bottom > 200;

        if !has_rect {
            if shown {
                unsafe {
                    let _ = ShowWindow(overlay_hwnd, SW_HIDE);
                }
                shown = false;
            }
            thread::sleep(Duration::from_millis(80));
            continue;
        }

        let client_w = client_rect.right;
        let client_h = client_rect.bottom;
        let s = ((client_h as f32 / 1080.0) * cfg.scale).clamp(0.60, 2.2);
        let base_w = if cfg.compact { 268.0 } else { 336.0 };
        let card_w = (base_w * s).round() as i32;
        let margin_r = (24.0 * s).max(client_w as f32 * 0.016);
        // Placed directly underneath Erdtree Tower's top-right run_clock panel
        let top_y = (22.0 * s).max(client_h as f32 * 0.02) + 108.0 * s;

        let mut origin = POINT { x: 0, y: 0 };
        unsafe {
            let _ = ClientToScreen(game_hwnd, &mut origin);
        }
        let dst_x = origin.x + client_w - margin_r.round() as i32 - card_w + cfg.offset_x;
        let dst_y = origin.y + top_y.round() as i32 + cfg.offset_y;
        let alpha_u8 = (cfg.opacity.clamp(0.35, 1.0) * 255.0).round() as u8;
        let scale_key = (s * 100.0).round() as i32;
        let geom = (
            dst_x,
            dst_y,
            card_w,
            cfg.compact,
            cfg.show_target,
            cfg.show_sparkline,
            alpha_u8,
            scale_key,
        );

        if !shown || last_snap.as_ref() != Some(&snap) || last_geom != Some(geom) {
            match renderer.render_card(overlay_hwnd, &snap, &cfg, dst_x, dst_y, card_w, s) {
                Ok(()) => {
                    if !shown {
                        unsafe {
                            let _ = SetWindowPos(
                                overlay_hwnd,
                                Some(HWND_TOPMOST),
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                            );
                            let _ = ShowWindow(overlay_hwnd, SW_SHOWNOACTIVATE);
                        }
                        shown = true;
                    }
                    if !logged_first_frame {
                        logged_first_frame = true;
                        crate::emit_log(format!(
                            "overlay_first_frame dst=({dst_x},{dst_y}) width={card_w} client={client_w}x{client_h} header=\"{}\" target={}",
                            snap.header_label,
                            snap.target.as_ref().map_or("-", |t| t.name.as_str())
                        ));
                    }
                    last_snap = Some(snap);
                    last_geom = Some(geom);
                }
                Err(e) => {
                    if !logged_render_err {
                        logged_render_err = true;
                        crate::emit_log(format!("overlay_render_err={e:?}"));
                    }
                }
            }
        }

        thread::sleep(Duration::from_millis(50));
    }

    #[allow(unreachable_code)]
    unsafe {
        let _ = DestroyWindow(overlay_hwnd);
        CoUninitialize();
    }
}
