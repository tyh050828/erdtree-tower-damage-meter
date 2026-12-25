# 弱点侦测 & 伤害统计

<img width="258" height="169" alt="PixPin_2026-12-12_17-30-17" src="https://github.com/user-attachments/assets/91a268a8-e6a1-494f-8c1d-cbaa54b79228" />

> **当前版本（v2.4.0）**：移除 DPS 面板职业头像改为更清爽紧凑的全宽行布局；设置浮层新增 **量表位置切换（`锁敌旁` / `右上角`）**，可随时将削韧与异常条放回旧版右上角 DPS 面板正下方；保留三套半透明 UI（`法环原版 / 黑金 / 经典`）、菜单内拖拽、143Hz 丝滑跟随、掉韧残影白条、DPS 曲线/TTK 与 TOML 热重载。  
> **适配版本**：黄金树爬塔 `v152 (3.0.0)` / 兼容 `v151` / `v149` / `2.6.1 (v146)` / `2.6.0 (v145)` / `v142`（全 8 职业含死瞳、愚者与自定义职业）｜艾尔登法环本体 `2.6.x / 2.7.0 / 2.7.1 / 2.7.2.0`。

基于 tamikip 的黄金树爬塔（Erdtree Tower）：https://github.com/tamikip/erdtree-tower

适用 **黄金树爬塔 2.6.0+（Plugin SDK v1）** 的纯客户端创意工坊扩展模组（`scope: "client"` / `TOWER_SCOPE_CLIENT_ONLY`）：**不参与联机校验**，可单方面安装并与原版或其他队友正常联机。

## 界面预览（v2.4.0）

| 法环原版（默认，全宽无头像） | 黑金风格（全宽无头像） |
| :---: | :---: |
| ![法环原版 DPS 面板](docs/previews/vanilla.png) | ![黑金 DPS 面板](docs/previews/gilded.png) |
| ![法环原版右上角停靠量表](docs/previews/docked_vanilla.png) | ![黑金右上角停靠量表](docs/previews/docked_gilded.png) |

| 齿轮设置浮层（风格 / 量表位置 / 开关 / 缩放 / 透明） | 锁敌旁裸浮动量表（含掉韧残影白条与可选免疫提示） |
| :---: | :---: |
| ![界面设置浮层](docs/previews/settings.png) | ![锁敌旁削韧与异常条](docs/previews/status_trail.png) |

## 功能说明

### 1. 右上角黄金树风格实时 HUD 浮窗
在原版右上角「本局用时 / 本场用时」计时卡正下方渲染一张暗黑黑曜石与古铜金风格的轻量实时统计面板（鼠标完全穿透，零 DX12 Hook 冲突）：

- **单人 & 无缝联机分人伤害排行**：
  - **单人模式**：实时显示本场总伤害、首击起算的实时秒伤（DPS）、最高单次伤害、命中次数、战斗耗时，以及本局累计总伤害与本场承伤；
  - **无缝联机（Seamless Co-op）模式**：自动识别同场联机队友，按每位玩家单独统计独立伤害、秒伤与伤害占比（`xx%`），实时显示每位玩家的**实时人物等级（`Lv.`）**与队友**实时网络延迟（`ms`，分级着色）**，以占比进度条展示队伍输出排行榜（房主直接按 `last_hit_by` 精确核销、无重复记账；客机结合 `CSBulletManager` 弹体归属与近战距离估算，未知异常掉血归入「骨灰/异常」不误记给队友）；同时兜底支持事件房战斗与退游续玩战斗。
  - **战后结算 MVP（仅联机胜利显示）**：综合输出、承伤与存活（`75 / 15 / +10 / -12`）自动评选本场 MVP（`无伤处刑` / `绝对核心` / `铁壁战神` / `本场最佳`）及最多 1 条队友副称号（`地板王` / `无伤大神` / `铜墙铁壁`），展示在清房后 10 秒结算框与顶部横幅中；单人模式保持简洁不显示。
- **锁敌旁无 UI 裸浮动削韧/异常积蓄条**（独立窗口、高精度定时器 + 帧间插值丝滑跟随锁定敌人）：
  - **无底板、无边框、无标题、无空条**：BOSS 累计了什么异常属性（出血 / 冻伤 / 腐败 / 中毒 / 催眠 / 发狂 / 咒死），就只显示对应的积蓄条，并附带 `×N` 触发次数与 1.2s 触发闪回提示；
  - 靠近屏幕右边缘或与 DPS 面板重叠时自动翻转到目标左侧，零遮挡；
  - 衬线字体直接读取当前爬塔目录 `scene-assets/fonts/`（缺失时自动优雅回退到系统字体）。

### 2. 快捷键与本地配置
- `F8`：显示 / 隐藏全部浮窗
- `F9`：切换 DPS 统计面板完整模式 / 紧凑模式
- `F10`：开启 / 关闭锁敌旁削韧与异常条
- `F11`：快速循环切换 UI 风格（`法环原版` / `黑金头像` / `经典`）
- 打开鼠标菜单（如 `Esc`）点击面板右上角**齿轮图标**：弹出完整设置浮层，可切换 UI 风格（`原版 / 黑金 / 经典`）与**量表位置（`锁敌旁 / 右上角`）**、开关各模块、调整缩放/透明度、重置位置、复制战报，并在设置浮层开启期间**按住主面板直接拖拽位置**
- `Ctrl + Shift + C`：一键复制当前/本局战报到剪贴板（含每场历史摘要）
- 自动在插件目录生成/读取 `combat_damage_meter.toml`（修改后约 1 秒内**自动热重载**，无需重启游戏），支持 `ui_style`、`gauge_pos`（`target` / `panel`）、`offset_x`、`offset_y`、`status_offset_x`、`status_offset_y`、`scale`、`opacity`、`compact`、`show_target`、`show_poise_bar`、`show_status_bars`、`show_immunity_hint`、`show_sparkline`、`show_ttk`。

### 3. 顶部横幅与日志备份记录
- 每场清房或中途战败时仍保留游戏内顶部横幅汇总与 `PLUGIN[community.combat_damage]` 详细日志。

## 本地安装测试

- **通过启动器创意工坊安装**：会自动下载并注册启用。
- **手动本地测试**：将编译好的 `combat_damage_meter.dll` 放入游戏爬塔目录下的 `plugins/`，并在 `plugins/natives.toml` 中注册（或在启动器「设置 -> 插件管理」中启用）：

```text
ELDEN RING/MOD/<你的爬塔目录>/plugins/combat_damage_meter.dll
```

在 `plugins/natives.toml` 中追加：

```toml
[[natives]]
id = 'combat_damage_meter'
path = 'plugins/combat_damage_meter.dll'
enabled = true
```

> 浮窗模式需在游戏画面设置中使用 **无边框窗口 / 窗口模式**（绝大多数爬塔默认无边框窗口）。独占全屏下 Topmost 透明浮窗无法盖过游戏帧，但清房/战败顶部横幅仍可正常显示。

## 本地构建与测试

```bash
cargo test --target x86_64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

编译产物位于 `target/x86_64-pc-windows-msvc/release/combat_damage_meter.dll`。

## 上架启动器创意工坊（3 步）

1. 在 GitHub 创建一个**公开仓库**，上传本目录所有文件（上传前可按需修改 `erdtree-tower-mod.json` 与 `src/lib.rs` 中的 `id` 与 `author`）。
2. 在 GitHub 仓库主页右侧 **About -> Topics** 中添加标签：`erdtree-tower-mod`。
3. 推送版本 tag（例如 `v1.3.2`），GitHub Actions 会自动编译测试并发布包含 `combat_damage_meter.dll` 的 Release，随后启动器「创意工坊 -> 纯客户端」会自动抓取展示：

```bash
git tag v1.3.2
git push origin v1.3.2
```

## 协议

代码部分以 GPL-3.0-or-later 发布。
