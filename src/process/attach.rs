use std::ffi::{c_void, OsString};
use std::fmt;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

pub const TARGET_EXE_NAME: &str = "fpsaimtrainer-win64-shipping.exe";
const STILL_ACTIVE: u32 = 259;

/// 只读挂载 KovaaK's 进程时的结构化失败原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachError {
    /// 未检测到 `FPSAimTrainer-Win64-Shipping.exe` 进程
    NotRunning,
    /// `OpenProcess` 或模块枚举返回 `ERROR_ACCESS_DENIED`（常见于游戏以管理员运行或被安全软件拦截）
    AccessDenied { pid: u32 },
    /// 其他挂载或主模块枚举错误
    Other(String),
}

impl fmt::Display for AttachError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => write!(f, "Process '{}' not found", TARGET_EXE_NAME),
            Self::AccessDenied { pid } => {
                write!(
                    f,
                    "OpenProcess(PROCESS_VM_READ) access denied for PID {}",
                    pid
                )
            }
            Self::Other(msg) => write!(f, "{}", msg),
        }
    }
}

pub struct ProcessHandle {
    pub pid: u32,
    pub handle: HANDLE,
    pub base_address: u64,
    pub module_size: usize,
}

// SAFETY: Process handles are process-wide. Moving the sole owner transfers the duty to close in Drop.
unsafe impl Send for ProcessHandle {}
// SAFETY: Concurrent queries use separate outputs. The raw handle must stay open until exclusive Drop.
unsafe impl Sync for ProcessHandle {}

impl ProcessHandle {
    /// 只读探测 `FPSAimTrainer-Win64-Shipping.exe` 当前是否正在运行（不打开进程句柄，仅枚举快照）。
    pub fn is_kovaaks_running() -> bool {
        !Self::find_pids(TARGET_EXE_NAME).is_empty()
    }

    /// 定位 `FPSAimTrainer-Win64-Shipping.exe` 并以严格只读权限打开句柄，返回结构化错误原因。
    ///
    /// 若存在多个同名进程（例如崩溃重开瞬间残留的僵尸进程），依次尝试全部候选 PID，
    /// 优先返回首个可成功挂载的活跃进程；全部失败时优先上报 `AccessDenied`。
    pub fn attach_detailed() -> Result<Self, AttachError> {
        let pids = Self::find_pids(TARGET_EXE_NAME);
        if pids.is_empty() {
            return Err(AttachError::NotRunning);
        }

        let mut access_denied_err: Option<AttachError> = None;
        let mut last_other_err: Option<AttachError> = None;

        for pid in pids {
            let handle =
                // SAFETY: Win32 validates the PID. A successful read-only handle goes to Self or is closed on module lookup failure.
                unsafe { OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if handle == 0 || handle == INVALID_HANDLE_VALUE {
                // SAFETY: Read this thread's error immediately after OpenProcess fails.
                let err = unsafe { GetLastError() };
                if err == ERROR_ACCESS_DENIED {
                    access_denied_err.get_or_insert(AttachError::AccessDenied { pid });
                } else {
                    last_other_err = Some(AttachError::Other(format!(
                        "OpenProcess(PROCESS_VM_READ) failed for PID {} (err={})",
                        pid, err
                    )));
                }
                continue;
            }

            match Self::find_main_module(pid, TARGET_EXE_NAME) {
                Ok((base_address, module_size)) => {
                    return Ok(Self {
                        pid,
                        handle,
                        base_address,
                        module_size,
                    });
                }
                Err(err) => {
                    // SAFETY: Module lookup failed before ownership transferred to Self. Close this valid handle once.
                    unsafe { CloseHandle(handle) };
                    match err {
                        AttachError::AccessDenied { .. } => {
                            access_denied_err.get_or_insert(err);
                        }
                        other => {
                            last_other_err = Some(other);
                        }
                    }
                }
            }
        }

        Err(access_denied_err
            .or(last_other_err)
            .unwrap_or(AttachError::NotRunning))
    }

    /// Locate `FPSAimTrainer-Win64-Shipping.exe` and open a strictly read-only handle.
    pub fn attach() -> Result<Self, String> {
        Self::attach_detailed().map_err(|e| e.to_string())
    }

    /// 通过 `QueryFullProcessImageNameW` 只读反推目标进程可执行文件完整路径。
    pub fn executable_path(&self) -> Option<PathBuf> {
        for cap in [1024_usize, 4096_usize] {
            let mut buf = vec![0u16; cap];
            let mut len = buf.len() as u32;
            // SAFETY: Borrowed handle stays open. len counts writable u16s including room for NUL.
            // SAFETY: Only success yields a path length excluding the terminator.
            let ok = unsafe {
                QueryFullProcessImageNameW(self.handle, 0, buf.as_mut_ptr(), &mut len)
            };
            if ok != 0 && len > 0 {
                return Some(PathBuf::from(OsString::from_wide(&buf[..len as usize])));
            }
        }
        None
    }

    pub fn is_alive(&self) -> bool {
        let mut exit_code: u32 = 0;
        // SAFETY: The borrowed handle stays open and the aligned u32 output is used only on success.
        let ok = unsafe { GetExitCodeProcess(self.handle, &mut exit_code) };
        ok != 0 && exit_code == STILL_ACTIVE
    }

    #[inline]
    pub fn read_bytes(&self, address: u64, buf: &mut [u8]) -> bool {
        if !(0x10000..=0x0000_7FFF_FFFF_0000).contains(&address) || buf.is_empty() {
            return false;
        }
        let mut bytes_read: usize = 0;
        // SAFETY: Win32 checks the remote range. The exclusive slice covers exactly buf.len() bytes
        // SAFETY: and the aligned count lives through the call. Only a full read succeeds.
        let ok = unsafe {
            ReadProcessMemory(
                self.handle,
                address as *const c_void,
                buf.as_mut_ptr() as *mut c_void,
                buf.len(),
                &mut bytes_read,
            )
        };
        ok != 0 && bytes_read == buf.len()
    }

    #[inline]
    pub fn read_val<T: Copy>(&self, address: u64) -> Option<T> {
        if !(0x10000..=0x0000_7FFF_FFFF_0000).contains(&address) {
            return None;
        }
        // SAFETY: T must admit all-zero initialization. Copy alone does not enforce this.
        let mut val: T = unsafe { zeroed() };
        let mut bytes_read: usize = 0;
        // SAFETY: The borrowed handle and aligned T and usize outputs live through the synchronous read.
        // SAFETY: Only full reads are returned. Remote bytes must form a valid T, which Copy does not guarantee.
        let ok = unsafe {
            ReadProcessMemory(
                self.handle,
                address as *const c_void,
                &mut val as *mut T as *mut c_void,
                size_of::<T>(),
                &mut bytes_read,
            )
        };
        if ok != 0 && bytes_read == size_of::<T>() {
            Some(val)
        } else {
            None
        }
    }

    fn find_pids(target_lower: &str) -> Vec<u32> {
        // SAFETY: No pointers are passed. Reject failure sentinels and close the owned snapshot after enumeration.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == 0 || snap == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        // SAFETY: All fields accept zero. dwSize is set to the full structure size before enumeration.
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        let mut found = Vec::new();
        // SAFETY: The local snapshot is live and entry is aligned, exclusively writable and sized by dwSize.
        if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
            loop {
                let name = wchar_to_string(&entry.szExeFile).to_ascii_lowercase();
                if name == target_lower {
                    found.push(entry.th32ProcessID);
                }
                // SAFETY: Reuse the same sized entry while the snapshot is open. Stop before reading failed output.
                if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                    break;
                }
            }
        }
        // SAFETY: Enumeration has ended even if the first call failed. This scope owns the only snapshot handle.
        unsafe { CloseHandle(snap) };
        found
    }

    fn find_main_module(pid: u32, target_lower: &str) -> Result<(u64, usize), AttachError> {
        let snap =
            // SAFETY: Win32 validates the PID. Only a successful snapshot needs closing after enumeration.
            unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
        if snap == 0 || snap == INVALID_HANDLE_VALUE {
            // SAFETY: Capture the snapshot failure on this thread before any other Win32 call.
            let err = unsafe { GetLastError() };
            if err == ERROR_ACCESS_DENIED {
                return Err(AttachError::AccessDenied { pid });
            }
            return Err(AttachError::Other(format!(
                "CreateToolhelp32Snapshot(SNAPMODULE) failed for PID {} (err={})",
                pid, err
            )));
        }
        // SAFETY: Zero is valid for the scalar, raw pointer and array fields. Set dwSize before use.
        let mut entry: MODULEENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<MODULEENTRY32W>() as u32;

        let mut result = None;
        // SAFETY: The live snapshot writes a full, aligned entry. Its remote base is never dereferenced locally.
        if unsafe { Module32FirstW(snap, &mut entry) } != 0 {
            loop {
                let name = wchar_to_string(&entry.szModule).to_ascii_lowercase();
                if name == target_lower {
                    result = Some((entry.modBaseAddr as u64, entry.modBaseSize as usize));
                    break;
                }
                // SAFETY: The same exclusive entry retains its size. Stop on failure before consuming its fields.
                if unsafe { Module32NextW(snap, &mut entry) } == 0 {
                    break;
                }
            }
        }
        // SAFETY: Match, exhaustion and enumeration failure all reach this single close of the owned snapshot.
        unsafe { CloseHandle(snap) };
        result.ok_or_else(|| {
            AttachError::Other(format!("Failed to locate main module for PID {}", pid))
        })
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        if self.handle != 0 && self.handle != INVALID_HANDLE_VALUE {
            // SAFETY: Exclusive Drop ends all borrows. The raw handle must remain solely owned and open until here.
            unsafe { CloseHandle(self.handle) };
        }
    }
}

fn wchar_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}
