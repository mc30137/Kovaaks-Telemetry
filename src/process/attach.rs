use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};

pub const TARGET_EXE_NAME: &str = "fpsaimtrainer-win64-shipping.exe";
const STILL_ACTIVE: u32 = 259;

pub struct ProcessHandle {
    pub pid: u32,
    pub handle: HANDLE,
    pub base_address: u64,
    pub module_size: usize,
}

unsafe impl Send for ProcessHandle {}
unsafe impl Sync for ProcessHandle {}

impl ProcessHandle {
    /// 只读探测 `FPSAimTrainer-Win64-Shipping.exe` 当前是否正在运行（不打开进程句柄，仅枚举快照）。
    pub fn is_kovaaks_running() -> bool {
        Self::find_pid(TARGET_EXE_NAME).is_some()
    }

    /// Locate `FPSAimTrainer-Win64-Shipping.exe` and open a strictly read-only handle.
    pub fn attach() -> Result<Self, String> {
        let pid = Self::find_pid(TARGET_EXE_NAME)
            .ok_or_else(|| format!("Process '{}' not found", TARGET_EXE_NAME))?;

        let handle = unsafe { OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, 0, pid) };
        if handle == 0 || handle == INVALID_HANDLE_VALUE {
            return Err(format!("OpenProcess(PROCESS_VM_READ) failed for PID {}", pid));
        }

        let (base_address, module_size) = match Self::find_main_module(pid, TARGET_EXE_NAME) {
            Some(m) => m,
            None => {
                unsafe { CloseHandle(handle) };
                return Err(format!("Failed to locate main module for PID {}", pid));
            }
        };

        Ok(Self {
            pid,
            handle,
            base_address,
            module_size,
        })
    }

    pub fn is_alive(&self) -> bool {
        let mut exit_code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(self.handle, &mut exit_code) };
        ok != 0 && exit_code == STILL_ACTIVE
    }

    #[inline]
    pub fn read_bytes(&self, address: u64, buf: &mut [u8]) -> bool {
        if address < 0x10000 || address > 0x0000_7FFF_FFFF_0000 || buf.is_empty() {
            return false;
        }
        let mut bytes_read: usize = 0;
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
        if address < 0x10000 || address > 0x0000_7FFF_FFFF_0000 {
            return None;
        }
        let mut val: T = unsafe { zeroed() };
        let mut bytes_read: usize = 0;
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

    fn find_pid(target_lower: &str) -> Option<u32> {
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == 0 || snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        let mut found_pid = None;
        if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
            loop {
                let name = wchar_to_string(&entry.szExeFile).to_ascii_lowercase();
                if name == target_lower {
                    found_pid = Some(entry.th32ProcessID);
                    break;
                }
                if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                    break;
                }
            }
        }
        unsafe { CloseHandle(snap) };
        found_pid
    }

    fn find_main_module(pid: u32, target_lower: &str) -> Option<(u64, usize)> {
        let snap =
            unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
        if snap == 0 || snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: MODULEENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<MODULEENTRY32W>() as u32;

        let mut result = None;
        if unsafe { Module32FirstW(snap, &mut entry) } != 0 {
            loop {
                let name = wchar_to_string(&entry.szModule).to_ascii_lowercase();
                if name == target_lower {
                    result = Some((entry.modBaseAddr as u64, entry.modBaseSize as usize));
                    break;
                }
                if unsafe { Module32NextW(snap, &mut entry) } == 0 {
                    break;
                }
            }
        }
        unsafe { CloseHandle(snap) };
        result
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        if self.handle != 0 && self.handle != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.handle) };
        }
    }
}

fn wchar_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}
