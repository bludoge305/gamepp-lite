#![allow(clippy::upper_case_acronyms)] // Win32 类型名按官方写法保留（HANDLE / DWORD..）
//! Windows 优化模块用到的 Win32 声明。
//!
//! 与 `crate::win::ffi` 有少量同名符号（`OpenProcess` 等），但两者刻意分开：
//! `win::ffi` 服务"识别游戏"，这一份服务"Windows 优化"，各自只声明自己用到的部分，
//! 免得一个模块的改动波及另一个。链接期符号相同，不冲突。

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::c_void;

pub type HANDLE = *mut c_void;
pub type BOOL = i32;
pub type DWORD = u32;
pub type LONG = i32;
pub type LPCWSTR = *const u16;
pub type LPCSTR = *const u8;
pub type PSID = *mut c_void;

pub const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
pub const WAIT_OBJECT_0: DWORD = 0;

pub const PROCESS_TERMINATE: DWORD = 0x0001;
pub const PROCESS_SET_INFORMATION: DWORD = 0x0200;
pub const PROCESS_ALL_ACCESS: DWORD = 0x001F_FFFF;
pub const PROCESS_QUERY_LIMITED_INFORMATION: DWORD = 0x1000;
pub const TH32CS_SNAPPROCESS: DWORD = 0x0000_0002;

pub const IDLE_PRIORITY_CLASS: DWORD = 0x0000_0040;
pub const BELOW_NORMAL_PRIORITY_CLASS: DWORD = 0x0000_4000;
pub const NORMAL_PRIORITY_CLASS: DWORD = 0x0000_0020;
pub const ABOVE_NORMAL_PRIORITY_CLASS: DWORD = 0x0000_8000;
pub const HIGH_PRIORITY_CLASS: DWORD = 0x0000_0080;
pub const REALTIME_PRIORITY_CLASS: DWORD = 0x0000_0100;

pub const SC_MANAGER_ALL_ACCESS: DWORD = 0x000F_003F;
/// 只连到 SCM：查询服务状态够用，普通用户也能过（对账在启动时做，可能没提权）。
pub const SC_MANAGER_CONNECT: DWORD = 0x0000_0001;
pub const SERVICE_ALL_ACCESS: DWORD = 0x000F_01FF;
/// 只查状态，不提权也能开。
pub const SERVICE_QUERY_STATUS: DWORD = 0x0000_0004;
pub const SERVICE_CONTROL_STOP: DWORD = 0x0000_0001;
pub const SERVICE_STOPPED: DWORD = 0x0000_0001;
pub const SERVICE_RUNNING: DWORD = 0x0000_0004;
pub const SC_STATUS_PROCESS_INFO: i32 = 0;

pub const TOKEN_QUERY: DWORD = 0x0008;
pub const TOKEN_ELEVATION: i32 = 20;
/// `TokenLinkedToken`：被 UAC 过滤的令牌能问到"同一个账户的完整令牌"。
pub const TOKEN_LINKED_TOKEN: i32 = 19;
pub const SW_SHOWNORMAL: i32 = 1;
pub const ERROR_CANCELLED: DWORD = 1223;

// ---- 账户组判定（`in_admin_group`） ----------------------------------------
/// NT 权威标识：SID 前缀 `S-1-5-...`。
/// 内置管理员组 = `S-1-5-32-544`（SECURITY_NT_AUTHORITY + BUILTIN + ADMINS）。
#[repr(C)]
pub struct SID_IDENTIFIER_AUTHORITY {
    pub Value: [u8; 6],
}
pub const SECURITY_NT_AUTHORITY: SID_IDENTIFIER_AUTHORITY = SID_IDENTIFIER_AUTHORITY {
    Value: [0, 0, 0, 0, 0, 5],
};
pub const SECURITY_BUILTIN_DOMAIN_RID: DWORD = 0x0000_0020;
pub const DOMAIN_ALIAS_RID_ADMINS: DWORD = 0x0000_0220;

/// `GetTokenInformation(TokenLinkedToken)` 的输出：一个指向完整令牌的句柄。
#[repr(C)]
pub struct TOKEN_LINKED_TOKEN {
    pub LinkedToken: HANDLE,
}

#[repr(C)]
pub struct PROCESSENTRY32W {
    pub dwSize: DWORD,
    pub cntUsage: DWORD,
    pub th32ProcessID: DWORD,
    pub th32DefaultHeapID: usize,
    pub th32ModuleID: DWORD,
    pub cntThreads: DWORD,
    pub th32ParentProcessID: DWORD,
    pub pcPriClassBase: LONG,
    pub dwFlags: DWORD,
    pub szExeFile: [u16; 260],
}

impl Default for PROCESSENTRY32W {
    fn default() -> Self {
        // SAFETY: 全零 POD
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct SERVICE_STATUS {
    pub dwServiceType: DWORD,
    pub dwCurrentState: DWORD,
    pub dwControlsAccepted: DWORD,
    pub dwWin32ExitCode: DWORD,
    pub dwServiceSpecificExitCode: DWORD,
    pub dwCheckPoint: DWORD,
    pub dwWaitHint: DWORD,
}

#[repr(C)]
pub struct SERVICE_STATUS_PROCESS {
    pub dwServiceType: DWORD,
    pub dwCurrentState: DWORD,
    pub dwControlsAccepted: DWORD,
    pub dwWin32ExitCode: DWORD,
    pub dwServiceSpecificExitCode: DWORD,
    pub dwCheckPoint: DWORD,
    pub dwWaitHint: DWORD,
    pub dwProcessId: DWORD,
    pub dwServiceFlags: DWORD,
}

impl Default for SERVICE_STATUS_PROCESS {
    fn default() -> Self {
        // SAFETY: 全零 POD
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GUID {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl GUID {
    pub fn zeroed() -> Self {
        GUID {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        }
    }
}

/// x64 下 sizeof(SHELLEXECUTEINFOW) = 112；布局错了 ShellExecuteExW 会直接失败。
#[repr(C)]
pub struct SHELLEXECUTEINFOW {
    pub cbSize: u32,
    pub fMask: u32,
    pub hwnd: HANDLE,
    pub lpVerb: LPCWSTR,
    pub lpFile: LPCWSTR,
    pub lpParameters: LPCWSTR,
    pub lpDirectory: LPCWSTR,
    pub nShow: i32,
    pub hInstApp: isize,
    pub lpIDList: *mut c_void,
    pub lpClass: LPCWSTR,
    pub hkeyClass: isize,
    pub dwHotKey: u32,
    pub hIconOrMonitor: HANDLE,
    pub hProcess: HANDLE,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<SHELLEXECUTEINFOW>() == 112);

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn CloseHandle(h: HANDLE) -> BOOL;
    pub fn OpenProcess(access: DWORD, inherit: BOOL, pid: DWORD) -> HANDLE;
    pub fn TerminateProcess(h: HANDLE, code: u32) -> BOOL;
    pub fn SetPriorityClass(h: HANDLE, class: DWORD) -> BOOL;
    pub fn GetPriorityClass(h: HANDLE) -> DWORD;
    pub fn SetProcessAffinityMask(h: HANDLE, mask: usize) -> BOOL;
    pub fn SetProcessWorkingSetSize(h: HANDLE, min: usize, max: usize) -> BOOL;
    pub fn K32EmptyWorkingSet(h: HANDLE) -> BOOL;
    pub fn CreateToolhelp32Snapshot(flags: DWORD, pid: DWORD) -> HANDLE;
    pub fn Process32FirstW(snap: HANDLE, entry: *mut PROCESSENTRY32W) -> BOOL;
    pub fn Process32NextW(snap: HANDLE, entry: *mut PROCESSENTRY32W) -> BOOL;
    pub fn ProcessIdToSessionId(pid: DWORD, session: *mut DWORD) -> BOOL;
    pub fn GetCurrentProcessId() -> DWORD;
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn QueryFullProcessImageNameW(
        h: HANDLE,
        flags: DWORD,
        buf: *mut u16,
        size: *mut DWORD,
    ) -> BOOL;
    pub fn WinExec(cmd: LPCSTR, show: u32) -> u32;
    pub fn GetActiveProcessorCount(group: u16) -> DWORD;
    pub fn LocalFree(h: HANDLE) -> HANDLE;
    pub fn GetLastError() -> DWORD;
    pub fn LoadLibraryW(name: LPCWSTR) -> HANDLE;
    pub fn GetProcAddress(module: HANDLE, name: LPCSTR) -> *mut c_void;
    pub fn FreeLibrary(module: HANDLE) -> BOOL;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    pub fn OpenSCManagerW(machine: LPCWSTR, database: LPCWSTR, access: DWORD) -> HANDLE;
    pub fn OpenServiceW(scm: HANDLE, name: LPCWSTR, access: DWORD) -> HANDLE;
    pub fn QueryServiceStatusEx(
        svc: HANDLE,
        level: i32,
        buf: *mut u8,
        len: DWORD,
        needed: *mut DWORD,
    ) -> BOOL;
    pub fn ControlService(svc: HANDLE, control: DWORD, status: *mut SERVICE_STATUS) -> BOOL;
    pub fn StartServiceW(svc: HANDLE, argc: DWORD, argv: *const LPCWSTR) -> BOOL;
    pub fn CloseServiceHandle(h: HANDLE) -> BOOL;
    pub fn OpenProcessToken(process: HANDLE, access: DWORD, token: *mut HANDLE) -> BOOL;
    pub fn GetTokenInformation(
        token: HANDLE,
        class: i32,
        info: *mut c_void,
        len: DWORD,
        ret_len: *mut DWORD,
    ) -> BOOL;
    /// 按 SID 拼一个良构 SID（内核口径的"内置管理员组"）。
    pub fn AllocateAndInitializeSid(
        authority: *const SID_IDENTIFIER_AUTHORITY,
        sub_count: u8,
        sub0: DWORD,
        sub1: DWORD,
        sub2: DWORD,
        sub3: DWORD,
        sub4: DWORD,
        sub5: DWORD,
        sub6: DWORD,
        sub7: DWORD,
        sid: *mut PSID,
    ) -> BOOL;
    pub fn FreeSid(sid: PSID) -> PSID;
    /// `token` 传空句柄 = 当前进程的有效令牌。
    pub fn CheckTokenMembership(token: HANDLE, sid: PSID, is_member: *mut BOOL) -> BOOL;
}

#[link(name = "user32")]
unsafe extern "system" {
    pub fn OpenClipboard(hwnd_owner: HANDLE) -> BOOL;
    pub fn EmptyClipboard() -> BOOL;
    pub fn CloseClipboard() -> BOOL;
    pub fn GetForegroundWindow() -> HANDLE;
    pub fn GetWindowThreadProcessId(hwnd: HANDLE, pid: *mut DWORD) -> DWORD;
}

#[link(name = "shell32")]
unsafe extern "system" {
    pub fn ShellExecuteExW(info: *mut SHELLEXECUTEINFOW) -> BOOL;
    pub fn ShellExecuteW(
        hwnd: HANDLE,
        op: LPCWSTR,
        file: LPCWSTR,
        params: LPCWSTR,
        dir: LPCWSTR,
        show: i32,
    ) -> isize;
}

// ---- 提权相关常量 ------------------------------------------------------------
pub const SEE_MASK_NOCLOSEPROCESS: u32 = 0x0000_0040;
pub const SEE_MASK_NOASYNC: u32 = 0x0000_0100;

pub fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}
