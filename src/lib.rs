//! 黄金树爬塔（Erdtree Tower）纯客户端创意工坊插件：
//! 右上角实时 HUD 浮窗（单人/无缝联机分人伤害排行 + 实时秒伤 + 锁定弱点侦测）。
//! 基于 Erdtree Tower Plugin SDK v1 (`erdtree_tower_api_v1.h`)，`scope = TOWER_SCOPE_CLIENT_ONLY`。

mod assets;
mod config;
mod overlay;
mod smoother;

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{CString, c_char, c_void};
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use eldenring::cs::{
    CSBulletManager, CSCam, CSCamera, CSFeManHudState, CSFeManImp, CSSessionManager, ChrIns,
    ChrInsModuleContainer, FieldInsHandle, FieldInsType, MenuString, NpcParam, PlayerGameData,
    PlayerIns, PlayerNetworkSession, SessionManagerPlayerEntryBase, SoloParamRepository,
    WorldChrMan,
};
use eldenring::dltx::DLString;
use fromsoftware_shared::FromStatic;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::core::{s, w};

use overlay::{
    HudSnapshot, MvpHudInfo, PlayerHudRow, StatusGaugeHud, TargetHudInfo, TargetScreenAnchor,
};

const API_VERSION: u32 = 1;
const SCOPE_CLIENT_ONLY: u32 = 0;
const TOWER_OK: i32 = 0;
const TOWER_ERR_INVALID_ARG: i32 = -1;
const CLEAR_FLUSH_GRACE_MS: u64 = 120;
const NOTICE_DURATION_MS: u32 = 5500;
const COMBAT_POLL_INTERVAL_MS: u64 = 50;
const IDLE_POLL_INTERVAL_MS: u64 = 100;
const POST_COMBAT_HUD_MS: u64 = 10_000;
const STATUS_PROC_FLASH_MS: u64 = 1_200;

const STATUS_IMMUNITY_SPEFFECTS: [i32; 5] = [90020, 90040, 90010, 90000, 90060];
const RUN_TOTAL_STATE_KEY: &str = "combat_damage_meter:run_total";
const RECENT_DPS_WINDOW_MS: u64 = 5_000;
const DPS_HISTORY_SAMPLE_MS: u64 = 500;
const DPS_HISTORY_MAX_POINTS: usize = 32;
const MAX_HIT_HIGHLIGHT_MS: u64 = 1_200;
const CF_UNICODETEXT: u32 = 13;

#[repr(C)]
pub struct TowerModDesc {
    pub id: *const c_char,
    pub version: *const c_char,
    pub name: *const c_char,
    pub author: *const c_char,
    pub scope: u32,
}

#[repr(C)]
pub struct TowerEmberDef {
    pub id: *const c_char,
    pub name: *const c_char,
    pub effect: *const c_char,
    pub quality: u8,
    pub class_mask: u8,
    pub weight: u16,
}

#[repr(C)]
pub struct TowerClassDef {
    pub id: *const c_char,
    pub name: *const c_char,
    pub role: *const c_char,
    pub passive_name: *const c_char,
    pub passive_desc: *const c_char,
    pub base_class_index: u8,
    pub starting_talisman: u32,
    pub starting_items: *const [i32; 3],
    pub starting_item_count: u32,
}

#[repr(C)]
pub struct TowerBossAffixDef {
    pub id: *const c_char,
    pub title: *const c_char,
    pub desc: *const c_char,
    pub weight: u16,
    pub hp_rate: f32,
    pub atk_rate: f32,
    pub damage_cut_rate: f32,
}

#[repr(C)]
pub struct TowerEventDef {
    pub id: *const c_char,
    pub title: *const c_char,
    pub desc: *const c_char,
    pub weight: u16,
    pub min_act: u8,
}

#[repr(C)]
pub struct TowerShopItemDef {
    pub id: *const c_char,
    pub item_kind: u8,
    pub item_id: i32,
    pub price: i32,
    pub quantity: i16,
    pub weight: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TowerRunSnapshot {
    pub active: u8,
    pub in_combat: u8,
    pub act: u8,
    pub base_class_index: u8,
    pub node_id: u32,
    pub seed: u64,
    pub player_hp: i32,
    pub player_max_hp: i32,
    pub player_fp: i32,
    pub player_max_fp: i32,
}

#[repr(C)]
pub struct TowerTickContext {
    pub snapshot: TowerRunSnapshot,
    pub uptime_ms: u64,
}

#[repr(C)]
pub struct TowerRunContext {
    pub snapshot: TowerRunSnapshot,
}

#[repr(C)]
pub struct TowerRoomContext {
    pub snapshot: TowerRunSnapshot,
    pub room_kind: u8,
    pub cleared: u8,
    pub custom_event_id: *const c_char,
}

#[repr(C)]
pub struct TowerHitContext {
    pub target_is_player: u8,
    pub attacker_is_player: u8,
    pub damage: i32,
    pub hp_before: i32,
}

#[repr(C)]
pub struct TowerHooksV1 {
    pub on_tick: Option<extern "C" fn(*const TowerTickContext)>,
    pub on_run_start: Option<extern "C" fn(*const TowerRunContext)>,
    pub on_room_enter: Option<extern "C" fn(*const TowerRoomContext)>,
    pub on_room_clear: Option<extern "C" fn(*const TowerRoomContext)>,
    pub on_damage_hit: Option<extern "C" fn(*const TowerHitContext)>,
    pub on_player_dodge: Option<extern "C" fn(*const TowerTickContext)>,
}

#[repr(C)]
pub struct TowerPluginApiV1 {
    pub api_version: u32,
    pub struct_size: u32,
    pub register_mod: extern "C" fn(*const TowerModDesc) -> i32,
    pub log_message: extern "C" fn(i32, *const c_char),
    pub register_ember: extern "C" fn(i32, *const TowerEmberDef) -> i32,
    pub register_class: extern "C" fn(i32, *const TowerClassDef) -> i32,
    pub register_boss_affix: extern "C" fn(i32, *const TowerBossAffixDef) -> i32,
    pub register_event: extern "C" fn(i32, *const TowerEventDef) -> i32,
    pub register_shop_item: extern "C" fn(i32, *const TowerShopItemDef) -> i32,
    pub register_hooks: extern "C" fn(i32, *const TowerHooksV1) -> i32,
    pub give_item: extern "C" fn(i32, i32, i32) -> i32,
    pub apply_player_speffect: extern "C" fn(i32) -> i32,
    pub remove_player_speffect: extern "C" fn(i32) -> i32,
    pub show_notice: extern "C" fn(*const c_char, u32) -> i32,
    pub has_custom_ember: extern "C" fn(*const c_char) -> i32,
    pub grant_custom_ember: extern "C" fn(*const c_char) -> i32,
    pub get_custom_state: extern "C" fn(*const c_char, *mut c_char, u32) -> i32,
    pub set_custom_state: extern "C" fn(*const c_char, *const c_char) -> i32,
    pub query_run_snapshot: extern "C" fn(*mut TowerRunSnapshot) -> i32,
    pub register_fmg_text: extern "C" fn(i32, *const c_char) -> i32,
    pub register_image: Option<extern "C" fn(i32, *const c_char, *const u8, u32, u32) -> i32>,
    pub set_ember_icon: Option<extern "C" fn(i32, *const c_char, *const c_char) -> i32>,
    pub set_class_art: Option<extern "C" fn(i32, *const c_char, *const c_char) -> i32>,
    pub set_class_rules: Option<extern "C" fn(i32, *const c_char, *const std::ffi::c_void) -> i32>,
    pub register_class_hooks: Option<extern "C" fn(i32, *const c_char, *const TowerHooksV1) -> i32>,
    pub get_custom_class_id: Option<extern "C" fn(*mut c_char, u32) -> i32>,
}

#[inline]
fn is_valid_user_ptr(addr: usize) -> bool {
    addr > 0x10000 && addr < 0x7FFF_FFFF_0000
}

static HOST_API: AtomicUsize = AtomicUsize::new(0);
static MOD_HANDLE: AtomicI32 = AtomicI32::new(-1);
static METER: OnceLock<Mutex<MeterState>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq)]
struct EnemyResistProfile {
    hp: i32,
    max_hp: i32,
    poise_cur: f32,
    poise_max: f32,
    poise_recover: f32,
    poise_broken: bool,
    /// `[出血, 冻伤, 腐败, 中毒, 催眠]` -> `(raw_resist, has_immunity_speffect)`
    status_resists: [(u16, bool); 5],
    /// `CSChrResistModule`: `(remaining[7], max[7])` in order `[0=毒, 1=腐败, 2=出血, 3=咒死, 4=冻伤, 5=催眠, 6=发狂]`
    live_resists: Option<([i32; 7], [i32; 7])>,
}

#[derive(Debug, Clone)]
struct ResolvedTarget {
    selector: u32,
    npc_param_id: i32,
    name: String,
    is_locked: bool,
    source_layer: u8,
    screen_anchor: TargetScreenAnchor,
    tag_screen_pos: Option<[f32; 2]>,
    cam_diag: Option<String>,
    profile: EnemyResistProfile,
}

#[derive(Debug, Clone, Copy)]
struct EnemySample {
    selector: u32,
    hp: i32,
    last_hit_by: u32,
    fallback_attacker: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PolledPlayer {
    selector: u32,
    name: String,
    archetype: Option<u8>,
    level: Option<u32>,
    ping_ms: Option<u32>,
    hp: Option<i32>,
    max_hp: Option<i32>,
    is_dead: bool,
}

#[derive(Debug, Clone)]
struct LiveWorldPoll {
    world_ok: bool,
    fe_ok: bool,
    params_ok: bool,
    fe_err: Option<String>,
    world_err: Option<String>,
    params_err: Option<String>,
    panic_note: Option<String>,
    hud_visible: bool,
    locked_flag: bool,
    locked_handle_raw: u32,
    boss_slots: usize,
    tag_slots: usize,
    local_player: Option<PolledPlayer>,
    teammates: Vec<PolledPlayer>,
    summon_selectors: Vec<u32>,
    enemy_samples: Vec<EnemySample>,
    target: Option<ResolvedTarget>,
}

impl Default for LiveWorldPoll {
    fn default() -> Self {
        Self {
            world_ok: false,
            fe_ok: false,
            params_ok: false,
            fe_err: None,
            world_err: None,
            params_err: None,
            panic_note: None,
            hud_visible: true,
            locked_flag: false,
            locked_handle_raw: u32::MAX,
            boss_slots: 0,
            tag_slots: 0,
            local_player: None,
            teammates: Vec::new(),
            summon_selectors: Vec::new(),
            enemy_samples: Vec::new(),
            target: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FinishedReport {
    banner: String,
    log_line: String,
}

#[derive(Debug, Clone)]
struct PlayerCombatStats {
    selector: u32,
    name: String,
    archetype: Option<u8>,
    is_local: bool,
    level: Option<u32>,
    ping_ms: Option<u32>,
    color_idx: u8,
    damage: u64,
    hits: u32,
    max_hit: u64,
    taken_damage: u64,
    deaths: u32,
    last_hp: Option<i32>,
    last_max_hp: Option<i32>,
    was_dead: bool,
}

#[derive(Debug, Clone)]
struct FightHistoryEntry {
    fight_index: u32,
    act: u8,
    room_label: &'static str,
    cleared: bool,
    player_damage: u64,
    total_damage: u64,
    dps: u64,
    taken_damage: u64,
    dodges: u32,
    duration_ms: u64,
    mvp_name: Option<String>,
}

#[derive(Debug, Clone)]
struct LastCombatSummary {
    player_count: u8,
    player_damage: u64,
    other_enemy_damage: u64,
    dps: u64,
    max_hit: u64,
    dodges: u32,
    taken_damage: u64,
    run_player_damage: u64,
    duration_ms: u64,
    finished_at_ms: u64,
    party_rows: Vec<PlayerHudRow>,
    mvp: Option<MvpHudInfo>,
    total_enemy_damage: u64,
    report_text: String,
}

#[derive(Debug, Clone)]
struct CombatSession {
    fight_index: u32,
    act: u8,
    room_kind: u8,
    node_id: u32,
    start_ms: Option<u64>,
    end_ms: Option<u64>,
    pending_flush_at_ms: Option<u64>,
    saw_combat: bool,
    cleared: bool,
    player_damage: u64,
    other_enemy_damage: u64,
    player_hits: u32,
    max_player_hit: i32,
    new_max_hit_at_ms: Option<u64>,
    player_taken_damage: u64,
    player_taken_hits: u32,
    dodges: u32,
    recent_hits: VecDeque<(u64, u64)>,
    peak_dps: u64,
    dps_history: Vec<u32>,
    last_history_sample_ms: u64,
    players: Vec<PlayerCombatStats>,
    enemy_hp: HashMap<u32, i32>,
    local_unmatched_hit_dmg: u64,
    other_unmatched_hit_dmg: u64,
    unattributed_damage: u64,
}

impl CombatSession {
    fn new(
        fight_index: u32,
        act: u8,
        room_kind: u8,
        node_id: u32,
        start_ms: Option<u64>,
        local_player: Option<&PolledPlayer>,
        teammates: &[PolledPlayer],
    ) -> Self {
        let mut s = Self {
            fight_index,
            act,
            room_kind,
            node_id,
            start_ms,
            end_ms: None,
            pending_flush_at_ms: None,
            saw_combat: false,
            cleared: false,
            player_damage: 0,
            other_enemy_damage: 0,
            player_hits: 0,
            max_player_hit: 0,
            new_max_hit_at_ms: None,
            player_taken_damage: 0,
            player_taken_hits: 0,
            dodges: 0,
            recent_hits: VecDeque::new(),
            peak_dps: 0,
            dps_history: Vec::new(),
            last_history_sample_ms: 0,
            players: Vec::new(),
            enemy_hp: HashMap::new(),
            local_unmatched_hit_dmg: 0,
            other_unmatched_hit_dmg: 0,
            unattributed_damage: 0,
        };
        s.sync_players(local_player, teammates);
        s
    }

    fn ensure_local_slot(
        &mut self,
        selector: u32,
        name: String,
        archetype: Option<u8>,
        level: Option<u32>,
    ) -> usize {
        if let Some(idx) = self.players.iter().position(|p| p.is_local) {
            if self.players[idx].selector == u32::MAX && selector != u32::MAX {
                self.players[idx].selector = selector;
            }
            if !name.is_empty() && name != "我" {
                self.players[idx].name = name;
            }
            if archetype.is_some() {
                self.players[idx].archetype = archetype;
            }
            if level.is_some() {
                self.players[idx].level = level;
            }
            return idx;
        }
        self.players.push(PlayerCombatStats {
            selector,
            name: if name.is_empty() { "我".into() } else { name },
            archetype,
            is_local: true,
            level,
            ping_ms: None,
            color_idx: 0,
            damage: 0,
            hits: 0,
            max_hit: 0,
            taken_damage: 0,
            deaths: 0,
            last_hp: None,
            last_max_hp: None,
            was_dead: false,
        });
        self.players.len() - 1
    }

    fn sync_players(&mut self, local_player: Option<&PolledPlayer>, teammates: &[PolledPlayer]) {
        if let Some(local) = local_player {
            let idx = self.ensure_local_slot(
                local.selector,
                local.name.clone(),
                local.archetype,
                local.level,
            );
            let p = &mut self.players[idx];
            if !p.was_dead && local.is_dead {
                p.deaths = p.deaths.saturating_add(1);
            }
            p.was_dead = local.is_dead;
            if let Some(hp) = local.hp {
                p.last_hp = Some(hp.max(0));
            }
            if let Some(mhp) = local.max_hp {
                p.last_max_hp = Some(mhp.max(0));
            }
        }
        let active_mate_sels: Vec<u32> = teammates.iter().map(|m| m.selector).collect();
        for mate in teammates {
            let hp_clamped = mate.hp.map(|h| h.max(0));
            let max_hp_clamped = mate.max_hp.map(|h| h.max(0));
            let existing_idx = self
                .players
                .iter()
                .position(|p| !p.is_local && p.selector == mate.selector);
            let reconnected_idx = if existing_idx.is_none()
                && !mate.name.is_empty()
                && !mate.name.starts_with("队友")
            {
                self.players.iter().position(|p| {
                    !p.is_local
                        && p.name == mate.name
                        && !active_mate_sels.contains(&p.selector)
                })
            } else {
                None
            };

            if let Some(idx) = existing_idx {
                let p = &mut self.players[idx];
                if !mate.name.is_empty() && !mate.name.starts_with("队友") {
                    p.name = mate.name.clone();
                }
                if mate.archetype.is_some() {
                    p.archetype = mate.archetype;
                }
                if mate.level.is_some() {
                    p.level = mate.level;
                }
                p.ping_ms = mate.ping_ms;
                if let (Some(prev), Some(cur)) = (p.last_hp, hp_clamped)
                    && cur < prev
                {
                    let raw_drop = prev - cur;
                    let max_drop = match (p.last_max_hp, max_hp_clamped) {
                        (Some(pm), Some(cm)) if cm < pm => pm - cm,
                        _ => 0,
                    };
                    let actual_drop = (raw_drop - max_drop).max(0) as u64;
                    if actual_drop > 0 {
                        p.taken_damage = p.taken_damage.saturating_add(actual_drop);
                    }
                }
                if hp_clamped.is_some() {
                    p.last_hp = hp_clamped;
                }
                if max_hp_clamped.is_some() {
                    p.last_max_hp = max_hp_clamped;
                }
                if !p.was_dead && mate.is_dead {
                    p.deaths = p.deaths.saturating_add(1);
                }
                p.was_dead = mate.is_dead;
            } else if let Some(idx) = reconnected_idx {
                // Reconnected teammate got a new entity selector: merge stats & reset HP baseline
                let p = &mut self.players[idx];
                p.selector = mate.selector;
                if mate.archetype.is_some() {
                    p.archetype = mate.archetype;
                }
                if mate.level.is_some() {
                    p.level = mate.level;
                }
                p.ping_ms = mate.ping_ms;
                p.last_hp = hp_clamped;
                p.last_max_hp = max_hp_clamped;
                p.was_dead = mate.is_dead;
            } else {
                let next_color = (self.players.iter().filter(|p| !p.is_local).count() + 1)
                    .min(4) as u8;
                self.players.push(PlayerCombatStats {
                    selector: mate.selector,
                    name: mate.name.clone(),
                    archetype: mate.archetype,
                    is_local: false,
                    level: mate.level,
                    ping_ms: mate.ping_ms,
                    color_idx: next_color,
                    damage: 0,
                    hits: 0,
                    max_hit: 0,
                    taken_damage: 0,
                    deaths: 0,
                    last_hp: hp_clamped,
                    last_max_hp: max_hp_clamped,
                    was_dead: mate.is_dead,
                });
            }
        }
    }

    fn credit_teammate(&mut self, selector: u32, delta: u64) -> bool {
        let Some(mate) = self
            .players
            .iter_mut()
            .find(|p| !p.is_local && p.selector == selector)
        else {
            return false;
        };
        mate.damage = mate.damage.saturating_add(delta);
        mate.hits = mate.hits.saturating_add(1);
        mate.max_hit = mate.max_hit.max(delta);
        // 房主端 `damage::after_hp` 会先以 `attacker_is_player = 0` 暂记队友命中，此处精确核销防重复统计
        let absorbed = delta.min(self.other_unmatched_hit_dmg);
        self.other_unmatched_hit_dmg -= absorbed;
        self.other_enemy_damage = self.other_enemy_damage.saturating_sub(absorbed);
        true
    }

    fn apply_enemy_samples(
        &mut self,
        local_sel: Option<u32>,
        _teammate_selectors: &[u32],
        summon_selectors: &[u32],
        samples: &[EnemySample],
    ) {
        for &sample in samples {
            let hp = sample.hp.max(0);
            let Some(prev_hp) = self.enemy_hp.insert(sample.selector, hp) else {
                continue;
            };
            if hp >= prev_hp {
                continue;
            }
            let delta = (prev_hp - hp) as u64;
            if local_sel.is_some_and(|l| l == sample.last_hit_by) {
                self.local_unmatched_hit_dmg = self.local_unmatched_hit_dmg.saturating_sub(delta);
                continue;
            }
            if self.credit_teammate(sample.last_hit_by, delta) {
                continue;
            }
            if summon_selectors.contains(&sample.last_hit_by) {
                let absorbed = delta.min(self.other_unmatched_hit_dmg);
                self.other_unmatched_hit_dmg -= absorbed;
                self.unattributed_damage = self.unattributed_damage.saturating_add(delta - absorbed);
                continue;
            }
            // Unknown / unsynced last_hit_by (u32::MAX, DoT, or host-synced HP update on Guest)
            let local_absorbed = delta.min(self.local_unmatched_hit_dmg);
            self.local_unmatched_hit_dmg -= local_absorbed;
            let rem = delta - local_absorbed;
            if rem > 0 {
                if let Some(fb) = sample.fallback_attacker
                    && rem >= 20
                    && self.credit_teammate(fb, rem)
                {
                    continue;
                }
                let other_absorbed = rem.min(self.other_unmatched_hit_dmg);
                self.other_unmatched_hit_dmg -= other_absorbed;
                self.unattributed_damage = self
                    .unattributed_damage
                    .saturating_add(rem - other_absorbed);
            }
        }
    }

    fn total_other_damage(&self) -> u64 {
        self.other_enemy_damage.saturating_add(self.unattributed_damage)
    }

    fn total_all_damage(&self) -> u64 {
        let teammate_sum: u64 = self
            .players
            .iter()
            .filter(|p| !p.is_local)
            .map(|p| p.damage)
            .sum();
        self.player_damage
            .saturating_add(teammate_sum)
            .saturating_add(self.total_other_damage())
    }

    fn live_dps(&self, now_ms: u64) -> u64 {
        let duration_ms = now_ms.saturating_sub(self.start_ms.unwrap_or(now_ms));
        let duration_secs = (duration_ms.max(100) as f64) / 1000.0;
        (self.player_damage as f64 / duration_secs).round() as u64
    }

    fn record_recent_damage(&mut self, now_ms: u64, dmg: u64) {
        if dmg == 0 || now_ms == 0 {
            return;
        }
        self.recent_hits.push_back((now_ms, dmg));
        let cutoff = now_ms.saturating_sub(RECENT_DPS_WINDOW_MS);
        while self.recent_hits.front().is_some_and(|(ts, _)| *ts < cutoff) {
            self.recent_hits.pop_front();
        }
        let rdps = self.recent_dps(now_ms);
        if rdps > self.peak_dps {
            self.peak_dps = rdps;
        }
    }

    fn recent_dps(&self, now_ms: u64) -> u64 {
        if self.recent_hits.is_empty() {
            return 0;
        }
        let cutoff = now_ms.saturating_sub(RECENT_DPS_WINDOW_MS);
        let sum: u64 = self
            .recent_hits
            .iter()
            .filter(|(ts, _)| *ts >= cutoff)
            .map(|(_, d)| *d)
            .sum();
        let elapsed = self
            .start_ms
            .map_or(RECENT_DPS_WINDOW_MS, |s| now_ms.saturating_sub(s))
            .clamp(500, RECENT_DPS_WINDOW_MS);
        ((sum as f64) / (elapsed as f64 / 1000.0)).round() as u64
    }

    fn sample_dps_history(&mut self, now_ms: u64) {
        let Some(start) = self.start_ms else {
            return;
        };
        if now_ms < start {
            return;
        }
        if self.last_history_sample_ms > 0
            && now_ms.saturating_sub(self.last_history_sample_ms) < DPS_HISTORY_SAMPLE_MS
        {
            return;
        }
        self.last_history_sample_ms = now_ms;
        let sample_val = if self.players.len() > 1 {
            let dur_secs = (now_ms.saturating_sub(start).max(100) as f64) / 1000.0;
            (self.total_all_damage() as f64 / dur_secs).round() as u64
        } else {
            self.recent_dps(now_ms).max(self.live_dps(now_ms))
        };
        let clamped = sample_val.min(u32::MAX as u64) as u32;
        if self.dps_history.len() >= DPS_HISTORY_MAX_POINTS {
            self.dps_history.remove(0);
        }
        self.dps_history.push(clamped);
    }

    fn build_party_rows(&self, now_ms: u64, mvp_selector: Option<u32>) -> Vec<PlayerHudRow> {
        let duration_ms = now_ms.saturating_sub(self.start_ms.unwrap_or(now_ms));
        let duration_secs = (duration_ms.max(100) as f64) / 1000.0;
        let total = self.total_all_damage();
        let other = self.total_other_damage();
        let solo_empty = self.players.is_empty();

        let mut rows: Vec<PlayerHudRow> = if solo_empty {
            let dps = (self.player_damage as f64 / duration_secs).round() as u64;
            let share_pct = if total > 0 {
                ((self.player_damage as f64) * 100.0 / (total as f64))
                    .round()
                    .clamp(0.0, 100.0) as u8
            } else {
                100
            };
            vec![PlayerHudRow {
                name: "我".to_string(),
                archetype: None,
                is_local: true,
                is_mvp: false,
                level: None,
                ping_ms: None,
                damage: self.player_damage,
                taken_damage: self.player_taken_damage,
                deaths: 0,
                dps,
                share_pct,
                color_idx: 0,
            }]
        } else {
            self.players
                .iter()
                .map(|p| {
                    let dps = (p.damage as f64 / duration_secs).round() as u64;
                    let share_pct = if total > 0 {
                        ((p.damage as f64) * 100.0 / (total as f64))
                            .round()
                            .clamp(0.0, 100.0) as u8
                    } else if self.players.len() == 1 && other == 0 {
                        100
                    } else {
                        0
                    };
                    PlayerHudRow {
                        name: p.name.clone(),
                        archetype: p.archetype,
                        is_local: p.is_local,
                        is_mvp: mvp_selector == Some(p.selector),
                        level: p.level,
                        ping_ms: p.ping_ms,
                        damage: p.damage,
                        taken_damage: p.taken_damage,
                        deaths: p.deaths,
                        dps,
                        share_pct,
                        color_idx: p.color_idx,
                    }
                })
                .collect()
        };

        if other > 0 {
            let dps = (other as f64 / duration_secs).round() as u64;
            let share_pct = if total > 0 {
                ((other as f64) * 100.0 / (total as f64))
                    .round()
                    .clamp(0.0, 100.0) as u8
            } else {
                0
            };
            rows.push(PlayerHudRow {
                name: "骨灰/异常".to_string(),
                archetype: None,
                is_local: false,
                is_mvp: false,
                level: None,
                ping_ms: None,
                damage: other,
                taken_damage: 0,
                deaths: 0,
                dps,
                share_pct,
                color_idx: 255,
            });
        }

        rows.sort_by(|a, b| {
            b.damage
                .cmp(&a.damage)
                .then_with(|| b.is_local.cmp(&a.is_local))
                .then_with(|| a.color_idx.cmp(&b.color_idx))
        });
        rows
    }

    fn compute_mvp(&self) -> Option<(u32, MvpHudInfo)> {
        if !self.cleared || self.players.len() < 2 {
            return None;
        }
        let team_dmg: u64 = self.players.iter().map(|p| p.damage).sum();
        if team_dmg == 0 {
            return None;
        }
        let team_taken: u64 = self.players.iter().map(|p| p.taken_damage).sum();
        let max_dmg = self.players.iter().map(|p| p.damage).max().unwrap_or(0);
        let max_taken = self.players.iter().map(|p| p.taken_damage).max().unwrap_or(0);
        let max_deaths = self.players.iter().map(|p| p.deaths).max().unwrap_or(0);

        let score_of = |p: &PlayerCombatStats| -> f64 {
            let dmg_score = (p.damage as f64 / team_dmg as f64) * 75.0;
            let taken_score = if team_taken > 0 {
                (p.taken_damage as f64 / team_taken as f64) * 15.0
            } else {
                0.0
            };
            let survive_score = if p.deaths == 0 {
                if p.taken_damage == 0 && p.damage > 0 {
                    10.0
                } else {
                    5.0
                }
            } else {
                0.0
            };
            dmg_score + taken_score + survive_score - (p.deaths as f64) * 12.0
        };

        let mvp = self.players.iter().max_by(|a, b| {
            score_of(a)
                .total_cmp(&score_of(b))
                .then_with(|| a.damage.cmp(&b.damage))
                .then_with(|| b.deaths.cmp(&a.deaths))
                .then_with(|| a.taken_damage.cmp(&b.taken_damage))
                .then_with(|| a.is_local.cmp(&b.is_local))
        })?;

        let dmg_ratio = mvp.damage as f64 / team_dmg as f64;
        let title = if mvp.taken_damage == 0 && mvp.deaths == 0 && mvp.damage == max_dmg {
            "无伤处刑"
        } else if dmg_ratio >= 0.5 {
            "绝对核心"
        } else if max_taken > 0 && mvp.deaths == 0 && mvp.taken_damage == max_taken {
            "铁壁战神"
        } else {
            "本场最佳"
        };

        let dmg_pct = (dmg_ratio * 100.0).round().clamp(0.0, 100.0) as u8;
        let summary = if title == "铁壁战神" {
            format!("承伤 {} · 0倒", format_thousands(mvp.taken_damage))
        } else {
            format!("输出{dmg_pct}% · {}倒", mvp.deaths)
        };

        let others: Vec<&PlayerCombatStats> = self
            .players
            .iter()
            .filter(|p| p.selector != mvp.selector)
            .collect();

        let sub_award = if max_deaths >= 2 {
            others
                .iter()
                .filter(|p| p.deaths == max_deaths)
                .max_by(|a, b| b.damage.cmp(&a.damage))
                .map(|p| format!("地板王 · {} ({}倒)", p.name, p.deaths))
        } else {
            None
        }
        .or_else(|| {
            others
                .iter()
                .filter(|p| p.taken_damage == 0 && p.deaths == 0 && p.damage > 0)
                .max_by(|a, b| a.damage.cmp(&b.damage))
                .map(|p| format!("无伤大神 · {}", p.name))
        })
        .or_else(|| {
            if max_taken > 0 {
                others
                    .iter()
                    .filter(|p| p.taken_damage == max_taken)
                    .max_by(|a, b| b.deaths.cmp(&a.deaths).then_with(|| a.damage.cmp(&b.damage)))
                    .map(|p| format!("铜墙铁壁 · {} ({})", p.name, format_thousands(p.taken_damage)))
            } else {
                None
            }
        });

        Some((
            mvp.selector,
            MvpHudInfo {
                name: mvp.name.clone(),
                title: title.to_string(),
                summary,
                sub_award,
            },
        ))
    }

    fn finalize(
        self,
        fallback_end_ms: u64,
        finished_at_ms: u64,
        run_player_damage: u64,
    ) -> (FinishedReport, LastCombatSummary) {
        let end_ms = self.end_ms.unwrap_or(fallback_end_ms);
        let start_ms = self.start_ms.unwrap_or(end_ms);
        let duration_ms = end_ms.saturating_sub(start_ms);
        let duration_secs = (duration_ms.max(100) as f64) / 1000.0;

        let room_label = room_kind_label(self.room_kind);
        let status = if self.cleared { "" } else { "·战败" };
        let prefix = format!("第{}幕·{room_label}{status} #{}", self.act, self.fight_index);
        let dur_text = format_duration(duration_ms);
        let max_hit = self.max_player_hit.max(0) as u64;
        let other_damage = self.total_other_damage();
        let total_all = self.total_all_damage();
        let coop_mode = self.players.len() > 1;
        let mvp_result = self.compute_mvp();
        let mvp_sel = mvp_result.as_ref().map(|(sel, _)| *sel);
        let mvp_info = mvp_result.map(|(_, info)| info);
        let party_rows = self.build_party_rows(end_ms, mvp_sel);

        let team_dps = (total_all as f64 / duration_secs).round() as u64;
        let local_dps = (self.player_damage as f64 / duration_secs).round() as u64;

        let banner = if coop_mode {
            let top_parts: Vec<String> = party_rows
                .iter()
                .take(4)
                .map(|r| format!("{} {}({}%)", r.name, format_thousands(r.damage), r.share_pct))
                .collect();
            let mvp_suffix = mvp_info
                .as_ref()
                .map(|m| format!(" ｜ MVP: {}（{}）", m.name, m.title))
                .unwrap_or_default();
            format!(
                "{prefix} ｜ 队伍总伤 {} ｜ {} ｜ {dur_text}{mvp_suffix}",
                format_thousands(total_all),
                top_parts.join(" · ")
            )
        } else if total_all == 0 {
            format!("{prefix} ｜ 本场伤害 0 ｜ 耗时 {dur_text}")
        } else if other_damage == 0 {
            format!(
                "{prefix} ｜ 本场伤害 {} ｜ 秒伤 {} ｜ 最高单次 {} ｜ {}击 · {dur_text}",
                format_thousands(self.player_damage),
                format_thousands(local_dps),
                format_thousands(max_hit),
                self.player_hits
            )
        } else if self.player_damage > 0 {
            let share_pct = (self.player_damage as f64) * 100.0 / (total_all as f64);
            format!(
                "{prefix} ｜ 本人伤害 {}（总伤害 {} · 占比 {share_pct:.1}%）｜ 秒伤 {} ｜ 最高 {} ｜ {dur_text}",
                format_thousands(self.player_damage),
                format_thousands(total_all),
                format_thousands(local_dps),
                format_thousands(max_hit)
            )
        } else {
            format!(
                "{prefix} ｜ 本人伤害 0（敌方总掉血 {}）｜ 耗时 {dur_text}",
                format_thousands(other_damage)
            )
        };

        let outcome = if self.cleared { "cleared" } else { "defeat" };
        let party_log = if coop_mode {
            let parts: Vec<String> = party_rows
                .iter()
                .map(|r| format!("{}:{}({}%)", r.name, r.damage, r.share_pct))
                .collect();
            let mvp_log = mvp_info
                .as_ref()
                .map(|m| format!(" mvp={}:{}", m.name, m.title))
                .unwrap_or_default();
            format!(" party=[{}]{mvp_log}", parts.join(","))
        } else {
            String::new()
        };
        let log_line = format!(
            "fight=#{} act={} room={} node={} outcome={} player_dmg={} other_dmg={} total_dmg={} dps={} hits={} max_hit={} taken_dmg={} taken_hits={} duration_ms={}{}",
            self.fight_index,
            self.act,
            room_label,
            self.node_id,
            outcome,
            self.player_damage,
            other_damage,
            total_all,
            if coop_mode { team_dps } else { local_dps },
            self.player_hits,
            max_hit,
            self.player_taken_damage,
            self.player_taken_hits,
            duration_ms,
            party_log
        );

        let summary = LastCombatSummary {
            player_count: self.players.len().max(1).min(u8::MAX as usize) as u8,
            player_damage: self.player_damage,
            other_enemy_damage: other_damage,
            dps: if coop_mode { team_dps } else { local_dps },
            max_hit,
            dodges: self.dodges,
            taken_damage: self.player_taken_damage,
            run_player_damage,
            duration_ms,
            finished_at_ms,
            party_rows,
            mvp: mvp_info,
            total_enemy_damage: total_all,
            report_text: banner.clone(),
        };

        (FinishedReport { banner, log_line }, summary)
    }
}

struct MeterState {
    last_uptime_ms: u64,
    last_hud_poll_ms: u64,
    in_run: bool,
    hud_visible: bool,
    fight_index: u32,
    run_seed: u64,
    loaded_seed: Option<u64>,
    run_total_damage: u64,
    run_dodges: u32,
    run_history: Vec<FightHistoryEntry>,
    active: Option<CombatSession>,
    last_finished: Option<LastCombatSummary>,
    cached_local_player: Option<PolledPlayer>,
    cached_teammates: Vec<PolledPlayer>,
    cached_target: Option<TargetHudInfo>,
    cached_boss_sel: Option<u32>,
    cached_boss_hp: i32,
    cached_boss_max_hp: i32,
    status_track_selector: Option<u32>,
    prev_status_buildup: [i32; 7],
    prev_status_max: [i32; 7],
    status_procs: [u8; 7],
    status_proc_flash_until_ms: [u64; 7],
    last_diag_key: Option<(u32, i32, u8)>,
    last_none_sig: Option<(bool, bool, bool, bool, usize, usize, Option<String>)>,
    last_roster_key: Vec<(u32, String)>,
}

impl Default for MeterState {
    fn default() -> Self {
        Self {
            last_uptime_ms: 0,
            last_hud_poll_ms: 0,
            in_run: false,
            hud_visible: true,
            fight_index: 0,
            run_seed: 0,
            loaded_seed: None,
            run_total_damage: 0,
            run_dodges: 0,
            run_history: Vec::new(),
            active: None,
            last_finished: None,
            cached_local_player: None,
            cached_teammates: Vec::new(),
            cached_target: None,
            cached_boss_sel: None,
            cached_boss_hp: 0,
            cached_boss_max_hp: 0,
            status_track_selector: None,
            prev_status_buildup: [0; 7],
            prev_status_max: [0; 7],
            status_procs: [0; 7],
            status_proc_flash_until_ms: [0; 7],
            last_diag_key: None,
            last_none_sig: None,
            last_roster_key: Vec::new(),
        }
    }
}

impl MeterState {
    fn finalize_session(&mut self, session: CombatSession, end_ms: u64) -> (FinishedReport, LastCombatSummary) {
        self.run_total_damage = self.run_total_damage.saturating_add(session.player_damage);
        let fight_index = session.fight_index;
        let act = session.act;
        let room_label = room_kind_label(session.room_kind);
        let cleared = session.cleared;
        let (rep, sum) = session.finalize(end_ms, end_ms, self.run_total_damage);
        self.run_history.push(FightHistoryEntry {
            fight_index,
            act,
            room_label,
            cleared,
            player_damage: sum.player_damage,
            total_damage: sum.total_enemy_damage,
            dps: sum.dps,
            taken_damage: sum.taken_damage,
            dodges: sum.dodges,
            duration_ms: sum.duration_ms,
            mvp_name: sum.mvp.as_ref().map(|m| m.name.clone()),
        });
        (rep, sum)
    }

    fn reset_target_trackers(&mut self) {
        self.status_track_selector = None;
        self.prev_status_buildup = [0; 7];
        self.prev_status_max = [0; 7];
        self.status_procs = [0; 7];
        self.status_proc_flash_until_ms = [0; 7];
    }

    fn on_run_start(&mut self) -> Option<FinishedReport> {
        let report = self.active.take().filter(|s| s.cleared).map(|s| {
            let (rep, sum) = self.finalize_session(s, self.last_uptime_ms);
            self.last_finished = Some(sum);
            rep
        });
        if report.is_none() {
            self.last_finished = None;
        }
        self.in_run = true;
        self.fight_index = 0;
        self.run_seed = 0;
        self.loaded_seed = None;
        self.run_total_damage = 0;
        self.run_dodges = 0;
        self.run_history.clear();
        self.cached_target = None;
        self.reset_target_trackers();
        self.last_diag_key = None;
        self.last_none_sig = None;
        self.last_roster_key.clear();
        report
    }

    fn on_room_enter(&mut self, ctx: &TowerRoomContext) -> Option<FinishedReport> {
        if !ctx.custom_event_id.is_null() || !(1..=3).contains(&ctx.room_kind) {
            return None;
        }
        let flushed = self.active.take().filter(|s| s.cleared).map(|s| {
            let (rep, _) = self.finalize_session(s, self.last_uptime_ms);
            rep
        });
        self.in_run = ctx.snapshot.active != 0;
        self.fight_index = self.fight_index.saturating_add(1);
        self.last_finished = None;
        self.reset_target_trackers();
        self.last_diag_key = None;
        self.last_none_sig = None;
        self.active = Some(CombatSession::new(
            self.fight_index,
            ctx.snapshot.act,
            ctx.room_kind,
            ctx.snapshot.node_id,
            None,
            self.cached_local_player.as_ref(),
            &self.cached_teammates,
        ));
        flushed
    }

    fn on_room_clear(&mut self, _ctx: &TowerRoomContext) {
        self.cached_target = None;
        self.last_diag_key = None;
        if let Some(s) = self.active.as_mut() {
            s.cleared = true;
        }
    }

    fn on_player_dodge(&mut self, uptime_ms: u64) {
        self.last_uptime_ms = self.last_uptime_ms.max(uptime_ms);
        self.run_dodges = self.run_dodges.saturating_add(1);
        if let Some(s) = self.active.as_mut() {
            s.dodges = s.dodges.saturating_add(1);
        }
    }

    fn on_damage_hit(&mut self, hit: &TowerHitContext) {
        if hit.damage <= 0 {
            return;
        }
        let Some(s) = self.active.as_mut() else {
            return;
        };
        if hit.target_is_player != 0 {
            let dmg = hit.damage as u64;
            s.player_taken_damage = s.player_taken_damage.saturating_add(dmg);
            s.player_taken_hits = s.player_taken_hits.saturating_add(1);
            let (sel, name, arch, level) = self.cached_local_player.as_ref().map_or_else(
                || (u32::MAX, "我".to_string(), None, None),
                |p| (p.selector, p.name.clone(), p.archetype, p.level),
            );
            let idx = s.ensure_local_slot(sel, name, arch, level);
            s.players[idx].taken_damage = s.players[idx].taken_damage.saturating_add(dmg);
        } else {
            if s.start_ms.is_none() && self.last_uptime_ms > 0 {
                s.start_ms = Some(self.last_uptime_ms);
            }
            if hit.attacker_is_player != 0 {
                let dmg = hit.damage as u64;
                s.player_damage = s.player_damage.saturating_add(dmg);
                s.player_hits = s.player_hits.saturating_add(1);
                if hit.damage > s.max_player_hit {
                    if s.max_player_hit > 0 {
                        s.new_max_hit_at_ms = Some(self.last_uptime_ms);
                    }
                    s.max_player_hit = hit.damage;
                }
                s.record_recent_damage(self.last_uptime_ms, dmg);
                s.local_unmatched_hit_dmg = s.local_unmatched_hit_dmg.saturating_add(dmg);
                let (sel, name, arch, level) = self.cached_local_player.as_ref().map_or_else(
                    || (u32::MAX, "我".to_string(), None, None),
                    |p| (p.selector, p.name.clone(), p.archetype, p.level),
                );
                let idx = s.ensure_local_slot(sel, name, arch, level);
                s.players[idx].damage = s.players[idx].damage.saturating_add(dmg);
                s.players[idx].hits = s.players[idx].hits.saturating_add(1);
                s.players[idx].max_hit = s.players[idx].max_hit.max(dmg);
            } else {
                let dmg = hit.damage as u64;
                s.other_enemy_damage = s.other_enemy_damage.saturating_add(dmg);
                s.other_unmatched_hit_dmg = s.other_unmatched_hit_dmg.saturating_add(dmg);
                s.record_recent_damage(self.last_uptime_ms, dmg);
            }
        }
    }

    fn on_tick(&mut self, ctx: &TowerTickContext) -> Option<FinishedReport> {
        self.last_uptime_ms = ctx.uptime_ms;
        self.in_run = ctx.snapshot.active != 0;
        if ctx.snapshot.active != 0 && ctx.snapshot.in_combat != 0 && self.active.is_none() {
            self.fight_index = self.fight_index.saturating_add(1);
            self.last_finished = None;
            self.last_diag_key = None;
            self.last_none_sig = None;
            self.active = Some(CombatSession::new(
                self.fight_index,
                ctx.snapshot.act,
                0,
                ctx.snapshot.node_id,
                None,
                self.cached_local_player.as_ref(),
                &self.cached_teammates,
            ));
        }
        let flush_now = match self.active.as_mut() {
            Some(s) => {
                if ctx.snapshot.in_combat != 0 {
                    s.saw_combat = true;
                }
                if s.start_ms.is_none() && s.total_all_damage() > 0 {
                    s.start_ms = Some(ctx.uptime_ms);
                }
                if !s.cleared && s.start_ms.is_some() {
                    s.sample_dps_history(ctx.uptime_ms);
                }
                if s.cleared {
                    if s.end_ms.is_none() {
                        s.end_ms = Some(ctx.uptime_ms);
                        s.pending_flush_at_ms =
                            Some(ctx.uptime_ms.saturating_add(CLEAR_FLUSH_GRACE_MS));
                        false
                    } else {
                        s.pending_flush_at_ms
                            .is_some_and(|flush_at| ctx.uptime_ms >= flush_at)
                    }
                } else {
                    ctx.snapshot.active == 0
                        || (ctx.snapshot.in_combat == 0
                            && (ctx.snapshot.player_hp <= 0 || s.saw_combat))
                }
            }
            None => false,
        };
        if !flush_now {
            return None;
        }
        let mut session = self.active.take()?;
        self.cached_boss_sel = None;
        self.cached_boss_hp = 0;
        self.cached_boss_max_hp = 0;
        if session.cleared {
            let (rep, sum) = self.finalize_session(session, ctx.uptime_ms);
            self.last_finished = Some(sum);
            return Some(rep);
        }
        session.end_ms = Some(ctx.uptime_ms);
        if session.total_all_damage() > 0 {
            let (rep, sum) = self.finalize_session(session, ctx.uptime_ms);
            self.last_finished = Some(sum);
            Some(rep)
        } else {
            None
        }
    }

    fn apply_world_poll(&mut self, poll: LiveWorldPoll) -> Vec<String> {
        let mut logs = Vec::new();
        self.hud_visible = poll.hud_visible;
        if poll.local_player.is_some() {
            self.cached_local_player = poll.local_player.clone();
        }
        self.cached_teammates = poll.teammates.clone();

        if !poll.teammates.is_empty() {
            let mut roster_key: Vec<(u32, String)> = Vec::with_capacity(1 + poll.teammates.len());
            let mut roster_players: Vec<&PolledPlayer> = Vec::with_capacity(1 + poll.teammates.len());
            if let Some(local) = &poll.local_player {
                roster_key.push((local.selector, local.name.clone()));
                roster_players.push(local);
            }
            for mate in &poll.teammates {
                roster_key.push((mate.selector, mate.name.clone()));
                roster_players.push(mate);
            }
            if self.last_roster_key != roster_key {
                self.last_roster_key = roster_key;
                let desc: Vec<String> = roster_players
                    .iter()
                    .map(|p| {
                        let lv = p.level.map_or_else(|| "-".to_string(), |v| v.to_string());
                        let ping = p
                            .ping_ms
                            .map_or_else(|| "-".to_string(), |v| format!("{v}ms"));
                        format!("{}(0x{:08x},lv={lv},ping={ping})", p.name, p.selector)
                    })
                    .collect();
                logs.push(format!("party_roster players=[{}]", desc.join(", ")));
            }
        }

        if let Some(s) = self.active.as_mut() {
            s.sync_players(poll.local_player.as_ref(), &poll.teammates);
            let local_sel = poll.local_player.as_ref().map(|p| p.selector);
            let mate_sels: Vec<u32> = poll.teammates.iter().map(|p| p.selector).collect();
            s.apply_enemy_samples(local_sel, &mate_sels, &poll.summon_selectors, &poll.enemy_samples);
            if s.start_ms.is_none() && s.total_all_damage() > 0 && self.last_uptime_ms > 0 {
                s.start_ms = Some(self.last_uptime_ms);
            }
            // Refresh tracked boss HP even if the player momentarily unlocks during combat
            if let Some(bsel) = self.cached_boss_sel
                && let Some(sample) = poll.enemy_samples.iter().find(|e| e.selector == bsel)
            {
                self.cached_boss_hp = sample.hp.max(0);
            }
        }

        if let Some(res) = poll.target.filter(|t| t.is_locked) {
            self.last_none_sig = None;
            if self.active.is_some()
                && res.profile.max_hp > 0
                && (self.cached_boss_sel == Some(res.selector)
                    || res.profile.max_hp >= self.cached_boss_max_hp)
            {
                self.cached_boss_sel = Some(res.selector);
                self.cached_boss_hp = res.profile.hp.max(0);
                self.cached_boss_max_hp = res.profile.max_hp;
            }
            if self.status_track_selector != Some(res.selector) {
                self.status_track_selector = Some(res.selector);
                self.prev_status_buildup = [0; 7];
                self.prev_status_max = [0; 7];
                self.status_procs = [0; 7];
                self.status_proc_flash_until_ms = [0; 7];
            }
            let target_hud = build_target_hud_info(
                res.is_locked,
                &res.profile,
                &mut self.prev_status_buildup,
                &mut self.prev_status_max,
                &mut self.status_procs,
                &mut self.status_proc_flash_until_ms,
                self.last_uptime_ms,
            );
            self.cached_target = Some(target_hud);
            let key = (res.selector, res.npc_param_id, res.source_layer);
            if self.last_diag_key != Some(key) {
                self.last_diag_key = Some(key);
                logs.push(format!(
                    "target_diag layer={} locked_flag={} locked_handle=0x{:08x} boss_slots={} tag_slots={} resolved_sel=0x{:08x} npc_param={} hp={}/{} poise={:.1}/{:.1} resist_ok={} name=\"{}\" anchor=({},{:.3},{:.3}) tag_pos={:?} cam={}",
                    res.source_layer,
                    poll.locked_flag,
                    poll.locked_handle_raw,
                    poll.boss_slots,
                    poll.tag_slots,
                    res.selector,
                    res.npc_param_id,
                    res.profile.hp,
                    res.profile.max_hp,
                    res.profile.poise_cur,
                    res.profile.poise_max,
                    res.profile.live_resists.is_some(),
                    res.name,
                    res.screen_anchor.valid,
                    res.screen_anchor.norm_x,
                    res.screen_anchor.norm_y,
                    res.tag_screen_pos,
                    res.cam_diag.as_deref().unwrap_or("-"),
                ));
            }
        } else {
            self.cached_target = None;
            self.last_diag_key = None;
            let sig = (
                poll.world_ok,
                poll.fe_ok,
                poll.params_ok,
                poll.locked_flag,
                poll.boss_slots,
                poll.tag_slots,
                poll.panic_note.clone(),
            );
            if self.active.is_some() && self.last_none_sig.as_ref() != Some(&sig) {
                self.last_none_sig = Some(sig);
                logs.push(format!(
                    "target_diag_none world_ok={} fe_ok={} params_ok={} hud_vis={} locked_flag={} locked_handle=0x{:08x} boss_slots={} tag_slots={} enemies={} fe_err={} world_err={} params_err={} panic={}",
                    poll.world_ok,
                    poll.fe_ok,
                    poll.params_ok,
                    poll.hud_visible,
                    poll.locked_flag,
                    poll.locked_handle_raw,
                    poll.boss_slots,
                    poll.tag_slots,
                    poll.enemy_samples.len(),
                    poll.fe_err.as_deref().unwrap_or("-"),
                    poll.world_err.as_deref().unwrap_or("-"),
                    poll.params_err.as_deref().unwrap_or("-"),
                    poll.panic_note.as_deref().unwrap_or("-")
                ));
            }
        }
        logs
    }

    fn build_hud_snapshot(&self, uptime_ms: u64) -> HudSnapshot {
        if !self.in_run || !self.hud_visible {
            return HudSnapshot::default();
        }
        let target = self.cached_target.clone();

        if let Some(s) = self.active.as_ref() {
            let now = if s.cleared {
                s.end_ms.unwrap_or(uptime_ms)
            } else {
                uptime_ms
            };
            let dur_ms = now.saturating_sub(s.start_ms.unwrap_or(now));
            let display_dur_ms = (dur_ms / 100) * 100;
            let party_rows = s.build_party_rows(now, None);
            let coop = s.players.len() > 1;
            let total_all = s.total_all_damage();
            let duration_secs = (dur_ms.max(100) as f64) / 1000.0;
            let team_dps = (total_all as f64 / duration_secs).round() as u64;
            let active_dps = if coop { team_dps } else { s.live_dps(now) };
            let new_max_hit_highlight = s
                .new_max_hit_at_ms
                .is_some_and(|ts| uptime_ms.saturating_sub(ts) < MAX_HIT_HIGHLIGHT_MS);
            let recent_dps = if coop { active_dps } else { s.recent_dps(now) };
            let ttk_rate = if recent_dps >= 10 { recent_dps } else { active_dps };
            let ttk_secs = (!s.cleared && self.cached_boss_hp > 0 && ttk_rate >= 10).then(|| {
                (self.cached_boss_hp as f64 / ttk_rate as f64)
                    .round()
                    .clamp(1.0, 5999.0) as u32
            });
            return HudSnapshot {
                visible: true,
                in_combat: !s.cleared,
                player_count: s.players.len().max(1).min(u8::MAX as usize) as u8,
                player_damage: if coop { total_all } else { s.player_damage },
                total_enemy_damage: total_all,
                other_enemy_damage: s.total_other_damage(),
                dps: active_dps,
                recent_dps,
                peak_dps: s.peak_dps,
                dps_history: s.dps_history.clone(),
                boss_hp: self.cached_boss_hp,
                boss_max_hp: self.cached_boss_max_hp,
                ttk_secs,
                max_hit: s.max_player_hit.max(0) as u64,
                new_max_hit_highlight,
                dodges: s.dodges,
                taken_damage: s.player_taken_damage,
                run_player_damage: self.run_total_damage.saturating_add(s.player_damage),
                duration_ms: display_dur_ms,
                party_rows,
                mvp: None,
                target,
            };
        }

        if let Some(last) = self.last_finished.as_ref()
            && (target.is_some()
                || uptime_ms.saturating_sub(last.finished_at_ms) < POST_COMBAT_HUD_MS)
        {
            return HudSnapshot {
                visible: true,
                in_combat: false,
                player_count: last.player_count,
                player_damage: if last.player_count > 1 {
                    last.total_enemy_damage
                } else {
                    last.player_damage
                },
                total_enemy_damage: last.total_enemy_damage,
                other_enemy_damage: last.other_enemy_damage,
                dps: last.dps,
                recent_dps: 0,
                peak_dps: 0,
                dps_history: Vec::new(),
                boss_hp: 0,
                boss_max_hp: 0,
                ttk_secs: None,
                max_hit: last.max_hit,
                new_max_hit_highlight: false,
                dodges: last.dodges,
                taken_damage: last.taken_damage,
                run_player_damage: last.run_player_damage,
                duration_ms: last.duration_ms,
                party_rows: last.party_rows.clone(),
                mvp: last.mvp.clone(),
                target,
            };
        }

        if let Some(t) = target {
            return HudSnapshot {
                visible: true,
                in_combat: false,
                run_player_damage: self.run_total_damage,
                dodges: self.run_dodges,
                target: Some(t),
                ..Default::default()
            };
        }

        HudSnapshot::default()
    }
}

#[allow(clippy::too_many_arguments)]
fn build_target_hud_info(
    is_locked: bool,
    profile: &EnemyResistProfile,
    prev_buildup: &mut [i32; 7],
    prev_max: &mut [i32; 7],
    procs: &mut [u8; 7],
    flash_until: &mut [u64; 7],
    now_ms: u64,
) -> TargetHudInfo {
    let (poise_cur_tenths, poise_max_tenths, poise_recover_tenths, poise_broken) =
        if profile.poise_max.is_finite() && profile.poise_max > 0.05 {
            let max_t = (profile.poise_max * 10.0).round().max(1.0) as u32;
            let cur_t = (profile.poise_cur.clamp(0.0, profile.poise_max) * 10.0).round() as u32;
            let rec_t = if profile.poise_recover.is_finite() && profile.poise_recover > 0.05 {
                (profile.poise_recover * 10.0).round().min(6000.0) as u16
            } else {
                0
            };
            (cur_t, max_t, rec_t, profile.poise_broken)
        } else {
            (0, 0, 0, false)
        };

    let status_gauges = build_active_status_gauges(
        profile,
        prev_buildup,
        prev_max,
        procs,
        flash_until,
        now_ms,
    );
    let immune_labels = collect_immune_labels(profile);

    TargetHudInfo {
        is_locked,
        poise_cur_tenths,
        poise_max_tenths,
        poise_recover_tenths,
        poise_broken,
        status_gauges,
        immune_labels,
    }
}

fn collect_immune_labels(profile: &EnemyResistProfile) -> Vec<&'static str> {
    // status_resists order: [0=出血, 1=冻伤, 2=腐败, 3=中毒, 4=催眠]
    // live_resists order:   [0=毒, 1=腐败, 2=出血, 3=咒死, 4=冻伤, 5=催眠, 6=发狂]
    const ITEMS: [(&str, usize, usize); 5] = [
        ("出血", 0, 2),
        ("冻伤", 1, 4),
        ("腐败", 2, 1),
        ("中毒", 3, 0),
        ("催眠", 4, 5),
    ];
    let mut out = Vec::new();
    for &(label, sr_idx, live_idx) in &ITEMS {
        let sp_immune = profile.status_resists[sr_idx].1;
        let mod_immune = profile
            .live_resists
            .is_some_and(|(_, max)| max[live_idx] >= 99_999);
        if sp_immune || mod_immune {
            out.push(label);
        }
    }
    out
}

/// 严格按「BOSS 累计了什么异常属性，就只显示什么属性」构建异常积蓄条（外加 1.2s 触发瞬间闪回确认）。
fn build_active_status_gauges(
    profile: &EnemyResistProfile,
    prev_buildup: &mut [i32; 7],
    prev_max: &mut [i32; 7],
    procs: &mut [u8; 7],
    flash_until: &mut [u64; 7],
    now_ms: u64,
) -> Vec<StatusGaugeHud> {
    let Some((rem, max)) = profile.live_resists else {
        return Vec::new();
    };
    // 0=出血->2, 1=冻伤->4, 2=腐败->1, 3=中毒->0, 4=催眠->5, 5=发狂->6, 6=咒死->3
    const ALL_STATUSES: [(u8, &str, usize); 7] = [
        (0, "出血", 2),
        (1, "冻伤", 4),
        (2, "腐败", 1),
        (3, "中毒", 0),
        (4, "催眠", 5),
        (5, "发狂", 6),
        (6, "咒死", 3),
    ];

    let mut active_gauges: Vec<(f32, u8, StatusGaugeHud)> = Vec::new();
    for &(kind, label, mod_idx) in &ALL_STATUSES {
        let k = kind as usize;
        let mod_max = max[mod_idx];
        let mod_rem = rem[mod_idx];
        if mod_max <= 0 || mod_max >= 99_999 {
            continue;
        }
        let buildup = (mod_max - mod_rem).clamp(0, mod_max);
        let prev_b = prev_buildup[k];
        let prev_m = prev_max[k];
        if prev_m > 0
            && prev_b >= (prev_m * 6 / 10).max(1)
            && (mod_max > prev_m + 10 || (buildup == 0 && prev_b >= prev_m * 85 / 100))
        {
            procs[k] = procs[k].saturating_add(1);
            flash_until[k] = now_ms.saturating_add(STATUS_PROC_FLASH_MS);
        }
        prev_buildup[k] = buildup;
        prev_max[k] = mod_max;

        let just_procced = flash_until[k] > now_ms;
        if buildup <= 0 && !just_procced {
            continue;
        }
        let ratio = if just_procced && buildup == 0 {
            1.0
        } else {
            buildup as f32 / mod_max.max(1) as f32
        };
        active_gauges.push((
            ratio,
            kind,
            StatusGaugeHud {
                label: label.to_string(),
                kind,
                buildup,
                max: mod_max,
                procs: procs[k],
                just_procced,
            },
        ));
    }

    active_gauges.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    active_gauges.into_iter().map(|(_, _, g)| g).collect()
}

fn safe_read_dl_string<T: eldenring::dltx::DLStringKind>(dl: &DLString<T>) -> Option<String> {
    catch_unwind(AssertUnwindSafe(|| {
        let s = dl.to_string().ok()?;
        let trimmed = s.trim();
        (!trimmed.is_empty() && !trimmed.starts_with('?')).then(|| trimmed.to_string())
    }))
    .ok()
    .flatten()
}

fn safe_read_menu_string(ms: &MenuString) -> Option<String> {
    catch_unwind(AssertUnwindSafe(|| {
        if let Some(s) = safe_read_dl_string(&ms.allocated_string) {
            return Some(s);
        }
        let ptr = ms.static_string;
        if !is_valid_user_ptr(ptr as usize) {
            return None;
        }
        let mut len = 0usize;
        while len < 128 {
            let ch = unsafe { *ptr.add(len) };
            if ch == 0 {
                break;
            }
            len += 1;
        }
        if len == 0 {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        let s = String::from_utf16_lossy(slice);
        let trimmed = s.trim();
        (!trimmed.is_empty() && !trimmed.starts_with('?')).then(|| trimmed.to_string())
    }))
    .ok()
    .flatten()
}

fn safe_read_player_game_name(player: &PlayerIns) -> Option<String> {
    catch_unwind(AssertUnwindSafe(|| {
        let pgd_ptr = player.player_game_data.as_ptr();
        if !is_valid_user_ptr(pgd_ptr as usize) {
            return None;
        }
        let name_offset = offset_of!(PlayerGameData, chr_type) + 4;
        let arr = unsafe { &*((pgd_ptr as *const u8).add(name_offset) as *const [u16; 17]) };
        let len = arr.iter().position(|&c| c == 0).unwrap_or(arr.len());
        if len == 0 {
            return None;
        }
        let s = String::from_utf16_lossy(&arr[..len]);
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }))
    .ok()
    .flatten()
}

fn safe_read_player_level(player: &PlayerIns) -> Option<u32> {
    catch_unwind(AssertUnwindSafe(|| {
        let pgd_ptr = player.player_game_data.as_ptr();
        if !is_valid_user_ptr(pgd_ptr as usize) {
            return None;
        }
        let lvl = unsafe { (*pgd_ptr).level };
        (1..=9999).contains(&lvl).then_some(lvl)
    }))
    .ok()
    .flatten()
}

fn safe_read_player_archetype(player: &PlayerIns) -> Option<u8> {
    catch_unwind(AssertUnwindSafe(|| {
        let pgd_ptr = player.player_game_data.as_ptr();
        if !is_valid_user_ptr(pgd_ptr as usize) {
            return None;
        }
        let arch = unsafe { (*pgd_ptr).archetype };
        (arch <= 9).then_some(arch)
    }))
    .ok()
    .flatten()
}

#[derive(Debug, Clone, Copy)]
struct CamParams {
    right: [f32; 3],
    up: [f32; 3],
    forward: [f32; 3],
    pos: [f32; 3],
    fov_y_rad: f32,
    aspect: f32,
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn project_world_to_norm_screen(
    cam: CamParams,
    target_world: [f32; 3],
    is_locked: bool,
) -> Option<(f32, f32, f32)> {
    let fov_y = if cam.fov_y_rad.is_finite() && (0.1..=2.8).contains(&cam.fov_y_rad) {
        cam.fov_y_rad
    } else if cam.fov_y_rad.is_finite() && (10.0..=165.0).contains(&cam.fov_y_rad) {
        cam.fov_y_rad.to_radians()
    } else {
        return None;
    };
    let aspect = if cam.aspect.is_finite() && (0.5..=5.0).contains(&cam.aspect) {
        cam.aspect
    } else {
        16.0 / 9.0
    };
    let d = [
        target_world[0] - cam.pos[0],
        target_world[1] - cam.pos[1],
        target_world[2] - cam.pos[2],
    ];
    let x_cam = dot3(d, cam.right);
    let y_cam = dot3(d, cam.up);
    let raw_z = dot3(d, cam.forward);
    if !x_cam.is_finite() || !y_cam.is_finite() || !raw_z.is_finite() {
        return None;
    }
    let depth = if is_locked { raw_z.abs() } else { raw_z };
    if depth < 0.25 {
        return None;
    }
    let tan_half_y = (fov_y * 0.5).tan();
    let tan_half_x = tan_half_y * aspect;
    if tan_half_x < 1e-4 || tan_half_y < 1e-4 {
        return None;
    }
    let ndc_x = x_cam / (depth * tan_half_x);
    let ndc_y = y_cam / (depth * tan_half_y);
    let nx = ndc_x * 0.5 + 0.5;
    let ny = 0.5 - ndc_y * 0.5;
    (nx.is_finite() && ny.is_finite()).then_some((nx, ny, raw_z))
}

fn read_active_cam_params(world: &WorldChrMan) -> Option<CamParams> {
    let from_cam = |cam: &CSCam| -> Option<CamParams> {
        let m = &cam.matrix;
        let p = [m.3.0, m.3.1, m.3.2];
        let r = [m.0.0, m.0.1, m.0.2];
        let u = [m.1.0, m.1.1, m.1.2];
        let f = [m.2.0, m.2.1, m.2.2];
        if !p.iter().chain(r.iter()).chain(u.iter()).chain(f.iter()).all(|v| v.is_finite()) {
            return None;
        }
        let r_len2 = dot3(r, r);
        let u_len2 = dot3(u, u);
        let f_len2 = dot3(f, f);
        if !(0.25..=4.0).contains(&r_len2)
            || !(0.25..=4.0).contains(&u_len2)
            || !(0.25..=4.0).contains(&f_len2)
        {
            return None;
        }
        Some(CamParams {
            right: r,
            up: u,
            forward: f,
            pos: p,
            fov_y_rad: cam.fov,
            aspect: cam.aspect_ratio,
        })
    };

    if let Ok(cam_man) = unsafe { CSCamera::instance() } {
        let ptr = unsafe {
            (std::ptr::addr_of!(cam_man.pers_cam_1) as *const usize).read_unaligned()
        };
        if is_valid_user_ptr(ptr)
            && ptr.is_multiple_of(8)
            && let Some(cp) = from_cam(unsafe { &*(ptr as *const CSCam) })
        {
            return Some(cp);
        }
    }
    if let Some(chr_cam_ptr) = world.chr_cam {
        let addr = chr_cam_ptr.as_ptr() as usize;
        if is_valid_user_ptr(addr) && addr.is_multiple_of(8) {
            let chr_cam = unsafe { chr_cam_ptr.as_ref() };
            return from_cam(&chr_cam.pers_cam);
        }
    }
    None
}

fn read_locked_target_screen_anchor_fast() -> TargetScreenAnchor {
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(world) = (unsafe { WorldChrMan::instance() }) else {
            return TargetScreenAnchor::default();
        };
        let Some(player) = world.main_player.as_ref() else {
            return TargetScreenAnchor::default();
        };
        if !player.chr_ins.is_locked_on {
            return TargetScreenAnchor::default();
        }
        let cam = match read_active_cam_params(world) {
            Some(c) => c,
            None => return TargetScreenAnchor::default(),
        };
        let lp = player.chr_ins.lock_on_target_position;
        let mut target_world = [lp.0, lp.1, lp.2];
        let mut sel = player.locked_on_enemy.selector.0;
        if sel == u32::MAX || !target_world.iter().all(|v| v.is_finite()) {
            if let Some(chr) = lookup_chr_by_handle(world, &player.locked_on_enemy) {
                let p = chr.modules.physics.position;
                target_world = [p.0, p.1 + 1.6, p.2];
                sel = chr.field_ins_handle.selector.0;
            } else {
                return TargetScreenAnchor::default();
            }
        }
        let Some((nx, ny, _)) = project_world_to_norm_screen(cam, target_world, true) else {
            return TargetScreenAnchor::default();
        };
        TargetScreenAnchor {
            valid: true,
            selector: sel,
            norm_x: nx,
            norm_y: ny,
            cam_aspect: cam.aspect,
        }
    }))
    .unwrap_or_default()
}

#[inline]
fn is_valid_steam_id64(id: u64) -> bool {
    (id >> 52) == 0x011 && (id & 0xFFFF_FFFF) != 0
}

fn safe_read_player_steam_id(
    player: &PlayerIns,
    session_entries: &[(i32, u32, u64)],
) -> Option<u64> {
    catch_unwind(AssertUnwindSafe(|| {
        // Layer 1: PlayerIns::session_manager_player_entry -> steam_id
        let entry_ptr = unsafe {
            (std::ptr::addr_of!(player.session_manager_player_entry) as *const usize)
                .read_unaligned()
        };
        if is_valid_user_ptr(entry_ptr) && entry_ptr.is_multiple_of(8) {
            let sid = unsafe {
                ((entry_ptr + offset_of!(SessionManagerPlayerEntryBase, steam_id)) as *const u64)
                    .read_unaligned()
            };
            if is_valid_steam_id64(sid) {
                return Some(sid);
            }
        }

        // Layer 2: PlayerIns::player_session_holder.player_network_session -> remote_identity
        let net_ptr = unsafe {
            (std::ptr::addr_of!(player.player_session_holder.player_network_session)
                as *const usize)
                .read_unaligned()
        };
        if is_valid_user_ptr(net_ptr) && net_ptr.is_multiple_of(8) {
            let sid = unsafe {
                ((net_ptr + offset_of!(PlayerNetworkSession, remote_identity)) as *const u64)
                    .read_unaligned()
            };
            if is_valid_steam_id64(sid) {
                return Some(sid);
            }
        }

        // Layer 3: CSSessionManager::players matched by game_data_man_index / character_event_id
        let pgd_ptr = player.player_game_data.as_ptr();
        if is_valid_user_ptr(pgd_ptr as usize) && !session_entries.is_empty() {
            let pgd = unsafe { &*pgd_ptr };
            let gdi = pgd.game_data_man_index as i32;
            let eid = pgd.character_event_id;
            if let Some(&(_, _, sid)) = session_entries.iter().find(|&&(egdi, eeid, sid)| {
                is_valid_steam_id64(sid)
                    && ((egdi >= 0 && egdi == gdi) || (eid != 0 && eeid == eid))
            }) {
                return Some(sid);
            }
        }

        None
    }))
    .ok()
    .flatten()
}

type FnSteamNetworkingMessagesV002 = unsafe extern "C" fn() -> *mut c_void;
type FnIdentityClear = unsafe extern "C" fn(*mut c_void);
type FnIdentitySetSteamId64 = unsafe extern "C" fn(*mut c_void, u64);
type FnGetSessionConnectionInfo =
    unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, *mut c_void) -> i32;

struct SteamNetPingApi {
    get_iface: FnSteamNetworkingMessagesV002,
    id_clear: FnIdentityClear,
    id_set_steam64: FnIdentitySetSteamId64,
    get_session_info: FnGetSessionConnectionInfo,
}

static STEAM_NET_API: OnceLock<Option<SteamNetPingApi>> = OnceLock::new();

fn steam_net_api() -> Option<&'static SteamNetPingApi> {
    STEAM_NET_API
        .get_or_init(|| unsafe {
            let module = GetModuleHandleW(w!("steam_api64.dll")).ok()?;
            let p_iface =
                GetProcAddress(module, s!("SteamAPI_SteamNetworkingMessages_SteamAPI_v002"))?;
            let p_clear = GetProcAddress(module, s!("SteamAPI_SteamNetworkingIdentity_Clear"))?;
            let p_set =
                GetProcAddress(module, s!("SteamAPI_SteamNetworkingIdentity_SetSteamID64"))?;
            let p_info = GetProcAddress(
                module,
                s!("SteamAPI_ISteamNetworkingMessages_GetSessionConnectionInfo"),
            )?;
            Some(SteamNetPingApi {
                get_iface: std::mem::transmute(p_iface),
                id_clear: std::mem::transmute(p_clear),
                id_set_steam64: std::mem::transmute(p_set),
                get_session_info: std::mem::transmute(p_info),
            })
        })
        .as_ref()
}

fn query_steam_ping_ms(steam_id: u64) -> Option<u32> {
    if !is_valid_steam_id64(steam_id) {
        return None;
    }
    let api = steam_net_api()?;
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let iface = (api.get_iface)();
        if !is_valid_user_ptr(iface as usize) {
            return None;
        }
        // SteamNetworkingIdentity is 136 bytes; allocate 256 bytes (8-byte aligned) for safety
        let mut identity = [0u64; 32];
        (api.id_clear)(identity.as_mut_ptr() as *mut c_void);
        (api.id_set_steam64)(identity.as_mut_ptr() as *mut c_void, steam_id);

        // SteamNetConnectionRealTimeStatus_t: offset 0 = m_eState (i32), offset 4 = m_nPing (i32)
        let mut status = [0i32; 64];
        let state = (api.get_session_info)(
            iface,
            identity.as_ptr() as *const c_void,
            std::ptr::null_mut(),
            status.as_mut_ptr() as *mut c_void,
        );
        // k_ESteamNetworkingConnectionState_Connected == 3
        if state == 3 && (0..=9999).contains(&status[1]) {
            Some(status[1] as u32)
        } else {
            None
        }
    }))
    .ok()
    .flatten()
}

fn parse_ping_ms_from_text(text: &str) -> Option<u32> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut idx = 0usize;
    while let Some(rel) = lower[idx..].find("ms") {
        let ms_pos = idx + rel;
        let after = bytes.get(ms_pos + 2).copied();
        if after.is_none_or(|b| !b.is_ascii_alphabetic()) {
            let mut end = ms_pos;
            while end > 0 && bytes[end - 1].is_ascii_whitespace() {
                end -= 1;
            }
            let mut start = end;
            while start > 0 && bytes[start - 1].is_ascii_digit() {
                start -= 1;
            }
            if start < end
                && let Ok(val) = lower[start..end].parse::<u32>()
                && val <= 9999
            {
                return Some(val);
            }
        }
        idx = ms_pos + 2;
    }
    None
}

fn is_live_enemy(player_handle: FieldInsHandle, chr: &ChrIns) -> bool {
    chr.field_ins_handle != player_handle
        && chr.npc_id != 1000
        && chr.modules.data.hp > 0
        && chr.modules.data.max_hp > 1
        && !chr.chr_flags1c5.death_flag()
        && chr.npc_param_id > 0
}

fn dist_sq_pts(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn dist_sq_havok(chr: &ChrIns, pos: [f32; 3]) -> f32 {
    let q = chr.modules.physics.position;
    dist_sq_pts([q.0, q.1, q.2], pos)
}

fn infer_guest_attacker(
    enemy_pos: [f32; 3],
    local_sel: u32,
    player_pos: [f32; 3],
    teammates: &[(u32, [f32; 3])],
    summons: &[[f32; 3]],
    bullets: &[([f32; 3], u32)],
) -> Option<u32> {
    let mut closest_bullet: Option<(u32, f32)> = None;
    for &(bpos, owner) in bullets {
        let d2 = dist_sq_pts(bpos, enemy_pos);
        if d2 <= 36.0 && closest_bullet.is_none_or(|(_, bd)| d2 < bd) {
            closest_bullet = Some((owner, d2));
        }
    }
    if let Some((owner, _)) = closest_bullet {
        if owner == local_sel {
            return None;
        }
        if teammates.iter().any(|(sel, _)| *sel == owner) {
            return Some(owner);
        }
        return None;
    }

    let local_d2 = dist_sq_pts(player_pos, enemy_pos);
    let summon_d2 = summons
        .iter()
        .map(|s| dist_sq_pts(*s, enemy_pos))
        .fold(f32::INFINITY, f32::min);
    let mut best_mate: Option<(u32, f32)> = None;
    for &(sel, pos) in teammates {
        let d2 = dist_sq_pts(pos, enemy_pos);
        if best_mate.is_none_or(|(_, bd)| d2 < bd) {
            best_mate = Some((sel, d2));
        }
    }
    best_mate.and_then(|(sel, d2)| (d2 <= 64.0 && d2 < local_d2 && d2 < summon_d2).then_some(sel))
}

const RESIST_SLOT_OFFSET: usize = offset_of!(ChrInsModuleContainer, time_act) + 8;

fn read_resist_module(chr: &ChrIns) -> Option<([i32; 7], [i32; 7])> {
    catch_unwind(AssertUnwindSafe(|| {
        let container_ptr = (&*chr.modules) as *const ChrInsModuleContainer as *const u8;
        if !is_valid_user_ptr(container_ptr as usize) {
            return None;
        }
        let resist_ptr =
            unsafe { (container_ptr.add(RESIST_SLOT_OFFSET) as *const usize).read_unaligned() };
        if !is_valid_user_ptr(resist_ptr) || !resist_ptr.is_multiple_of(8) {
            return None;
        }
        let remaining = unsafe { ((resist_ptr + 0x10) as *const [i32; 7]).read_unaligned() };
        let max = unsafe { ((resist_ptr + 0x2C) as *const [i32; 7]).read_unaligned() };
        let has_valid = max.iter().any(|&v| (1..=1_000_000).contains(&v));
        let has_corrupt = max.iter().any(|&v| v < -1000);
        if !has_valid || has_corrupt {
            return None;
        }
        Some((remaining, max))
    }))
    .ok()
    .flatten()
}

fn extract_profile(chr: &ChrIns, params: Option<&SoloParamRepository>) -> Option<EnemyResistProfile> {
    let live_resists = read_resist_module(chr);
    let npc = params.and_then(|p| p.get::<NpcParam>(chr.npc_param_id as u32));
    if npc.is_none() && live_resists.is_none() {
        return None;
    }
    let mut immune_flags = [false; 5];
    for entry in chr.special_effect.entries() {
        for (idx, &sp_id) in STATUS_IMMUNITY_SPEFFECTS.iter().enumerate() {
            if entry.param_id == sp_id {
                immune_flags[idx] = true;
            }
        }
    }
    let sa = &chr.modules.super_armor;
    let poise_cur = if sa.sa_durability.is_finite() {
        sa.sa_durability
    } else {
        0.0
    };
    let poise_max = if sa.sa_durability_max.is_finite() {
        sa.sa_durability_max
    } else {
        0.0
    };
    let poise_recover = if sa.recover_time.is_finite() {
        sa.recover_time
    } else {
        0.0
    };
    let status_resists = if let Some(npc) = npc {
        [
            (npc.resist_blood(), immune_flags[0]),
            (npc.resist_freeze(), immune_flags[1]),
            (npc.resist_desease(), immune_flags[2]),
            (npc.resist_poison(), immune_flags[3]),
            (npc.resist_sleep(), immune_flags[4]),
        ]
    } else {
        [
            (100, immune_flags[0]),
            (100, immune_flags[1]),
            (100, immune_flags[2]),
            (100, immune_flags[3]),
            (100, immune_flags[4]),
        ]
    };
    Some(EnemyResistProfile {
        hp: chr.modules.data.hp,
        max_hp: chr.modules.data.max_hp,
        poise_cur,
        poise_max,
        poise_recover,
        poise_broken: sa.poise_broken_state,
        status_resists,
        live_resists,
    })
}

/// 直接通过 `WorldChrMan::chr_sets` 槽位索引与遍历解析 `FieldInsHandle` 对应的 `ChrIns`，
/// 避免调用 `eldenring` crate 中的 `as_subclass::<ChrIns>()` -> `rva::get()`，从而在 2.6.x/2.7.2.0 等版本上零 RVA 依赖、不触发 panic。
fn lookup_chr_by_handle<'a>(world: &'a WorldChrMan, handle: &FieldInsHandle) -> Option<&'a ChrIns> {
    if handle.is_empty() {
        return None;
    }
    let container = handle.selector.container() as usize;
    let index = handle.selector.index() as usize;
    let chr_set = world.chr_sets.get(container)?.as_ref()?;
    if index < chr_set.capacity as usize {
        let entry = unsafe { chr_set.entries.add(index).as_ref() };
        if let Some(ptr) = entry.chr_ins
            && is_valid_user_ptr(ptr.as_ptr() as usize)
        {
            let chr = unsafe { ptr.as_ref() };
            if chr.field_ins_handle == *handle {
                return Some(chr);
            }
        }
    }
    chr_set
        .characters()
        .find(|chr| chr.field_ins_handle == *handle)
        .map(|chr| &*chr)
}

fn read_live_world() -> LiveWorldPoll {
    let mut poll = LiveWorldPoll::default();

    let fe_opt = match catch_unwind(AssertUnwindSafe(|| unsafe { CSFeManImp::instance() })) {
        Ok(Ok(fe)) => {
            poll.fe_ok = true;
            poll.hud_visible = fe.hud_state != CSFeManHudState::HideAll;
            Some(fe)
        }
        Ok(Err(e)) => {
            poll.fe_err = Some(e.to_string());
            None
        }
        Err(_) => {
            poll.fe_err = Some("panic".into());
            None
        }
    };

    let world = match catch_unwind(AssertUnwindSafe(|| unsafe { WorldChrMan::instance() })) {
        Ok(Ok(w)) => {
            poll.world_ok = true;
            w
        }
        Ok(Err(e)) => {
            poll.world_err = Some(e.to_string());
            return poll;
        }
        Err(_) => {
            poll.world_err = Some("panic".into());
            return poll;
        }
    };

    let mut boss_handles: Vec<(FieldInsHandle, String)> = Vec::new();
    let mut tag_handles: Vec<(FieldInsHandle, f32)> = Vec::new();
    let mut tag_screen_positions: HashMap<u32, [f32; 2]> = HashMap::new();
    let mut friend_names: HashMap<u32, String> = HashMap::new();
    let mut friend_tag_pings: HashMap<u32, u32> = HashMap::new();
    let mut enemy_tag_names: HashMap<u32, String> = HashMap::new();

    if let Some(fe) = fe_opt {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            for entry in &fe.friendly_chr_tag_displays {
                if !entry.field_ins_handle.is_empty() {
                    let sel = entry.field_ins_handle.selector.0;
                    if let Some(n) = safe_read_dl_string(&entry.name_string) {
                        if let Some(ms) = parse_ping_ms_from_text(&n) {
                            friend_tag_pings.insert(sel, ms);
                        }
                        friend_names.insert(sel, n);
                    }
                    if let Some(role) = safe_read_dl_string(&entry.role_string)
                        && let Some(ms) = parse_ping_ms_from_text(&role)
                    {
                        friend_tag_pings.insert(sel, ms);
                    }
                }
            }
            for tag in &fe.frontend_values.enemy_chr_tag_data {
                if !tag.field_ins_handle.is_empty()
                    && let Some(n) = safe_read_menu_string(&tag.chr_name)
                {
                    enemy_tag_names.insert(tag.field_ins_handle.selector.0, n);
                }
            }
            for (slot, entry) in fe.boss_health_displays.iter().enumerate() {
                if !entry.field_ins_handle.is_empty() && entry.fmg_id >= 0 {
                    let boss_name = fe
                        .frontend_values
                        .boss_list_tag_data
                        .iter()
                        .find(|tag| {
                            !tag.field_ins_handle.is_empty()
                                && tag.field_ins_handle == entry.field_ins_handle
                        })
                        .and_then(|tag| safe_read_menu_string(&tag.chr_name))
                        .or_else(|| {
                            fe.frontend_values
                                .boss_list_tag_data
                                .get(slot)
                                .and_then(|tag| safe_read_menu_string(&tag.chr_name))
                        })
                        .unwrap_or_else(|| "Boss".to_string());
                    boss_handles.push((entry.field_ins_handle, boss_name));
                }
            }
            for tag in &fe.enemy_chr_tag_displays {
                if tag.is_visible && !tag.field_ins_handle.is_empty() {
                    tag_handles.push((tag.field_ins_handle, tag.last_update_time_delta));
                    tag_screen_positions.insert(
                        tag.field_ins_handle.selector.0,
                        [tag.screen_pos.0, tag.screen_pos.1],
                    );
                }
            }
        }));
    }
    poll.boss_slots = boss_handles.len();
    poll.tag_slots = tag_handles.len();

    let Some(player) = world.main_player.as_ref() else {
        poll.panic_note = Some("no_main_player".into());
        return poll;
    };
    let player_handle = player.chr_ins.field_ins_handle;
    let player_pos = {
        let p = player.chr_ins.modules.physics.position;
        [p.0, p.1, p.2]
    };
    let local_sel = player_handle.selector.0;
    let local_name = friend_names
        .get(&local_sel)
        .cloned()
        .or_else(|| safe_read_player_game_name(player))
        .unwrap_or_else(|| "我".to_string());
    let local_archetype = safe_read_player_archetype(player);
    let local_level = safe_read_player_level(player);
    let local_hp = player.chr_ins.modules.data.hp;
    let local_max_hp = player.chr_ins.modules.data.max_hp;
    let local_dead = local_hp <= 0 || player.chr_ins.chr_flags1c5.death_flag();
    poll.local_player = Some(PolledPlayer {
        selector: local_sel,
        name: local_name,
        archetype: local_archetype,
        level: local_level,
        ping_ms: None,
        hp: Some(local_hp.max(0)),
        max_hp: Some(local_max_hp.max(0)),
        is_dead: local_dead,
    });

    let mut ally_selectors: HashSet<u32> = HashSet::new();
    ally_selectors.insert(local_sel);
    let mut teammate_positions: Vec<(u32, [f32; 3])> = Vec::new();
    let mut summon_positions: Vec<[f32; 3]> = Vec::new();
    let mut session_entries: Vec<(i32, u32, u64)> = Vec::new();

    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(sm) = unsafe { CSSessionManager::instance() } {
            for entry in sm.players.iter() {
                if !entry.is_local_player && is_valid_steam_id64(entry.base.steam_id) {
                    session_entries.push((
                        entry.game_data_index,
                        entry.character_event_id,
                        entry.base.steam_id,
                    ));
                }
            }
        }
    }));

    let _ = catch_unwind(AssertUnwindSafe(|| {
        for mate in world.player_chr_set.characters() {
            if mate.chr_ins.field_ins_handle.is_empty() {
                continue;
            }
            let sel = mate.chr_ins.field_ins_handle.selector.0;
            if sel == local_sel || !ally_selectors.insert(sel) {
                continue;
            }
            let mate_hp = mate.chr_ins.modules.data.hp;
            let mate_max_hp = mate.chr_ins.modules.data.max_hp;
            let mate_dead = mate_hp <= 0 || mate.chr_ins.chr_flags1c5.death_flag();
            if !mate_dead {
                let q = mate.chr_ins.modules.physics.position;
                teammate_positions.push((sel, [q.0, q.1, q.2]));
            }
            let name = friend_names
                .get(&sel)
                .cloned()
                .or_else(|| safe_read_player_game_name(mate))
                .unwrap_or_else(|| format!("队友{}", poll.teammates.len() + 1));
            let archetype = safe_read_player_archetype(mate);
            let level = safe_read_player_level(mate);
            let ping_ms = safe_read_player_steam_id(mate, &session_entries)
                .and_then(query_steam_ping_ms)
                .or_else(|| friend_tag_pings.get(&sel).copied());
            poll.teammates.push(PolledPlayer {
                selector: sel,
                name,
                archetype,
                level,
                ping_ms,
                hp: Some(mate_hp.max(0)),
                max_hp: Some(mate_max_hp.max(0)),
                is_dead: mate_dead,
            });
        }

        for summon in world.summon_buddy_chr_set.characters() {
            if !summon.field_ins_handle.is_empty() {
                let sel = summon.field_ins_handle.selector.0;
                ally_selectors.insert(sel);
                poll.summon_selectors.push(sel);
                if summon.modules.data.hp > 0 && !summon.chr_flags1c5.death_flag() {
                    let q = summon.modules.physics.position;
                    summon_positions.push([q.0, q.1, q.2]);
                }
            }
        }
    }));

    let mut coop_bullets: Vec<([f32; 3], u32)> = Vec::new();
    if !teammate_positions.is_empty() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Ok(manager) = unsafe { CSBulletManager::instance() } {
                for bullet in manager.bullets() {
                    let owner = bullet.targeting_owner.owner_chr_handle.selector.0;
                    if ally_selectors.contains(&owner) {
                        let q = bullet.physics.position;
                        coop_bullets.push(([q.0, q.1, q.2], owner));
                    }
                }
            }
        }));
    }

    // Collect enemy HP + last_hit_by snapshots (+ Guest 3-4p fallback attribution)
    // Pruned scan: always track bosses and locked target; filter distant world spawns before hashing/alloc.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let mut seen_enemies: Vec<u32> = Vec::with_capacity(24);
        let make_sample = |chr: &ChrIns| -> EnemySample {
            let last_hit_by = chr.last_hit_by.selector.0;
            let fallback_attacker = if last_hit_by == u32::MAX && !teammate_positions.is_empty() {
                let q = chr.modules.physics.position;
                infer_guest_attacker(
                    [q.0, q.1, q.2],
                    local_sel,
                    player_pos,
                    &teammate_positions,
                    &summon_positions,
                    &coop_bullets,
                )
            } else {
                None
            };
            EnemySample {
                selector: chr.field_ins_handle.selector.0,
                hp: chr.modules.data.hp.max(0),
                last_hit_by,
                fallback_attacker,
            }
        };

        for (bh, _) in &boss_handles {
            if let Some(chr) = lookup_chr_by_handle(world, bh) {
                let sel = chr.field_ins_handle.selector.0;
                if !ally_selectors.contains(&sel)
                    && chr.npc_param_id > 0
                    && chr.modules.data.max_hp > 1
                    && !seen_enemies.contains(&sel)
                {
                    seen_enemies.push(sel);
                    poll.enemy_samples.push(make_sample(chr));
                }
            }
        }
        let locked_sel_raw = player.locked_on_enemy.selector.0;
        if player.chr_ins.is_locked_on
            && !player.locked_on_enemy.is_empty()
            && !ally_selectors.contains(&locked_sel_raw)
            && !seen_enemies.contains(&locked_sel_raw)
            && let Some(chr) = lookup_chr_by_handle(world, &player.locked_on_enemy)
            && chr.npc_param_id > 0
            && chr.modules.data.max_hp > 1
        {
            seen_enemies.push(locked_sel_raw);
            poll.enemy_samples.push(make_sample(chr));
        }
        for chr in world.chr_sets.iter().flatten().flat_map(|s| s.characters()) {
            // Cheapest checks first to skip ~1400 dormant/distant actors quickly
            if chr.team_type == 0 || chr.npc_param_id <= 0 || chr.npc_id == 1000 {
                continue;
            }
            if chr.field_ins_handle.is_empty() || dist_sq_havok(chr, player_pos) > 3_600.0 {
                continue;
            }
            let sel = chr.field_ins_handle.selector.0;
            if ally_selectors.contains(&sel)
                || chr.modules.data.max_hp <= 1
                || seen_enemies.contains(&sel)
            {
                continue;
            }
            seen_enemies.push(sel);
            poll.enemy_samples.push(make_sample(chr));
        }
    }));

    // Resolve target weakness profile (strictly lock-on-only, RVA-free)
    let locked_handle = player.locked_on_enemy;
    poll.locked_flag = player.chr_ins.is_locked_on;
    poll.locked_handle_raw = locked_handle.selector.0;

    let boss_name_for = |h: FieldInsHandle| -> Option<&str> {
        boss_handles
            .iter()
            .find(|(bh, _)| *bh == h)
            .map(|(_, n)| n.as_str())
    };

    let mut chosen: Option<(&ChrIns, bool, u8)> = None;
    let resolve_res = catch_unwind(AssertUnwindSafe(|| {
        if player.chr_ins.is_locked_on {
            // Layer 1: direct PlayerIns::locked_on_enemy
            if !locked_handle.is_empty()
                && locked_handle.selector.field_ins_type() == Some(FieldInsType::Chr)
                && locked_handle != player_handle
                && !ally_selectors.contains(&locked_handle.selector.0)
                && let Some(chr) = lookup_chr_by_handle(world, &locked_handle)
                && is_live_enemy(player_handle, chr)
            {
                chosen = Some((chr, true, 1));
            }

            // Layer 2a: player.chr_ins.is_locked_on -> closest enemy to lock_on_target_position
            if chosen.is_none() {
                let lpos = {
                    let p = player.chr_ins.lock_on_target_position;
                    [p.0, p.1, p.2]
                };
                let mut best: Option<(&ChrIns, f32)> = None;
                let consider = |chr: &'static ChrIns, best: &mut Option<(&'static ChrIns, f32)>| {
                    if ally_selectors.contains(&chr.field_ins_handle.selector.0)
                        || !is_live_enemy(player_handle, chr)
                    {
                        return;
                    }
                    let d2 = dist_sq_havok(chr, lpos);
                    if d2 <= 625.0 && best.is_none_or(|(_, bd)| d2 < bd) {
                        *best = Some((chr, d2));
                    }
                };
                for (bh, _) in &boss_handles {
                    if let Some(chr) = lookup_chr_by_handle(world, bh) {
                        consider(chr, &mut best);
                    }
                }
                for &(th, _) in &tag_handles {
                    if let Some(chr) = lookup_chr_by_handle(world, &th) {
                        consider(chr, &mut best);
                    }
                }
                if best.is_none() {
                    for chr in world.chr_sets.iter().flatten().flat_map(|s| s.characters()) {
                        if chr.team_type != 0 {
                            consider(chr, &mut best);
                        }
                    }
                }
                if let Some((chr, _)) = best {
                    chosen = Some((chr, true, 2));
                }
            }

            // Layer 2b: any live enemy flagged as chr.is_locked_on
            if chosen.is_none() {
                let mut best: Option<(&ChrIns, f32)> = None;
                let consider = |chr: &'static ChrIns, best: &mut Option<(&'static ChrIns, f32)>| {
                    if !chr.is_locked_on
                        || ally_selectors.contains(&chr.field_ins_handle.selector.0)
                        || !is_live_enemy(player_handle, chr)
                    {
                        return;
                    }
                    let d2 = dist_sq_havok(chr, player_pos);
                    if best.is_none_or(|(_, bd)| d2 < bd) {
                        *best = Some((chr, d2));
                    }
                };
                for (bh, _) in &boss_handles {
                    if let Some(chr) = lookup_chr_by_handle(world, bh) {
                        consider(chr, &mut best);
                    }
                }
                for &(th, _) in &tag_handles {
                    if let Some(chr) = lookup_chr_by_handle(world, &th) {
                        consider(chr, &mut best);
                    }
                }
                if best.is_none() {
                    for chr in world.chr_sets.iter().flatten().flat_map(|s| s.characters()) {
                        if chr.team_type != 0 && dist_sq_havok(chr, player_pos) <= 3_600.0 {
                            consider(chr, &mut best);
                        }
                    }
                }
                if let Some((chr, _)) = best {
                    chosen = Some((chr, true, 2));
                }
            }
        }
    }));
    if resolve_res.is_err() && poll.panic_note.is_none() {
        poll.panic_note = Some("resolve_target_panic".into());
    }

    let Some((chr, is_locked, source_layer)) = chosen else {
        return poll;
    };

    let params_opt = match catch_unwind(AssertUnwindSafe(|| unsafe { SoloParamRepository::instance() })) {
        Ok(Ok(p)) => {
            poll.params_ok = true;
            Some(p)
        }
        Ok(Err(e)) => {
            poll.params_err = Some(e.to_string());
            None
        }
        Err(_) => {
            poll.params_err = Some("panic".into());
            None
        }
    };

    let Some(profile) = catch_unwind(AssertUnwindSafe(|| extract_profile(chr, params_opt)))
        .ok()
        .flatten()
    else {
        if poll.panic_note.is_none() {
            poll.panic_note = Some(format!("missing_npc_param_{}", chr.npc_param_id));
        }
        return poll;
    };

    let name = boss_name_for(chr.field_ins_handle)
        .map(str::to_string)
        .or_else(|| enemy_tag_names.get(&chr.field_ins_handle.selector.0).cloned())
        .unwrap_or_else(|| "锁定目标".to_string());

    let sel = chr.field_ins_handle.selector.0;
    let lp = player.chr_ins.lock_on_target_position;
    let target_world = if [lp.0, lp.1, lp.2].iter().all(|v| v.is_finite()) {
        [lp.0, lp.1, lp.2]
    } else {
        let p = chr.modules.physics.position;
        [p.0, p.1 + 1.6, p.2]
    };
    let (screen_anchor, cam_diag) = match catch_unwind(AssertUnwindSafe(|| {
        let cam = read_active_cam_params(world)?;
        let (nx, ny, raw_z) = project_world_to_norm_screen(cam, target_world, is_locked)?;
        let diag = format!(
            "pos=({:.1},{:.1},{:.1}) lock=({:.1},{:.1},{:.1}) fov={:.3} asp={:.3} raw_z={:.2}",
            cam.pos[0],
            cam.pos[1],
            cam.pos[2],
            target_world[0],
            target_world[1],
            target_world[2],
            cam.fov_y_rad,
            cam.aspect,
            raw_z
        );
        Some((
            TargetScreenAnchor {
                valid: true,
                selector: sel,
                norm_x: nx,
                norm_y: ny,
                cam_aspect: cam.aspect,
            },
            diag,
        ))
    }))
    .ok()
    .flatten()
    {
        Some((a, d)) => (a, Some(d)),
        None => (TargetScreenAnchor::default(), None),
    };
    let tag_screen_pos = tag_screen_positions.get(&sel).copied();

    poll.target = Some(ResolvedTarget {
        selector: sel,
        npc_param_id: chr.npc_param_id,
        name,
        is_locked,
        source_layer,
        screen_anchor,
        tag_screen_pos,
        cam_diag,
        profile,
    });
    poll
}

fn room_kind_label(kind: u8) -> &'static str {
    match kind {
        1 => "小怪",
        2 => "精英",
        3 => "Boss",
        _ => "战斗",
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

fn format_duration(ms: u64) -> String {
    let secs = (ms as f64) / 1000.0;
    if ms < 60_000 {
        format!("{secs:.1}s")
    } else {
        let mins = ms / 60_000;
        let rem_secs = ((ms % 60_000) as f64) / 1000.0;
        format!("{mins}m{rem_secs:04.1}s")
    }
}

fn meter() -> &'static Mutex<MeterState> {
    METER.get_or_init(|| Mutex::new(MeterState::default()))
}

fn api_ref() -> Option<&'static TowerPluginApiV1> {
    let ptr = HOST_API.load(Ordering::Acquire) as *const TowerPluginApiV1;
    unsafe { ptr.as_ref() }
}

pub(crate) fn emit_log(line: String) {
    let Some(api) = api_ref() else { return };
    let handle = MOD_HANDLE.load(Ordering::Acquire);
    if handle >= 0
        && let Ok(log_c) = CString::new(line)
    {
        (api.log_message)(handle, log_c.as_ptr());
    }
}

fn parse_persisted_run_total(raw: &str, expected_seed: u64) -> Option<u64> {
    let (seed_s, total_s) = raw.trim().split_once(':')?;
    let seed = seed_s.parse::<u64>().ok()?;
    if seed == expected_seed && seed != 0 {
        total_s.parse::<u64>().ok()
    } else {
        None
    }
}

fn load_persisted_run_total(seed: u64) -> Option<u64> {
    if seed == 0 {
        return None;
    }
    let api = api_ref()?;
    let key = CString::new(RUN_TOTAL_STATE_KEY).ok()?;
    let mut buf = [0u8; 64];
    let n = (api.get_custom_state)(key.as_ptr(), buf.as_mut_ptr() as *mut c_char, buf.len() as u32);
    if n <= 0 {
        return None;
    }
    let len = (n as usize).min(buf.len());
    let s = std::str::from_utf8(&buf[..len]).ok()?;
    parse_persisted_run_total(s, seed)
}

fn save_persisted_run_total(seed: u64, total: u64) {
    if seed == 0 {
        return;
    }
    let Some(api) = api_ref() else { return };
    if let (Ok(key), Ok(val)) = (
        CString::new(RUN_TOTAL_STATE_KEY),
        CString::new(format!("{seed}:{total}")),
    ) {
        let _ = (api.set_custom_state)(key.as_ptr(), val.as_ptr());
    }
}

fn emit_report(report: FinishedReport) {
    emit_log(report.log_line);
    let Some(api) = api_ref() else { return };
    if let Ok(banner_c) = CString::new(report.banner) {
        let _ = (api.show_notice)(banner_c.as_ptr(), NOTICE_DURATION_MS);
    }
}

pub(crate) fn emit_notice_short(msg: &str) {
    let Some(api) = api_ref() else { return };
    if let Ok(c) = CString::new(msg) {
        let _ = (api.show_notice)(c.as_ptr(), 2200);
    }
}

fn write_clipboard_text(text: &str) -> bool {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * std::mem::size_of::<u16>();
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = match GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            Ok(hmem) => {
                let dst = GlobalLock(hmem);
                if !dst.is_null() {
                    std::ptr::copy_nonoverlapping(utf16.as_ptr(), dst as *mut u16, utf16.len());
                    let _ = GlobalUnlock(hmem);
                    SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))).is_ok()
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        let _ = CloseClipboard();
        ok
    }
}

pub(crate) fn copy_latest_report_to_clipboard() {
    let text = meter().lock().ok().map(|m| {
        if let Some(last) = m.last_finished.as_ref() {
            if m.run_history.len() > 1 {
                let mut lines = Vec::with_capacity(m.run_history.len() + 2);
                lines.push(last.report_text.clone());
                lines.push(format!(
                    "—— 本局共 {} 场 ｜ 本人累计 {} ｜ 总闪避 {} ——",
                    m.run_history.len(),
                    format_thousands(m.run_total_damage),
                    m.run_dodges
                ));
                for h in m.run_history.iter().rev().take(8).rev() {
                    let st = if h.cleared { "胜" } else { "败" };
                    let mvp = h
                        .mvp_name
                        .as_deref()
                        .map(|n| format!(" MVP:{n}"))
                        .unwrap_or_default();
                    lines.push(format!(
                        "#{} 第{}幕{}({}) 伤{} DPS {} 承{} 闪{} {}{}",
                        h.fight_index,
                        h.act,
                        h.room_label,
                        st,
                        format_thousands(h.player_damage.max(h.total_damage)),
                        format_thousands(h.dps),
                        format_thousands(h.taken_damage),
                        h.dodges,
                        format_duration(h.duration_ms),
                        mvp
                    ));
                }
                lines.join("\n")
            } else {
                last.report_text.clone()
            }
        } else if let Some(s) = m.active.as_ref() {
            let now = m.last_uptime_ms;
            let dur = now.saturating_sub(s.start_ms.unwrap_or(now));
            format!(
                "第{}幕·{}（进行中）｜ 总伤 {} ｜ 秒伤 {} ｜ 闪避 {} ｜ {}",
                s.act,
                room_kind_label(s.room_kind),
                format_thousands(s.total_all_damage()),
                format_thousands(s.live_dps(now)),
                s.dodges,
                format_duration(dur)
            )
        } else {
            format!(
                "本局累计伤害 {} ｜ 总闪避 {}",
                format_thousands(m.run_total_damage),
                m.run_dodges
            )
        }
    });
    if let Some(txt) = text {
        if write_clipboard_text(&txt) {
            emit_notice_short("战报已复制到剪贴板 (Ctrl+Shift+C)");
        } else {
            emit_notice_short("剪贴板复制失败，请稍后重试");
        }
    }
}

extern "C" fn hook_on_player_dodge(ctx: *const TowerTickContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    let hud = catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut m) = meter().lock() else {
            return HudSnapshot::default();
        };
        m.on_player_dodge(ctx.uptime_ms);
        m.build_hud_snapshot(ctx.uptime_ms)
    }))
    .unwrap_or_default();
    overlay::update(hud);
}

extern "C" fn hook_on_run_start(ctx: *const TowerRunContext) {
    if ctx.is_null() {
        return;
    }
    let (report, hud, reset_seed) = catch_unwind(AssertUnwindSafe(|| {
        let seed = unsafe { (*ctx).snapshot.seed };
        let Ok(mut m) = meter().lock() else {
            return (None, HudSnapshot::default(), 0);
        };
        let report = m.on_run_start();
        if seed != 0 {
            m.run_seed = seed;
            m.loaded_seed = Some(seed);
        }
        let hud = m.build_hud_snapshot(m.last_uptime_ms);
        (report, hud, seed)
    }))
    .unwrap_or((None, HudSnapshot::default(), 0));
    if reset_seed != 0 {
        save_persisted_run_total(reset_seed, 0);
    }
    overlay::update(hud);
    if let Some(r) = report {
        emit_report(r);
    }
}

extern "C" fn hook_on_room_enter(ctx: *const TowerRoomContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    let (report, hud) = catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut m) = meter().lock() else {
            return (None, HudSnapshot::default());
        };
        let report = m.on_room_enter(ctx);
        let hud = m.build_hud_snapshot(m.last_uptime_ms);
        (report, hud)
    }))
    .unwrap_or((None, HudSnapshot::default()));
    overlay::update(hud);
    if let Some(r) = report {
        emit_report(r);
    }
}

extern "C" fn hook_on_room_clear(ctx: *const TowerRoomContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    let hud = catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut m) = meter().lock() else {
            return HudSnapshot::default();
        };
        m.on_room_clear(ctx);
        m.build_hud_snapshot(m.last_uptime_ms)
    }))
    .unwrap_or_default();
    overlay::update(hud);
}

extern "C" fn hook_on_damage_hit(ctx: *const TowerHitContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    let hud = catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut m) = meter().lock() else {
            return HudSnapshot::default();
        };
        m.on_damage_hit(ctx);
        m.build_hud_snapshot(m.last_uptime_ms)
    }))
    .unwrap_or_default();
    overlay::update(hud);
}

extern "C" fn hook_on_tick(ctx: *const TowerTickContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    let (fight_report, should_poll_hud, immediate_hud, seed_to_load, save_total) =
        catch_unwind(AssertUnwindSafe(|| {
            let Ok(mut m) = meter().lock() else {
                return (None, false, None, None, None);
            };
            let seed = ctx.snapshot.seed;
            if ctx.snapshot.active != 0 && seed != 0 {
                if m.run_seed != seed {
                    m.run_seed = seed;
                }
            }
            let seed_to_load = if ctx.snapshot.active != 0 && seed != 0 && m.loaded_seed != Some(seed) {
                m.loaded_seed = Some(seed);
                Some(seed)
            } else {
                None
            };
            let fight_report = m.on_tick(ctx);
            let save_total = if fight_report.is_some() && m.run_seed != 0 {
                Some((m.run_seed, m.run_total_damage))
            } else {
                None
            };
            if ctx.snapshot.active == 0 {
                m.cached_target = None;
                return (fight_report, false, Some(HudSnapshot::default()), None, save_total);
            }
            let in_active_combat = m.active.as_ref().is_some_and(|s| !s.cleared);
            let interval = if in_active_combat {
                COMBAT_POLL_INTERVAL_MS
            } else {
                IDLE_POLL_INTERVAL_MS
            };
            let should_poll = fight_report.is_some()
                || ctx.uptime_ms.saturating_sub(m.last_hud_poll_ms) >= interval;
            if should_poll {
                m.last_hud_poll_ms = ctx.uptime_ms;
            }
            let immediate = (!should_poll).then(|| m.build_hud_snapshot(ctx.uptime_ms));
            (fight_report, should_poll, immediate, seed_to_load, save_total)
        }))
        .unwrap_or((None, false, None, None, None));

    if let Some(seed) = seed_to_load
        && let Some(restored) = load_persisted_run_total(seed)
        && let Ok(mut m) = meter().lock()
        && m.run_seed == seed
        && restored > m.run_total_damage
    {
        m.run_total_damage = restored;
    }

    if let Some((seed, total)) = save_total {
        save_persisted_run_total(seed, total);
    }

    if let Some(hud) = immediate_hud {
        overlay::update(hud);
    }

    if should_poll_hud {
        let poll = read_live_world();
        let target_anchor = poll
            .target
            .as_ref()
            .filter(|t| t.is_locked)
            .map(|t| t.screen_anchor)
            .unwrap_or_default();
        overlay::update_target_anchor(target_anchor);
        let (hud, logs) = catch_unwind(AssertUnwindSafe(|| {
            let Ok(mut m) = meter().lock() else {
                return (HudSnapshot::default(), Vec::new());
            };
            let logs = m.apply_world_poll(poll);
            let hud = m.build_hud_snapshot(ctx.uptime_ms);
            (hud, logs)
        }))
        .unwrap_or((HudSnapshot::default(), Vec::new()));
        overlay::update(hud);
        for line in logs {
            emit_log(line);
        }
    } else if ctx.snapshot.active != 0 {
        let fast_anchor = read_locked_target_screen_anchor_fast();
        overlay::update_target_anchor(fast_anchor);
    } else {
        overlay::update_target_anchor(TargetScreenAnchor::default());
    }

    if let Some(r) = fight_report {
        emit_report(r);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn erdtree_tower_plugin_init(api: *const TowerPluginApiV1) -> i32 {
    let Some(api_ref) = (unsafe { api.as_ref() }) else {
        return TOWER_ERR_INVALID_ARG;
    };
    const BASE_V1_SIZE: usize = std::mem::offset_of!(TowerPluginApiV1, register_image);
    if api_ref.api_version != API_VERSION || (api_ref.struct_size as usize) < BASE_V1_SIZE {
        return TOWER_ERR_INVALID_ARG;
    }

    let desc = TowerModDesc {
        id: c"community.combat_damage".as_ptr(),
        version: c"2.3.0".as_ptr(),
        name: c"弱点侦测 & 伤害统计".as_ptr(),
        author: c"蓝波大人".as_ptr(),
        scope: SCOPE_CLIENT_ONLY,
    };
    let handle = (api_ref.register_mod)(&desc);
    if handle < 0 {
        return handle;
    }

    HOST_API.store(api as usize, Ordering::Release);
    MOD_HANDLE.store(handle, Ordering::Release);

    let hooks = TowerHooksV1 {
        on_tick: Some(hook_on_tick),
        on_run_start: Some(hook_on_run_start),
        on_room_enter: Some(hook_on_room_enter),
        on_room_clear: Some(hook_on_room_clear),
        on_damage_hit: Some(hook_on_damage_hit),
        on_player_dodge: Some(hook_on_player_dodge),
    };
    let rc = (api_ref.register_hooks)(handle, &hooks);
    if rc < 0 {
        return rc;
    }

    overlay::start();

    (api_ref.log_message)(
        handle,
        c"loaded v2.3.0 (settings popover + drag + TOML hot-reload + poise trail + sparkline/TTK + pruned scan + v152 compat)"
            .as_ptr(),
    );
    TOWER_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(active: u8, in_combat: u8, act: u8, node_id: u32, player_hp: i32) -> TowerRunSnapshot {
        TowerRunSnapshot {
            active,
            in_combat,
            act,
            base_class_index: 0,
            node_id,
            seed: 42,
            player_hp,
            player_max_hp: 1000,
            player_fp: 200,
            player_max_fp: 200,
        }
    }

    fn room_ctx(act: u8, node_id: u32, room_kind: u8, cleared: u8) -> TowerRoomContext {
        TowerRoomContext {
            snapshot: snap(1, 1 - cleared, act, node_id, 1000),
            room_kind,
            cleared,
            custom_event_id: std::ptr::null(),
        }
    }

    fn tick_ctx(uptime_ms: u64, active: u8, in_combat: u8, player_hp: i32) -> TowerTickContext {
        TowerTickContext {
            snapshot: snap(active, in_combat, 1, 5, player_hp),
            uptime_ms,
        }
    }

    fn polled(selector: u32, name: &str, level: Option<u32>, ping_ms: Option<u32>) -> PolledPlayer {
        PolledPlayer {
            selector,
            name: name.into(),
            archetype: Some(0),
            level,
            ping_ms,
            hp: None,
            max_hp: None,
            is_dead: false,
        }
    }

    #[test]
    fn player_game_data_character_name_offset_is_exact() {
        assert_eq!(
            offset_of!(PlayerGameData, gender),
            offset_of!(PlayerGameData, chr_type) + 4 + 34
        );
        assert_eq!(
            offset_of!(PlayerGameData, archetype),
            offset_of!(PlayerGameData, gender) + 1
        );
        assert_eq!(offset_of!(PlayerGameData, level), 0x68);
        assert_eq!(offset_of!(SessionManagerPlayerEntryBase, steam_id), 0x10);
        assert_eq!(offset_of!(PlayerNetworkSession, remote_identity), 0x8);
    }

    #[test]
    fn steam_id64_and_ping_text_helpers_validate_cleanly() {
        assert!(is_valid_steam_id64(76_561_198_012_345_678));
        assert!(!is_valid_steam_id64(0));
        assert!(!is_valid_steam_id64(12345));

        assert_eq!(parse_ping_ms_from_text("42ms"), Some(42));
        assert_eq!(parse_ping_ms_from_text("Host · 128 ms"), Some(128));
        assert_eq!(parse_ping_ms_from_text("Lv.150 (35MS)"), Some(35));
        assert_eq!(parse_ping_ms_from_text("items"), None);
        assert_eq!(parse_ping_ms_from_text("no ping here"), None);
    }

    #[test]
    fn same_frame_killing_blow_after_room_clear_is_counted() {
        let mut meter = MeterState::default();
        assert!(meter.on_room_enter(&room_ctx(1, 5, 3, 0)).is_none());
        assert!(meter.on_tick(&tick_ctx(1_000, 1, 1, 1000)).is_none());

        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 1,
            damage: 16_270,
            hp_before: 18_420,
        });

        meter.on_room_clear(&room_ctx(1, 5, 3, 1));
        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 1,
            damage: 2_150,
            hp_before: 2_150,
        });

        assert!(meter.on_tick(&tick_ctx(45_700, 1, 0, 1000)).is_none());
        assert!(meter.on_tick(&tick_ctx(45_800, 1, 0, 1000)).is_none());
        let report = meter
            .on_tick(&tick_ctx(45_820, 1, 0, 1000))
            .expect("should flush after grace window");

        assert_eq!(
            report.banner,
            "第1幕·Boss #1 ｜ 本场伤害 18,420 ｜ 秒伤 412 ｜ 最高单次 16,270 ｜ 2击 · 44.7s"
        );
        assert!(report.log_line.contains("player_dmg=18420"));
        assert!(report.log_line.contains("outcome=cleared"));
    }

    #[test]
    fn mixed_player_and_other_damage_shows_share_percentage() {
        let mut meter = MeterState::default();
        meter.on_room_enter(&room_ctx(2, 8, 3, 0));
        meter.on_tick(&tick_ctx(10_000, 1, 1, 1000));

        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 1,
            damage: 12_300,
            hp_before: 20_000,
        });
        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 0,
            damage: 6_120,
            hp_before: 7_700,
        });

        meter.on_room_clear(&room_ctx(2, 8, 3, 1));
        assert!(meter.on_tick(&tick_ctx(54_700, 1, 0, 800)).is_none());
        let report = meter
            .on_tick(&tick_ctx(54_900, 1, 0, 800))
            .expect("should flush");

        assert_eq!(
            report.banner,
            "第2幕·Boss #1 ｜ 本人伤害 12,300（总伤害 18,420 · 占比 66.8%）｜ 秒伤 275 ｜ 最高 12,300 ｜ 44.7s"
        );
    }

    #[test]
    fn summon_only_damage_formats_cleanly() {
        let mut meter = MeterState::default();
        meter.on_room_enter(&room_ctx(1, 2, 1, 0));
        meter.on_tick(&tick_ctx(2_000, 1, 1, 1000));
        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 0,
            damage: 4_620,
            hp_before: 4_620,
        });
        meter.on_room_clear(&room_ctx(1, 2, 1, 1));
        assert!(meter.on_tick(&tick_ctx(10_200, 1, 0, 1000)).is_none());
        let report = meter
            .on_tick(&tick_ctx(10_350, 1, 0, 1000))
            .expect("should flush");

        assert_eq!(
            report.banner,
            "第1幕·小怪 #1 ｜ 本人伤害 0（敌方总掉血 4,620）｜ 耗时 8.2s"
        );
    }

    #[test]
    fn defeat_mid_combat_reports_damage_dealt() {
        let mut meter = MeterState::default();
        meter.on_room_enter(&room_ctx(1, 4, 2, 0));
        meter.on_tick(&tick_ctx(5_000, 1, 1, 1000));
        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 1,
            damage: 3_500,
            hp_before: 9_000,
        });
        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 1,
            attacker_is_player: 0,
            damage: 1_000,
            hp_before: 1_000,
        });

        let report = meter
            .on_tick(&tick_ctx(15_000, 1, 0, 0))
            .expect("defeat should flush report when damage > 0");

        assert_eq!(
            report.banner,
            "第1幕·精英·战败 #1 ｜ 本场伤害 3,500 ｜ 秒伤 350 ｜ 最高单次 3,500 ｜ 1击 · 10.0s"
        );
        assert!(report.log_line.contains("outcome=defeat"));
        assert!(report.log_line.contains("taken_dmg=1000"));
    }

    #[test]
    fn banner_never_triggers_sticky_or_warning_notice_keywords() {
        let sticky_or_warning = [
            "等待",
            "正在",
            "分离迷雾",
            "已返回大赐福",
            "请勿强退",
            "请勿强制关闭",
            "失败",
            "超时",
            "拒绝",
            "上限",
            "不足",
            "错误",
        ];

        for (cleared, player_dmg, other_dmg) in [
            (true, 18_420, 0),
            (true, 12_300, 6_120),
            (true, 0, 4_620),
            (true, 0, 0),
            (false, 3_500, 0),
        ] {
            let mut s = CombatSession::new(7, 3, 3, 12, Some(1_000), None, &[]);
            s.cleared = cleared;
            s.end_ms = Some(6_000);
            s.player_damage = player_dmg;
            s.other_enemy_damage = other_dmg;
            s.player_hits = u32::from(player_dmg > 0);
            s.max_player_hit = player_dmg as i32;
            let (report, _) = s.finalize(6_000, 6_000, player_dmg);
            for kw in sticky_or_warning {
                assert!(
                    !report.banner.contains(kw),
                    "banner `{}` unexpectedly matched keyword `{kw}`",
                    report.banner
                );
            }
        }
    }

    #[test]
    fn world_to_screen_projects_center_and_offsets_cleanly() {
        let cam_rh = CamParams {
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            forward: [0.0, 0.0, 1.0],
            pos: [0.0, 2.0, 10.0],
            fov_y_rad: std::f32::consts::FRAC_PI_2,
            aspect: 16.0 / 9.0,
        };
        // Straight ahead (RH -Z) -> screen center (0.5, 0.5)
        let (nx, ny, rz) = project_world_to_norm_screen(cam_rh, [0.0, 2.0, 0.0], true).unwrap();
        assert!((nx - 0.5).abs() < 1e-4);
        assert!((ny - 0.5).abs() < 1e-4);
        assert!(rz < 0.0);

        // Shifted right (+X) and up (+Y) -> nx > 0.5, ny < 0.5
        let (nx2, ny2, _) = project_world_to_norm_screen(cam_rh, [3.0, 4.0, 0.0], true).unwrap();
        assert!(nx2 > 0.5);
        assert!(ny2 < 0.5);

        // Unlocked behind camera -> None
        assert!(project_world_to_norm_screen(cam_rh, [0.0, 2.0, 0.0], false).is_none());
    }

    #[test]
    fn live_hud_snapshot_and_post_combat_expiry() {
        let mut meter = MeterState::default();
        assert!(!meter.build_hud_snapshot(500).visible);

        meter.on_room_enter(&room_ctx(2, 71, 3, 0));
        meter.on_tick(&tick_ctx(1_000, 1, 1, 1000));

        let radahn_profile = EnemyResistProfile {
            hp: 25_000,
            max_hp: 25_000,
            poise_cur: 90.0,
            poise_max: 120.0,
            poise_recover: 3.5,
            poise_broken: false,
            status_resists: [(320, false), (320, false), (320, false), (400, false), (999, false)],
            live_resists: Some(([400, 320, 200, 999, 320, 999, 999], [400, 320, 320, 999, 320, 999, 999])),
        };
        let logs = meter.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            params_ok: true,
            hud_visible: true,
            locked_flag: false,
            locked_handle_raw: u32::MAX,
            boss_slots: 1,
            tag_slots: 0,
            local_player: Some(polled(0x1000_0001, "我", Some(120), None)),
            target: Some(ResolvedTarget {
                selector: 0x1010_0042,
                npc_param_id: 47000010,
                name: "“碎星”拉塔恩".into(),
                is_locked: false,
                source_layer: 4,
                screen_anchor: TargetScreenAnchor::default(),
                tag_screen_pos: None,
                cam_diag: None,
                profile: radahn_profile.clone(),
            }),
            ..Default::default()
        });
        assert!(!logs.iter().any(|d| d.starts_with("target_diag ")));

        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 1,
            damage: 5_000,
            hp_before: 25_000,
        });

        // Combat active without lock-on -> DPS card is visible, target status bars stay hidden
        let unlocked_live = meter.build_hud_snapshot(5_000);
        assert!(unlocked_live.visible);
        assert!(unlocked_live.in_combat);
        assert_eq!(unlocked_live.player_damage, 5_000);
        assert_eq!(unlocked_live.party_rows.len(), 1);
        assert_eq!(unlocked_live.party_rows[0].archetype, Some(0));
        assert!(unlocked_live.target.is_none());

        // Lock onto Radahn -> target status bars appear with ONLY accumulated bleed (120/320)
        let lock_logs = meter.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            params_ok: true,
            hud_visible: true,
            locked_flag: true,
            locked_handle_raw: 0x1010_0042,
            boss_slots: 1,
            tag_slots: 0,
            local_player: Some(polled(0x1000_0001, "我", Some(120), None)),
            target: Some(ResolvedTarget {
                selector: 0x1010_0042,
                npc_param_id: 47000010,
                name: "“碎星”拉塔恩".into(),
                is_locked: true,
                source_layer: 1,
                screen_anchor: TargetScreenAnchor {
                    valid: true,
                    selector: 0x1010_0042,
                    norm_x: 0.5,
                    norm_y: 0.45,
                    cam_aspect: 16.0 / 9.0,
                },
                tag_screen_pos: None,
                cam_diag: Some("ok".into()),
                profile: radahn_profile,
            }),
            ..Default::default()
        });
        assert!(lock_logs.iter().any(|d| d.contains("layer=1")));

        let live = meter.build_hud_snapshot(6_000);
        assert!(live.visible);
        assert!(live.in_combat);
        assert_eq!(live.player_count, 1);
        assert_eq!(live.player_damage, 5_000);
        assert_eq!(live.dps, 1_000);
        assert_eq!(live.duration_ms, 5_000);
        assert_eq!(live.party_rows.len(), 1);
        assert_eq!(live.party_rows[0].share_pct, 100);
        let gauges = &live.target.as_ref().unwrap().status_gauges;
        assert_eq!(gauges.len(), 1);
        assert_eq!(gauges[0].label, "出血");
        assert_eq!(gauges[0].buildup, 120);

        // Unlock mid-combat -> target disappears immediately while DPS stays visible
        meter.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            params_ok: true,
            hud_visible: true,
            locked_flag: false,
            locked_handle_raw: u32::MAX,
            boss_slots: 1,
            tag_slots: 0,
            local_player: Some(polled(0x1000_0001, "我", Some(120), None)),
            target: None,
            ..Default::default()
        });
        let unlocked_after = meter.build_hud_snapshot(6_100);
        assert!(unlocked_after.visible);
        assert!(unlocked_after.in_combat);
        assert_eq!(unlocked_after.player_damage, 5_000);
        assert!(unlocked_after.target.is_none());

        // Clear combat -> stays visible for 10s as post-combat summary
        meter.on_room_clear(&room_ctx(2, 71, 3, 1));
        assert!(meter.on_tick(&tick_ctx(6_000, 1, 0, 1000)).is_none());
        let _ = meter.on_tick(&tick_ctx(6_200, 1, 0, 1000)).expect("flushes");
        meter.apply_world_poll(LiveWorldPoll::default());

        let post = meter.build_hud_snapshot(12_000);
        assert!(post.visible);
        assert!(!post.in_combat);
        assert_eq!(post.player_count, 1);
        assert_eq!(post.player_damage, 5_000);

        let expired = meter.build_hud_snapshot(16_300);
        assert!(!expired.visible);
    }

    #[test]
    fn coop_per_player_damage_attribution_host_and_guest() {
        let sample = |selector, hp, last_hit_by, fallback_attacker| EnemySample {
            selector,
            hp,
            last_hit_by,
            fallback_attacker,
        };

        // Case A: Host / 3-player Seamless Co-op where damage::after_hp fires for ALL hits first,
        // then last_hit_by poll reconciles teammate damage cleanly without double-counting into 骨灰/异常
        let mut host = MeterState::default();
        host.on_room_enter(&room_ctx(2, 50, 3, 0));
        host.on_tick(&tick_ctx(1_000, 1, 1, 1000));

        // Initial snapshot of boss HP before hits
        host.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            local_player: Some(polled(0x1111, "小调香", Some(128), None)),
            teammates: vec![
                polled(0x2222, "死瞳队友", Some(150), Some(38)),
                polled(0x3333, "赌徒队友", Some(142), Some(96)),
            ],
            enemy_samples: vec![sample(0x9001, 30_000, u32::MAX, None)],
            ..Default::default()
        });

        // Local hit via damage::after_hp
        host.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 1,
            damage: 6_000,
            hp_before: 30_000,
        });
        // Poll sees boss HP drop by 6,000 attributed to local player -> must NOT double-count!
        host.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            local_player: Some(polled(0x1111, "小调香", Some(128), None)),
            teammates: vec![
                polled(0x2222, "死瞳队友", Some(150), Some(38)),
                polled(0x3333, "赌徒队友", Some(142), Some(96)),
            ],
            enemy_samples: vec![sample(0x9001, 24_000, 0x1111, None)],
            ..Default::default()
        });

        // Host damage::after_hp fires for teammate 0x2222's 10,000 hit with attacker_is_player = 0
        host.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 0,
            damage: 10_000,
            hp_before: 24_000,
        });
        // 50ms poll sees boss HP drop by 10,000 with last_hit_by = 0x2222 -> credits 0x2222 & reconciles other_enemy_damage back to 0!
        host.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            local_player: Some(polled(0x1111, "小调香", Some(128), None)),
            teammates: vec![
                polled(0x2222, "死瞳队友", Some(150), Some(38)),
                polled(0x3333, "赌徒队友", Some(142), Some(96)),
            ],
            enemy_samples: vec![sample(0x9001, 14_000, 0x2222, None)],
            ..Default::default()
        });

        // Teammate 0x3333 lands a 4,000 hit (same Host sequence)
        host.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 0,
            damage: 4_000,
            hp_before: 14_000,
        });
        host.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            local_player: Some(polled(0x1111, "小调香", Some(128), None)),
            teammates: vec![
                polled(0x2222, "死瞳队友", Some(150), Some(38)),
                polled(0x3333, "赌徒队友", Some(142), Some(96)),
            ],
            enemy_samples: vec![sample(0x9001, 10_000, 0x3333, None)],
            ..Default::default()
        });

        let hud = host.build_hud_snapshot(11_000);
        assert_eq!(hud.player_count, 3);
        assert_eq!(hud.other_enemy_damage, 0);
        assert_eq!(hud.total_enemy_damage, 20_000);
        assert_eq!(hud.dps, 2_000);
        assert_eq!(hud.party_rows.len(), 3);
        assert_eq!(hud.party_rows[0].name, "死瞳队友");
        assert_eq!(hud.party_rows[0].level, Some(150));
        assert_eq!(hud.party_rows[0].ping_ms, Some(38));
        assert_eq!(hud.party_rows[0].damage, 10_000);
        assert_eq!(hud.party_rows[0].share_pct, 50);
        assert_eq!(hud.party_rows[1].name, "小调香");
        assert_eq!(hud.party_rows[1].level, Some(128));
        assert_eq!(hud.party_rows[1].ping_ms, None);
        assert_eq!(hud.party_rows[1].damage, 6_000);
        assert_eq!(hud.party_rows[1].share_pct, 30);
        assert_eq!(hud.party_rows[2].name, "赌徒队友");
        assert_eq!(hud.party_rows[2].level, Some(142));
        assert_eq!(hud.party_rows[2].ping_ms, Some(96));
        assert_eq!(hud.party_rows[2].damage, 4_000);
        assert_eq!(hud.party_rows[2].share_pct, 20);

        // Case B: 2-player Guest where Host syncs HP without last_hit_by (u32::MAX):
        // proximity/bullet fallback credits teammate, while truly unattributed DoT goes to 骨灰/异常 (not teammate)
        let mut guest2 = MeterState::default();
        guest2.on_room_enter(&room_ctx(1, 3, 1, 0));
        guest2.on_tick(&tick_ctx(1_000, 1, 1, 1000));
        guest2.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            local_player: Some(polled(0x1111, "客机", Some(100), None)),
            teammates: vec![polled(0x2222, "房主", Some(115), Some(45))],
            enemy_samples: vec![sample(0x8001, 5_000, u32::MAX, None)],
            ..Default::default()
        });
        guest2.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 1,
            damage: 1_500,
            hp_before: 5_000,
        });
        guest2.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            local_player: Some(polled(0x1111, "客机", Some(100), None)),
            teammates: vec![polled(0x2222, "房主", Some(115), Some(45))],
            enemy_samples: vec![sample(0x8001, 3_000, u32::MAX, Some(0x2222))],
            ..Default::default()
        });
        // Unattributed status/bleed tick with fallback_attacker = None must NOT be falsely credited to teammate
        guest2.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            local_player: Some(polled(0x1111, "客机", Some(100), None)),
            teammates: vec![polled(0x2222, "房主", Some(115), Some(45))],
            enemy_samples: vec![sample(0x8001, 2_200, u32::MAX, None)],
            ..Default::default()
        });

        let ghud2 = guest2.build_hud_snapshot(6_000);
        assert_eq!(ghud2.other_enemy_damage, 800);
        assert_eq!(ghud2.total_enemy_damage, 2_800);
        assert_eq!(ghud2.party_rows.len(), 3);
        assert_eq!(ghud2.party_rows[0].name, "客机");
        assert_eq!(ghud2.party_rows[0].damage, 1_500);
        assert_eq!(ghud2.party_rows[1].name, "骨灰/异常");
        assert_eq!(ghud2.party_rows[1].damage, 800);
        assert_eq!(ghud2.party_rows[2].name, "房主");
        assert_eq!(ghud2.party_rows[2].damage, 500);

        // Case C: 3-player Guest where last_hit_by is u32::MAX and fallback_attacker resolves 0x3333
        let mut guest3 = MeterState::default();
        guest3.on_room_enter(&room_ctx(2, 12, 3, 0));
        guest3.on_tick(&tick_ctx(1_000, 1, 1, 1000));
        guest3.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            local_player: Some(polled(0x1111, "客机", Some(100), None)),
            teammates: vec![
                polled(0x2222, "房主", Some(115), Some(45)),
                polled(0x3333, "法师队友", Some(130), Some(140)),
            ],
            enemy_samples: vec![sample(0x9002, 12_000, u32::MAX, None)],
            ..Default::default()
        });
        guest3.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 0,
            damage: 2_500,
            hp_before: 12_000,
        });
        guest3.apply_world_poll(LiveWorldPoll {
            world_ok: true,
            fe_ok: true,
            local_player: Some(polled(0x1111, "客机", Some(100), None)),
            teammates: vec![
                polled(0x2222, "房主", Some(115), Some(45)),
                polled(0x3333, "法师队友", Some(130), Some(140)),
            ],
            enemy_samples: vec![sample(0x9002, 9_500, u32::MAX, Some(0x3333))],
            ..Default::default()
        });

        let ghud3 = guest3.build_hud_snapshot(6_000);
        assert_eq!(ghud3.other_enemy_damage, 0);
        assert_eq!(ghud3.total_enemy_damage, 2_500);
        assert_eq!(ghud3.party_rows[0].name, "法师队友");
        assert_eq!(ghud3.party_rows[0].damage, 2_500);

        // Clearing room immediately hides cached_target while preserving post-combat summary
        guest3.on_room_clear(&room_ctx(2, 12, 3, 1));
        assert!(guest3.cached_target.is_none());
    }

    #[test]
    fn infer_guest_attacker_prefers_bullet_then_nearest_melee_teammate() {
        let enemy = [10.0, 0.0, 10.0];
        let local = [14.0, 0.0, 10.0];
        let mates = vec![(0x2222, [20.0, 0.0, 10.0]), (0x3333, [11.0, 0.0, 10.0])];
        let summons = vec![[18.0, 0.0, 10.0]];

        // Teammate bullet within 6m wins over melee proximity
        let mate_bullet = [([12.0, 0.0, 10.0], 0x2222)];
        assert_eq!(
            infer_guest_attacker(enemy, 0x1111, local, &mates, &summons, &mate_bullet),
            Some(0x2222)
        );
        // Local player bullet within 6m prevents mis-crediting a teammate
        let local_bullet = [([10.5, 0.0, 10.0], 0x1111)];
        assert_eq!(
            infer_guest_attacker(enemy, 0x1111, local, &mates, &summons, &local_bullet),
            None
        );
        // Without bullets, nearest melee teammate closer than local & summons within 8m wins
        assert_eq!(
            infer_guest_attacker(enemy, 0x1111, local, &mates, &summons, &[]),
            Some(0x3333)
        );
    }

    #[test]
    fn thousands_and_duration_formatting() {
        assert_eq!(format_thousands(0), "0");
        assert_eq!(format_thousands(999), "999");
        assert_eq!(format_thousands(1_000), "1,000");
        assert_eq!(format_thousands(18_420), "18,420");
        assert_eq!(format_thousands(1_234_567), "1,234,567");

        assert_eq!(format_duration(8_200), "8.2s");
        assert_eq!(format_duration(59_999), "60.0s");
        assert_eq!(format_duration(60_000), "1m00.0s");
        assert_eq!(format_duration(78_400), "1m18.4s");
    }

    #[test]
    fn resist_module_container_offset_is_exact() {
        assert_eq!(offset_of!(ChrInsModuleContainer, time_act) + 8, 0x20);
        assert_eq!(offset_of!(ChrInsModuleContainer, behavior) - 8, 0x20);
        assert_eq!(RESIST_SLOT_OFFSET, 0x20);
    }

    #[test]
    fn poise_and_status_gauges_only_show_accumulated_and_proc_flash() {
        // CSChrResistModule order: [0=毒, 1=腐败, 2=出血, 3=咒死, 4=冻伤, 5=催眠, 6=发狂]
        let rem = [400, 210, 120, 999, 100, 999, 180];
        let max = [400, 310, 320, 999, 500, 999, 300];
        let profile = EnemyResistProfile {
            hp: 10_000,
            max_hp: 15_000,
            poise_cur: 42.36,
            poise_max: 80.0,
            poise_recover: 4.18,
            poise_broken: false,
            status_resists: [
                (320, false),
                (500, false),
                (310, false),
                (400, false),
                (999, false),
            ],
            live_resists: Some((rem, max)),
        };

        let mut prev_b = [0; 7];
        let mut prev_m = [0; 7];
        let mut procs = [0; 7];
        let mut flash = [0; 7];

        let hud = build_target_hud_info(true, &profile, &mut prev_b, &mut prev_m, &mut procs, &mut flash, 1_000);
        assert_eq!(hud.poise_cur_tenths, 424);
        assert_eq!(hud.poise_max_tenths, 800);
        assert_eq!(hud.poise_recover_tenths, 42);
        assert!(!hud.poise_broken);

        // STRICT: idle 中毒 (0/400), 催眠 (999), 咒死 (0 buildup) are ALL excluded!
        let labels: Vec<(&str, i32, i32, u8)> = hud
            .status_gauges
            .iter()
            .map(|g| (g.label.as_str(), g.buildup, g.max, g.procs))
            .collect();
        assert_eq!(
            labels,
            vec![
                ("冻伤", 400, 500, 0),
                ("出血", 200, 320, 0),
                ("发狂", 120, 300, 0),
                ("腐败", 100, 310, 0),
            ]
        );

        // Bleed procs: rem resets to max (320 -> 500 higher resistance) -> 1.2s flash shows 出血×1
        let proc_profile = EnemyResistProfile {
            live_resists: Some(([400, 210, 500, 999, 100, 999, 180], [400, 310, 500, 999, 500, 999, 300])),
            ..profile.clone()
        };
        let hud2 = build_target_hud_info(true, &proc_profile, &mut prev_b, &mut prev_m, &mut procs, &mut flash, 1_500);
        let bleed2 = hud2.status_gauges.iter().find(|g| g.label == "出血").expect("proc flash");
        assert_eq!(bleed2.procs, 1);
        assert!(bleed2.just_procced);

        // After 1.2s flash expires and bleed buildup is still 0 -> bleed bar disappears cleanly!
        let hud3 = build_target_hud_info(true, &proc_profile, &mut prev_b, &mut prev_m, &mut procs, &mut flash, 3_000);
        assert!(!hud3.status_gauges.iter().any(|g| g.label == "出血"));

        let broken_profile = EnemyResistProfile {
            poise_cur: 0.0,
            poise_max: 80.0,
            poise_recover: 0.0,
            poise_broken: true,
            ..profile
        };
        let broken_hud = build_target_hud_info(true, &broken_profile, &mut prev_b, &mut prev_m, &mut procs, &mut flash, 3_100);
        assert!(broken_hud.poise_broken);
        assert_eq!(broken_hud.poise_cur_tenths, 0);
    }

    #[test]
    fn event_or_resume_combat_starts_on_tick_and_clock_waits_for_first_hit() {
        let mut meter = MeterState::default();
        meter.on_run_start();

        // Resumed / event room without on_room_enter: in_combat=1 creates fallback session on_tick
        assert!(meter.on_tick(&tick_ctx(1_000, 1, 1, 1000)).is_none());
        assert!(meter.active.is_some());

        // 10s of buffing / walking before first hit: clock stays at 00:00.0
        assert!(meter.on_tick(&tick_ctx(11_000, 1, 1, 1000)).is_none());
        let pre_hit = meter.build_hud_snapshot(11_000);
        assert_eq!(pre_hit.duration_ms, 0);
        assert_eq!(pre_hit.dps, 0);

        // First hit + player taken damage
        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 1,
            damage: 5_000,
            hp_before: 10_000,
        });
        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 1,
            attacker_is_player: 0,
            damage: 320,
            hp_before: 1000,
        });

        let mid = meter.build_hud_snapshot(16_080);
        assert_eq!(mid.duration_ms, 5_000);
        assert_eq!(mid.player_damage, 5_000);
        assert_eq!(mid.run_player_damage, 5_000);
        assert_eq!(mid.taken_damage, 320);

        // Event fight clears (on_room_clear + grace tick): flushes cleanly and accumulates run_player_damage
        meter.on_room_clear(&room_ctx(1, 5, 0, 1));
        assert!(meter.on_tick(&tick_ctx(16_000, 1, 0, 680)).is_none());
        let report = meter
            .on_tick(&tick_ctx(16_120, 1, 0, 680))
            .expect("fallback fight should flush after grace window");
        assert!(report.banner.contains("第1幕·战斗 #1"));
        assert!(report.banner.contains("秒伤 1,000"));

        // Second fight accumulates onto run_player_damage
        meter.on_room_enter(&room_ctx(1, 6, 2, 0));
        meter.on_tick(&tick_ctx(20_000, 1, 1, 680));
        meter.on_damage_hit(&TowerHitContext {
            target_is_player: 0,
            attacker_is_player: 1,
            damage: 2_500,
            hp_before: 2_500,
        });
        let second = meter.build_hud_snapshot(21_000);
        assert_eq!(second.player_damage, 2_500);
        assert_eq!(second.run_player_damage, 7_500);
    }

    #[test]
    fn coop_mvp_plan_a_scoring_titles_and_sub_awards() {
        let make_player = |sel, name: &str, is_local, damage, taken_damage, deaths| PlayerCombatStats {
            selector: sel,
            name: name.into(),
            archetype: Some(0),
            is_local,
            level: Some(150),
            ping_ms: (!is_local).then_some(40),
            color_idx: if is_local { 0 } else { 1 },
            damage,
            hits: 10,
            max_hit: damage,
            taken_damage,
            deaths,
            last_hp: Some(1000),
            last_max_hp: Some(1000),
            was_dead: false,
        };

        // Single-player never gets MVP
        let mut solo = CombatSession::new(1, 1, 3, 1, Some(1000), None, &[]);
        solo.cleared = true;
        solo.players = vec![make_player(1, "我", true, 10_000, 0, 0)];
        assert!(solo.compute_mvp().is_none());

        // Defeat never gets MVP
        let mut defeat = CombatSession::new(2, 1, 3, 1, Some(1000), None, &[]);
        defeat.cleared = false;
        defeat.players = vec![
            make_player(1, "我", true, 6_000, 500, 0),
            make_player(2, "队友", false, 4_000, 1_500, 0),
        ];
        assert!(defeat.compute_mvp().is_none());

        // 1. 无伤处刑 + 铜墙铁壁
        let mut s1 = CombatSession::new(3, 2, 3, 1, Some(1000), None, &[]);
        s1.cleared = true;
        s1.players = vec![
            make_player(1, "小调香", true, 12_000, 0, 0),
            make_player(2, "赌徒队友", false, 8_000, 4_820, 0),
        ];
        let (sel1, mvp1) = s1.compute_mvp().expect("mvp1");
        assert_eq!(sel1, 1);
        assert_eq!(mvp1.title, "无伤处刑");
        assert_eq!(mvp1.summary, "输出60% · 0倒");
        assert_eq!(mvp1.sub_award.as_deref(), Some("铜墙铁壁 · 赌徒队友 (4,820)"));

        // 2. 绝对核心 + 地板王 (takes priority over 铜墙铁壁/无伤大神)
        let mut s2 = CombatSession::new(4, 2, 3, 1, Some(1000), None, &[]);
        s2.cleared = true;
        s2.players = vec![
            make_player(1, "我", true, 20_000, 1_000, 0),
            make_player(2, "倒地王", false, 5_000, 3_000, 3),
            make_player(3, "无伤哥", false, 5_000, 0, 0),
        ];
        let (_, mvp2) = s2.compute_mvp().expect("mvp2");
        assert_eq!(mvp2.title, "绝对核心");
        assert_eq!(mvp2.sub_award.as_deref(), Some("地板王 · 倒地王 (3倒)"));

        // 3. 铁壁战神 (tank wins MVP over glass cannon with slightly less dmg/more deaths)
        let mut s3 = CombatSession::new(5, 2, 3, 1, Some(1000), None, &[]);
        s3.cleared = true;
        s3.players = vec![
            make_player(1, "坦克", true, 4_500, 5_000, 0), // 33.75 + 12.5 + 5 = 51.25
            make_player(2, "输出", false, 5_500, 1_000, 1), // 41.25 + 2.5 + 0 - 12 = 31.75
        ];
        let (_, mvp3) = s3.compute_mvp().expect("mvp3");
        assert_eq!(mvp3.name, "坦克");
        assert_eq!(mvp3.title, "铁壁战神");
        assert_eq!(mvp3.summary, "承伤 5,000 · 0倒");

        // 4. 本场最佳 (3-way close split) + 无伤大神
        let mut s4 = CombatSession::new(6, 2, 3, 1, Some(1000), None, &[]);
        s4.cleared = true;
        s4.players = vec![
            make_player(1, "一号", true, 3_600, 500, 0),
            make_player(2, "二号", false, 3_200, 4_000, 1),
            make_player(3, "三号", false, 3_200, 0, 0),
        ];
        let (_, mvp4) = s4.compute_mvp().expect("mvp4");
        assert_eq!(mvp4.name, "三号"); // 24 + 0 + 10 = 34 vs 一号 27 + 1.67 + 5 = 33.67
        assert_eq!(mvp4.title, "本场最佳");
        assert_eq!(mvp4.sub_award.as_deref(), Some("铜墙铁壁 · 二号 (4,000)"));
    }

    #[test]
    fn teammate_taken_damage_and_death_rising_edge_track_cleanly() {
        let mut s = CombatSession::new(1, 1, 1, 1, Some(1000), None, &[]);
        let local = PolledPlayer {
            selector: 1,
            name: "我".into(),
            archetype: Some(0),
            level: Some(100),
            ping_ms: None,
            hp: Some(1000),
            max_hp: Some(1000),
            is_dead: false,
        };
        let mate_alive = |hp, max_hp, is_dead| PolledPlayer {
            selector: 2,
            name: "队友".into(),
            archetype: Some(6),
            level: Some(100),
            ping_ms: Some(30),
            hp: Some(hp),
            max_hp: Some(max_hp),
            is_dead,
        };
        s.sync_players(Some(&local), &[mate_alive(1200, 1200, false)]);
        // Unequip HP talisman: max_hp 1200->1000 and hp 1200->1000 -> NOT taken damage!
        s.sync_players(Some(&local), &[mate_alive(1000, 1000, false)]);
        s.sync_players(Some(&local), &[mate_alive(600, 1000, false)]); // -400
        s.sync_players(Some(&local), &[mate_alive(900, 1000, false)]); // healed +300 -> ignored
        s.sync_players(Some(&local), &[mate_alive(0, 1000, true)]); // -900, death #1
        s.sync_players(Some(&local), &[mate_alive(0, 1000, true)]); // still dead -> NOT counted again
        s.sync_players(Some(&local), &[mate_alive(1000, 1000, false)]); // revived
        s.sync_players(Some(&local), &[mate_alive(0, 1000, true)]); // -1000, death #2

        let mate = s.players.iter().find(|p| p.selector == 2).unwrap();
        assert_eq!(mate.taken_damage, 2_300);
        assert_eq!(mate.deaths, 2);
    }

    #[test]
    fn reconnected_teammate_merges_and_persisted_run_total_parses_cleanly() {
        let mut s = CombatSession::new(1, 1, 3, 1, Some(1000), None, &[]);
        let local = polled(1, "我", Some(120), None);
        let mate_v1 = PolledPlayer {
            selector: 0x2001,
            name: "老王".into(),
            archetype: Some(8),
            level: Some(150),
            ping_ms: Some(35),
            hp: Some(1500),
            max_hp: Some(1500),
            is_dead: false,
        };
        s.sync_players(Some(&local), &[mate_v1]);
        s.credit_teammate(0x2001, 8_000);

        // Teammate disconnects and reconnects with a new selector 0x2099 and lower HP
        let mate_v2 = PolledPlayer {
            selector: 0x2099,
            name: "老王".into(),
            archetype: Some(8),
            level: Some(150),
            ping_ms: Some(42),
            hp: Some(900),
            max_hp: Some(1500),
            is_dead: false,
        };
        s.sync_players(Some(&local), &[mate_v2]);

        let non_local: Vec<_> = s.players.iter().filter(|p| !p.is_local).collect();
        assert_eq!(non_local.len(), 1);
        assert_eq!(non_local[0].selector, 0x2099);
        assert_eq!(non_local[0].damage, 8_000);
        assert_eq!(non_local[0].taken_damage, 0); // baseline reset on reconnect

        assert_eq!(parse_persisted_run_total("998877:45200", 998877), Some(45_200));
        assert_eq!(parse_persisted_run_total("998877:45200", 111111), None);
        assert_eq!(parse_persisted_run_total("0:100", 0), None);
        assert_eq!(parse_persisted_run_total("bad", 42), None);
    }
}
