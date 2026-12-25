//! 高精度帧pacing、锚点线性插值、韧性/异常条残影缓降动画与视口黑边映射纯逻辑模块。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, SetEvent,
    SetWaitableTimer, TIMER_ALL_ACCESS, WaitForMultipleObjects,
};

use crate::overlay::TargetScreenAnchor;

pub(crate) static ANCHOR_EVENT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static STATUS_TRACKING_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy)]
pub(crate) struct AnchorPacket {
    pub anchor: TargetScreenAnchor,
    pub seq: u64,
    pub sampled_at: Instant,
}

impl Default for AnchorPacket {
    fn default() -> Self {
        Self {
            anchor: TargetScreenAnchor::default(),
            seq: 0,
            sampled_at: Instant::now(),
        }
    }
}

pub(crate) fn signal_anchor_event() {
    if !STATUS_TRACKING_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let raw = ANCHOR_EVENT.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = SetEvent(HANDLE(raw as *mut std::ffi::c_void));
        }
    }
}

#[inline]
pub(crate) fn rects_overlap(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    a.0 < b.0 + b.2 && a.0 + a.2 > b.0 && a.1 < b.1 + b.3 && a.1 + a.3 > b.1
}

/// 将归一化相机坐标映射至客户区像素坐标，精确适配 16:10 (`2560×1600`) 与超宽屏黑边。
pub(crate) fn active_viewport_rect(client_w: i32, client_h: i32, cam_aspect: f32) -> (f32, f32, f32, f32) {
    let cw = client_w.max(1) as f32;
    let ch = client_h.max(1) as f32;
    let asp = if cam_aspect.is_finite() && (1.0..=4.0).contains(&cam_aspect) {
        cam_aspect
    } else {
        cw / ch
    };
    let client_asp = cw / ch;
    if client_asp < asp - 0.02 {
        let ah = cw / asp;
        (0.0, (ch - ah) * 0.5, cw, ah)
    } else if client_asp > asp + 0.02 {
        let aw = ch * asp;
        ((cw - aw) * 0.5, 0.0, aw, ch)
    } else {
        (0.0, 0.0, cw, ch)
    }
}

/// 帧间线性插值器：按游戏主线程真实采样周期将 60/30/120Hz 锚点平滑细分至 143Hz，零过冲、零拍频顿挫。
pub(crate) struct AnchorSmoother {
    initialized: bool,
    pub selector: u32,
    last_seq: u64,
    last_sampled_at: Option<Instant>,
    pub sample_period_s: f32,
    seg_start_x: f32,
    seg_start_y: f32,
    seg_end_x: f32,
    seg_end_y: f32,
    seg_start_at: Option<Instant>,
    cur_x: f32,
    cur_y: f32,
}

impl Default for AnchorSmoother {
    fn default() -> Self {
        Self {
            initialized: false,
            selector: u32::MAX,
            last_seq: 0,
            last_sampled_at: None,
            sample_period_s: 1.0 / 60.0,
            seg_start_x: 0.0,
            seg_start_y: 0.0,
            seg_end_x: 0.0,
            seg_end_y: 0.0,
            seg_start_at: None,
            cur_x: 0.0,
            cur_y: 0.0,
        }
    }
}

impl AnchorSmoother {
    pub fn reset(&mut self) {
        self.initialized = false;
        self.selector = u32::MAX;
        self.last_sampled_at = None;
        self.seg_start_at = None;
        self.sample_period_s = 1.0 / 60.0;
    }

    pub fn step(
        &mut self,
        pkt: &AnchorPacket,
        target_px_x: f32,
        target_px_y: f32,
        scale: f32,
        now: Instant,
    ) -> (f32, f32) {
        let jump_limit = (260.0 * scale).max(160.0);
        let should_snap = !self.initialized
            || self.selector != pkt.anchor.selector
            || (target_px_x - self.cur_x).hypot(target_px_y - self.cur_y) > jump_limit;
        if should_snap {
            self.initialized = true;
            self.selector = pkt.anchor.selector;
            self.last_seq = pkt.seq;
            self.last_sampled_at = Some(pkt.sampled_at);
            self.sample_period_s = 1.0 / 60.0;
            self.seg_start_x = target_px_x;
            self.seg_start_y = target_px_y;
            self.seg_end_x = target_px_x;
            self.seg_end_y = target_px_y;
            self.seg_start_at = Some(now);
            self.cur_x = target_px_x;
            self.cur_y = target_px_y;
            return (target_px_x, target_px_y);
        }

        if pkt.seq != self.last_seq {
            if let Some(prev_at) = self.last_sampled_at {
                let raw_dt = pkt.sampled_at.saturating_duration_since(prev_at).as_secs_f32();
                if (0.004..=0.080).contains(&raw_dt) {
                    self.sample_period_s =
                        (self.sample_period_s * 0.8 + raw_dt * 0.2).clamp(0.008, 0.050);
                }
            }
            self.last_seq = pkt.seq;
            self.last_sampled_at = Some(pkt.sampled_at);
            self.seg_start_x = self.cur_x;
            self.seg_start_y = self.cur_y;
            self.seg_end_x = target_px_x;
            self.seg_end_y = target_px_y;
            self.seg_start_at = Some(now);
        }

        let frac = self
            .seg_start_at
            .map_or(1.0, |st| now.saturating_duration_since(st).as_secs_f32() / self.sample_period_s)
            .clamp(0.0, 1.0);
        self.cur_x = self.seg_start_x + (self.seg_end_x - self.seg_start_x) * frac;
        self.cur_y = self.seg_start_y + (self.seg_end_y - self.seg_start_y) * frac;
        (self.cur_x, self.cur_y)
    }
}

/// 单个量表的显示比例与伤害残影（类似法环原生血条白条缓降）。
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BarAnimState {
    pub initialized: bool,
    pub display_frac: f32,
    pub trail_frac: f32,
    pub trail_hold_until: Option<Instant>,
}

impl BarAnimState {
    /// 推进单条量表动画，返回 `(display_frac, trail_frac)`。
    pub fn update(&mut self, target_frac: f32, is_drop_trail: bool, dt_s: f32, now: Instant) -> (f32, f32) {
        let target = target_frac.clamp(0.0, 1.0);
        if !self.initialized {
            self.initialized = true;
            self.display_frac = target;
            self.trail_frac = target;
            self.trail_hold_until = None;
            return (target, target);
        }

        let dt = dt_s.clamp(0.0, 0.2);
        if is_drop_trail {
            // 削韧条：掉韧瞬时到位，残影停顿 260ms 后平滑回落；韧性回满瞬间对齐
            if target < self.display_frac - 0.002 {
                if self.trail_frac < self.display_frac {
                    self.trail_frac = self.display_frac;
                }
                self.trail_hold_until = Some(now + Duration::from_millis(260));
                self.display_frac = target;
            } else if target > self.display_frac + 0.002 {
                self.display_frac = target;
                self.trail_frac = target;
                self.trail_hold_until = None;
            } else {
                self.display_frac = target;
            }

            if self.trail_frac > self.display_frac {
                let holding = self.trail_hold_until.is_some_and(|t| now < t);
                if !holding {
                    self.trail_frac = (self.trail_frac - dt * 1.15).max(self.display_frac);
                    if (self.trail_frac - self.display_frac).abs() < 0.002 {
                        self.trail_frac = self.display_frac;
                        self.trail_hold_until = None;
                    }
                }
            } else {
                self.trail_frac = self.display_frac;
            }
        } else {
            // 异常积蓄条：上升时做 45ms 指数缓动让增长更顺滑；清零/触发回落即时到位
            if target >= self.display_frac {
                let alpha = 1.0 - (-dt / 0.045).exp();
                self.display_frac += (target - self.display_frac) * alpha;
                if (target - self.display_frac).abs() < 0.003 {
                    self.display_frac = target;
                }
            } else {
                self.display_frac = target;
            }
            self.trail_frac = self.display_frac;
            self.trail_hold_until = None;
        }
        (self.display_frac, self.trail_frac)
    }
}

/// 跟踪当前锁定目标的削韧条与 7 种异常积蓄条动画状态。
#[derive(Default)]
pub(crate) struct BarAnimator {
    selector: u32,
    last_tick: Option<Instant>,
    pub poise: BarAnimState,
    pub statuses: [BarAnimState; 7],
    last_quantized_sig: u64,
}

impl BarAnimator {
    pub fn reset(&mut self) {
        self.selector = u32::MAX;
        self.last_tick = None;
        self.poise = BarAnimState::default();
        self.statuses = [BarAnimState::default(); 7];
        self.last_quantized_sig = 0;
    }

    pub fn prepare_target(&mut self, selector: u32, now: Instant) -> f32 {
        if self.selector != selector {
            self.reset();
            self.selector = selector;
        }
        let dt = self
            .last_tick
            .map_or(0.0, |prev| now.saturating_duration_since(prev).as_secs_f32());
        self.last_tick = Some(now);
        dt
    }

    pub fn step_poise(&mut self, target_frac: f32, dt_s: f32, now: Instant) -> (f32, f32) {
        self.poise.update(target_frac, true, dt_s, now)
    }

    pub fn step_status(&mut self, kind: u8, target_frac: f32, dt_s: f32, now: Instant) -> (f32, f32) {
        let idx = (kind as usize).min(6);
        self.statuses[idx].update(target_frac, false, dt_s, now)
    }

    /// 量化所有动画进度到千分位；仅在发生可见变化时返回 `true`，避免静止时无效 D2D 重绘。
    pub fn animation_changed(&mut self, poise: Option<(f32, f32)>, statuses: &[(u8, f32)]) -> bool {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |v: u64| {
            h ^= v;
            h = h.wrapping_mul(0x0100_0000_01b3);
        };
        if let Some((df, tf)) = poise {
            mix(1);
            mix((df * 500.0).round() as u64);
            mix((tf * 500.0).round() as u64);
        } else {
            mix(0);
        }
        for &(k, df) in statuses {
            mix(u64::from(k) + 10);
            mix((df * 500.0).round() as u64);
        }
        if h == self.last_quantized_sig {
            false
        } else {
            self.last_quantized_sig = h;
            true
        }
    }
}

/// Windows 高精度等待定时器 + 锚点更新事件双路唤醒（避免 `sleep(16)` 落在 15.6ms 系统节拍上的顿挫）。
pub(crate) struct FramePacer {
    event: HANDLE,
    timer: Option<HANDLE>,
}

impl FramePacer {
    pub fn new() -> Self {
        let event = unsafe { CreateEventW(None, false, false, None) }.unwrap_or_default();
        if !event.0.is_null() {
            ANCHOR_EVENT.store(event.0 as usize, Ordering::Release);
        }
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .ok()
        .filter(|h| !h.0.is_null());
        Self { event, timer }
    }

    pub fn is_high_res(&self) -> bool {
        self.timer.is_some()
    }

    pub fn wait_ms(&self, ms: u64, wake_on_anchor: bool) {
        let Some(timer) = self.timer else {
            thread::sleep(Duration::from_millis(ms));
            return;
        };
        let due_100ns = -((ms.max(1) as i64) * 10_000);
        if unsafe { SetWaitableTimer(timer, &due_100ns, 0, None, None, false) }.is_err() {
            thread::sleep(Duration::from_millis(ms));
            return;
        }
        let timeout_ms = (ms as u32).saturating_add(50);
        if wake_on_anchor && !self.event.0.is_null() {
            let handles = [self.event, timer];
            unsafe {
                let _ = WaitForMultipleObjects(&handles, false, timeout_ms);
            }
        } else {
            let handles = [timer];
            unsafe {
                let _ = WaitForMultipleObjects(&handles, false, timeout_ms);
            }
        }
    }
}

impl Drop for FramePacer {
    fn drop(&mut self) {
        ANCHOR_EVENT.store(0, Ordering::Release);
        unsafe {
            if let Some(timer) = self.timer.take() {
                let _ = CloseHandle(timer);
            }
            if !self.event.0.is_null() {
                let _ = CloseHandle(self.event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_viewport_handles_16_10_letterbox() {
        let (x, y, w, h) = active_viewport_rect(2560, 1600, 16.0 / 9.0);
        assert!((x - 0.0).abs() < 0.5);
        assert!((y - 80.0).abs() < 0.5);
        assert!((w - 2560.0).abs() < 0.5);
        assert!((h - 1440.0).abs() < 0.5);

        let (x2, y2, w2, h2) = active_viewport_rect(1920, 1080, 16.0 / 9.0);
        assert!((x2 - 0.0).abs() < 0.5);
        assert!((y2 - 0.0).abs() < 0.5);
        assert!((w2 - 1920.0).abs() < 0.5);
        assert!((h2 - 1080.0).abs() < 0.5);
    }

    #[test]
    fn anchor_smoother_subdivides_60hz_and_snaps_on_target_switch() {
        let mut sm = AnchorSmoother::default();
        let t0 = Instant::now();
        let pkt = |seq, ms, sel| AnchorPacket {
            anchor: TargetScreenAnchor {
                valid: true,
                selector: sel,
                norm_x: 0.5,
                norm_y: 0.5,
                cam_aspect: 16.0 / 9.0,
            },
            seq,
            sampled_at: t0 + Duration::from_millis(ms),
        };

        let (x0, _) = sm.step(&pkt(1, 0, 10), 100.0, 200.0, 1.0, t0);
        assert!((x0 - 100.0).abs() < 1e-3);

        let p2 = pkt(2, 17, 10);
        let (xs, _) = sm.step(&p2, 120.0, 200.0, 1.0, t0 + Duration::from_millis(17));
        let (xm, _) = sm.step(&p2, 120.0, 200.0, 1.0, t0 + Duration::from_millis(25));
        let (xe, _) = sm.step(&p2, 120.0, 200.0, 1.0, t0 + Duration::from_millis(34));
        assert!(xs >= 100.0 && xs < xm && xm < xe);
        assert!((xe - 120.0).abs() < 1e-3);

        let (x_hold, _) = sm.step(&p2, 120.0, 200.0, 1.0, t0 + Duration::from_millis(80));
        assert!((x_hold - 120.0).abs() < 1e-3);

        let (x_sw, _) = sm.step(&pkt(3, 81, 20), 180.0, 200.0, 1.0, t0 + Duration::from_millis(81));
        assert!((x_sw - 180.0).abs() < 1e-3);
    }

    #[test]
    fn anchor_smoother_adapts_to_30fps_and_large_jumps() {
        let mut sm = AnchorSmoother::default();
        let t0 = Instant::now();
        let pkt = |seq, ms| AnchorPacket {
            anchor: TargetScreenAnchor {
                valid: true,
                selector: 1,
                norm_x: 0.5,
                norm_y: 0.5,
                cam_aspect: 16.0 / 9.0,
            },
            seq,
            sampled_at: t0 + Duration::from_millis(ms),
        };

        sm.step(&pkt(1, 0), 500.0, 500.0, 1.0, t0);
        let mut x = 500.0;
        let mut seq = 2;
        let mut ms = 33;
        for _ in 0..6 {
            x += 30.0;
            sm.step(&pkt(seq, ms), x, 500.0, 1.0, t0 + Duration::from_millis(ms));
            sm.step(&pkt(seq, ms), x, 500.0, 1.0, t0 + Duration::from_millis(ms + 33));
            seq += 1;
            ms += 33;
        }
        assert!(sm.sample_period_s > 0.025);

        let (xc, _) = sm.step(&pkt(seq, ms), x + 400.0, 500.0, 1.0, t0 + Duration::from_millis(ms));
        assert!((xc - (x + 400.0)).abs() < 1e-3);
    }

    #[test]
    fn bar_animator_holds_and_drains_poise_trail() {
        let mut anim = BarAnimator::default();
        let t0 = Instant::now();
        let dt = anim.prepare_target(42, t0);
        let (d0, tr0) = anim.step_poise(1.0, dt, t0);
        assert!((d0 - 1.0).abs() < 1e-3 && (tr0 - 1.0).abs() < 1e-3);

        // Hit drops poise to 0.5: trail holds at 1.0 during hold window
        let t1 = t0 + Duration::from_millis(50);
        let dt1 = anim.prepare_target(42, t1);
        let (d1, tr1) = anim.step_poise(0.5, dt1, t1);
        assert!((d1 - 0.5).abs() < 1e-3);
        assert!((tr1 - 1.0).abs() < 1e-3);

        // After 260ms hold expires, trail drains smoothly downward
        let t2 = t1 + Duration::from_millis(360);
        let dt2 = anim.prepare_target(42, t2);
        let (d2, tr2) = anim.step_poise(0.5, dt2, t2);
        assert!((d2 - 0.5).abs() < 1e-3);
        assert!(tr2 < 1.0 && tr2 > 0.5);

        // Target switch resets immediately
        let t3 = t2 + Duration::from_millis(20);
        let dt3 = anim.prepare_target(99, t3);
        let (d3, tr3) = anim.step_poise(0.8, dt3, t3);
        assert!((d3 - 0.8).abs() < 1e-3 && (tr3 - 0.8).abs() < 1e-3);
    }

    #[test]
    fn bar_animator_eases_status_rise_cleanly() {
        let mut anim = BarAnimator::default();
        let t0 = Instant::now();
        let dt = anim.prepare_target(7, t0);
        let (d0, _) = anim.step_status(0, 0.2, dt, t0);
        assert!((d0 - 0.2).abs() < 1e-3);

        let t1 = t0 + Duration::from_millis(20);
        let dt1 = anim.prepare_target(7, t1);
        let (d1, _) = anim.step_status(0, 0.8, dt1, t1);
        assert!(d1 > 0.2 && d1 < 0.8);

        let mut t = t1;
        for _ in 0..20 {
            t += Duration::from_millis(20);
            let d = anim.prepare_target(7, t);
            anim.step_status(0, 0.8, d, t);
        }
        assert!((anim.statuses[0].display_frac - 0.8).abs() < 0.01);
    }
}
