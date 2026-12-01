//! 管理员权限检测与自动提权。
//!
//! GamePP 的 Windows 优化要停服务、改其他进程的优先级/工作集，**必须**是管理员。
//! 原版由 Electron 主程序以管理员身份启动来保证；独立 exe 则在需要时用
//! `ShellExecuteExW(..., "runas", ...)` 拉起自身副本。
//!
//! 注意这里**不等子进程**：GUI 拉起提权副本后自己就该退出，把窗口交给副本接管。
//! （命令行版 `gamepp-winopt` 反过来要等，因为它要把退出码透传给调用方。）

use super::ffi;

/// 当前进程是否已提权（TokenElevation）。
pub fn is_elevated() -> bool {
    unsafe {
        let mut token: ffi::HANDLE = std::ptr::null_mut();
        if ffi::OpenProcessToken(ffi::GetCurrentProcess(), ffi::TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevated: u32 = 0;
        let mut ret: ffi::DWORD = 0;
        let ok = ffi::GetTokenInformation(
            token,
            ffi::TOKEN_ELEVATION,
            &mut elevated as *mut u32 as *mut std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
            &mut ret,
        );
        ffi::CloseHandle(token);
        ok != 0 && elevated != 0
    }
}

/// 当前账户是否属于内置管理员组（`S-1-5-32-544`）。
///
/// 与 [`is_elevated`] 回答的是两个不同问题：UAC 下管理员默认拿的是"过滤后的标准
/// 令牌"，`is_elevated() == false` 但本函数为 true，`runas` 只需用户点一次"是"；
/// 标准用户则会被要求**输入管理员凭据**，提权副本跑在别人的账户下 ——
/// `%LOCALAPPDATA%` 跟着换人，配置、游戏库、优化状态全部另起一份，反而更糟。
/// 所以自启自动提权只对"管理员组但未提权"这一种情况开放。
///
/// 判定必须走 **链接令牌**：过滤后的令牌里 Administrators 标记为
/// `SE_GROUP_USE_FOR_DENY_ONLY`，直接对当前令牌做 `CheckTokenMembership` 会得到
/// FALSE —— 管理员被自己的程序判成"标准用户"，功能对最该生效的人群失效（实测踩到）。
/// `TokenLinkedToken` 给出同一账户未过滤的令牌，UAC 关闭/已提权时该项取不到，
/// 此时当前令牌本身就有完整的组，直接用它。
///
/// 查询失败按"不属于"处理（宁可少提权，也不要每次登录都弹一次凭据框）。
pub fn in_admin_group() -> bool {
    unsafe {
        let mut sid: ffi::PSID = std::ptr::null_mut();
        let ok = ffi::AllocateAndInitializeSid(
            &ffi::SECURITY_NT_AUTHORITY,
            2,
            ffi::SECURITY_BUILTIN_DOMAIN_RID,
            ffi::DOMAIN_ALIAS_RID_ADMINS,
            0,
            0,
            0,
            0,
            0,
            0,
            &mut sid,
        );
        if ok == 0 {
            return false;
        }

        let mut token: ffi::HANDLE = std::ptr::null_mut();
        if ffi::OpenProcessToken(ffi::GetCurrentProcess(), ffi::TOKEN_QUERY, &mut token) == 0 {
            ffi::FreeSid(sid);
            return false;
        }

        let mut linked: ffi::TOKEN_LINKED_TOKEN = std::mem::zeroed();
        let mut ret: ffi::DWORD = 0;
        let has_link = ffi::GetTokenInformation(
            token,
            ffi::TOKEN_LINKED_TOKEN,
            &mut linked as *mut ffi::TOKEN_LINKED_TOKEN as *mut std::ffi::c_void,
            std::mem::size_of::<ffi::TOKEN_LINKED_TOKEN>() as u32,
            &mut ret,
        ) != 0
            && !linked.LinkedToken.is_null();

        let probe = if has_link { linked.LinkedToken } else { token };
        let mut member: ffi::BOOL = 0;
        // 空 sid 不会走到这里；令牌传有效句柄，语义是"这个令牌里有没有该组"。
        let ok = ffi::CheckTokenMembership(probe, sid, &mut member);
        if has_link {
            ffi::CloseHandle(linked.LinkedToken);
        }
        ffi::CloseHandle(token);
        ffi::FreeSid(sid);
        ok != 0 && member != 0
    }
}

#[derive(Debug)]
pub enum Relaunch {
    /// 提权副本已拉起（本进程应随即退出）
    Launched,
    /// 用户在 UAC 弹窗点了“否”
    Cancelled,
    Failed(String),
}

/// 以管理员身份重新运行自己；不等待子进程。
pub fn relaunch(params: &str) -> Relaunch {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return Relaunch::Failed(format!("取自身路径失败: {}", e)),
    };
    launch("runas", &exe, params)
}

/// 用指定谓词启动一个程序（不等待）。
pub fn launch(verb_str: &str, exe: &std::path::Path, params: &str) -> Relaunch {
    unsafe {
        let verb = ffi::wide(verb_str);
        let file = ffi::wide(&exe.to_string_lossy());
        let args = ffi::wide(params);

        let mut info: ffi::SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<ffi::SHELLEXECUTEINFOW>() as u32;
        info.fMask = ffi::SEE_MASK_NOCLOSEPROCESS | ffi::SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = args.as_ptr();
        info.nShow = ffi::SW_SHOWNORMAL;

        if ffi::ShellExecuteExW(&mut info) == 0 {
            let err = ffi::GetLastError();
            return if err == ffi::ERROR_CANCELLED {
                Relaunch::Cancelled
            } else {
                Relaunch::Failed(format!("ShellExecuteExW 失败，Win32 错误码 {}", err))
            };
        }

        // 只要句柄：不等待，也不关心退出码；句柄必须自己关。
        if !info.hProcess.is_null() {
            ffi::CloseHandle(info.hProcess);
        }
        Relaunch::Launched
    }
}
