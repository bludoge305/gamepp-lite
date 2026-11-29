//! 优化执行流程。
//!
//! `run` 严格保留原版 `GamePPOptimize.node!sub_10013f70` 的动作顺序（逐条比对过）：
//!   ① 清 DNS → ② 关 Wallpaper Engine → ③ 停后台进程 → ④ 释放内存 →
//!   ⑤ 停服务 → ⑥ 电源方案 → ⑦ 无条件 lodctr /R → ⑧ 清剪贴板 → ⑨ 优先级
//!
//! `restore` 对应 `sub_1000d920` 里的 `[重读配置 → sub_100141e0(0) → sub_100177f0]`：
//!   只重启自己停过的服务 → 全会话优先级复位 NORMAL → 电源方案还原。
//!   在原版之外补了一步：重新启动被「关闭 Wallpaper Engine」结束的进程。
//!
//! 与原版的差异只有一处：所有输出走调用方给的 `log`（Vec<String>），因为 GUI 没有控制台。
//!
//! **安全边界（原版没有）**：每个会碰到"别人的进程/服务"的动作都先过
//! `domain::protect` 白名单（内核、系统管理工具、外壳、安全组件、系统目录、核心服务），
//! 命中即跳过，并在日志里写明跳过了多少个、因为什么。见 `note_skipped`。

use super::ffi;
use super::plan::OptPlan;
use super::power;
use super::process;
use super::service::{self, StopOutcome};
use super::state::State;
use crate::domain::games::GameLibrary;
use crate::domain::protect;

const SELF_HELPER_A: &str = "cpucores";
const SELF_HELPER_B: &str = "cpucoresspecs";

fn winexec(cmd: &str) {
    let mut b = cmd.as_bytes().to_vec();
    b.push(0);
    unsafe {
        ffi::WinExec(b.as_ptr(), 0);
    }
}

fn note(log: &mut Vec<String>, s: impl Into<String>) {
    log.push(s.into());
}

/// 同名进程合并计数：几十个 `svchost` 压成 `svchost.exe×52`，否则日志全是重复名字。
fn push_count(rows: &mut Vec<(String, usize)>, name: &str) {
    match rows.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        Some(r) => r.1 += 1,
        None => rows.push((name.to_string(), 1)),
    }
}

/// 前 `n` 个名字（带重复计数），超出的用「…」收尾。
fn preview_names(rows: &[(String, usize)], n: usize) -> String {
    let shown: Vec<String> = rows
        .iter()
        .take(n)
        .map(|(name, count)| {
            if *count > 1 {
                format!("{name}×{count}")
            } else {
                name.clone()
            }
        })
        .collect();
    let tail = if rows.len() > shown.len() { "…" } else { "" };
    format!("{}{}", shown.join("、"), tail)
}

/// 把「被白名单挡下的进程」压成一行日志：数量 + 原因 + 前几个名字。
///
/// 这一步不是废话：用户勾了"关闭后台进程"却看不到某进程被结束，必须能在日志里
/// 追到"它被安全策略跳过了"，否则会被当成 bug 或误以为动作生效。
fn note_skipped(log: &mut Vec<String>, scope: &str, skipped: &[(String, &'static str)]) {
    if skipped.is_empty() {
        return;
    }
    let mut reasons: Vec<&str> = Vec::new();
    let mut rows: Vec<(String, usize)> = Vec::new();
    for (name, reason) in skipped {
        if !reasons.contains(reason) {
            reasons.push(reason);
        }
        push_count(&mut rows, name);
    }
    note(
        log,
        format!(
            "· {scope}：跳过 {} 个受保护组件（{}）{}",
            skipped.len(),
            reasons.join("、"),
            preview_names(&rows, 3)
        ),
    );
}

/// 还原未完全成功时的收尾行。界面直接引用它做着色判定，改文案不会漏改颜色。
pub const MSG_RESTORE_PARTIAL: &str =
    "还原未完全成功：仍显示「已优化」，可再点一次「还原」重试剩余项";

/// 原版 `sub_10016580` 里的 4 个「特殊标题」id（`beginGameOptimization(gameId)` 的整数）：
/// 命中它们的游戏不升优先级，反而降为 BELOW_NORMAL。
///
/// 注意这是**标题 id**，不是进程 PID —— 判定依据来自游戏库的 `title_id` 字段。
pub const SPECIAL_GAME_IDS: [u32; 4] = [0x1F5, 0x1FC, 0x1FD, 0x20B];

/// 执行一次优化，返回新的运行状态（调用方负责落盘）。
pub fn run(
    plan: &OptPlan,
    game_pid: u32,
    game_id: Option<u32>,
    dry_run: bool,
    log: &mut Vec<String>,
) -> State {
    let mut st = State {
        optimized: !dry_run,
        game_pid,
        ..Default::default()
    };

    // 上一次优化还没还原就再次执行时，**不能**把旧状态丢掉：那些服务/进程/电源方案
    // 仍然是我们改的，丢了就再也还原不回来。这里把旧记录并进来再做增量。
    // 跨开机残留的旧记录不能并（早就失效了，并入会让对账/还原去处理不相干的对象）。
    if !dry_run {
        let prev = State::load();
        if prev.optimized && prev.same_boot() {
            st.stopped_services = prev.stopped_services;
            st.killed_wallpaper = prev.killed_wallpaper;
            st.plan_switched = prev.plan_switched;
            st.prev_plan = prev.prev_plan;
            st.plan_target = prev.plan_target;
            st.priority_targets = prev.priority_targets;
            st.priority_lowered = prev.priority_lowered;
            note(log, "· 检测到上一次优化尚未还原，本次在原记录上继续累加");
        }
    }
    note(
        log,
        if dry_run {
            "开始预演（不会修改系统）"
        } else {
            "开始执行优化"
        },
    );

    // ① 清理 DNS
    if plan.flush_dns {
        note(log, "· 清理 DNS：ipconfig /flushdns");
        if !dry_run {
            winexec("ipconfig /flushdns");
        }
    }

    // ② 关闭 Wallpaper Engine（按子串 "wallpaper" 终止；终止前记录 exe 路径，还原时重启）
    if plan.wallpaper_engine {
        if dry_run {
            note(log, "· 关闭 Wallpaper Engine（预演不执行；还原时会重新启动它们）");
        } else {
            let outcome = process::kill_matching_recording(&["wallpaper".to_string()], true);
            if outcome.killed.is_empty() && outcome.skipped.is_empty() {
                note(log, "· 未发现 Wallpaper Engine 进程");
            }
            for (name, pid, path) in outcome.killed {
                note(log, format!("· 已结束 {name}（{pid}）"));
                // 只记录拿得到完整路径的进程，否则还原时无从启动。
                if !path.is_empty() {
                    st.killed_wallpaper.push(path);
                }
            }
            // 子串匹配天然会扫到系统组件（名字里带 wallpaper 的驱动/服务宿主也可能命中），
            // 所以这里同样要报出被白名单挡下的对象。
            note_skipped(log, "关闭 Wallpaper Engine", &outcome.skipped);
        }
    }

    // ③ 关闭影响流畅性的后台进程（重新刷新进程表，与原版一致）
    if plan.kill_background {
        if dry_run {
            // 预演也真的扫一遍（只读）：用户能提前看到"会杀几个、跳几个"。
            let patterns = process::kill_list();
            let hits: Vec<_> = process::list_processes(true)
                .into_iter()
                .filter(|p| process::match_any(&p.name, &patterns).is_some())
                .collect();
            let guarded = hits
                .iter()
                .filter(|p| process::protected_reason(p.pid, &p.name).is_some())
                .count();
            note(
                log,
                format!(
                    "· 关闭后台进程（预演不执行，黑名单 48 条）：命中 {} 个，其中 {} 个受保护组件将跳过",
                    hits.len(),
                    guarded
                ),
            );
        } else {
            let patterns = process::kill_list();
            let outcome = process::kill_matching(&patterns, true);
            if outcome.killed.is_empty() {
                note(log, "· 没有命中黑名单的后台进程");
            }
            for (name, pid, _) in outcome.killed {
                note(log, format!("· 已结束后台进程 {name}（{pid}）"));
            }
            note_skipped(log, "关闭后台进程", &outcome.skipped);
        }
    }

    // ④ 释放物理内存：对全部进程 EmptyWorkingSet（原版不过滤会话）
    //
    // 白名单在这里尤其关键：原版对**所有**进程（含 lsass/svchost/Defender）裁剪工作集，
    // 系统组件随后要重新缺页调入，反而更卡。现在只处理非系统进程。
    if plan.free_memory {
        if dry_run {
            // 预演只读扫描：统计"将处理多少、跳过多少"，不做任何裁剪。
            let mut would = 0usize;
            let mut skipped = 0usize;
            for p in process::list_processes(false) {
                if protect::name_group(&p.name).is_some()
                    || protect::path_reason(&process::exe_path(p.pid).unwrap_or_default()).is_some()
                {
                    skipped += 1;
                } else {
                    would += 1;
                }
            }
            note(
                log,
                format!("· 释放内存（预演不执行）：将处理 {would} 个进程，跳过 {skipped} 个受保护组件"),
            );
        } else {
            let mut ok = 0usize;
            let mut skipped: Vec<(String, &'static str)> = Vec::new();
            for p in process::list_processes(false) {
                // 名字命中白名单：连句柄都不用开。
                if let Some(g) = protect::name_group(&p.name) {
                    skipped.push((p.name, g.label));
                    continue;
                }
                unsafe {
                    let h = ffi::OpenProcess(ffi::PROCESS_ALL_ACCESS, 1, p.pid);
                    if h.is_null() {
                        continue;
                    }
                    // 名字没命中，再按安装路径判一次（System32 / WindowsApps 里的组件）。
                    let path = process::exe_path_of_handle(h).unwrap_or_default();
                    if let Some(label) = protect::path_reason(&path) {
                        skipped.push((p.name, label));
                        ffi::CloseHandle(h);
                        continue;
                    }
                    ffi::SetProcessWorkingSetSize(h, usize::MAX, usize::MAX);
                    ffi::K32EmptyWorkingSet(h);
                    ffi::CloseHandle(h);
                    ok += 1;
                }
            }
            note(log, format!("· 已回收 {ok} 个进程的工作集"));
            note_skipped(log, "释放内存", &skipped);
        }
    }

    // ⑤ 停服务
    for (name, enabled) in plan.services() {
        if !enabled {
            continue;
        }
        // 服务白名单：核心子系统/网络/安全类服务停掉会破坏系统，直接跳过。
        if protect::service_protected(name) {
            note(log, format!("· 跳过受保护服务 {name}（系统组件白名单）"));
            continue;
        }
        if dry_run {
            note(log, format!("· 将停止服务 {name}"));
            st.stopped_services.push(name.to_string());
            continue;
        }
        match service::stop_service(name) {
            StopOutcome::Stopped => {
                note(log, format!("· 已停止服务 {name}"));
                st.stopped_services.push(name.to_string());
            }
            StopOutcome::NotRunning => note(log, format!("· 服务本来就没运行 {name}")),
            StopOutcome::Missing => note(log, format!("· 服务不存在 {name}")),
            StopOutcome::Failed => {
                note(log, format!("· 停止服务失败（权限不足？）{name}"))
            }
        }
    }

    // ⑥ 电源方案
    if plan.power_high_perf {
        match power::resolve_pow(None) {
            Some(pow) => {
                if dry_run {
                    note(log, format!("· 将切换电源方案：{}", pow.display()));
                } else if let Some((prev, new_guid)) = power::switch_to_pow(&pow) {
                    note(log, format!("· 电源方案已切换：{prev} → {new_guid}"));
                    st.prev_plan = Some(prev);
                    st.plan_target = Some(new_guid);
                    st.plan_switched = true;
                } else {
                    note(log, "· 切换电源方案失败（可能未导入过 GPP 方案）");
                }
            }
            None => {
                if dry_run {
                    note(
                        log,
                        format!("· 将尝试直接激活已导入方案 {}", power::GPP_MAXED_GUID),
                    );
                } else if let Some((prev, new_guid)) = power::switch_to_guid(power::GPP_MAXED_GUID)
                {
                    note(log, format!("· 电源方案（已导入直连）：{prev} → {new_guid}"));
                    st.prev_plan = Some(prev);
                    st.plan_target = Some(new_guid);
                    st.plan_switched = true;
                } else {
                    note(log, "· 未找到 GPP_*.pow，系统里也没有已导入的 GPP 方案，跳过电源切换");
                }
            }
        }
    }

    // ⑦ 无条件重建性能计数器（原版这条没有任何条件保护）
    note(log, "· 重建性能计数器 lodctr /R");
    if !dry_run {
        winexec("lodctr /R");
    }

    // ⑧ 清空剪贴板
    if plan.clean_clipboard {
        note(log, "· 清空剪贴板");
        if !dry_run {
            unsafe {
                if ffi::OpenClipboard(std::ptr::null_mut()) != 0 {
                    ffi::EmptyClipboard();
                    ffi::CloseClipboard();
                }
            }
        }
    }

    // ⑨ 优先级
    //
    // 未勾选时整段跳过。原版是"命中特征表就写优先级"（勾选=ABOVE_NORMAL，不勾=NORMAL），
    // 用户视角却是"我没勾它却被改了优先级"，所以这里刻意偏离，并在 README 里写明。
    //
    // 勾选后的行为（详见 `apply_priority`）：
    //   ① 「游戏识别」认出来的游戏进程 → 提到「高」（HIGH，用户可感知的最高安全级别）；
    //   ② 其余当前会话里的进程 → 降到「低于正常」（BELOW_NORMAL），给游戏让出 CPU。
    let prio = if plan.game_priority {
        apply_priority(game_pid, game_id, dry_run, log)
    } else {
        note(log, "· 未勾选「调整游戏进程优先级」，本步跳过");
        PriorityOutcome::default()
    };
    st.priority_targets = prio.game.clone();
    st.priority_lowered = prio.lowered;

    // 只有"确实留下了可还原的改动"才算已优化。否则全不勾选也会把状态标成已优化，
    // 游戏退出时触发自动还原 → 还原会把全会话进程优先级压回 NORMAL（有外部副作用）。
    let need_restore = !st.stopped_services.is_empty()
        || st.plan_switched
        || !st.killed_wallpaper.is_empty()
        || !st.priority_targets.is_empty()
        || st.priority_lowered > 0;

    st.optimized = !dry_run && need_restore;

    if !dry_run {
        if !need_restore {
            // 一项都没生效（没勾选，或勾了但全部被白名单挡下）。
            note(log, "· 本次没有产生可还原的改动");
        } else {
            note(
                log,
                format!(
                    "完成：共处理 {} 项动作，其中 {} 个游戏进程优先级已调高、{} 个后台进程已调低",
                    plan.enabled_count(),
                    prio.raised + prio.special_down,
                    prio.lowered
                ),
            );
        }
    } else {
        note(log, "预演结束（未做任何修改）");
    }
    st
}

/// 一次优先级调整的统计。日志、状态文件都从这里取数 ——
/// 之前只统计"被写过 SetPriorityClass 的进程"，一旦全是跳过就只剩一句
/// "0 个进程优先级已调整"，用户完全看不出为什么。
#[derive(Debug, Default, Clone)]
pub struct PriorityOutcome {
    /// 真正被改过优先级的游戏进程（pid + 映像名），进状态文件供启动对账。
    pub game: Vec<(u32, String)>,
    /// 提到「高」的游戏进程数。
    pub raised: usize,
    /// 「特殊标题」按原版规则降到 BELOW_NORMAL 的游戏进程数。
    pub special_down: usize,
    /// 本来就是「高/实时」，无需改动的游戏进程数。
    pub already_high: usize,
    /// 被降到 BELOW_NORMAL 的后台进程数。
    pub lowered: usize,
    /// 后台进程里本来就是「低于正常/空闲」的。
    pub already_low: usize,
    /// 后台进程里已被别的程序设成「高/实时」的（不覆盖别人的设置）。
    pub kept_high: usize,
    /// 句柄打不开 / 写入失败。
    pub failed: usize,
}

/// 判定结果（纯数据）：谁该升、谁该降、谁被白名单挡下。
#[derive(Debug, Default, PartialEq)]
struct PriorityPlan {
    /// 识别到的游戏进程。
    game: Vec<(u32, String)>,
    /// 其余可降级的后台进程。
    background: Vec<(u32, String)>,
    /// 命中受保护白名单。
    skipped: Vec<(String, &'static str)>,
    /// 用户正盯着的前台窗口进程（非游戏时不降级）。
    foreground_kept: Option<(u32, String)>,
}

/// 「谁该升、谁该降」的判定，不碰任何系统状态 —— 单测直接喂进程表。
///
/// 「这是游戏」只有两个来源：
///   1. `game_pid`：① 页「游戏识别」处于 InGame 时的那个进程（最可信，
///      启发式识别的、库里没有的游戏也只走这条路）；
///   2. 游戏库命中：进程名与库里条目**全等**（大小写不敏感）。覆盖"游戏开着但
///      窗口不在前台"（加载器、双开、过场时切了出去）。
///
/// 刻意**不再**用那 371 条子串特征表：表里有 `Setup` / `MCU` / `TPSvc` 这类通用短串，
/// 实测会把 `svchost.exe`、`explorer.exe`、`NVDisplay.Container.exe` 当成游戏，
/// 再被白名单整批挡下 —— 这正是日志里「跳过 12 个受保护组件 / 没有可处理的游戏进程 /
/// 0 个进程优先级已调整」的来源。
fn plan_priority(
    procs: &[process::ProcEntry],
    game_pid: u32,
    game_exes: &[String],
    foreground_pid: u32,
    mut protected: impl FnMut(&process::ProcEntry) -> Option<&'static str>,
) -> PriorityPlan {
    let mut plan = PriorityPlan::default();
    for p in procs {
        if let Some(reason) = protected(p) {
            plan.skipped.push((p.name.clone(), reason));
            continue;
        }
        let in_library = game_exes.iter().any(|e| e.eq_ignore_ascii_case(&p.name));
        if p.pid == game_pid || in_library {
            plan.game.push((p.pid, p.name.clone()));
        } else if p.pid == foreground_pid {
            // 用户正在用的窗口（浏览器 / 编辑器 / 我们自己的界面）不压优先级：
            // 优化完继续 Alt-Tab 回去，不该突然变卡。
            plan.foreground_kept = Some((p.pid, p.name.clone()));
        } else {
            plan.background.push((p.pid, p.name.clone()));
        }
    }
    plan
}

/// 前台窗口的进程 id（两次廉价调用，不枚举模块）。取不到返回 0。
fn foreground_pid() -> u32 {
    unsafe {
        let hwnd = ffi::GetForegroundWindow();
        if hwnd.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        ffi::GetWindowThreadProcessId(hwnd, &mut pid);
        pid
    }
}

/// 只申请「设优先级 + 查优先级」所需的最小权限。
///
/// 原来一律 `PROCESS_ALL_ACCESS`：对同会话的普通进程大多够用，但更容易被拒，
/// 被拒一次就少统计一个，日志里就成了"0 个已调整"。
fn open_for_priority(pid: u32) -> Option<ffi::HANDLE> {
    if pid == 0 {
        return None;
    }
    let access = ffi::PROCESS_SET_INFORMATION | ffi::PROCESS_QUERY_LIMITED_INFORMATION;
    let h = unsafe { ffi::OpenProcess(access, 0, pid) };
    if h.is_null() { None } else { Some(h) }
}

/// 对应 `sub_10016580 + sub_100174a0 + sub_10017aa0`，但判定依据换成「游戏识别」。
///
/// 行为（勾选「调整游戏进程优先级」时）：
/// 1. **游戏进程 → HIGH**：`game_pid`（① 页已识别的游戏）+ 当前在跑的游戏库进程。
///    用 HIGH 而不是 REALTIME：实时优先级会把输入/音频线程也压在后面，实测更容易卡顿，
///    而且非管理员拿不到 `PROCESS_SET_INFORMATION` 之外的特权；HIGH 是用户可感知的
///    "最高"安全档（任务管理器里显示「高」）。
/// 2. **其余进程 → BELOW_NORMAL**：让出 CPU 给游戏。只降「正常 / 高于正常」的，
///    已经低于正常的跳过，被别的程序特意设成「高/实时」的也不覆盖。
/// 3. 前台窗口所在进程不降级（见 `plan_priority`）。
/// 4. 全程过 `domain::protect` 白名单，命中只记数不动作。
///
/// 「特殊标题」按标题 id 判定（`SPECIAL_GAME_IDS`）：命中时按原版规则把游戏进程
/// 降到 BELOW_NORMAL 而不是提升 —— 这几款是"进程越抢越卡"的反面案例，照抄反汇编行为。
fn apply_priority(
    game_pid: u32,
    game_id: Option<u32>,
    dry_run: bool,
    log: &mut Vec<String>,
) -> PriorityOutcome {
    let procs = process::list_processes(true);
    let helper_running = procs.iter().any(|p| {
        process::contains_ci(&p.name, SELF_HELPER_A) || process::contains_ci(&p.name, SELF_HELPER_B)
    });
    let special = game_id.is_some_and(|id| SPECIAL_GAME_IDS.contains(&id));
    let library = GameLibrary::load();
    let game_exes: Vec<String> = library
        .entries
        .iter()
        .map(|e| e.exe.to_lowercase())
        .collect();
    let plan = plan_priority(&procs, game_pid, &game_exes, foreground_pid(), |p| {
        process::protected_reason(p.pid, &p.name)
    });

    let mut out = PriorityOutcome::default();

    // 原版行为：自己的 cpucores 辅助进程在跑时整段不动（它自己会按核数设优先级）。
    if helper_running {
        note(log, "· 检测到 cpucores 辅助进程在运行，本次不修改优先级（原版行为）");
        return out;
    }

    if plan.game.is_empty() {
        note(
            log,
            "· 未识别到游戏进程（① 页不在「游戏中」，也没有运行中的游戏库进程）：本次只调低后台进程",
        );
    }

    // ---------------- ① 游戏进程：提到「高」（特殊标题按其规则降级） ----------------
    for (pid, name) in &plan.game {
        let Some(h) = open_for_priority(*pid) else {
            out.failed += 1;
            note(log, format!("· 提优先级失败（句柄打不开）：{name}（{pid}）"));
            continue;
        };
        let cur = unsafe { ffi::GetPriorityClass(h) };
        if special {
            if dry_run {
                out.special_down += 1;
                note(log, format!("· 特殊标题，将降为 BELOW_NORMAL：{name}（{pid}）"));
            } else if unsafe { ffi::SetPriorityClass(h, ffi::BELOW_NORMAL_PRIORITY_CLASS) } != 0 {
                out.special_down += 1;
                out.game.push((*pid, name.clone()));
                note(log, format!("· 特殊标题，降为 BELOW_NORMAL：{name}（{pid}）"));
            } else {
                out.failed += 1;
                note(log, format!("· 降优先级失败（权限不足？）：{name}（{pid}）"));
            }
        } else if cur == ffi::HIGH_PRIORITY_CLASS || cur == ffi::REALTIME_PRIORITY_CLASS {
            // 已经是高优先级（上一次优化 / 用户自己设的），不需要重复写。
            out.already_high += 1;
        } else if dry_run {
            out.raised += 1;
            note(log, format!("· 将把游戏进程提到「高」：{name}（{pid}）"));
        } else if unsafe { ffi::SetPriorityClass(h, ffi::HIGH_PRIORITY_CLASS) } != 0 {
            out.raised += 1;
            out.game.push((*pid, name.clone()));
            note(log, format!("· 游戏进程提到「高」：{name}（{pid}）"));
        } else {
            out.failed += 1;
            note(log, format!("· 提优先级失败（权限不足？）：{name}（{pid}）"));
        }
        unsafe { ffi::CloseHandle(h) };
    }
    if out.already_high > 0 {
        note(
            log,
            format!("· {} 个游戏进程本来就是「高/实时」优先级，无需调整", out.already_high),
        );
    }

    // ---------------- ② 后台进程：降到「低于正常」，把 CPU 让出来 ----------------
    // 逐个打日志会刷几百行，这里只聚合：总量 + 前几个名字 + 各类跳过数量。
    let mut lowered_names: Vec<(String, usize)> = Vec::new();
    for (pid, name) in &plan.background {
        let Some(h) = open_for_priority(*pid) else {
            out.failed += 1;
            continue;
        };
        let cur = unsafe { ffi::GetPriorityClass(h) };
        if cur == 0 {
            out.failed += 1;
        } else if cur == ffi::IDLE_PRIORITY_CLASS || cur == ffi::BELOW_NORMAL_PRIORITY_CLASS {
            out.already_low += 1;
        } else if cur == ffi::HIGH_PRIORITY_CLASS || cur == ffi::REALTIME_PRIORITY_CLASS {
            out.kept_high += 1;
        } else if dry_run
            || unsafe { ffi::SetPriorityClass(h, ffi::BELOW_NORMAL_PRIORITY_CLASS) } != 0
        {
            out.lowered += 1;
            push_count(&mut lowered_names, name);
        } else {
            out.failed += 1;
        }
        unsafe { ffi::CloseHandle(h) };
    }

    if out.lowered > 0 {
        note(
            log,
            format!(
                "· {} {} 个后台进程降为 BELOW_NORMAL（{}）",
                if dry_run { "将把" } else { "已把" },
                out.lowered,
                preview_names(&lowered_names, 3)
            ),
        );
    } else if !plan.background.is_empty() {
        note(log, "· 后台进程都已是低优先级或被显式设为高优先级，无需调整");
    }
    if let Some((pid, name)) = &plan.foreground_kept {
        note(log, format!("· 前台窗口进程保持不动：{name}（{pid}）"));
    }
    if out.already_low > 0 {
        note(
            log,
            format!("· 另有 {} 个后台进程本来就是低优先级，未改动", out.already_low),
        );
    }
    if out.kept_high > 0 {
        note(
            log,
            format!(
                "· 另有 {} 个后台进程已被设为「高/实时」，不覆盖它们的设置",
                out.kept_high
            ),
        );
    }
    if out.failed > 0 {
        note(
            log,
            format!("· {} 个进程的优先级没能修改（句柄打不开或权限不足）", out.failed),
        );
    }

    note_skipped(log, "调整优先级", &plan.skipped);

    if out.raised + out.special_down + out.lowered == 0 && out.failed == 0 {
        note(log, "· 优先级没有可调整的对象：没有游戏进程，后台进程也已经是低优先级");
    }
    out
}

/// 还原：只重启自己停过的服务 → 重启被结束的 Wallpaper Engine → 全会话优先级复位 → 电源方案还原。
///
/// 返回 `true` 表示还原完整成功。只有全部成功才清空状态文件 —— 否则保留"仍未完成"
/// 的那部分（服务名、电源方案），让用户再点一次「还原」时只重试剩下的，而不是
/// 报一句"还原完成"把失败掩盖掉。
pub fn restore(st: &mut State, dry_run: bool, log: &mut Vec<String>) -> bool {
    note(
        log,
        if dry_run {
            "开始预演还原（不会修改系统）"
        } else {
            "开始还原"
        },
    );

    // 没有可还原内容时直接返回：否则「还原」会退化成"把全会话进程优先级压回 NORMAL"，
    // 把用户自己设成 HIGH 的进程（OBS、渲染器等）一起改掉。
    if !st.optimized {
        note(log, "没有可还原的记录（状态文件为空或已还原）");
        return true;
    }

    // 以状态文件记录的「我们停过谁」为准，而不是当前清单：用户可能在优化之后
    // 取消勾选了某个服务，若按清单遍历，那个服务就永远起不来了。
    let mut still_stopped: Vec<String> = Vec::new();

    for name in st.stopped_services.clone() {
        if dry_run {
            note(log, format!("· 将恢复服务 {name}"));
            continue;
        }
        if service::ensure_running(&name) {
            note(log, format!("· 已恢复服务 {name}"));
        } else {
            note(log, format!("· 恢复服务失败（权限不足或服务被禁用）{name}"));
            still_stopped.push(name);
        }
    }

    // 重新启动被「关闭 Wallpaper Engine」结束的进程（原版不做这一步，本工程补上）。
    let still_wallpaper = restore_wallpaper(st, dry_run, log);

    if dry_run {
        note(log, "· 将把当前会话所有进程优先级复位 NORMAL");
        if let Some(prev) = st.prev_plan.clone() {
            note(log, format!("· 将还原电源方案 {prev}"));
        }
        note(log, "预演结束（未做任何修改）");
        return true;
    }

    let mut touched = 0usize;
    let mut skipped: Vec<(String, &'static str)> = Vec::new();
    for p in process::list_processes(true) {
        // 复位同样属于"改动别人"，系统组件一律不碰：系统进程的优先级由系统自己调度。
        if let Some(reason) = process::protected_reason(p.pid, &p.name) {
            skipped.push((p.name, reason));
            continue;
        }
        unsafe {
            let h = ffi::OpenProcess(ffi::PROCESS_ALL_ACCESS, 0, p.pid);
            if h.is_null() {
                continue;
            }
            if ffi::SetPriorityClass(h, ffi::NORMAL_PRIORITY_CLASS) != 0 {
                touched += 1;
            }
            ffi::CloseHandle(h);
        }
    }
    note(log, format!("· 已把 {touched} 个进程的优先级复位为 NORMAL"));
    note_skipped(log, "优先级复位", &skipped);

    let mut power_ok = true;
    if st.plan_switched {
        if let Some(prev) = st.prev_plan.clone() {
            if power::set_active(&prev) {
                note(log, format!("· 电源方案已还原 {prev}"));
            } else {
                note(log, format!("· 电源方案还原失败 {prev}"));
                power_ok = false;
            }
        }
    }

    if still_stopped.is_empty() && power_ok && still_wallpaper.is_empty() {
        st.optimized = false;
        st.stopped_services.clear();
        st.killed_wallpaper.clear();
        st.priority_targets.clear();
        st.priority_lowered = 0;
        st.plan_switched = false;
        st.plan_target = None;
        st.prev_plan = None;
        note(log, "还原完成");
        true
    } else {
        // 保留未完成的部分，供下次重试；optimized 仍为 true，界面会继续显示「已优化」。
        st.stopped_services = still_stopped;
        st.killed_wallpaper = still_wallpaper;
        note(
            log,
            MSG_RESTORE_PARTIAL,
        );
        false
    }
}

/// 重启被结束的 Wallpaper Engine 进程。
///
/// 规则：
/// - 记录的是 exe 完整路径（终止前用 QueryFullProcessImageNameW 取的）；
/// - 文件已不存在（比如游戏期间被卸载/移动）→ 跳过；
/// - 同名进程已在运行（用户自己又开了，或它有守护进程）→ 不再重复启动；
/// - 启动走 ShellExecuteW("open")，不等待、不提权。
///
/// 返回"仍未恢复成功"的路径，调用方在还原不完整时写回状态文件，供下次重试。
fn restore_wallpaper(st: &State, dry_run: bool, log: &mut Vec<String>) -> Vec<String> {
    if st.killed_wallpaper.is_empty() {
        return Vec::new();
    }
    if dry_run {
        note(
            log,
            format!(
                "· 将尝试重启 {} 个被结束的 Wallpaper Engine 进程",
                st.killed_wallpaper.len()
            ),
        );
        return Vec::new();
    }

    let mut ok = 0usize;
    let mut failed: Vec<String> = Vec::new();
    for path in &st.killed_wallpaper {
        let name = std::path::Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.is_empty() || !std::path::Path::new(path).is_file() {
            // 文件已经不存在，重试也没有意义：直接丢弃这条记录。
            note(log, format!("· 无法恢复（文件不存在）：{path}"));
            continue;
        }
        if process::is_running(&name) {
            note(log, format!("· 已在运行，无需恢复：{name}"));
            ok += 1;
            continue;
        }
        if process::launch_detached(path) {
            note(log, format!("· 已重新启动 {name}（{path}）"));
            ok += 1;
        } else {
            note(log, format!("· 启动失败：{path}"));
            failed.push(path.clone());
        }
    }
    if ok + failed.len() > 0 {
        note(
            log,
            format!(
                "· Wallpaper Engine 恢复：成功 {ok}，待重试 {}",
                failed.len()
            ),
        );
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn procs(rows: &[(u32, &str)]) -> Vec<process::ProcEntry> {
        rows.iter()
            .map(|(pid, name)| process::ProcEntry {
                pid: *pid,
                name: (*name).to_string(),
            })
            .collect()
    }

    /// 典型场景：① 页识别到 cs2.exe（前台游戏），游戏库里另一个游戏在后台跑，
    /// chrome 是普通后台进程；受保护组件跳过，用户正在看的前台窗口不降级。
    #[test]
    fn game_is_raised_and_background_lowered() {
        let list = procs(&[
            (100, "cs2.exe"),
            (200, "GenshinImpact.exe"),
            (300, "chrome.exe"),
            (400, "explorer.exe"),
            (500, "notepad.exe"),
        ]);
        let game_exes = vec!["cs2.exe".to_string(), "genshinimpact.exe".to_string()];
        let plan = plan_priority(&list, 100, &game_exes, 500, |p| {
            (p.name == "explorer.exe").then_some("外壳与输入")
        });

        assert_eq!(
            plan.game,
            vec![
                (100, "cs2.exe".to_string()),
                (200, "GenshinImpact.exe".to_string()),
            ]
        );
        assert_eq!(plan.background, vec![(300, "chrome.exe".to_string())]);
        assert_eq!(
            plan.skipped,
            vec![("explorer.exe".to_string(), "外壳与输入")]
        );
        assert_eq!(plan.foreground_kept, Some((500, "notepad.exe".to_string())));
    }

    /// 没识别到游戏时不能"什么都不做"：后台进程照样要让路，
    /// 否则日志里又是一句「没有可处理的游戏进程 / 0 个进程优先级已调整」。
    #[test]
    fn without_game_still_lowers_background() {
        let list = procs(&[(300, "chrome.exe"), (301, "Steam.exe")]);
        let plan = plan_priority(&list, 0, &[], 0, |_| None);
        assert!(plan.game.is_empty());
        assert_eq!(plan.background.len(), 2, "没有游戏时后台进程仍应被降级");
    }

    /// 子串式特征表不再参与判定：名字里带 `svc` / `display` 的系统进程必须是后台，
    /// 不能被当成游戏提到 HIGH（这正是线上日志里被跳过的那批）。
    #[test]
    fn generic_names_are_not_games() {
        let list = procs(&[(8, "svchost.exe"), (9, "NVDisplay.Container.exe")]);
        let plan = plan_priority(&list, 0, &["cs2.exe".to_string()], 0, |_| None);
        assert!(plan.game.is_empty(), "通用系统进程名不该被判成游戏");
        assert_eq!(plan.background.len(), 2);
    }

    /// 游戏进程本身即使是前台，也走"提优先级"而不是"保持不动"。
    #[test]
    fn foreground_game_is_still_raised() {
        let list = procs(&[(100, "cs2.exe")]);
        let plan = plan_priority(&list, 100, &[], 100, |_| None);
        assert_eq!(plan.game, vec![(100, "cs2.exe".to_string())]);
        assert!(plan.foreground_kept.is_none());
    }

    /// 真机验证写入路径：**只改自己**（测试进程）的优先级，写完立刻改回去，
    /// 不碰任何别的进程。这条能证明 `open_for_priority` 申请的权限组合
    /// （SET_INFORMATION + QUERY_LIMITED）足以真正写入优先级。
    #[test]
    fn priority_write_path_works_on_self() {
        let pid = unsafe { ffi::GetCurrentProcessId() };
        let h = open_for_priority(pid).expect("应能拿到自己进程的句柄");
        let before = unsafe { ffi::GetPriorityClass(h) };
        let ok = unsafe { ffi::SetPriorityClass(h, ffi::BELOW_NORMAL_PRIORITY_CLASS) } != 0;
        let applied = unsafe { ffi::GetPriorityClass(h) };
        unsafe {
            ffi::SetPriorityClass(h, before);
            ffi::CloseHandle(h);
        }
        assert!(ok, "SetPriorityClass(BELOW_NORMAL) 应成功");
        assert_eq!(applied, ffi::BELOW_NORMAL_PRIORITY_CLASS);
    }
}

