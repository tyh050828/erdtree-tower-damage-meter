#ifndef ERDTREE_TOWER_API_V1_H
#define ERDTREE_TOWER_API_V1_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define TOWER_PLUGIN_API_VERSION 1u

#define TOWER_OK 0
#define TOWER_ERR_INVALID_ARG (-1)
#define TOWER_ERR_UNKNOWN_MOD (-2)
#define TOWER_ERR_DUPLICATE (-3)
#define TOWER_ERR_VALIDATION (-4)
#define TOWER_ERR_LOCK (-5)
#define TOWER_ERR_NOT_FOUND (-6)
#define TOWER_ERR_BUFFER_TOO_SMALL (-7)

#define TOWER_SCOPE_CLIENT_ONLY 0u
#define TOWER_SCOPE_GAMEPLAY 1u

typedef struct TowerModDesc {
    const char *id;       /* lowercase a-z0-9._-, e.g. "author.my_mod" */
    const char *version;  /* e.g. "1.0.0" */
    const char *name;     /* display name (UTF-8) */
    const char *author;   /* author name (UTF-8) */
    uint32_t scope;       /* TOWER_SCOPE_CLIENT_ONLY or TOWER_SCOPE_GAMEPLAY */
} TowerModDesc;

typedef struct TowerEmberDef {
    const char *id;       /* "mod_id:ember_name" */
    const char *name;     /* display name (UTF-8) */
    const char *effect;   /* description (UTF-8) */
    uint8_t quality;      /* 2 = Epic, 3 = Legendary */
    uint8_t class_mask;   /* bitmask of Class::PLAYABLE, 0xFF = all classes */
    uint16_t weight;      /* 0 = plugin-granted only, >0 = reward pool weight */
} TowerEmberDef;

typedef struct TowerClassDef {
    const char *id;               /* "mod_id:class_name" */
    const char *name;             /* display name (UTF-8) */
    const char *role;             /* short role tagline */
    const char *passive_name;
    const char *passive_desc;
    uint8_t base_class_index;     /* 0=Vagabond,1=Hero,2=Samurai,3=Astrologer,4=Prophet,5=Confessor */
    uint32_t starting_talisman;   /* 0 = use base class default */
    const int32_t (*starting_items)[3]; /* [tagged_item_id, quantity, ash_of_war_or_-1] */
    uint32_t starting_item_count;
} TowerClassDef;

typedef struct TowerBossAffixDef {
    const char *id;               /* "mod_id:affix_name" */
    const char *title;            /* display title */
    const char *desc;
    uint16_t weight;
    float hp_rate;                /* 0.1 ..= 10.0 */
    float atk_rate;               /* 0.1 ..= 5.0 */
    float damage_cut_rate;        /* 0.05 ..= 2.0 */
} TowerBossAffixDef;

typedef struct TowerEventDef {
    const char *id;               /* "mod_id:event_name" */
    const char *title;
    const char *desc;
    uint16_t weight;
    uint8_t min_act;
} TowerEventDef;

typedef struct TowerShopItemDef {
    const char *id;               /* "mod_id:shop_item" */
    uint8_t item_kind;            /* 0=Weapon,1=Armor,2=Talisman,3=Goods,4=AshOfWar */
    int32_t item_id;
    int32_t price;
    int16_t quantity;
    uint16_t weight;
} TowerShopItemDef;

typedef struct TowerRunSnapshot {
    uint8_t active;
    uint8_t in_combat;
    uint8_t act;
    uint8_t base_class_index;
    uint32_t node_id;
    uint64_t seed;
    int32_t player_hp;
    int32_t player_max_hp;
    int32_t player_fp;
    int32_t player_max_fp;
} TowerRunSnapshot;

typedef struct TowerTickContext {
    TowerRunSnapshot snapshot;
    uint64_t uptime_ms;
} TowerTickContext;

typedef struct TowerRunContext {
    TowerRunSnapshot snapshot;
} TowerRunContext;

typedef struct TowerRoomContext {
    TowerRunSnapshot snapshot;
    uint8_t room_kind; /* 1=Monster,2=Elite,3=Boss,4=Shop,5=Camp,6=Chest,7=Event */
    uint8_t cleared;
    const char *custom_event_id; /* NULL for normal rooms, or "mod_id:event_name" on custom event trigger */
} TowerRoomContext;

typedef struct TowerHitContext {
    uint8_t target_is_player;
    uint8_t attacker_is_player;
    int32_t damage;
    int32_t hp_before;
} TowerHitContext;

typedef struct TowerHooksV1 {
    void (*on_tick)(const TowerTickContext *ctx);
    void (*on_run_start)(const TowerRunContext *ctx);
    void (*on_room_enter)(const TowerRoomContext *ctx);
    void (*on_room_clear)(const TowerRoomContext *ctx);
    void (*on_damage_hit)(const TowerHitContext *ctx);
    void (*on_player_dodge)(const TowerTickContext *ctx);
} TowerHooksV1;

typedef struct TowerPluginApiV1 {
    uint32_t api_version;
    uint32_t struct_size;
    int32_t (*register_mod)(const TowerModDesc *desc);
    void (*log_message)(int32_t mod_handle, const char *msg);
    int32_t (*register_ember)(int32_t mod_handle, const TowerEmberDef *def);
    int32_t (*register_class)(int32_t mod_handle, const TowerClassDef *def);
    int32_t (*register_boss_affix)(int32_t mod_handle, const TowerBossAffixDef *def);
    int32_t (*register_event)(int32_t mod_handle, const TowerEventDef *def);
    int32_t (*register_shop_item)(int32_t mod_handle, const TowerShopItemDef *def);
    int32_t (*register_hooks)(int32_t mod_handle, const TowerHooksV1 *hooks);
    int32_t (*give_item)(int32_t item_id, int32_t quantity, int32_t ash_of_war);
    int32_t (*apply_player_speffect)(int32_t speffect_id);
    int32_t (*remove_player_speffect)(int32_t speffect_id);
    int32_t (*show_notice)(const char *text, uint32_t duration_ms);
    int32_t (*has_custom_ember)(const char *ember_id);
    int32_t (*grant_custom_ember)(const char *ember_id);
    int32_t (*get_custom_state)(const char *key, char *buf, uint32_t buf_len);
    int32_t (*set_custom_state)(const char *key, const char *val);
    int32_t (*query_run_snapshot)(TowerRunSnapshot *out);
    int32_t (*register_fmg_text)(int32_t fmg_id, const char *text);
} TowerPluginApiV1;

/*
 * Plugin entry point (exported by your DLL inside `plugins/`):
 *   __declspec(dllexport) int32_t erdtree_tower_plugin_init(const TowerPluginApiV1 *api);
 *
 * Host also exports:
 *   uint32_t erdtree_tower_plugin_api_version(void);
 *   const TowerPluginApiV1 *erdtree_tower_plugin_api_v1(void);
 */

#ifdef __cplusplus
}
#endif

#endif /* ERDTREE_TOWER_API_V1_H */
