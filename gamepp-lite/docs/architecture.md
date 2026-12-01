# GamePP-Lite 架构设计文档

> 用 **Rust + egui** 实现一个"结构上与 GamePP 对得上、行为上可解释"的独立程序。
> 覆盖：**游戏识别**、**Windows 优化**（由 `gamepp-winopt` 合并）、**托盘常驻**（配置收进设置页）。
> 反向依据见 [`../../report/gamepp-four-features-reverse-report.md`](../../report/gamepp-four-features-reverse-report.md)。

---

## 1. 设计原则

1. **边界对齐，实现降级。** 逆向出来的是"Electron 外壳 + 原生执行体 + 注入模块"。本项目保留同样的边界
   （UI 线程 / 服务线程 / 原生层），但**不做注入**：需要进入游戏进程的能力（真实 FPS、IGO 覆盖层）显式缺席，
   界面与文档都标注来源，不伪造数据。
2. **零框架 FFI。** GamePP 自己直接调 Win32；本项目同样手写 `extern "system"`，只依赖
   `eframe`（窗口/绘制）与 `serde`（配置）。
3. **一份状态、多处只读。** 服务线程写 `Shared`，UI 每帧取快照；UI 不参与判定。
4. **破坏性动作必须显式。** 结束进程、停服务、清剪贴板默认全关，执行前必须先"预演"，并且要管理员权限。

---

## 2. 工程结构

```
gamepp-lite/
├── Cargo.toml                  eframe/egui 0.37 · shadcn-egui 0.8 · serde / serde_json
├── build.cmd                   构建脚本（自动前置 binutils，见 §10）
├── opt-data/                   优化模块的数据表
│   ├── game_patterns.txt       371 条游戏/启动器进程特征（原版 .data 转储）
│   └── kill_list.txt           48 条后台进程黑名单
├── docs/architecture.md        本文
└── src/
    ├── main.rs                 ① 单实例 → ② 托盘 → ③ 唤醒监听 → ④ 窗口
    ├── app.rs                  状态机、导航（3 页）、事件分发、优化调度
    ├── win/                    原生层（薄封装）
    │   ├── ffi.rs              Win32 声明 + 结构体
    │   ├── foreground.rs       前台窗口 → PID → 映像路径（识别入口，含优先级/图形运行时采样）
    │   ├── process.rs          进程路径 / 存活 / 优先级 / 模块枚举
    │   ├── single.rs           命名互斥体 + 命名事件（单实例与唤醒）
    │   ├── autostart.rs        Run 键读写（HKCU/HKLM 单份）+ 启动链提权策略
    │   ├── icon.rs             .ico 字节 → HICON
    │   ├── time.rs             epoch → 本地时间（FileTimeToLocalFileTime）
    │   └── msgbox.rs           MessageBoxW（单实例提示）
    ├── services/               服务层（每线程一个文件）
    │   ├── mod.rs              Shared / Config / Session / 日志
    │   ├── watcher.rs          识别状态机 + 进入/退出事件
    │   └── tray.rs             托盘消息窗口 + 图标 + 菜单 + 气泡
    ├── domain/                 领域模型
    │   ├── settings.rs         配置（JSON，含 OptPlan）
    │   ├── games.rs            游戏库（exe → 名称/标签，可编辑）
    │   └── protect.rs          受保护白名单（系统组件 / 系统目录 / 核心服务，见 §5.1）
    ├── opt/                    Windows 优化（自 gamepp-winopt 合并）
    │   ├── ffi.rs              优化模块专用 Win32 声明
    │   ├── plan.rs             OptPlan：可勾选清单 + 服务映射
    │   ├── exec.rs             run / restore 流程（保留原版动作顺序）
    │   ├── process.rs          进程枚举 / 特征匹配 / 终止
    │   ├── service.rs          SCM 停启服务
    │   ├── power.rs            电源方案（POWRPROF 动态加载）
    │   ├── state.rs            优化状态落盘（只重启自己停过的服务 / 重启自己结束的 Wallpaper Engine）
    │   └── elevate.rs          管理员检测 / runas 重启
    └── ui/                     三个入口
        ├── detect.rs           ① 游戏识别（含游戏库增删改）
        ├── winopt.rs           ② Windows 优化
        ├── settings.rs         ③ 设置（含托盘常驻配置）
        └── mod.rs              卡片 / 键值 / 胶囊 / 左对齐文本单元
```

约 6,500 行 Rust（图形版 6,327 + 命令行版 1,859，命令行版复用图形版的 protect.rs 与 opt-data）；
`unsafe` 仅出现在 `win/`、`opt/` 两个原生目录内。

---

## 3. 模块职责（与逆向结果对照）

| 本项目 | 逆向对应物 | 说明 |
|---|---|---|
| `win::foreground` | `GPPPlatform.exe` 的 `GetForegroundWindow hWnd=… processId=… process=…` | 轮询版；未接 `SetWinEventHook` |
| `win::process` | `processhelper`、`K32EnumProcessModules` | 取路径/存活/优先级/图形运行时 |
| `services::watcher` | `game listener`、`CGameWatcher` | Idle → Candidate → InGame，带防抖 |
| `domain::games` | `GamePP_BaseInfo.processpath` + `common\Icon\<exe>.png` | exe 为键；支持编辑/删除/恢复默认 |
| `domain::protect` | **无对应物**（本工程新增的安全边界） | 系统组件白名单；扫描/优化/清理统一入口，见 §5.1 |
| `opt::plan` | `GamePPOpt.ini [SYS]` 22 个开关 | 收敛为 13 个有动作的项 + 2 个自动化开关 |
| `opt::exec` | `GamePPOptimize.node!sub_10013f70` / `sub_100177f0` | 保留原版动作**顺序**与判据 |
| `opt::service` | `sub_100141e0` / `sub_10016d40` | 8 个服务；SysMain 恒不停（照抄原版） |
| `opt::power` | `Power.dll` 的 `PowerImportPowerScheme` / `PowerSetActiveScheme` | 运行时动态取 POWRPROF 导出 |
| `opt::state` | 原版进程内全局结构体 + 服务标记表 | 落盘成 `opt-state.ini`，语义等价；另记录被结束的 Wallpaper Engine（还原时重启） |
| `services::tray` | `wapTray` / `createAppTray` / `Game_Traymenu` / `displayBalloon` | 原生 `HMENU` 菜单 |
| `win::single` | `requestSingleInstanceLock` + `second-instance` | 互斥体 + 命名事件 |
| `win::autostart` | `isStartedWithOs` | `HKCU` / `HKLM\...\Run`（只写一份，见 6.9） |

---

## 4. 线程与数据流

```
        ┌──────────────── UI 线程（eframe）────────────────┐
        │ App::update                                     │
        │  ├─ 托盘命令 tray_rx（切页/自启/气泡/退出）        │
        │  ├─ 识别通知 notices（GameStarted / GameEnded）   │
        │  ├─ 优化结果 opt_rx（逐行日志）                   │
        │  └─ 画 3 个页面 + 读写 Config                     │
        └──────┬──────────────────────────────┬───────────┘
               │ Arc<Mutex<Shared>>（只读快照）  │ Arc<Mutex<Config>>（读写）
   ┌───────────┴────────────┐        ┌────────┴──────────────────┐
   │ gpp-watcher 线程        │        │ gpp-winopt 线程（按需创建）│
   │ 每 poll_ms：            │        │ opt::run_plan / restore    │
   │  foreground::current()  │        │  → Vec<String> 日志        │
   │  → classify → 状态机     │        │  → State 落盘              │
   │  → 发 GameStarted/Ended │        └───────────────────────────┘
   └─────────────────────────┘
   ┌─────────────────────────┐        ┌───────────────────────────┐
   │ gpp-tray 线程            │        │ gpp-ui-tick 线程           │
   │ CreateWindowExW(HWND_    │        │ 每 400 ms request_repaint  │
   │  MESSAGE) + GetMessage   │        │ （最小化后仍响应托盘）      │
   └─────────────────────────┘        └───────────────────────────┘
```

要点：

- 锁顺序恒为 `Config → Shared`，且不跨 Win32 调用持锁；
- 线程间共享的状态都用 `.lock()` 的中毒容错（`unwrap_or_else(|e| e.into_inner())`），
  锁中毒不会让识别/托盘线程悄悄退出；
- **Windows 优化跑在独立线程**：它会停服务、遍历进程，放在 UI 线程会卡死界面；
- **UI 不做系统调用**：前台窗口、进程优先级、图形运行时都由 `gpp-watcher` 按识别节拍
  （默认 1 秒）采样一次放进 `Shared`，`ui/` 每帧只读快照。模块枚举按 `(pid, exe)` 缓存，
  否则 60 fps 下会每秒枚举上百次模块。

---

## 5. 识别状态机

```
   ┌──────┐ 命中游戏库 / 全屏+图形运行时
   │ Idle │──────────────────────────────┐
   └──────┘                              ▼
      ▲                        ┌─────────────────────┐
      │ pid 变 / 不再命中        │ Candidate           │ ticks += 1
      └────────────────────────│ (pid, exe, ticks)   │
                               └──────────┬──────────┘
                                          │ ticks ≥ stable_polls
                                          ▼
                               ┌─────────────────────┐
                               │ InGame              │ 建 Session → GameStarted
                               └──────────┬──────────┘
                                          │ 进程消失（GetExitCodeProcess ≠ 259）
                                          ▼
                                   收尾会话 → 历史 → GameEnded → Idle
```

`InGame` 对 alt-tab 粘性（时长按进程生命周期算），退出只认进程消失。

### 5.1 受保护白名单（`domain::protect`）

原版没有任何"不要碰系统"的概念：特征表命中就杀/改优先级，释放内存与还原优先级
更是全进程遍历。本工程加了一层白名单，**四个动作入口共用同一个判定函数**：

```
扫描（识别）  watcher::classify      → protect::check(pid, exe, path)
终止进程      opt::process::kill_*   → process::protected_reason(pid, name)
改/复位优先级 opt::exec              → process::protected_reason(pid, name)
释放工作集    opt::exec              → name_group / path_reason（已有句柄时复用）
停服务        opt::exec              → protect::service_protected(name)
```

判定顺序（任一命中即受保护，直接跳过）：

| # | 规则 | 内容 |
|---|---|---|
| 1 | PID 守卫 | PID 0 / 4（Idle / System）永远受保护 |
| 2 | 映像名白名单 | 107 条（归一后 106 个唯一名），分 7 组：内核与会话、系统管理工具（任务管理器、MMC 各管理器、注册表、msconfig、资源/性能监视器…）、外壳与输入、安全与防护、安装与更新、虚拟化与容器、本程序 |
| 3 | 目录白名单 | 约 20 条（以设置页计数为准），可执行文件位于 `%SystemRoot%`、`%ProgramFiles%\WindowsApps`、Windows Defender、IE、Windows 附件、Microsoft Shared 等（含 `\windows\system32\` 等固定片段兜底） |
| 4 | 服务白名单 | 46 个核心服务：RpcSs / DcomLaunch / Winmgmt / EventLog / Power / BFE / MpsSvc / WinDefend / TermService … |

匹配口径：映像名与服务**大小写不敏感精确匹配**（去掉 `.exe` 再比，不做子串）；
目录走**路径前缀**匹配并要求分隔符边界（`C:\Windows10Games` 不会命中 `C:\Windows`）。

设计约束：

- **名单只维护一份**：CLI（`gamepp-winopt`）用 `#[path]` 引入同一个文件，避免两份漂移；
- **不静默**：跳过时会聚合成一行日志（`svchost.exe×52、explorer.exe…`），用户能看到
  "为什么这个进程没被处理"；预演（dry-run）也会只读扫描一遍，提前报出将要跳过的数量；
- **不能挡住产品功能**：`OptPlan` 里可停的 7 个服务（`wuauserv` / `WSearch` /
  `XblAuthManager` / `DiagTrack` / `Diagsvc` / `HomeGroup*`）刻意不在服务白名单内，
  单元测试锁死这一点（`services_whitelist_keeps_opt_plan_services_usable`）；
- **不误伤游戏**：`game_names_are_not_guarded` 用真实进程表与典型游戏名做反例。

---

## 6. 主要流程

### 6.1 启动

```
main → 安装 crash log → acquire(mutex)
     ├─ 失败 → SetEvent(awake) 成功则静默退出；失败才 MessageBox（避免"闪退"错觉）
     └─ 成功 → auto_elevate_on_launch（未提权且开关开启 → runas 拉起副本，本进程退出；见 6.8）
              → autostart::dedupe（两份 Run 值收敛成一份；见 6.9）
              → opt::startup_state()（读盘 + 对账）→ spawn(tray, 对账后的状态)
              → spawn(awake_listener) → Services::start(watcher) → run_native(App::new(.., startup))
```

提权判定必须排在**对账与建托盘之前**：副本要接管的是"干净的首次启动"，先起一套托盘与
watcher 再退出，会和副本重复一遍（两个图标、两份日志）。

启动顺序里 **对账必须在建托盘之前**：托盘图标与 ② 页徽章都用同一个结果，否则会出现
"托盘显示未优化、界面显示已优化"这种自相矛盾。对账逻辑见 6.4。

### 6.2 识别 → 自动优化（原"自动触发规则"的替代）

```
watcher: InGame → UiNotice::GameStarted
App:     若 settings.opt.auto_on_game_start 且已提权 → start_opt(dry_run=false)
        未提权 → 只记一条 Warn 日志，不静默失败
退出:    UiNotice::GameEnded → 若 auto_restore_on_exit 且当前处于"已优化" → start_opt(restore=true)
```

### 6.3 Windows 优化执行

```
UI 按钮 → App::start_opt(dry_run, restore)
        → 起 gpp-winopt 线程 → opt::run_plan(&plan, game_pid, dry_run)
            ① 清 DNS  ② 关 Wallpaper Engine  ③ 停后台进程  ④ 释放内存
            ⑤ 停服务 ⑥ 电源方案              ⑦ lodctr /R   ⑧ 清剪贴板
            ⑨ 优先级（游戏进程→HIGH、其余进程→BELOW_NORMAL，过受保护白名单，命中即跳过）
        → 逐行日志回传 UI；非预演时 State::save()（还原则 State::clear()）
          「关闭 Wallpaper Engine」终止前记录 exe 路径，还原时逐个重启
          （文件已删除 / 同名进程已在运行则跳过）
```

状态文件除了"做过什么"，还记**怎么核实它还在生效**：`plan_target`（切到哪个方案）、
`priority_targets`（改过哪些 pid 的优先级，只记游戏进程）、`priority_lowered`
（降过多少个后台进程 —— 一次上百个，只记数量）、`boot_stamp`（哪一次开机写的）。
没有这几项，重启后只能靠猜 —— 这正是"重启后仍显示已优化"的来源。

优先级判定的两个来源（`opt::exec::plan_priority`，纯函数、可单测）：
① 页「游戏识别」处于 `InGame` 的 `game_pid`，以及进程名与游戏库条目**全等**的进程 ⇒ 提到
`HIGH_PRIORITY_CLASS`；其余当前会话进程 ⇒ 降到 `BELOW_NORMAL_PRIORITY_CLASS`。
不用那 371 条子串特征表：表里 `Setup` / `MCU` / `TPSvc` 这类通用短串会命中
`svchost.exe`、`explorer.exe`、`NVDisplay.Container.exe`，再被白名单整批挡下，
最终日志表现为「跳过 12 个受保护组件 → 没有可处理的游戏进程 → 0 个已调整」。

### 6.4 启动对账（已优化 / 已还原的唯一来源）

`State::load()` 只负责解析文件，**显示值一律来自 `opt::startup_state()`**：

```
saved = State::load()
若 !saved.optimized → 直接用（未优化）
rebooted = saved.boot_stamp 与本次开机标记相差 > 10s（旧文件没有该字段 ⇒ 视为已重启）

① 服务    rebooted ⇒ 全部作废（系统会把该起的服务拉起来）
          否则逐个查 SCM 状态，仍在 RUNNING ⇒ 作废
② 进程    exe 文件已不存在，或同名进程又跑起来了 ⇒ 作废
③ 电源    当前活动方案 ≠ plan_target ⇒ 作废（重启不会自动改回，所以不看 rebooted）
④ 优先级  记录的 pid 不在进程表 / 名字对不上 / 已回到 NORMAL ⇒ 作废
⑤ 后台降级 只能按"是否同一次开机"判断：重启后进程优先级本来就回到 NORMAL

剩余项 == 0  → State::clear()，显示「已还原」
剩余项  > 0  → 按剩余子集重写状态文件，显示「已优化」（还原只处理这些）
有作废       → 原因写 runtime.log + ② 页「执行日志」
```

开机标记取 `NtQuerySystemInformation(SystemTimeOfDayInformation).BootTime`：内核在开机时
记下的绝对时刻，同一次开机内恒定、重启必变，不受"系统休眠算不算运行时长"的口径影响
（`GetTickCount64` 兜底，但那套算法在休眠上各版本不一致，会误判）。

### 6.5 托盘图标与状态

两套图标随状态切换：

```
assets/app.ico      灰底 + 闪电  ← 未优化（startup_state().state.optimized == false）
assets/app-opt.ico  绿底 + 对勾  ← 已优化
```

- 启动时 `main` 先对账，再把结果给 `tray::spawn` 与 `App::new`（两处同源）；
- 优化/还原结束后 `TrayHandle::set_optimized(bool)` 发 `WM_APP+2`；
- 托盘线程在 `WM_APP+2` 里重建 HICON（`CreateIconFromResourceEx` 从 ICO 字节解析）
  并 `Shell_NotifyIconW(NIM_MODIFY, NIF_ICON|NIF_TIP)` 一次改完图标与提示；
- 提示文本 = `GamePP-Lite · 已优化/未优化 · 游戏中：xxx`。

### 6.6 托盘菜单 / 收托盘 / 退出

- 右键图标：`WM_APP+1` → `CreatePopupMenu` + `TrackPopupMenu(TPM_RETURNCMD)` → `TrayCmd` → UI 线程切页；
- 点 × 或"立即最小化"：`CancelClose` + `Minimized(true)`；
  **不用 `Visible(false)`** —— 实测窗口真正隐藏后 winit 不再派发 redraw，`update` 停摆，
  托盘菜单点了没反应，用户看到的就是"闪退"；
- 退出：`quitting = true` → 存盘 → `NIM_DELETE` → 关闭窗口。

### 6.7 以管理员身份重启

```
② 页按钮 → single::release()（让出单实例互斥体）
        → ShellExecuteExW("runas", 自身)   不等待
        → 成功：本实例存盘退出；被取消：重新 acquire，继续以普通权限运行
```

**必须先让出互斥体**：提权副本是同一会话的新进程，会看到我们持有的同名互斥体，把自己判成
"第二个实例"→ 唤醒我们 → 直接退出。那样点完按钮只会看到窗口消失（这个坑踩过）。

### 6.8 启动时自动申请管理员权限

Run 键与双击都**不带管理员令牌**；不自己申请，进程就只是一个"只能看不能改"的壳
（识别、托盘可用，Windows 优化全部禁用）。所以 `main` 在抢到单实例锁之后、建托盘之前
做一次判定，由 ③ 页「启动时自动申请管理员权限」（`settings.elevate_on_start`）控制：

```
auto_elevate_on_launch(launched_by_os, 设置开关)         ← 不动互斥体，持锁等到自己退出
├─ 参数含 --elevate-attempted → Skipped（一条启动链只申请一次，防无限重启）
├─ is_elevated()              → Skipped（UAC 关闭 / 从提权终端启动）
├─ 设置开关关闭                → Skipped
├─ 不在管理员组（链接令牌判定）→ Degraded：会弹"输入凭据"且副本落在别人的 LOCALAPPDATA
└─ ShellExecuteExW("runas", 自身, 参数)
     ├─ 成功：HandedOff，本进程 return Ok(())（锁随之释放），副本靠短重试接管
     ├─ 用户点"否"（ERROR_CANCELLED）→ Degraded，本实例继续持锁运行
     └─ 拉起失败                     → Degraded，本实例继续持锁运行
```

副本参数按来源分两种，只有这点区别：

| 来源 | 参数 | 副本表现 |
|---|---|---|
| 开机自启（`--autostart`） | `--autostart --elevate-attempted` | 不弹窗口，直接进托盘 |
| 手动启动（双击/快捷方式） | `--elevate-attempted` | 正常出主窗口 |

**与「开机自启」开关互不影响**：自启决定"登录后是否自动拉起"，本项决定"拉起后拿不拿
管理员"。两者都开 = 登录后静默变管理员；只开自启 = 普通权限托盘；只开本项 = 双击启动
也要管理员。已有一个实例在跑时不会弹 UAC —— 提权排在单实例判定**之后**，第二次启动
直接走"唤醒已有实例"。

**与 6.7 的关键差异：这里的互斥体不能让出。** 6.7 是用户主动点击，没有竞争者，先 release
再启动最省事；自启则有**两个**竞争者：`apply()` 在提权状态下会同时写 HKCU 与 HKLM 两份
`Run` 值，登录时 Explorer 会拉起两个实例。若先让出锁，第二个实例会在 UAC 弹窗等待期间
抢到锁并再发起一次提权（两个 UAC 框，且两个副本互相唤醒）。

所以顺序反过来：**持锁不放 → 拉起副本 → 本进程立刻退出（锁随进程释放）→ 副本短重试
接管**。`main` 的 ① 步对带 `--elevate-attempted` 的进程做 40×120ms 重试，仍抢不到才按
"已有实例在运行"处理（唤醒对方后退出）。这样把 UAC 弹窗期间的空档彻底关掉。

- **权限状态检测**：`opt::is_elevated`（TokenElevation）+ `opt::in_admin_group`
  （`CheckTokenMembership` 对 **TokenLinkedToken** 判定）。不能直接对当前令牌问
  Administrators：UAC 过滤后的令牌里该组是 `SE_GROUP_USE_FOR_DENY_ONLY`，直接问一律
  返回 FALSE —— 管理员会被判成标准用户（实测踩到，`在管理员组=false` 而实际在组里）。
- **失败回退**：`Degraded` 不阻断启动，正常进托盘/识别；原因一路进 `runtime.log`
  （tag=elevate）和 ② 页「执行日志」（自启时窗口是隐藏的，用户只能从那里看到原因）。
- **兼容性**：UAC 关闭或已提权 → 直接跳过，不会重复弹窗；标准用户不自动提权（避免每次
  登录都要凭据、且配置写到管理员账户下）；一次性标记避免"提权没生效→再拉起"的死循环；
  提权副本的 cwd 会变成 `%SystemRoot%\System32`，所以程序内一律用绝对路径
  （`current_exe` / `%LOCALAPPDATA%`，资源全部 `include_bytes!` 进 exe）。
- **代价**：开着 UAC 确认的机器上，每次启动要点一次"是"；不想被问就关掉本项，改用 ② 页
  按需提权。要彻底免弹窗只能改用**计划任务 + 最高权限**（任务本身带管理员令牌），
  那会换掉 `Run` 键这套自启机制，本次不做。

### 6.9 开机自启的作用域（只写一份）

`autostart::apply()` **同一时刻只维护一个作用域**：提权时写 `HKLM`（覆盖所有用户，含当前
用户），未提权时写 `HKCU`；切换作用域时把旧的那份删掉。

以前是"HKCU 必写、提权时再写 HKLM"，于是同一台机器上两份并存，后果不只是列表难看：

- 任务管理器「启动应用」出现**两行同名项**（每个作用域一行）；
- 两行的启停标记（`StartupApproved\Run`，HKCU / HKLM 各一份）**互相独立** —— 用户禁用
  其中一行，程序照样从另一行启动，表现为"明明禁用了还自启"；
- 登录时拉起两个进程，第二个只能唤醒第一个后退出，还给 UAC 多一个竞争者（见 6.8）。

历史状态由启动时的一次清理收敛：`autostart::dedupe()` 在提权判定之后跑（见 6.1 的 ②.5），
两份都在时保留"未被系统禁用"的那份（都禁用则留 HKLM）；删 HKCU 不需要管理员，只有"要删
HKLM"那一种才要求当前进程已提权，否则留到下次以管理员身份启动再清。安装器同样只写 HKLM，
并顺手删掉遗留的 HKCU 值 —— 否则升级一次又把两行带回来。

---

## 7. 配置与持久化

`%LOCALAPPDATA%\GamePP-Lite\`

| 文件 | 内容 |
|---|---|
| `config.json` | 识别节拍、稳定轮数、托盘开关、自启（`autostart`）、启动时自动提权（`elevate_on_start`，旧名 `elevate_on_autostart` 兼容读入）、数据保留、`opt`（优化清单 + 两个自动化开关） |
| `gamelib.json` | 游戏库（exe、显示名、标签） |
| `opt-state.ini` | 优化状态：是否已优化、停过哪些服务、被结束的 Wallpaper Engine、上一套 / 当前电源方案、改过优先级的进程（pid+名字）、写入时的开机标记 |
| `runtime.log` | 启动 / 托盘 / 优化逐行流水（排查"闪退"与优化失败） |
| `crash.log` | panic 现场 + backtrace |

---

## 8. 与 `gamepp-winopt` 合并的说明

原工程是**零依赖命令行程序**（`status / start / stop`），本次把它的 6 个能力文件整体搬进
`src/opt/`，只做了四处改动：

1. 输出从 `println!` 改成 `&mut Vec<String>`，由 GUI 展示 + 落 `runtime.log`；
2. 配置源从"读 GamePP 的 INI"改成"自己的 `OptPlan`"（不再提供 INI 导入）；
3. 增加一条**安全偏差**：改优先级前跳过系统关键进程
   （`svchost.exe / explorer.exe / services.exe / lsass.exe / dwm.exe` 等，完整名单见 `domain/protect.rs`）与自身进程。
   原因：原版对"命中特征表"的进程无差别处理，实测会命中 svchost 一类系统进程；
   给它们提优先级没有收益、反而可能拖慢整机。日志里会写明"跳过 N 个系统关键进程"。
4. 判定依据换成识别结果："游戏进程→HIGH、其余进程→BELOW_NORMAL"（细节见 6.3）。
   命令行版仍保留原版的"特征表 + ABOVE_NORMAL"，两边互不影响。

命令行版仍然保留在 `gamepp-winopt/`，两者互不依赖。

---

## 9. 安装器（NSIS）

`installer/gamepp-lite.nsi` 是 NSIS 3 脚本，`build-installer.cmd` 在构建主程序后调用
`makensis` 打包；产物从约 34 MB 压到约 7 MB（lzma 固实压缩）。曾用零依赖 Rust 自研安装器，
已按"主流打包方式"决策替换为 NSIS。

```cmd
gamepp-lite-setup.exe                       交互式向导（许可 → 目录 → 安装 → 完成页可勾选运行）
gamepp-lite-setup.exe /S /D=D://Tools//Lite   静默安装（/D 必须放最后）
gamepp-lite-setup.exe /S /desktop           静默安装并创建桌面快捷方式
gamepp-lite-setup.exe /S /run               装完立即启动
gamepp-lite-setup.exe /S /noshortcuts       不创建快捷方式
gamepp-lite-setup.exe /S /noregistry        不写控制面板卸载项
gamepp-lite-setup.exe /uninstall            卸载（复用安装包本体）
```

实现要点（踩过的坑）：

- **`SetRegView 64`**：NSIS 本体是 32 位进程，不加这一句 HKLM 卸载项会写进
  `WOW6432Node`，"程序和功能"里看不到。安装（`.onInit`）与卸载（`un.onInit`）都要设。
- 卸载项写 `HKLM\...\Uninstall\GamePP-Lite`（DisplayName/DisplayVersion/InstallLocation/
  UninstallString/QuietUninstallString/EstimatedSize/NoModify/NoRepair）；
  卸载时顺带清掉应用自己写的 `HKCU\...\Run\GamePPLite`（开机自启）。
- 脚本文件必须带 **UTF-8 BOM**（`Unicode true` 下无 BOM 会按 ANSI 解析，中文乱码）。
- 快捷方式用 `SetShellVarContext all` 建到公共开始菜单（%ProgramData%）与公共桌面。
- `RequestExecutionLevel admin`：装到 Program Files 必然提权（与 Inno 默认行为一致）。
- 卸载只删除安装过的文件，目录里有用户自己的文件时 `RMDir` 安全失败。

已实测（Windows 11，NSIS 3.13）：静默安装到临时目录 → 文件齐全 → 64 位卸载项可见 →
`uninstall.exe /S` 静默卸载后目录/注册表/快捷方式全部清除。

> 注意：在 Git Bash 里测试时 `/S`、`/D=…` 会被 MSYS 当路径改写，请改用 cmd 调用。

---

## 10. 构建

```cmd
build-installer.cmd        :: 主程序 + NSIS 安装包 → dist\gamepp-lite-setup-<版本>.exe
gamepp-lite\build.cmd      :: 只构建主程序
```

> **GNU 工具链的坑**：`eframe → winit → windows-sys 0.61 → windows-link` 使用 `raw-dylib`，
> rustc 在 `windows-gnu` 目标下会调用 `dlltool`（它自己还要调 `as`）。
> rustup 自带的 `dlltool.exe` 旁边没有 `as.exe`，于是报
> `error calling dlltool 'dlltool.exe': program not found` / `CreateProcess`。
> 解决：准备完整 binutils（含 `as.exe`）并把 `bin` 目录前置到 `PATH`。
> 本机放在 `~/.cargo/mingw-binutils/bin`，两个 build 脚本都会自动探测。

> **图标/版本信息的坑**：`windres` 默认用 `gcc -E` 预处理 .rc，而 binutils 包里没有 gcc。
> 两个 `build.rs` 因此会生成一个"原样输出"的 `rc-cpp.cmd`（忽略 `-xc/-D`，只 `type` 最后一个参数），
> 用 `--preprocessor` 指过去；找不到 `windres` 时只打 warning，不影响构建。

---

## 11. 已知限制

| 限制 | 原因 | 影响 |
|---|---|---|
| 无注入 / 无 IGO 覆盖层 | 主动取舍 | 游戏内无浮层 |
| 真实 FPS 不可得 | 需要 Present hook | 已随监控面板一并移除 |
| GPU/温度/功耗不可得 | 需要 NVAPI/ADL/MSR 驱动 | 不再展示 |
| 游戏库为演示数据 | 原库在加密包/服务端 | 支持手工登记与编辑 |
| 会话不落 SQLite | 保持精简 | 历史仅存内存 |
| 托盘菜单为原生 `HMENU` | 免第二个渲染进程 | 不能放富内容 |
| 白名单是静态名单 + 路径前缀，不做数字签名校验 | 校验微软签名要 `WinVerifyTrust` + 证书链，且离线/精简系统上不可靠 | 未收录的系统组件可能漏判；但目录规则（`%SystemRoot%`）在提权场景下能兜住绝大多数 |
