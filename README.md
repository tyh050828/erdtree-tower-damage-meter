# 弱点侦测 & 伤害统计

<img width="258" height="169" alt="PixPin_2026-12-12_17-30-17" src="https://github.com/user-attachments/assets/91a268a8-e6a1-494f-8c1d-cbaa54b79228" />

> **当前版本（v1.7.0）**：单人/无缝联机实时伤害排行浮窗、DPS 迷你折线图与近 5s 爆发/峰值 DPS、闪避与异常触发计数、预计击杀时间（TTK）、阶段弱点变更提示、本局战报剪贴板导出、画刷缓存与零重绘开销优化，以及热键与 `combat_damage_meter.toml` 配置持久化。  
> **适配版本**：黄金树爬塔 `2.6.1 正式版 (v146)` / 兼容 `2.6.0 (v145)` 与 `v142`（全职业含死瞳与自定义职业）｜艾尔登法环本体 `2.6.x / 2.7.0 / 2.7.1 / 2.7.2.0`。

基于 tamikip 的黄金树爬塔（Erdtree Tower）：https://github.com/tamikip/erdtree-tower

适用 **黄金树爬塔 2.6.0+（Plugin SDK v1）** 的纯客户端创意工坊扩展模组（`scope: "client"` / `TOWER_SCOPE_CLIENT_ONLY`）：**不参与联机校验**，可单方面安装并与原版或其他队友正常联机。

## 功能说明

### 1. 右上角黄金树风格实时 HUD 浮窗
在原版右上角「本局用时 / 本场用时」计时卡正下方渲染一张暗黑黑曜石与古铜金风格的轻量实时统计面板（鼠标完全穿透，零 DX12 Hook 冲突）：

- **单人 & 无缝联机分人伤害排行**：
  - **单人模式**：实时显示本场总伤害、首击起算的实时秒伤（DPS）、最高单次伤害、命中次数、战斗耗时，以及本局累计总伤害与本场承伤；
  - **无缝联机（Seamless Co-op）模式**：自动识别同场联机队友，按每位玩家单独统计独立伤害、秒伤与伤害占比（`xx%`），实时显示每位玩家的**实时人物等级（`Lv.`）**与队友**实时网络延迟（`ms`，分级着色）**，以占比进度条展示队伍输出排行榜（房主直接按 `last_hit_by` 精确核销、无重复记账；客机结合 `CSBulletManager` 弹体归属与近战距离估算，未知异常掉血归入「骨灰/异常」不误记给队友）；同时兜底支持事件房战斗与退游续玩战斗。
  - **战后结算 MVP（仅联机胜利显示）**：综合输出、承伤与存活（`75 / 15 / +10 / -12`）自动评选本场 MVP（`无伤处刑` / `绝对核心` / `铁壁战神` / `本场最佳`）及最多 1 条队友副称号（`地板王` / `无伤大神` / `铜墙铁壁`），展示在清房后 10 秒结算框与顶部横幅中；单人模式保持简洁不显示。
- **锁定目标弱点、韧性条与异常量表面板**（严格仅在锁定敌人时展开，零版本硬编码 RVA 依赖，兼容艾尔登法环 2.6.x / 2.7.2.0 等版本）：
  - 直接从当前游戏内存中的 `NpcParam`、`SuperArmor`、`CSChrResistModule` 与生效 `SpEffect` 实时读取数据，原版、DLC 与黑环/ERTE/花眼等自定义 Mod Boss 全部自动识别；
  - 显示 Boss 名称（本地化中文）、实时血条与 HP、**韧性条（含失衡状态与恢复倒计时）**、**属性弱点 / 最佳输出属性**、**高抗属性（≥35% 减伤）** 与 **异常耐性 / 免疫状态及实时积蓄进度条**；
  - 缓存 DirectWrite 字体对象并对齐 `0.1s` 计时刷新以降低重绘开销；战斗结束后面板保留 10 秒最终战绩总结后自动隐藏。

### 2. 快捷键与本地配置
- `F8`：显示 / 隐藏浮窗
- `F9`：切换完整模式 / 紧凑模式
- `F10`：开启 / 关闭锁敌弱点与韧性面板
- `Ctrl + Shift + C`：一键复制当前/本局战报到剪贴板（含每场历史摘要）
- 自动在插件目录生成/读取 `combat_damage_meter.toml`，支持自定义 `offset_x`、`offset_y`、`scale`、`opacity`、`compact`、`show_target`、`show_sparkline`。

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
