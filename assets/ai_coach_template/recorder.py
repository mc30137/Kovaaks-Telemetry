#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Zero-video silent Windows background Raw Input + KovaaK's run recorder.

Watches for KovaaK's (FPSAimTrainer-Win64-Shipping.exe / FPSAimTrainer.exe),
captures standard Win32 WM_INPUT (RIDEV_INPUTSINK) mouse deltas & button states
while KovaaK's is running, and bundles each finished run into a compact ~35 KB
.krun.gz archive (Stats + Perf + Raw Input, ZERO video).

Pure Python 3.8+ standard library + Win32 ctypes.
"""
from __future__ import annotations

import argparse
import collections
import ctypes
import ctypes.wintypes as wt
import glob
import os
import re
import shutil
import subprocess
import struct
import sys
import threading
import time
from datetime import datetime, timedelta, timezone
from typing import Any, Callable, Deque, Dict, List, Optional, Set, Tuple

import perf_parser as pp

CST = timezone(timedelta(hours=8))
BASE_DIR = os.path.dirname(os.path.abspath(__file__))
DATA_DIR = os.path.join(BASE_DIR, "data")
NATIVE_RUNS_DIR = os.path.join(DATA_DIR, "runs")
PID_FILE = os.path.join(DATA_DIR, "recorder.pid")
LOG_FILE = os.path.join(DATA_DIR, "recorder.log")
MUTEX_NAME = "Local\\AICoachKovaaKRecorderMutex"
STOP_EVENT_NAME = "Local\\AICoachKovaaKRecorderStopEvent"
STARTUP_LNK = os.path.join(
    os.environ.get("APPDATA", ""),
    "Microsoft",
    "Windows",
    "Start Menu",
    "Programs",
    "Startup",
    "AICoachRecorder.lnk",
)

KOVAAK_EXES = {"fpsaimtrainer-win64-shipping.exe", "fpsaimtrainer.exe"}


def _resolve_route3_telemetry_exe() -> Optional[str]:
    """Locate kovaaks-telemetry.exe automatically without personal absolute paths."""
    env_exe = (os.environ.get("KOVAAKS_TELEMETRY_EXE") or "").strip()
    candidates = [
        env_exe,
        os.path.join(os.path.dirname(BASE_DIR), "kovaaks-telemetry.exe"),
        os.path.join(os.path.dirname(os.path.dirname(BASE_DIR)), "kovaaks-telemetry.exe"),
        os.path.join(os.path.dirname(BASE_DIR), "target", "release", "kovaaks-telemetry.exe"),
        shutil.which("kovaaks-telemetry.exe") or "",
    ]
    for p in candidates:
        if p and os.path.isfile(p):
            return os.path.abspath(p)
    return None


def _resolve_pyw_exe() -> str:
    return shutil.which("pyw") or shutil.which("pythonw") or sys.executable

# ---------------------------------------------------------------------------
# 新对局落盘 -> 自动增量刷新跨对话画像（ac_brief.py --sync-memory）
#
# 设计要点：
# - 防抖：每检测到一局新存档就重置“静默计时”，静默期走完才真正触发，
#   因此对局进行中（Stats.csv 尚未落盘）以及连续开局都不会写 player_profile.md；
# - 限频：两次自动同步至少间隔 AUTO_SYNC_MIN_INTERVAL_SEC，连打十局也只刷一次；
# - 互斥：与 GUI 的 AI Coach 面板、手动 --sync-memory 通过锁文件互斥，避免并发写；
# - 退出兜底：进程结束前 flush()，保证最后一局不会因为静默期没走完而漏同步。
# ---------------------------------------------------------------------------
AC_BRIEF_PY = os.path.join(BASE_DIR, "ac_brief.py")
AUTO_SYNC_QUIET_SEC = 120.0          # 最后一局落盘后的静默期（防抖窗口）
AUTO_SYNC_MIN_INTERVAL_SEC = 300.0   # 两次自动同步之间的最小间隔
AUTO_SYNC_TIMEOUT_SEC = 300.0        # 单次 --sync-memory 的最长等待时间
AUTO_SYNC_LOCK_FILE = os.path.join(DATA_DIR, ".sync_memory.lock")

# Win32 types & constants (64-bit safe)
LRESULT = ctypes.c_ssize_t
WPARAM = ctypes.c_size_t
LPARAM = ctypes.c_ssize_t
HWND = ctypes.c_void_p
HRAWINPUT = ctypes.c_void_p
HICON = ctypes.c_void_p
HCURSOR = ctypes.c_void_p
HBRUSH = ctypes.c_void_p
HMENU = ctypes.c_void_p
HINSTANCE = ctypes.c_void_p

HWND_MESSAGE = ctypes.c_void_p(-3)
WM_INPUT = 0x00FF
WM_QUIT = 0x0012
PM_REMOVE = 0x0001
QS_ALLINPUT = 0x04FF
WAIT_OBJECT_0 = 0x00000000
ERROR_ALREADY_EXISTS = 183

RID_INPUT = 0x10000003
RIM_TYPEMOUSE = 0
RIDEV_INPUTSINK = 0x00000100
RIDEV_REMOVE = 0x00000001
MOUSE_MOVE_ABSOLUTE = 0x0001

RI_MOUSE_LEFT_BUTTON_DOWN = 0x0001
RI_MOUSE_LEFT_BUTTON_UP = 0x0002
RI_MOUSE_RIGHT_BUTTON_DOWN = 0x0004
RI_MOUSE_RIGHT_BUTTON_UP = 0x0008
RI_MOUSE_MIDDLE_BUTTON_DOWN = 0x0010
RI_MOUSE_MIDDLE_BUTTON_UP = 0x0020

TH32CS_SNAPPROCESS = 0x00000002
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
STILL_ACTIVE = 259

WNDPROC = ctypes.WINFUNCTYPE(LRESULT, HWND, wt.UINT, WPARAM, LPARAM)


class RAWINPUTHEADER(ctypes.Structure):
    _fields_ = [
        ("dwType", wt.DWORD),
        ("dwSize", wt.DWORD),
        ("hDevice", wt.HANDLE),
        ("wParam", WPARAM),
    ]


class _RAWMOUSE_BUTTONS(ctypes.Structure):
    _fields_ = [("usButtonFlags", wt.USHORT), ("usButtonData", wt.USHORT)]


class _RAWMOUSE_UNION(ctypes.Union):
    _fields_ = [("ulButtons", wt.ULONG), ("buttons", _RAWMOUSE_BUTTONS)]


class RAWMOUSE(ctypes.Structure):
    _anonymous_ = ("u",)
    _fields_ = [
        ("usFlags", wt.USHORT),
        ("u", _RAWMOUSE_UNION),
        ("ulRawButtons", wt.ULONG),
        ("lLastX", wt.LONG),
        ("lLastY", wt.LONG),
        ("ulExtraInformation", wt.ULONG),
    ]


class RAWINPUT_MOUSE(ctypes.Structure):
    _fields_ = [("header", RAWINPUTHEADER), ("mouse", RAWMOUSE)]


class RAWINPUTDEVICE(ctypes.Structure):
    _fields_ = [
        ("usUsagePage", wt.USHORT),
        ("usUsage", wt.USHORT),
        ("dwFlags", wt.DWORD),
        ("hwndTarget", HWND),
    ]


class WNDCLASSEXW(ctypes.Structure):
    _fields_ = [
        ("cbSize", wt.UINT),
        ("style", wt.UINT),
        ("lpfnWndProc", WNDPROC),
        ("cbClsExtra", ctypes.c_int),
        ("cbWndExtra", ctypes.c_int),
        ("hInstance", HINSTANCE),
        ("hIcon", HICON),
        ("hCursor", HCURSOR),
        ("hbrBackground", HBRUSH),
        ("lpszMenuName", wt.LPCWSTR),
        ("lpszClassName", wt.LPCWSTR),
        ("hIconSm", HICON),
    ]


class PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [
        ("dwSize", wt.DWORD),
        ("cntUsage", wt.DWORD),
        ("th32ProcessID", wt.DWORD),
        ("th32DefaultHeapID", ctypes.c_size_t),
        ("th32ModuleID", wt.DWORD),
        ("cntThreads", wt.DWORD),
        ("th32ParentProcessID", wt.DWORD),
        ("pcPriClassBase", wt.LONG),
        ("dwFlags", wt.DWORD),
        ("szExeFile", ctypes.c_wchar * 260),
    ]


# Explicit x64 layout guard
if ctypes.sizeof(ctypes.c_void_p) == 8:
    assert ctypes.sizeof(RAWINPUTHEADER) == 24, f"Unexpected RAWINPUTHEADER size: {ctypes.sizeof(RAWINPUTHEADER)}"
    assert ctypes.sizeof(RAWMOUSE) == 24, f"Unexpected RAWMOUSE size: {ctypes.sizeof(RAWMOUSE)}"
    assert ctypes.sizeof(RAWINPUT_MOUSE) == 48, f"Unexpected RAWINPUT_MOUSE size: {ctypes.sizeof(RAWINPUT_MOUSE)}"

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

user32.DefWindowProcW.argtypes = [HWND, wt.UINT, WPARAM, LPARAM]
user32.DefWindowProcW.restype = LRESULT
user32.RegisterClassExW.argtypes = [ctypes.POINTER(WNDCLASSEXW)]
user32.RegisterClassExW.restype = wt.WORD
user32.CreateWindowExW.argtypes = [
    wt.DWORD, wt.LPCWSTR, wt.LPCWSTR, wt.DWORD,
    ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
    HWND, HMENU, HINSTANCE, ctypes.c_void_p,
]
user32.CreateWindowExW.restype = HWND
user32.DestroyWindow.argtypes = [HWND]
user32.DestroyWindow.restype = wt.BOOL
user32.RegisterRawInputDevices.argtypes = [ctypes.POINTER(RAWINPUTDEVICE), wt.UINT, wt.UINT]
user32.RegisterRawInputDevices.restype = wt.BOOL
user32.GetRawInputData.argtypes = [HRAWINPUT, wt.UINT, ctypes.c_void_p, ctypes.POINTER(wt.UINT), wt.UINT]
user32.GetRawInputData.restype = wt.UINT
user32.PeekMessageW.argtypes = [ctypes.POINTER(wt.MSG), HWND, wt.UINT, wt.UINT, wt.UINT]
user32.PeekMessageW.restype = wt.BOOL
user32.TranslateMessage.argtypes = [ctypes.POINTER(wt.MSG)]
user32.TranslateMessage.restype = wt.BOOL
user32.DispatchMessageW.argtypes = [ctypes.POINTER(wt.MSG)]
user32.DispatchMessageW.restype = LRESULT
user32.MsgWaitForMultipleObjects.argtypes = [wt.DWORD, ctypes.POINTER(wt.HANDLE), wt.BOOL, wt.DWORD, wt.DWORD]
user32.MsgWaitForMultipleObjects.restype = wt.DWORD

kernel32.GetModuleHandleW.argtypes = [wt.LPCWSTR]
kernel32.GetModuleHandleW.restype = HINSTANCE
kernel32.CreateMutexW.argtypes = [ctypes.c_void_p, wt.BOOL, wt.LPCWSTR]
kernel32.CreateMutexW.restype = wt.HANDLE
kernel32.CreateEventW.argtypes = [ctypes.c_void_p, wt.BOOL, wt.BOOL, wt.LPCWSTR]
kernel32.CreateEventW.restype = wt.HANDLE
kernel32.OpenEventW.argtypes = [wt.DWORD, wt.BOOL, wt.LPCWSTR]
kernel32.OpenEventW.restype = wt.HANDLE
kernel32.SetEvent.argtypes = [wt.HANDLE]
kernel32.SetEvent.restype = wt.BOOL
kernel32.CloseHandle.argtypes = [wt.HANDLE]
kernel32.CloseHandle.restype = wt.BOOL
kernel32.CreateToolhelp32Snapshot.argtypes = [wt.DWORD, wt.DWORD]
kernel32.CreateToolhelp32Snapshot.restype = wt.HANDLE
kernel32.Process32FirstW.argtypes = [wt.HANDLE, ctypes.POINTER(PROCESSENTRY32W)]
kernel32.Process32FirstW.restype = wt.BOOL
kernel32.Process32NextW.argtypes = [wt.HANDLE, ctypes.POINTER(PROCESSENTRY32W)]
kernel32.Process32NextW.restype = wt.BOOL
kernel32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
kernel32.OpenProcess.restype = wt.HANDLE
kernel32.GetExitCodeProcess.argtypes = [wt.HANDLE, ctypes.POINTER(wt.DWORD)]
kernel32.GetExitCodeProcess.restype = wt.BOOL
kernel32.TerminateProcess.argtypes = [wt.HANDLE, wt.UINT]
kernel32.TerminateProcess.restype = wt.BOOL
kernel32.QueryPerformanceFrequency.argtypes = [ctypes.POINTER(ctypes.c_int64)]
kernel32.QueryPerformanceFrequency.restype = wt.BOOL
kernel32.QueryPerformanceCounter.argtypes = [ctypes.POINTER(ctypes.c_int64)]
kernel32.QueryPerformanceCounter.restype = wt.BOOL

_QPC_FREQ = ctypes.c_int64()
kernel32.QueryPerformanceFrequency(ctypes.byref(_QPC_FREQ))
_QPC_HZ = max(1, _QPC_FREQ.value)


def _qpc_us() -> int:
    val = ctypes.c_int64()
    kernel32.QueryPerformanceCounter(ctypes.byref(val))
    return (val.value * 1_000_000) // _QPC_HZ


def _log(msg: str) -> None:
    os.makedirs(DATA_DIR, exist_ok=True)
    ts = datetime.now(CST).strftime("%Y-%m-%d %H:%M:%S")
    line = f"[{ts}] {msg}\n"
    try:
        if os.path.exists(LOG_FILE) and os.path.getsize(LOG_FILE) > 1024 * 1024:
            bak = LOG_FILE + ".1"
            if os.path.exists(bak):
                os.remove(bak)
            os.replace(LOG_FILE, bak)
        with open(LOG_FILE, "a", encoding="utf-8") as f:
            f.write(line)
    except (AttributeError, OSError, ValueError):
        pass


def _is_process_running(exe_names: Set[str]) -> bool:
    """Detect matching executable names using Win32 CreateToolhelp32Snapshot (zero subprocess)."""
    snap = kernel32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    if not snap or snap == ctypes.c_void_p(-1).value:
        return False
    pe = PROCESSENTRY32W()
    pe.dwSize = ctypes.sizeof(PROCESSENTRY32W)
    try:
        ok = kernel32.Process32FirstW(snap, ctypes.byref(pe))
        while ok:
            if pe.szExeFile.lower() in exe_names:
                return True
            ok = kernel32.Process32NextW(snap, ctypes.byref(pe))
    finally:
        kernel32.CloseHandle(snap)
    return False


def is_kovaak_running() -> bool:
    """Detect KovaaK's executable using Win32 CreateToolhelp32Snapshot (zero subprocess)."""
    return _is_process_running(KOVAAK_EXES)


def _ensure_route3_telemetry_running() -> None:
    """Launch the Route 3 telemetry GUI/collector alongside KovaaK's if not already running."""
    exe_path = _resolve_route3_telemetry_exe()
    if not exe_path:
        return
    if _is_process_running({"kovaaks-telemetry.exe"}):
        return
    try:
        si = subprocess.STARTUPINFO()
        si.dwFlags |= subprocess.STARTF_USESHOWWINDOW
        si.wShowWindow = 1  # SW_SHOWNORMAL
        subprocess.Popen(
            [exe_path],
            cwd=os.path.dirname(exe_path),
            startupinfo=si,
            close_fds=True,
        )
        _log("Started Route 3 telemetry engine (kovaaks-telemetry.exe).")
    except (OSError, subprocess.SubprocessError) as e:
        _log(f"WARN failed to start Route 3 telemetry engine: {e}")


def _python_launcher() -> str:
    """优先用 `py` 启动器（与手工执行 `py ac_brief.py` 保持一致），否则退回当前解释器。"""
    return shutil.which("py") or sys.executable


def _read_sync_lock_pid(lock_path: str) -> Optional[int]:
    """读取锁文件首字段中的持有者 PID（兼容 `<pid>` 与 `<pid> <timestamp>` 两种格式）。"""
    try:
        with open(lock_path, "r", encoding="ascii", errors="ignore") as f:
            first_tok = (f.read().strip().split() or [None])[0]
        if first_tok is None:
            return None
        pid = int(first_tok)
        return pid if pid > 0 else None
    except (OSError, ValueError):
        return None


def _acquire_sync_lock() -> bool:
    """抢占 --sync-memory 锁文件；支持持有者 PID 存活探测与超时兜底，避免进程崩溃后锁僵死。"""
    try:
        lock_dir = os.path.dirname(AUTO_SYNC_LOCK_FILE)
        if lock_dir:
            os.makedirs(lock_dir, exist_ok=True)
        if os.path.exists(AUTO_SYNC_LOCK_FILE):
            age = max(0.0, time.time() - os.path.getmtime(AUTO_SYNC_LOCK_FILE))
            owner_pid = _read_sync_lock_pid(AUTO_SYNC_LOCK_FILE)
            is_stale = age > AUTO_SYNC_TIMEOUT_SEC
            if not is_stale:
                if owner_pid is not None:
                    # 持有进程已退出则立即回收陈旧锁，无需苦等 300s 超时
                    is_stale = owner_pid != os.getpid() and not _is_pid_alive(owner_pid)
                else:
                    # 兼容刚创建尚未写入 PID 的极短竞态窗口，仅超过 5s 才视为陈旧空锁
                    is_stale = age > 5.0
            if is_stale:
                try:
                    os.remove(AUTO_SYNC_LOCK_FILE)
                except FileNotFoundError:
                    pass
            else:
                return False
        fd = os.open(AUTO_SYNC_LOCK_FILE, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
        try:
            payload = f"{os.getpid()} {int(time.time())}\n".encode("ascii", "ignore")
            os.write(fd, payload)
        finally:
            os.close(fd)
        return True
    except OSError:
        return False


def _release_sync_lock() -> None:
    """仅当锁文件无有效 PID 或属于当前进程时才释放，防止超时后误删其他活跃进程的锁。"""
    try:
        owner_pid = _read_sync_lock_pid(AUTO_SYNC_LOCK_FILE)
        if owner_pid is None or owner_pid == os.getpid():
            os.remove(AUTO_SYNC_LOCK_FILE)
    except OSError:
        pass


def _run_sync_memory(reason: str) -> None:
    """在独立线程里跑一次 `ac_brief.py --sync-memory`，不阻塞 Raw Input 消息泵。"""
    started = time.monotonic()
    try:
        kw: Dict[str, Any] = {
            "cwd": BASE_DIR,
            "stdout": subprocess.PIPE,
            "stderr": subprocess.PIPE,
            "timeout": AUTO_SYNC_TIMEOUT_SEC,
        }
        if os.name == "nt":
            kw["creationflags"] = 0x08000000  # CREATE_NO_WINDOW：不弹黑框
        proc = subprocess.run([_python_launcher(), AC_BRIEF_PY, "--sync-memory"], **kw)
        cost = time.monotonic() - started
        if proc.returncode == 0:
            _log(f"AUTO-SYNC ok ({reason}) rc=0 in {cost:.1f}s")
        else:
            err_lines = (proc.stderr or b"").decode("utf-8", "ignore").strip().splitlines()
            tail = err_lines[-1] if err_lines else ""
            _log(f"WARN AUTO-SYNC failed ({reason}) rc={proc.returncode} in {cost:.1f}s {tail}".rstrip())
    except (OSError, subprocess.SubprocessError) as e:
        _log(f"WARN AUTO-SYNC exception ({reason}): {e}")
    finally:
        _release_sync_lock()


class MemorySyncScheduler:
    """对“新对局落盘”事件做防抖，静默期结束后异步触发画像同步。

    时间全部使用 `time.monotonic()`，与守护循环里既有的 now 保持同一时钟源，
    避免系统时间调整导致防抖窗口提前或无限延后。
    """

    def __init__(
        self,
        enabled: bool = True,
        quiet_sec: float = AUTO_SYNC_QUIET_SEC,
        min_interval: float = AUTO_SYNC_MIN_INTERVAL_SEC,
    ):
        self.enabled = enabled
        self.quiet_sec = quiet_sec
        self.min_interval = min_interval
        self._pending_since: Optional[float] = None
        # None 表示“本次进程还没触发过”；不能用 0.0，否则开机后 monotonic 很小时
        # 首次同步会被最小间隔误挡最长 AUTO_SYNC_MIN_INTERVAL_SEC。
        self._last_fire: Optional[float] = None
        self._threads: List[threading.Thread] = []

    @property
    def pending(self) -> bool:
        return self._pending_since is not None

    def note_new_run(self, now: float, name: str = "") -> None:
        """一局新存档落盘：重置静默计时（这就是防抖的核心动作）。"""
        if not self.enabled:
            return
        self._pending_since = now
        _log(f"AUTO-SYNC pending (new run: {name}); quiet {self.quiet_sec:.0f}s")

    def tick(self, now: float) -> bool:
        """在每个采集循环里调用；静默期与限频都满足时才真正触发。"""
        if not self.enabled or self._pending_since is None:
            return False
        if now - self._pending_since < self.quiet_sec:
            return False
        if self._last_fire is not None and now - self._last_fire < self.min_interval:
            return False
        return self._fire(now, "quiet-window")

    def flush(self, wait_sec: float = 15.0) -> bool:
        """进程退出前的兜底触发：忽略静默期，确保最后一局也进画像。"""
        fired = False
        if self.enabled and self._pending_since is not None:
            fired = self._fire(time.monotonic(), "shutdown-flush")
        deadline = time.monotonic() + max(0.0, wait_sec)
        for t in self._threads:
            remain = deadline - time.monotonic()
            if remain <= 0:
                break
            t.join(remain)
        self._threads = [t for t in self._threads if t.is_alive()]
        return fired

    def _fire(self, now: float, reason: str) -> bool:
        if not os.path.isfile(AC_BRIEF_PY):
            _log("WARN AUTO-SYNC skipped: ac_brief.py not found")
            self._pending_since = None
            return False
        if not _acquire_sync_lock():
            # 已有同步在跑（GUI 面板或手动命令）：保留 pending，下个循环重试。
            _log("AUTO-SYNC deferred: another sync-memory is running")
            return False
        self._pending_since = None
        self._last_fire = now
        try:
            t = threading.Thread(target=_run_sync_memory, args=(reason,), daemon=True)
            t.start()
        except RuntimeError as e:
            _release_sync_lock()
            self._pending_since = now
            _log(f"WARN AUTO-SYNC thread launch failed ({reason}): {e}")
            return False
        self._threads = [x for x in self._threads if x.is_alive()] + [t]
        return True


def _is_pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    h = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not h:
        return False
    try:
        code = wt.DWORD()
        if kernel32.GetExitCodeProcess(h, ctypes.byref(code)):
            return code.value == STILL_ACTIVE
    finally:
        kernel32.CloseHandle(h)
    return False


def _read_pid() -> Optional[int]:
    try:
        with open(PID_FILE, encoding="utf-8") as f:
            return int(f.read().strip())
    except (OSError, ValueError):
        return None


def _safe_filename(name: str) -> str:
    cleaned = re.sub(r'[<>:"/\\|?*]+', "_", (name or "unknown").strip())
    return re.sub(r"\s+", "_", cleaned)[:60] or "run"


class RawInputCapture:
    """Hidden Win32 message-only window receiving WM_INPUT mouse packets."""

    def __init__(self, buffer_maxlen: int = 400_000):
        self.buffer: Deque[Tuple[int, int, int, int, int]] = collections.deque(maxlen=buffer_maxlen)
        self.btn_mask = 0
        self.hwnd: Optional[int] = None
        self.class_name = f"AICoachRawInput_{os.getpid()}_{int(time.time())}"
        self._wndproc_ref = WNDPROC(self._wnd_proc)
        self._registered = False
        self._buf = ctypes.create_string_buffer(256)
        self._hdr_size = ctypes.sizeof(RAWINPUTHEADER)

    def _wnd_proc(self, hwnd, msg, wparam, lparam):
        if msg == WM_INPUT:
            sz = wt.UINT(256)
            rc = user32.GetRawInputData(
                HRAWINPUT(lparam),
                RID_INPUT,
                self._buf,
                ctypes.byref(sz),
                self._hdr_size,
            )
            if rc != 0xFFFFFFFF and sz.value >= ctypes.sizeof(RAWINPUT_MOUSE):
                ri = ctypes.cast(self._buf, ctypes.POINTER(RAWINPUT_MOUSE)).contents
                if ri.header.dwType == RIM_TYPEMOUSE:
                    rm = ri.mouse
                    bf = rm.buttons.usButtonFlags
                    if bf & RI_MOUSE_LEFT_BUTTON_DOWN:
                        self.btn_mask |= 1
                    if bf & RI_MOUSE_LEFT_BUTTON_UP:
                        self.btn_mask &= ~1
                    if bf & RI_MOUSE_RIGHT_BUTTON_DOWN:
                        self.btn_mask |= 2
                    if bf & RI_MOUSE_RIGHT_BUTTON_UP:
                        self.btn_mask &= ~2
                    if bf & RI_MOUSE_MIDDLE_BUTTON_DOWN:
                        self.btn_mask |= 4
                    if bf & RI_MOUSE_MIDDLE_BUTTON_UP:
                        self.btn_mask &= ~4

                    dx, dy = 0, 0
                    if (rm.usFlags & MOUSE_MOVE_ABSOLUTE) == 0:
                        dx = int(rm.lLastX)
                        dy = int(rm.lLastY)
                    if dx != 0 or dy != 0 or bf != 0:
                        epoch_ms = int(time.time() * 1000)
                        qpc = _qpc_us()
                        self.buffer.append((epoch_ms, dx, dy, self.btn_mask, qpc))
            return 0
        return user32.DefWindowProcW(hwnd, msg, wparam, lparam)

    def start(self) -> None:
        if self.hwnd is not None:
            return
        hinst = kernel32.GetModuleHandleW(None)
        wc = WNDCLASSEXW()
        wc.cbSize = ctypes.sizeof(WNDCLASSEXW)
        wc.lpfnWndProc = self._wndproc_ref
        wc.hInstance = hinst
        wc.lpszClassName = self.class_name
        atom = user32.RegisterClassExW(ctypes.byref(wc))
        if not atom:
            err = ctypes.get_last_error()
            raise RuntimeError(f"RegisterClassExW failed: winerr={err}")

        hwnd = user32.CreateWindowExW(
            0, self.class_name, "AICoachRawInput", 0,
            0, 0, 0, 0,
            HWND_MESSAGE, None, hinst, None,
        )
        if not hwnd:
            err = ctypes.get_last_error()
            raise RuntimeError(f"CreateWindowExW failed: winerr={err}")
        self.hwnd = hwnd

        rid = RAWINPUTDEVICE()
        rid.usUsagePage = 0x01
        rid.usUsage = 0x02  # Mouse
        rid.dwFlags = RIDEV_INPUTSINK
        rid.hwndTarget = hwnd
        ok = user32.RegisterRawInputDevices(ctypes.byref(rid), 1, ctypes.sizeof(RAWINPUTDEVICE))
        if not ok:
            err = ctypes.get_last_error()
            user32.DestroyWindow(hwnd)
            self.hwnd = None
            raise RuntimeError(f"RegisterRawInputDevices failed: winerr={err}")
        self._registered = True

    def pump(self, timeout_ms: int = 200) -> None:
        msg = wt.MSG()
        while user32.PeekMessageW(ctypes.byref(msg), self.hwnd, 0, 0, PM_REMOVE):
            user32.TranslateMessage(ctypes.byref(msg))
            user32.DispatchMessageW(ctypes.byref(msg))
        user32.MsgWaitForMultipleObjects(0, None, False, timeout_ms, QS_ALLINPUT)
        while user32.PeekMessageW(ctypes.byref(msg), self.hwnd, 0, 0, PM_REMOVE):
            user32.TranslateMessage(ctypes.byref(msg))
            user32.DispatchMessageW(ctypes.byref(msg))

    def stop(self) -> None:
        if self._registered:
            rid = RAWINPUTDEVICE()
            rid.usUsagePage = 0x01
            rid.usUsage = 0x02
            rid.dwFlags = RIDEV_REMOVE
            rid.hwndTarget = None
            user32.RegisterRawInputDevices(ctypes.byref(rid), 1, ctypes.sizeof(RAWINPUTDEVICE))
            self._registered = False
        if self.hwnd is not None:
            user32.DestroyWindow(self.hwnd)
            self.hwnd = None


def _snapshot_csvs() -> Set[str]:
    if not os.path.isdir(pp.KOVAAK_STATS_DIR):
        return set()
    return {os.path.basename(p) for p in glob.glob(os.path.join(pp.KOVAAK_STATS_DIR, "* Stats.csv"))}


def _save_native_run(csv_path: str, buf: Deque[Tuple[int, int, int, int, int]]) -> Optional[str]:
    stem = os.path.basename(csv_path)[: -len(" Stats.csv")]
    perf_path = os.path.join(pp.KOVAAK_PERF_DIR, f"{stem} Performance.perf")
    perf_data = None
    if os.path.exists(perf_path):
        try:
            perf_data = pp.parse_perf_file(perf_path)
        except (OSError, ValueError, TypeError, IndexError, OverflowError, struct.error) as e:
            _log(f"WARN perf parse failed for {stem}: {e}")

    stats_data = pp.parse_stats_csv(csv_path, perf=perf_data)
    w0 = stats_data.get("window_start_epoch_ms")
    w1 = stats_data.get("window_end_epoch_ms")
    if not w0 or not w1:
        _log(f"WARN missing window for {stem}")
        return None

    t_lo = w0 - 1500
    t_hi = w1 + 1500
    sliced = [pkt for pkt in list(buf) if t_lo <= pkt[0] <= t_hi]
    trace_rows = []
    prev_qpc = sliced[0][4] if sliced else 0
    for epoch_ms, dx, dy, btn, qpc_us in sliced:
        dt_us = max(0, qpc_us - prev_qpc)
        prev_qpc = qpc_us
        trace_rows.append([epoch_ms - w0, dx, dy, btn, dt_us])

    dt_local = datetime.fromtimestamp(w0 / 1000.0, tz=CST)
    month_dir = os.path.join(NATIVE_RUNS_DIR, dt_local.strftime("%Y-%m"))
    out_name = f"{dt_local.strftime('%Y%m%d_%H%M%S')}_{_safe_filename(stats_data['scenario'])}.krun.gz"
    out_path = os.path.join(month_dir, out_name)

    payload = {
        "schema_version": "aicoach_run.v1",
        "scenario": stats_data["scenario"],
        "window_start_epoch_ms": w0,
        "window_end_epoch_ms": w1,
        "duration_ms": stats_data["duration_ms"],
        "csv_path": csv_path,
        "perf_path": perf_path if os.path.exists(perf_path) else None,
        "stats": stats_data,
        "perf": perf_data,
        "trace_format": "rel_ms_dx_dy_btn_dt_us",
        "trace": trace_rows,
    }
    pp.write_krun_gz(out_path, payload)
    fsize = os.path.getsize(out_path)
    _log(
        f"SAVED {out_name} | scenario={stats_data['scenario']} score={stats_data['facts'].get('score')} "
        f"samples={len(trace_rows)} size={fsize/1024:.1f}KB"
    )
    return out_path


def _scan_and_save_new_csvs(
    known_csvs: Set[str],
    cap: RawInputCapture,
    on_saved: Optional[Callable[[str], None]] = None,
) -> None:
    cur_csvs = _snapshot_csvs()
    new_names = sorted(cur_csvs - known_csvs)
    if new_names:
        time.sleep(0.5)  # Allow .perf and .csv flush to complete
        for fn in new_names:
            known_csvs.add(fn)
            csv_p = os.path.join(pp.KOVAAK_STATS_DIR, fn)
            try:
                saved = _save_native_run(csv_p, cap.buffer)
            except (OSError, ValueError, TypeError, KeyError, IndexError, OverflowError, struct.error) as e:
                _log(f"ERROR saving run {fn}: {e}")
                continue
            # 只有真正落盘成功才告知调度器，避免解析失败也去刷新画像。
            if saved and on_saved is not None:
                try:
                    on_saved(saved)
                except Exception as e:  # 可注入的回调不能阻断后续采集。
                    _log(f"WARN auto-sync hook failed for {fn}: {e}")


def _make_sync_hook(sync: MemorySyncScheduler) -> Callable[[str], None]:
    """把“新存档落盘”转成调度器的防抖事件（回调里只记时间，不阻塞采集）。"""

    def _hook(path: str) -> None:
        sync.note_new_run(time.monotonic(), os.path.basename(path))

    return _hook


def run_daemon(auto_sync: bool = True) -> None:
    """Main silent daemon loop: watch KovaaK's -> capture Raw Input -> save .krun.gz."""
    mutex = kernel32.CreateMutexW(None, False, MUTEX_NAME)
    if kernel32.GetLastError() == ERROR_ALREADY_EXISTS:
        if mutex:
            kernel32.CloseHandle(mutex)
        return

    stop_ev = kernel32.CreateEventW(None, True, False, STOP_EVENT_NAME)
    os.makedirs(DATA_DIR, exist_ok=True)
    with open(PID_FILE, "w", encoding="utf-8") as f:
        f.write(str(os.getpid()))
    _log(f"Recorder daemon started (pid={os.getpid()})")

    cap: Optional[RawInputCapture] = None
    known_csvs = _snapshot_csvs()
    sync = MemorySyncScheduler(enabled=auto_sync)
    sync_hook = _make_sync_hook(sync)
    last_csv_scan = 0.0
    last_proc_check = 0.0
    kovaak_active = False
    grace_until = 0.0

    try:
        while True:
            if stop_ev and kernel32.WaitForSingleObject(stop_ev, 0) == WAIT_OBJECT_0:
                _log("Stop event signaled, shutting down cleanly.")
                break

            now = time.monotonic()
            if now - last_proc_check >= 2.0:
                last_proc_check = now
                running = is_kovaak_running()
                if running and not kovaak_active:
                    kovaak_active = True
                    known_csvs = _snapshot_csvs()
                    cap = RawInputCapture()
                    try:
                        cap.start()
                        _log("KovaaK's detected -> Raw Input capture started.")
                    except Exception as e:  # ctypes 及 Windows 消息泵边界，启动失败回退。
                        _log(f"ERROR starting Raw Input capture: {e}")
                        cap = None
                    _ensure_route3_telemetry_running()
                elif not running and kovaak_active:
                    kovaak_active = False
                    grace_until = now + 3.0
                    _log("KovaaK's exited -> waiting 3s grace window for final CSV flush.")

            if cap is not None:
                cap.pump(timeout_ms=200)
                if now - last_csv_scan >= 0.5:
                    last_csv_scan = now
                    _scan_and_save_new_csvs(known_csvs, cap, sync_hook)
                if not kovaak_active and now >= grace_until:
                    cap.stop()
                    cap = None
                    _log("Raw Input capture stopped (KovaaK's idle).")
            else:
                if stop_ev:
                    rc = kernel32.WaitForSingleObject(stop_ev, 2000)
                    if rc == WAIT_OBJECT_0:
                        _log("Stop event signaled while idle, exiting.")
                        break
                else:
                    time.sleep(2.0)
            # 放在采集/空闲分支之外：KovaaK's 已关闭、采集已停止时，
            # 静默期走完仍要能触发画像同步（否则守卫进程会一直挂着 pending）。
            sync.tick(time.monotonic())
    finally:
        # 退出前兜底：即使静默期没走完，也让最后一局进画像
        sync.flush()
        if cap is not None:
            cap.stop()
        if os.path.exists(PID_FILE):
            try:
                os.remove(PID_FILE)
            except OSError:
                pass
        if stop_ev:
            kernel32.CloseHandle(stop_ev)
        if mutex:
            kernel32.CloseHandle(mutex)


def cmd_launch(launch_args: List[str], auto_sync: bool = True) -> int:
    """Launch KovaaK's (e.g. via Steam %command%), record during session, exit on close."""
    if not launch_args:
        print("用法: recorder.py --launch <exe> [args...] (Steam 启动选项: pyw \"...\\recorder.py\" --launch %command%)")
        return 1

    mutex = kernel32.CreateMutexW(None, False, MUTEX_NAME)
    if kernel32.GetLastError() == ERROR_ALREADY_EXISTS:
        if mutex:
            kernel32.CloseHandle(mutex)
        return subprocess.call(launch_args)

    stop_ev = kernel32.CreateEventW(None, True, False, STOP_EVENT_NAME)
    os.makedirs(DATA_DIR, exist_ok=True)
    with open(PID_FILE, "w", encoding="utf-8") as f:
        f.write(str(os.getpid()))

    exe_hint = os.path.basename(launch_args[0]).lower()
    is_kovaak_cmd = "fpsaimtrainer" in exe_hint
    known_csvs = _snapshot_csvs()
    sync = MemorySyncScheduler(enabled=auto_sync)
    sync_hook = _make_sync_hook(sync)
    cap = RawInputCapture()
    try:
        cap.start()
        _log(f"Launch-mode started (pid={os.getpid()}, cmd={launch_args[0]})")
        proc = subprocess.Popen(launch_args)
        _ensure_route3_telemetry_running()
    except Exception as e:  # 原生采集/子进程边界，确保异常后释放句柄与 PID。
        _log(f"ERROR in --launch startup: {e}")
        cap.stop()
        if os.path.exists(PID_FILE):
            try:
                os.remove(PID_FILE)
            except OSError:
                pass
        if stop_ev:
            kernel32.CloseHandle(stop_ev)
        if mutex:
            kernel32.CloseHandle(mutex)
        return 1

    last_csv_scan = 0.0
    last_proc_check = 0.0
    saw_kovaak = False
    proc_exited_at: Optional[float] = None
    grace_until: Optional[float] = None

    try:
        while True:
            if stop_ev and kernel32.WaitForSingleObject(stop_ev, 0) == WAIT_OBJECT_0:
                _log("Stop event signaled during launch-mode.")
                break

            cap.pump(timeout_ms=200)
            now = time.monotonic()
            if now - last_csv_scan >= 0.5:
                last_csv_scan = now
                _scan_and_save_new_csvs(known_csvs, cap, sync_hook)
            sync.tick(now)

            if now - last_proc_check >= 1.0:
                last_proc_check = now
                p_done = proc.poll() is not None
                k_alive = is_kovaak_running() if is_kovaak_cmd else False
                if k_alive:
                    saw_kovaak = True

                if grace_until is None:
                    if p_done:
                        if proc_exited_at is None:
                            proc_exited_at = now
                        if not is_kovaak_cmd:
                            grace_until = now + 0.5
                        elif not k_alive and (saw_kovaak or (now - proc_exited_at) >= 12.0):
                            grace_until = now + 3.0
                elif now >= grace_until:
                    break
        return proc.returncode if proc.poll() is not None else 0
    finally:
        _scan_and_save_new_csvs(known_csvs, cap, sync_hook)
        # 退出前兜底同步：Launch 模式常在打完最后一局 3s 后就退出，
        # 只有这里 flush 才能保证该局进画像。
        sync.flush()
        cap.stop()
        if os.path.exists(PID_FILE):
            try:
                os.remove(PID_FILE)
            except OSError:
                pass
        if stop_ev:
            kernel32.CloseHandle(stop_ev)
        if mutex:
            kernel32.CloseHandle(mutex)
        _log("Launch-mode exited cleanly (0 idle footprint).")


def cmd_session(wait_sec: float = 60.0, auto_sync: bool = True) -> int:
    """Single-session recorder: wait for KovaaK's, record until exit, then terminate."""
    mutex = kernel32.CreateMutexW(None, False, MUTEX_NAME)
    if kernel32.GetLastError() == ERROR_ALREADY_EXISTS:
        if mutex:
            kernel32.CloseHandle(mutex)
        return 0

    stop_ev = kernel32.CreateEventW(None, True, False, STOP_EVENT_NAME)
    os.makedirs(DATA_DIR, exist_ok=True)
    with open(PID_FILE, "w", encoding="utf-8") as f:
        f.write(str(os.getpid()))
    _log(f"Session-mode waiting for KovaaK's (pid={os.getpid()})")

    cap: Optional[RawInputCapture] = None
    known_csvs = _snapshot_csvs()
    sync = MemorySyncScheduler(enabled=auto_sync)
    sync_hook = _make_sync_hook(sync)
    t_start = time.monotonic()
    kovaak_seen = False
    grace_until: Optional[float] = None
    last_csv_scan = 0.0
    last_proc_check = 0.0

    try:
        while True:
            if stop_ev and kernel32.WaitForSingleObject(stop_ev, 0) == WAIT_OBJECT_0:
                break
            now = time.monotonic()
            if now - last_proc_check >= 1.5:
                last_proc_check = now
                running = is_kovaak_running()
                if running and not kovaak_seen:
                    kovaak_seen = True
                    known_csvs = _snapshot_csvs()
                    cap = RawInputCapture()
                    cap.start()
                    _log("Session-mode: KovaaK's running -> capture started.")
                    _ensure_route3_telemetry_running()
                elif not running and kovaak_seen and grace_until is None:
                    grace_until = now + 3.0
                elif not kovaak_seen and (now - t_start) >= wait_sec:
                    _log("Session-mode: KovaaK's did not start within timeout, exiting.")
                    break

            if cap is not None:
                cap.pump(timeout_ms=200)
                if now - last_csv_scan >= 0.5:
                    last_csv_scan = now
                    _scan_and_save_new_csvs(known_csvs, cap, sync_hook)
                sync.tick(now)
                if grace_until is not None and now >= grace_until:
                    break
            else:
                time.sleep(1.0)
        return 0
    finally:
        if cap is not None:
            _scan_and_save_new_csvs(known_csvs, cap, sync_hook)
        sync.flush()
        if cap is not None:
            cap.stop()
        if os.path.exists(PID_FILE):
            try:
                os.remove(PID_FILE)
            except OSError:
                pass
        if stop_ev:
            kernel32.CloseHandle(stop_ev)
        if mutex:
            kernel32.CloseHandle(mutex)
        _log("Session-mode exited cleanly.")


def cmd_test_rawinput(seconds: float) -> int:
    print(f"Testing Win32 WM_INPUT Raw Input registration for {seconds:.1f}s...")
    cap = RawInputCapture()
    cap.start()
    print(f"  RegisterRawInputDevices OK (hwnd={cap.hwnd}, 64-bit structs verified)")
    t_end = time.monotonic() + seconds
    while time.monotonic() < t_end:
        cap.pump(timeout_ms=100)
    cap.stop()
    n = len(cap.buffer)
    print(f"  Captured {n} packets in {seconds:.1f}s (move mouse during test to see packets).")
    return 0


def cmd_start() -> int:
    pid = _read_pid()
    if pid and _is_pid_alive(pid):
        print(f"后台录制服务已在运行中 (PID={pid})")
        return 0
    pyw = _resolve_pyw_exe()
    if not os.path.exists(pyw):
        pyw = sys.executable
    DETACHED_PROCESS = 0x00000008
    CREATE_NO_WINDOW = 0x08000000
    subprocess.Popen(
        [pyw, os.path.abspath(__file__), "--daemon"],
        cwd=BASE_DIR,
        creationflags=DETACHED_PROCESS | CREATE_NO_WINDOW,
        close_fds=True,
    )
    for _ in range(15):
        time.sleep(0.2)
        new_pid = _read_pid()
        if new_pid and _is_pid_alive(new_pid):
            print(f"已启动静默后台录制服务 (PID={new_pid})")
            return 0
    print("警告：已触发启动命令，但未检测到 PID 文件，请检查 data/recorder.log。")
    return 1


def cmd_stop() -> int:
    pid = _read_pid()
    if not pid or not _is_pid_alive(pid):
        if os.path.exists(PID_FILE):
            os.remove(PID_FILE)
        print("后台录制服务未在运行。")
        return 0
    EVENT_MODIFY_STATE = 0x0002
    ev = kernel32.OpenEventW(EVENT_MODIFY_STATE, False, STOP_EVENT_NAME)
    if ev:
        kernel32.SetEvent(ev)
        kernel32.CloseHandle(ev)
        for _ in range(15):
            time.sleep(0.2)
            if not _is_pid_alive(pid):
                print(f"已优雅停止后台录制服务 (PID={pid})")
                return 0
    h = kernel32.OpenProcess(0x0001, False, pid)
    if h:
        kernel32.TerminateProcess(h, 0)
        kernel32.CloseHandle(h)
        if os.path.exists(PID_FILE):
            os.remove(PID_FILE)
        print(f"已终止后台录制服务 (PID={pid})")
        return 0
    return 1


def cmd_install() -> int:
    pyw = _resolve_pyw_exe()
    script_p = os.path.abspath(__file__)
    ps_cmd = (
        f'$ws = New-Object -ComObject WScript.Shell; '
        f'$s = $ws.CreateShortcut("{STARTUP_LNK}"); '
        f'$s.TargetPath = "{pyw}"; '
        f'$s.Arguments = \'"{script_p}" --daemon\'; '
        f'$s.WorkingDirectory = "{BASE_DIR}"; '
        f'$s.Description = "AI Coach KovaaK Silent Raw Input Recorder"; '
        f'$s.Save()'
    )
    r = subprocess.run(["powershell", "-NoProfile", "-Command", ps_cmd], capture_output=True, text=True)
    if r.returncode != 0 or not os.path.exists(STARTUP_LNK):
        print(f"安装开机自启失败: {r.stderr}")
        return 1
    print(f"已安装开机自启快捷方式: {STARTUP_LNK}")
    return 0


def cmd_uninstall() -> int:
    if os.path.exists(STARTUP_LNK):
        os.remove(STARTUP_LNK)
        print(f"已移除开机自启快捷方式: {STARTUP_LNK}")
    else:
        print("未检测到开机自启快捷方式。")
    return 0


def get_recorder_status() -> Dict[str, Any]:
    pid = _read_pid()
    alive = _is_pid_alive(pid) if pid else False
    autostart = os.path.exists(STARTUP_LNK)
    files = glob.glob(os.path.join(NATIVE_RUNS_DIR, "**", "*.krun.gz"), recursive=True)
    tot_bytes = sum(os.path.getsize(f) for f in files if os.path.exists(f))
    last_log = None
    if os.path.exists(LOG_FILE):
        try:
            with open(LOG_FILE, encoding="utf-8", errors="ignore") as f:
                lines = [ln.strip() for ln in f if ln.strip()]
                if lines:
                    last_log = lines[-1]
        except OSError:
            pass
    return {
        "running": alive,
        "pid": pid if alive else None,
        "autostart": autostart,
        "startup_lnk": STARTUP_LNK,
        "native_count": len(files),
        "native_mb": tot_bytes / (1024.0 * 1024.0),
        "kovaak_running": is_kovaak_running(),
        "last_log": last_log,
    }


def cmd_status() -> int:
    st = get_recorder_status()
    print("=== AI Coach 静默后台录制器状态 ===")
    print(f"运行状态: {'✅ 运行中 (PID=' + str(st['pid']) + ')' if st['running'] else '❌ 未运行'}")
    print(f"开机自启: {'✅ 已安装 (' + st['startup_lnk'] + ')' if st['autostart'] else '❌ 未安装'}")
    print(f"KovaaK's 进程: {'🎮 运行中' if st['kovaak_running'] else '⏸️ 未启动'}")
    print(f"本地极简存档 (.krun.gz): {st['native_count']} 局，共 {st['native_mb']:.2f} MB（无录像）")
    if st["last_log"]:
        print(f"最近日志: {st['last_log']}")
    return 0


def main() -> int:
    try:
        sys.stdout.reconfigure(encoding="utf-8")
    except (AttributeError, OSError, ValueError):
        pass
    ap = argparse.ArgumentParser(description="AI Coach KovaaK 静默后台录制器")
    ap.add_argument("--daemon", action="store_true", help="后台守护模式运行")
    ap.add_argument("--session", action="store_true", help="单次会话模式（等待 KovaaK's 启动，关闭后自动退出）")
    # argparse 会对 help 字符串做 % 格式化，字面量 %command% 必须写成 %%command%%
    ap.add_argument("--launch", nargs=argparse.REMAINDER, help="随 KovaaK's 启动（用于 Steam 启动选项: --launch %%command%%）")
    ap.add_argument("--start", action="store_true", help="静默启动后台录制")
    ap.add_argument("--stop", action="store_true", help="停止后台录制")
    ap.add_argument("--status", action="store_true", help="查看录制器状态")
    ap.add_argument("--install", action="store_true", help="安装 Windows 开机自启")
    ap.add_argument("--uninstall", action="store_true", help="卸载 Windows 开机自启")
    ap.add_argument("--test-rawinput", type=float, metavar="SEC", help="测试 Win32 WM_INPUT 捕获 N 秒")
    ap.add_argument("--no-auto-sync", action="store_true", help="新对局落盘后不自动刷新 player_profile.md")
    args = ap.parse_args()

    # 自动画像同步默认开启；--no-auto-sync 供排障或批量导入历史局时关闭。
    auto_sync = not args.no_auto_sync

    if args.launch is not None:
        return cmd_launch(args.launch, auto_sync=auto_sync)
    if args.session:
        return cmd_session(auto_sync=auto_sync)
    if args.daemon:
        run_daemon(auto_sync=auto_sync)
        return 0
    if args.test_rawinput is not None:
        return cmd_test_rawinput(args.test_rawinput)
    if args.install:
        return cmd_install()
    if args.uninstall:
        return cmd_uninstall()
    if args.start:
        return cmd_start()
    if args.stop:
        return cmd_stop()
    return cmd_status()


if __name__ == "__main__":
    raise SystemExit(main())
