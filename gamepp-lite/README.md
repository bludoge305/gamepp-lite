# GamePP-Lite · 游戏识别 + Windows 优化（Rust + egui）

对 GamePP（游戏加加）的**结构复刻**：读它怎么做的，然后用自己实现把同样的边界与交互走一遍。
不做注入、不破解、不伪造数据。

- 逆向依据：[`../report/gamepp-four-features-reverse-report.md`](../report/gamepp-four-features-reverse-report.md)
- 架构说明：[`docs/architecture.md`](docs/architecture.md)
- 界面截图：`qa/`（`shot-detect.png` / `shot-winopt.png` / `shot-settings.png`）

---

## 三个入口

| 入口 | 做什么 |
|---|---|
| ① 游戏识别 | 前台窗口 → PID → 映像路径 → 游戏库/启发式判定；**游戏库可编辑/删除/恢复默认**；手工登记；最近会话 |
| ② Windows 优化 | 进程优先级、后台进程、系统服务、电源方案、内存回收、剪贴板；预演 / 执行 / 还原；**可设为"识别到游戏自动执行"** |
| ③ 设置 | 识别节拍、数据保留、**受保护白名单**（只读）、**托盘常驻**（收托盘/气泡/开机自启/退出）、关于 |

### 受保护白名单（安全边界）

原版没有任何"不要碰系统"的概念：特征表命中就杀/改优先级，释放内存与还原优先级更是
全进程遍历。本工程在 `src/domain/protect.rs` 里维护一张白名单，**扫描、优化、清理全部
先过它**，命中即跳过，并在执行日志里写明跳过数量与原因：

- PID 0 / 4（Idle / System）永远受保护；
- 107 条系统组件映像名（按 `.exe` 归一后 106 个唯一名），分 7 组（内核与会话、系统管理工具、外壳与输入、安全与防护、
  安装与更新、虚拟化、本程序自身）——任务管理器、MMC 各管理器、注册表、资源监视器、
  Explorer、Defender、spoolsv、WMI 宿主…；
- 系统目录前缀（`%SystemRoot%`、`%ProgramFiles%\WindowsApps`、Windows Defender 等）；
- 46 个核心服务（RpcSs / DcomLaunch / Winmgmt / EventLog / Power / BFE / MpsSvc / WinDefend…）。

匹配是**大小写不敏感的精确名匹配**（去掉 `.exe` 再比，不做子串）+ 路径前缀（要求分隔符
边界），所以 `C:\Windows10Games` 不会被当成 `C:\Windows`。`OptPlan` 里可停的 7 个服务
刻意不在白名单内，单元测试锁死（见 `docs/architecture.md` §5.1）。

原来的监控面板、自动触发规则页、独立托盘页已按需求移除：
监控（逐秒遥测）不再采集，规则机制改成 ② 页里的两个自动化开关，托盘配置并入 ③ 页。

## 跑起来

```cmd
build.cmd                  :: 或 cargo build --release
target\release\gamepp-lite.exe
```

用安装包装（`dist\` 在仓库根目录）：

```cmd
build-installer.cmd                                 :: 在仓库根目录执行
dist\gamepp-lite-setup-0.3.0.exe                    :: 交互式
dist\gamepp-lite-setup-0.3.0.exe /S /D=D:\Tools\Lite :: 静默
dist\gamepp-lite-setup-0.3.0.exe /uninstall          :: 卸载
```

> Windows 优化需要管理员权限：② 页顶部有「以管理员身份重启」，未提权时只会记录"已跳过"。
> 无论是开机自启（Run 键）还是双击启动，进程拿到的都是普通权限，程序会**自己发起一次
> UAC 提权**并让副本接手；点「否」或失败则降级为普通权限继续运行（识别与托盘照常），
> 原因写进 ② 页执行日志。该行为可在 ③ 页「启动时自动申请管理员权限」关闭，
> 它与「开机自启」互不影响（一个管是否随登录启动，一个管启动后要不要管理员）。

## 图标与托盘状态

| 位置 | 图标 |
|---|---|
| `gamepp-lite.exe` / 安装包 | 石板灰圆角方 + 白色闪电（`assets/app.ico`，16~128 六个尺寸） |
| 托盘 · 未优化 | 同上一套：灰 + 闪电 |
| 托盘 · 已优化 | 绿色 + 白色对勾（`assets/app-opt.ico`） |

托盘图标不是静态的：执行/还原 Windows 优化后会即时换图标，提示文本也会带上
`已优化 / 未优化` 与当前游戏名。这样不开窗口就能看出优化状态。
图标由 `analysis/make_icons.py` 生成（纯 Python 画像素 + 4× 超采样），
`build.rs` 调 `windres` 把图标与版本信息编进 exe。

## 「已优化」从哪来（启动对账）

`opt-state.ini` 会跨进程、跨重启存活，所以**落盘 ≠ 仍然生效**。启动时不直接读
`optimized=1` 当显示值，而是走 `opt::startup_state()` 逐项对账：

| 项目 | 对账依据 |
|---|---|
| 停过的服务 | `boot_stamp` 必须等于本次开机，且服务当前仍是 STOPPED |
| 结束的 Wallpaper Engine | 该 exe 文件仍在、进程还没被重新拉起来 |
| 电源方案 | 当前活动方案仍是优化时切过去的那个 GUID（`plan_target`） |
| 进程优先级 | 游戏进程：记录的 pid 还活着、映像名对得上、优先级仍非 NORMAL；后台降级：只按 `boot_stamp` 判断（数量记在 `priority_lowered`） |

`boot_stamp` 取 `NtQuerySystemInformation(SystemTimeOfDayInformation).BootTime`
（内核记录的开机绝对时刻，同一次开机内恒定、重启必变），避免 sleep 计时口径差异。
对不上的项直接划掉，一项都不剩就删除状态文件并显示「已还原」；被划掉的原因会写进
`runtime.log`，同时出现在 ② 页「执行日志」里。

## 数据与日志

```
%LOCALAPPDATA%\GamePP-Lite\
  config.json    gamelib.json    opt-state.ini
  runtime.log    启动 / 托盘 / 优化逐行流水
  crash.log      panic 现场（含 backtrace）
```

**遇到"闪退"，先看 `runtime.log` 最后几行和 `crash.log`。**

## 修过的几个典型问题（都留了注释）

1. **中文显示成 □**：egui 自带字体只有拉丁字形。启动读系统字体
   （`msyh.ttc` → `Deng.ttf` → `simhei.ttf` → `simsun.ttc`）插到字体表首位。
2. **右栏被裁切 / 页面横向溢出**：手算 `available_width*0.55` 分栏不可靠；
   改用 `ui::split_row`（`ui::column` 定宽子 Ui + 黄金分割比例），右栏吃剩余宽度，
   行内先给右侧按钮留固定宽度。`ui.columns` 会均分且拿不到侧栏宽度，行内两列
   再做自适应子分栏时同样会溢出，所以最终没有采用。
3. **条目文字不对齐**：`add_sized` 会把控件居中，`Label::halign` 也救不回来；
   改用固定宽度 + `left_to_right` 子布局（`ui::text_cell`），所有条目从同一列开始。
4. **点关闭/收托盘像闪退**：`ViewportCommand::Visible(false)` 之后 winit 不再派发 redraw，
   `update` 停摆、托盘菜单点了没反应。改为最小化；第二个实例被单实例锁拦下时会唤醒
   常驻实例，唤醒失败才弹 MessageBox。
5. **单实例误判**：`GetLastError` 不会因调用成功而清零，前面任何失败的文件调用留下的 183
   会让 `CreateMutexW` 之后被误判成"已有实例"。修法是调用前 `SetLastError(0)`。
6. **重启后仍显示「已优化」**：原版靠常驻 Electron 主进程持有状态，进程活多久状态就活多久；
   独立程序把状态落盘后，重启（或系统重开）会让 `optimized=1` 比实际效果活得更久 ——
   服务早被系统拉起、优先级随进程消失、Wallpaper Engine 也早回来了。修法是启动时对账
   （见上一节「启动对账」），并把 `plan_target` / `priority_targets` / `boot_stamp`
   一并落盘，让"还在不在生效"可核对。旧状态文件没有这些字段，按"不属于本次开机"处理。

## 开发期调试开关

这些环境变量只用于本地核验排版 / 自动截图 / 托盘自检，正式使用不需要设置：

| 变量 | 作用 |
|---|---|
| `GPP_SIZE=1040x720` | 指定逻辑窗口尺寸，便于在小窗口下检查布局 |
| `GPP_TAB=2` / `GPP_TAB=3` | 启动时停在 Windows 优化页 / 设置页；未设置或其它值时停在游戏识别页 |
| `GPP_SHOT=<path.bmp>` | 在第 N 帧后把窗口存成 24 位 BMP（`qa/*.png` 就是这么来的） |
| `GPP_SHOT_FRAME=<n>` | 截图帧号，默认 6；等高布局要等几帧收敛 |
| `GPP_PROBE=1` | 第 5 帧最小化到托盘、第 40 帧记一条"事件循环仍在跑" |
| `GPP_TRAY_TOGGLE=1` | 第 8/16 帧切换托盘"已优化/未优化"图标，验证换图标链路 |
| `GPP_OPT_DRY` | 设置即生效（值任意）：启动跑一次优化**预演**（只读，但会写 runtime.log） |
| `GPP_INSTANCE_SUFFIX=xxx` | 让测试实例与正式实例并存（**仅 debug 构建生效**） |

## 与设计稿的差异

`docs/design/final_page_*.html` 是排版定稿，其中一部分**功能项**当前版本没有实现，
界面按"实际能做的事"渲染，不摆空壳：

| 页面 | 设计稿有、当前版本没有 | 说明 |
|---|---|---|
| ① 游戏识别 | CPU / GPU 占用、窗口标题列 | 需要 ETW/PDH 采集，没有做 |
| ② Windows 优化 | 游戏模式、硬件加速 GPU 计划、禁用全屏优化、关闭鼠标加速、Xbox 游戏栏、传递优化、通知与专注助手、视觉特效 | 这些是注册表开关，当前版本实现的是逆向报告里那套动作（优先级/后台进程/服务/电源/内存/剪贴板） |
| ③ 设置 | 无操作归档、节拍抖动、按天数保留、清空识别记录 | 当前是轮询间隔/稳定轮数/历史条数/日志条数 |

配色与布局按设计稿执行；功能项差异按"不假装能用"处理。

## 明确没有做的事

注入游戏进程、Present hook、覆盖层绘制、GPU/温度/功耗采集、会话落 SQLite。
② 页与命令行版都刻意偏离原版的地方是：每个动作前先过受保护白名单（svchost/explorer/lsass… 等系统组件），
因为实测原版的无差别匹配会命中它们，提优先级有害无益。

**「调整进程优先级」的口径**（与命令行版不同，GUI 版按识别结果判定）：

- ① 页「游戏识别」处于「游戏中」的那个进程 → **HIGH（任务管理器里的「高」）**；
- 当前在跑、且命中游戏库的进程（窗口不在前台也算）→ 同样提到 HIGH；
- 其余当前会话进程 → **BELOW_NORMAL（低于正常）**，把 CPU 让给游戏；
  已经是低优先级的跳过，被别的程序特意设成「高/实时」的不覆盖，**前台窗口所在进程不降级**；
- 不用那 371 条子串特征表：表里 `Setup` / `MCU` / `TPSvc` 这类短串会把 `svchost.exe`、
  `explorer.exe` 当成游戏，再被白名单整批挡下，日志就只剩「跳过 12 个受保护组件 / 0 个已调整」。
  用 HIGH 而不是 REALTIME：实时优先级会把输入/音频线程压在后面，实测更容易卡；
- 没有识别到游戏时不会"什么都不做"：后台进程照样降级，日志会写明本次只调低了后台。
