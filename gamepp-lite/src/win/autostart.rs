//! 开机自启（对应 `WebApiImpl_setStartWithWindowState` / `isStartedWithOs`）。
//!
//! 写标准位置 `...\CurrentVersion\Run`，语义与系统约定一致（原版 GamePP 挂在
//! `HKEY_CURRENT_USER\Software\GamePP` 下，只有它自己读得到）。作用域有两层：
//! `HKCU` 管当前用户，`HKLM` 管全机 —— 多账号机器上"装一次、谁登录都自启"
//! 只能靠后者，而写 HKLM 需要管理员权限。
//!
//! 注意「Run 值存在」不等于「系统会执行」：任务管理器 → 启动应用、以及各类
//! 优化/安全工具在禁用某项时**不删 Run 值**，只在 `Explorer\StartupApproved\Run`
//! 下写一条 12 字节的 REG_BINARY 标记。只读 Run 会得到"界面显示已开启、登录却
//! 不启动"的假阳性，所以判定与写入两侧都要带上这个标记。
//!
//! 本模块还负责**启动链的参数与提权**（[`AUTOSTART_FLAG`]、[`ELEVATION_ATTEMPT_FLAG`]、
//! [`auto_elevate_on_launch`]）：它们回答的都是"这次进程是怎么被拉起来的、要不要换个
//! 权限重来一遍"，与 Run 键读写共用同一套来源判定，拆开就会两边各写一份判断。

use super::ffi::*;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "GamePPLite";
/// 「启动应用」页面的启用/禁用标记。首字节 0x02/0x06 为启用，0x03 为禁用，
/// 其余 8 字节是最后一次改动时间（本模块不用）。
const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// 写回"启用"用的标记体：首 DWORD 0x02，其余归零。
const APPROVED_ENABLED: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// 登录自启时追加到命令行的标记。
///
/// 对应原版 `isStartedWithOs` / `setStartWithWindowState`：进程要知道自己是被
/// 系统拉起的，才可能选择"不弹窗口、直接进托盘"。以前只写裸路径，应用无法区分
/// 来源，登录时必然弹一个完整主窗口。
pub const AUTOSTART_FLAG: &str = "--autostart";

/// "本次启动已经申请过一次提权"的标记，只出现在提权副本的命令行里。
///
/// 一条启动链最多拉一次提权副本：`runas` 在某些策略下会"拉起成功但仍是普通令牌"
/// （组策略关掉 UAC 提升、第三方权限管控接管等），没有这个标记就会变成
/// 无限重启自己。
pub const ELEVATION_ATTEMPT_FLAG: &str = "--elevate-attempted";

/// 启动时自动提权的结果（`main` 据此决定退出/继续，以及日志与界面提示）。
#[derive(Debug)]
pub enum LaunchElevate {
    /// 不需要或不该提权，附带一句写进 `runtime.log` 的原因。
    Skipped(&'static str),
    /// 申请过但没成功（用户取消 UAC / 拉起失败 / 账户不具备条件），
    /// **以普通权限继续运行**，附带提示原文。
    Degraded(String),
    /// 提权副本已拉起：本进程必须立刻退出，把托盘与识别服务交给副本。
    HandedOff,
}

/// 启动时自动申请管理员权限（③ 页「启动时自动申请管理员权限」开关）。
///
/// 与「开机自启」是两个独立开关，组合起来只有三种结果：
/// - 自启开 / 本项开：登录 → 以普通权限拉起 → 申请提权 → 管理员身份留在托盘；
/// - 自启开 / 本项关：登录 → 普通权限托盘（② 页只能用预演，执行要手动提权）；
/// - 自启关 / 本项开：双击启动 → 申请提权 → 管理员身份弹窗口。
///
/// 放在 `main` 抢到单实例锁之后、建托盘/识别服务之前：副本要接手的是"干净的
/// 首启动"，若先起了托盘与 watcher 再退出，副本会和这套线程重复一遍。也正因为
/// 排在单实例判定之后，已有一个实例在跑时不会再弹一次 UAC。
///
/// 与 ② 页「以管理员身份重启」的区别有两处：
/// 1. 参数带上 [`ELEVATION_ATTEMPT_FLAG`] 防止循环；自启来源再补 [`AUTOSTART_FLAG`]，
///    让副本继续"不弹窗口、只留托盘"（手动启动的副本则正常出窗口）；
/// 2. **不在这里让出单实例互斥体**。手动提权时没有竞争者，先 release 再启动最省事；
///    自启则有两个竞争者：`Run` 值可能同时存在于 HKCU 与 HKLM（本模块 `apply`
///    在提权时就两份都写），Explorer 会在登录时拉两个实例。若先让出锁，第二个实例
///    会在 UAC 弹窗等待期间抢到锁并**再发起一次提权**（两个 UAC 框，体验很差）。
///    改成持锁不放，由副本在 `main` 里做短重试等本进程退出（见 `main` 的 ① 步）。
pub fn auto_elevate_on_launch(launched_by_os: bool, allowed: bool) -> LaunchElevate {
    use crate::opt::elevate::{self, Relaunch};

    if std::env::args().any(|a| a == ELEVATION_ATTEMPT_FLAG) {
        return LaunchElevate::Skipped("本次启动已申请过一次提权，不再重复申请");
    }
    if elevated() {
        return LaunchElevate::Skipped("已是管理员权限，无需提权");
    }
    if !allowed {
        return LaunchElevate::Skipped("设置「启动时自动申请管理员权限」已关闭");
    }
    // UAC 下"管理员组但未提权"才是可自动提权的状态；标准用户会被要求输入凭据，
    // 且副本落在管理员账户的 LOCALAPPDATA 下（配置/状态全部另起一份），不自动做。
    if !crate::opt::in_admin_group() {
        return LaunchElevate::Degraded(
            "当前账户不属于管理员组，未自动申请管理员权限（会要求输入管理员凭据并把配置写到该账户下）；\
             可到 ② 页手动「以管理员身份重启」"
                .into(),
        );
    }

    // 自启来源要保留 --autostart，副本才继续隐藏窗口；手动启动不带，副本正常出窗口。
    let params = if launched_by_os {
        format!("{AUTOSTART_FLAG} {ELEVATION_ATTEMPT_FLAG}")
    } else {
        ELEVATION_ATTEMPT_FLAG.to_string()
    };
    match elevate::relaunch(&params) {
        // 副本会在几秒内重试抢锁，本进程随即 return，锁自然释放。
        Relaunch::Launched => LaunchElevate::HandedOff,
        Relaunch::Cancelled => LaunchElevate::Degraded(
            "提权请求被拒绝（UAC 点了「否」），本次以普通权限继续运行；\
             Windows 优化不可用，可到 ② 页手动提权"
                .into(),
        ),
        Relaunch::Failed(e) => LaunchElevate::Degraded(format!(
            "自动申请管理员权限失败（{e}），已降级为普通权限继续运行；可到 ② 页手动提权"
        )),
    }
}

/// 是否已提权。
///
/// 复用 `opt::is_elevated` 的 token 判定，不再造第二份：提权只影响"能不能写 HKLM"，
/// 与优化模块问的是同一个问题。
fn elevated() -> bool {
    crate::opt::is_elevated()
}

/// 真实生效状态：任一作用域"值写过且未被禁用"即视为开启。
///
/// 取"或"而不是只看 HKCU，是因为 HKLM 那一份同样会让本机每个登录用户被拉起；
/// 只看 HKCU 会在"全机项已配好、当前账号没单独写过"时报"未开启"，比假阳性更误导。
pub fn enabled() -> bool {
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .any(|root| run_value_present(root) && !blocked_by_os(root))
}

/// Run 值是否写过（只回答"有没有这一项"，不回答"系统会不会执行"）。
///
/// 掩码同时接受 REG_SZ 与 REG_EXPAND_SZ：手工改过、或被别的安装器/工具写过的项
/// 常见是 EXPAND_SZ（里面放 `%LOCALAPPDATA%\..`），只认 REG_SZ 会把它读成"没开"。
fn run_value_present(root: HKEY) -> bool {
    let sub = to_wide(RUN_KEY);
    let name = to_wide(VALUE_NAME);
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            sub.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut len,
        )
    };
    r == 0
}

/// 是否被任务管理器/优化工具禁用过。
///
/// 没有该标记 = 从未被禁用 = 启用；读不到同样按启用处理 —— 宁可少报"已关闭"，
/// 也不要把用户明确打开过的项误判成关闭。首字节只有 0x03 表示禁用，
/// 0x02/0x06 都算启用。
fn blocked_by_os(root: HKEY) -> bool {
    let sub = to_wide(APPROVED_KEY);
    let name = to_wide(VALUE_NAME);
    let mut buf = [0u8; 12];
    let mut len = buf.len() as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            sub.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut len,
        )
    };
    r == 0 && len >= 4 && buf[0] == 0x03
}

/// 把禁用标记改回启用。
///
/// 只在`blocked_by_os()` 为真时调用：那说明 Explorer\StartupApproved 键已经存在，
/// 不需要（也不应该）为这件事凭空创建它。
fn clear_block(root: HKEY) -> bool {
    let sub = to_wide(APPROVED_KEY);
    let name = to_wide(VALUE_NAME);
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let mut disp = 0u32;
        let r = RegCreateKeyExW(
            root,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_WRITE,
            std::ptr::null_mut(),
            &mut key,
            &mut disp,
        );
        if r != 0 {
            return false;
        }
        let ok = RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_BINARY,
            APPROVED_ENABLED.as_ptr(),
            APPROVED_ENABLED.len() as u32,
        ) == 0;
        RegCloseKey(key);
        ok
    }
}

/// 写/删一个作用域的 Run 值。`cmd` 为 None 表示关闭。
fn write_run(root: HKEY, label: &str, cmd: Option<&str>) -> Result<(), String> {
    let sub = to_wide(RUN_KEY);
    let name = to_wide(VALUE_NAME);
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let mut disp = 0u32;
        // 只要写值权限：建键时用 KEY_SET_VALUE 而不是 KEY_WRITE，权限面更小，
        // 在受控环境（组策略收紧注册表权限）里更不容易被直接拒掉。
        let rc = RegCreateKeyExW(
            root,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null_mut(),
            &mut key,
            &mut disp,
        );
        if rc != 0 {
            return Err(format!("打开{label} Run 键失败（Win32 错误码 {rc}）"));
        }
        let rc = match cmd {
            Some(cmd) => {
                let data = to_wide(cmd);
                RegSetValueExW(
                    key,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr() as *const u8,
                    (data.len() * 2) as u32,
                )
            }
            None => RegDeleteValueW(key, name.as_ptr()),
        };
        RegCloseKey(key);
        // 2 = ERROR_FILE_NOT_FOUND：关闭时本来就没有这一项，视同成功。
        if rc != 0 && !(cmd.is_none() && rc == 2) {
            let stage = if cmd.is_some() { "写入" } else { "删除" };
            return Err(format!("{stage}{label} Run 值失败（Win32 错误码 {rc}）"));
        }
        Ok(())
    }
}

/// 设置开机自启（**一个作用域**：提权时全机，否则当前用户）。
///
/// `Ok(())` 表示**写完并回读校验通过**，而不只是"API 没报错"——被安全软件拦下、
/// 写到只读键、写进去又被改回来的情况，靠返回值是看不出来的。
/// `Err` 带阶段描述与 Win32 错误码，调用方原样展示，同时由本函数落进 runtime.log。
pub fn set(enable: bool) -> Result<(), String> {
    let r = apply(enable);
    if let Err(e) = &r {
        crate::log_line(
            "autostart",
            &format!(
                "{}开机自启失败：{e}",
                if enable { "开启" } else { "关闭" }
            ),
        );
    }
    r
}

/// 只维护**一个**作用域，另一份要删掉。
///
/// 以前是"HKCU 必写、提权时再写 HKLM"，结果同一台机器上两份同时存在：
/// 任务管理器「启动应用」出现两行同名项，两行的启停标记还各自独立 —— 用户禁用其中
/// 一行，程序仍会从另一行启动（"明明禁用了还自启"）；登录时也会拉起两个进程，
/// 第二个只能唤醒第一个后退出，还平白给 UAC 多一个竞争者。
///
/// 现在的口径：提权 → 只写 HKLM（它覆盖所有用户，含当前用户）；未提权 → 只写 HKCU。
/// 切换作用域时把旧的那份删掉，保证任何时刻只有一行。
fn apply(enable: bool) -> Result<(), String> {
    let elevated = elevated();
    // 关闭时若全机项存在而又没提权，删不掉它。此时先去删 HKCU 会留下"半关"
    // 状态（界面回显仍为开启，用户以为没生效），不如提前把原因说清楚。
    if !enable && !elevated && run_value_present(HKEY_LOCAL_MACHINE) {
        return Err("全机自启项位于 HKLM，关闭需要以管理员身份运行".into());
    }

    // 自身路径先取好再开键：取不到就直接早退，不会留下没关闭的注册表句柄。
    let cmd = if enable {
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .map_err(|e| format!("取自身路径失败：{e}"))?;
        Some(format!("\"{exe}\" {AUTOSTART_FLAG}"))
    } else {
        None
    };

    // 未提权但已有全机项：它已经覆盖当前用户，再写 HKCU 就是第二行重复项。
    let covered_by_hklm = !elevated && run_value_present(HKEY_LOCAL_MACHINE);
    if covered_by_hklm && enable {
        // 这种情况下能做的只有"把被系统禁用的标记改回启用"，而它要管理员。
        if blocked_by_os(HKEY_LOCAL_MACHINE) {
            return Err("全机自启项在「启动应用」里被禁用，重新启用需要以管理员身份运行".into());
        }
    } else {
        let (root, label) = if elevated {
            (HKEY_LOCAL_MACHINE, "全机")
        } else {
            (HKEY_CURRENT_USER, "当前用户")
        };
        write_run(root, label, cmd.as_deref())?;

        // 写值本身成功不代表会生效：用户在任务管理器里禁用过的话，系统仍不执行。
        // 此时把标记改回"启用"，等于替用户把这项从"已禁用"里捞回来。
        if enable && blocked_by_os(root) && !clear_block(root) {
            return Err("清除「启动应用」禁用标记失败".into());
        }
    }

    // 迁移：提权时把可能存在的旧 HKCU 值删掉，只留全机那一份。
    // 删不掉不算失败（可能被策略锁住），由下面的回读校验兜底。
    if elevated && run_value_present(HKEY_CURRENT_USER) {
        let _ = write_run(HKEY_CURRENT_USER, "当前用户", None);
    }

    // 回读校验：以真实生效状态为准，而不是以刚才那次写入的返回值为准。
    if enabled() != enable {
        return Err("写入后回读不一致（可能被安全软件拦截或改回）".into());
    }
    Ok(())
}

/// 清理历史遗留的重复项：HKCU 与 HKLM 同时有值时只保留一份（启动时调用）。
///
/// 保留规则：优先留"未被系统禁用"的那份；两份都被禁用则留 HKLM（提权后可重新启用）。
/// 删 HKCU 不需要管理员，所以常见情况（两份都在且都启用）不依赖提权；
/// 只有"要删 HKLM"那一种才要求当前进程已提权，否则留到下次以管理员身份启动再清。
///
/// 返回一句给人看的说明（写过 `runtime.log`），没动手则返回 `None`。
pub fn dedupe() -> Option<&'static str> {
    if !run_value_present(HKEY_CURRENT_USER) || !run_value_present(HKEY_LOCAL_MACHINE) {
        return None;
    }
    let hklm_blocked = blocked_by_os(HKEY_LOCAL_MACHINE);
    let hkcu_blocked = blocked_by_os(HKEY_CURRENT_USER);

    // HKLM 可用 → 留它；两份都被禁用 → 也留它（全机项，提权后能改回来）。
    if !hklm_blocked || hkcu_blocked {
        return write_run(HKEY_CURRENT_USER, "当前用户", None)
            .ok()
            .map(|_| "自启项在 HKCU 与 HKLM 各有一份，已删除 HKCU 那份（保留全机项）");
    }

    // 走到这里：HKLM 被禁用、HKCU 可用 —— 留 HKCU 才不影响自启，但删 HKLM 要提权。
    if !elevated() {
        return None;
    }
    write_run(HKEY_LOCAL_MACHINE, "全机", None)
        .ok()
        .map(|_| "自启项在 HKCU 与 HKLM 各有一份，HKLM 已被禁用，已删除 HKLM 那份（保留当前用户项）")
}
