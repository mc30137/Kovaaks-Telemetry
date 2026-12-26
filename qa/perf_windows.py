"""独立桌面原生测量。无第三方依赖，不操作任何现有窗口。"""
import ctypes as c
from ctypes import wintypes as w
import json
import msvcrt
import os
import subprocess
import time
import uuid
from contextlib import contextmanager, ExitStack

kernel = c.WinDLL("kernel32", use_last_error=True)
user = c.WinDLL("user32", use_last_error=True)
user.CreateDesktopW.restype = w.HANDLE


class Startup(c.Structure):
    _fields_ = [("cb", w.DWORD), ("reserved", w.LPWSTR), ("desktop", w.LPWSTR),
                ("title", w.LPWSTR), ("coords", w.DWORD * 7), ("flags", w.DWORD),
                ("show", w.WORD), ("extra", w.WORD), ("data", c.c_void_p),
                ("stdin", w.HANDLE), ("stdout", w.HANDLE), ("stderr", w.HANDLE)]


class Process(c.Structure):
    _fields_ = [("process", w.HANDLE), ("thread", w.HANDLE),
                ("pid", w.DWORD), ("tid", w.DWORD)]


def check(ok):
    if not ok:
        raise c.WinError(c.get_last_error())


@contextmanager
def window(exe, env):
    # 只给新建的桌面读写对象/建窗等权限，不请求切换桌面。NVIDIA 需要进程
    # 启动时即使用此桌面，仅 SetThreadDesktop 可能造成 wglMakeCurrent 失败。
    with ExitStack() as stack:
        name = "KTPerf-" + uuid.uuid4().hex
        desk = user.CreateDesktopW(name, None, None, 0, 0xcf, None)
        check(desk)
        stack.callback(user.CloseDesktop, w.HANDLE(desk))
        si = Startup()
        si.cb, si.desktop, si.flags = c.sizeof(si), name, 0x100
        pi = Process()
        cmd = c.create_unicode_buffer(subprocess.list2cmdline([str(exe), "--private-desktop", name]))
        block = c.create_unicode_buffer("\0".join(k + "=" + v for k, v in sorted(env.items())) + "\0")
        with ExitStack() as child:
            def pipe(a, b):
                r, t = os.pipe()
                return (a.enter_context(os.fdopen(r, "rb", 0)),
                        b.enter_context(os.fdopen(t, "wb", 0)))

            stdin, send = pipe(child, stack)
            recv, stdout = pipe(stack, child)
            for f in (stdin, stdout):
                os.set_inheritable(f.fileno(), True)
            si.stdin = msvcrt.get_osfhandle(stdin.fileno())
            si.stderr = si.stdout = msvcrt.get_osfhandle(stdout.fileno())
            check(kernel.CreateProcessW(str(exe), cmd, None, None, True, 0x08000400, block,
                                        None, c.byref(si), c.byref(pi)))
        handle = w.HANDLE(pi.process)
        stack.callback(kernel.CloseHandle, w.HANDLE(pi.thread))
        stack.callback(kernel.CloseHandle, handle)

        def message(command=None):
            if command:
                send.write((command + "\n").encode())
                if command != "poll":
                    return
            deadline = time.monotonic() + 40
            avail = w.DWORD()
            while time.monotonic() < deadline:
                check(kernel.PeekNamedPipe(w.HANDLE(msvcrt.get_osfhandle(recv.fileno())),
                                           None, 0, None, c.byref(avail), None))
                if avail.value:
                    line = recv.readline()
                    if line.startswith(b"KT "):
                        return json.loads(line[3:])
                    if b"panicked" in line:
                        raise RuntimeError("窗口异常 " + line.decode("utf8", "replace")[:150])
                else:
                    time.sleep(.002)
            raise TimeoutError("窗口响应超时")

        try:
            yield handle, pi.pid, w.HANDLE(pi.thread), message
            message("stop")
            if kernel.WaitForSingleObject(handle, 8000) != 0:
                raise TimeoutError("窗口退出超时")
            code = w.DWORD()
            check(kernel.GetExitCodeProcess(handle, c.byref(code)))
            if code.value:
                raise RuntimeError("窗口退出码 %d" % code.value)
        finally:
            if kernel.WaitForSingleObject(handle, 0) == 258:
                # 仅终止本上下文 CreateProcessW 返回的测试进程。
                kernel.TerminateProcess(handle, 1)
                kernel.WaitForSingleObject(handle, 3000)


class CounterValue(c.Structure):
    _fields_ = [("status", w.DWORD), ("value", c.c_double)]


class CounterItem(c.Structure):
    _fields_ = [("name", w.LPWSTR), ("fmt", CounterValue)]


class GPU:
    """Windows PDH 百分比，按进程取最繁忙的 3D 引擎。缺失绝不补零。"""
    def __init__(self, pid):
        self.prefix = "pid_%d_" % pid
        self.pdh = c.WinDLL("pdh")
        self.query, self.counter = w.HANDLE(), w.HANDLE()
        self.error = self.pdh.PdhOpenQueryW(None, 0, c.byref(self.query))
        if not self.error:
            self.error = self.pdh.PdhAddEnglishCounterW(
                self.query, r"\GPU Engine(*)\Utilization Percentage", 0, c.byref(self.counter))
        if not self.error:
            self.pdh.PdhCollectQueryData(self.query)

    def close(self):
        if self.query:
            self.pdh.PdhCloseQuery(self.query)

    def read(self):
        if self.error or self.pdh.PdhCollectQueryData(self.query):
            return None
        size, count = w.DWORD(), w.DWORD()
        args = (self.counter, 0x200, c.byref(size), c.byref(count))
        get = self.pdh.PdhGetFormattedCounterArrayW
        get(*args, None)
        if not size.value:
            return None
        buf = c.create_string_buffer(size.value)
        if get(*args, buf):
            return None
        items = (CounterItem * count.value).from_buffer(buf)
        return max((i.fmt.value for i in items if i.fmt.status in (0, 1)
                    and i.name.startswith(self.prefix) and "engtype_3D" in i.name), default=None)


class Memory(c.Structure):
    _fields_ = [("size", w.DWORD), ("faults", w.DWORD), ("peak_ws", c.c_size_t),
                ("ws", c.c_size_t), ("quotas", c.c_size_t * 6), ("private", c.c_size_t)]


def resources(handle, ui):
    mem, handles = Memory(), w.DWORD()
    times = [c.c_ulonglong() for _ in range(4)]
    check(kernel.GetProcessTimes(handle, *(c.byref(f) for f in times)))
    ui_times = [c.c_ulonglong() for _ in range(4)]
    check(kernel.GetThreadTimes(ui, *(c.byref(f) for f in ui_times)))
    check(kernel.K32GetProcessMemoryInfo(handle, c.byref(mem), c.sizeof(mem)))
    check(kernel.GetProcessHandleCount(handle, c.byref(handles)))
    cycles, ui_cycles = c.c_ulonglong(), c.c_ulonglong()
    check(kernel.QueryProcessCycleTime(handle, c.byref(cycles)))
    check(kernel.QueryThreadCycleTime(ui, c.byref(ui_cycles)))
    return dict(t=time.perf_counter(), cycles=cycles.value, ui_cycles=ui_cycles.value,
                ui=(ui_times[2].value + ui_times[3].value) / 1e7,
                cpu=(times[2].value + times[3].value) / 1e7,
                private_mib=mem.private / 2**20, working_mib=mem.ws / 2**20,
                handles=handles.value, gdi=user.GetGuiResources(handle, 0),
                user=user.GetGuiResources(handle, 1))



def cycle_rates(start, end):
    # 累计 CPU 时间常有量化误差。原生周期只用来交叉核验忙闲，不能按标称频率换算占用率。
    scale = 1e6 * (end["t"] - start["t"])
    return dict(mcycles_s=(end["cycles"] - start["cycles"]) / scale,
                ui_mcycles_s=(end["ui_cycles"] - start["ui_cycles"]) / scale)


def display():
    user.GetDC.restype = w.HDC
    dc = w.HDC(user.GetDC(None))
    check(dc)
    try:
        caps = c.windll.gdi32.GetDeviceCaps
        return dict(display_px=[caps(dc, 118), caps(dc, 117)], display_hz=caps(dc, 116))
    finally:
        user.ReleaseDC(None, dc)


def system_times():
    values = [c.c_ulonglong() for _ in range(3)]
    check(kernel.GetSystemTimes(*(c.byref(v) for v in values)))
    return values[0].value, values[1].value + values[2].value


def system_pct(first, last):
    return 100 * (1 - (last[0] - first[0]) / (last[1] - first[1]))


def sample_phase(handle, ui, msg, gpu, name, seconds, log):
    """每次独立暖机，核查状态。跳过转换样本，CPU 用实际墙钟差分。"""
    msg(name)
    time.sleep(5)
    msg("poll")
    gpu.read()
    prev = resources(handle, ui)
    begin = prev.copy()
    sys_start = system_times()
    frames, rows = [], []
    for _ in range(seconds):
        time.sleep(1)
        status = msg("poll")
        times = status.pop("frames")
        frames.extend(times)
        # QA-BUG-039：托盘必须同时满足不可见和 IsIconic，原生最小化仍须可见。
        if (status["visible"] != (name != "tray") or
                status["minimized"] != (name in ("minimized", "tray")) or
                status["simulated"] != (name in ("idle", "challenge", "refresh", "refresh33")) or
                (name == "background" and status["focus"] is not False)):
            raise RuntimeError("窗口状态不符 %s %s" % (name, status))
        cur = resources(handle, ui)
        dt = cur["t"] - prev["t"]
        data = {k: v for k, v in cur.items() if k not in ("t", "cpu", "ui", "cycles", "ui_cycles")}
        data.update(cycle_rates(prev, cur))
        sys_end = system_times()
        data.update(ui_cpu_pct=100 * (cur["ui"]-prev["ui"]) / dt,
                    system_cpu_pct=system_pct(sys_start, sys_end),
                    cpu_pct=100 * (cur["cpu"] - prev["cpu"]) / dt,
                    gpu_3d_pct=gpu.read(), updates_hz=len(times) / dt)
        rows.append(data)
        log.write(json.dumps(dict(phase=name, status=status, values=data, frames=times,
                                  elapsed_s=cur["t"]-begin["t"], cpu_s=cur["cpu"])) + "\n")
        log.flush()
        prev = cur
        sys_start = sys_end
    metrics = {k: [r[k] for r in rows if r[k] is not None] for k in rows[0]}
    metrics = {k: v for k, v in metrics.items() if v}
    if frames:
        metrics["update_us"] = [f[1] for f in frames]
    if len(frames) > 1:
        metrics["interval_ms"] = [(b[0]-a[0])*1e3 for a, b in zip(frames, frames[1:])]
    elapsed = prev["t"] - begin["t"]
    metrics["ui_cpu_total_pct"] = [100 * (prev["ui"] - begin["ui"]) / elapsed]
    metrics["cpu_total_pct"] = [100 * (prev["cpu"] - begin["cpu"]) / elapsed]
    metrics["updates_total_hz"] = [len(frames) / elapsed]
    return metrics, dict(status=status, elapsed_s=elapsed, frames=len(frames),
                         gpu_samples=len(metrics.get("gpu_3d_pct", [])))


def measure(exe, env, folder, seconds, cycles=0):
    start = time.perf_counter()
    with (folder / "window.ndjson").open("x", encoding="utf8") as log, \
            window(exe, env) as (handle, pid, ui, msg), ExitStack() as stack:
        setup = msg()
        gpu = GPU(pid)
        stack.callback(gpu.close)
        first = []
        for _ in range(200):
            time.sleep(.05)
            first = msg("poll")["frames"]
            if first:
                break
        if not first:
            raise RuntimeError("没有收到首帧")
        launch = {k: [v] for k, v in setup.items() if k.endswith("_ms")}
        launch["first_update_ms"] = [first[0][0]*1e3 + first[0][1]/1e3]
        print("  GPU", setup["renderer"], flush=True)
        for i in range(cycles or 1):
            for phase in ("idle", "refresh", "refresh33", "challenge", "background", "minimized", "tray"):
                if not cycles and phase == "tray":
                    msg("restore")
                    time.sleep(1)
                if cycles and phase in ("tray", "minimized", "refresh33"):
                    continue
                key = "window_" + phase if not cycles else "cycle_%03d_" % i + phase
                values, meta = sample_phase(handle, ui, msg, gpu, phase, seconds, log)
                print(" ", key, "%.2f%% CPU, %.2f updates/s" %
                      (values["cpu_total_pct"][0], values["updates_total_hz"][0]), flush=True)
                with (folder / (key + ".json")).open("x") as out:
                    json.dump(dict(case=key, metrics=values, meta=meta), out)
        end = time.perf_counter()
    launch["close_ms"] = [(time.perf_counter() - end)*1e3]
    with (folder / "window_start.json").open("x") as out:
        json.dump(dict(case="window_start", metrics=launch,
                       meta=dict(renderer=setup["renderer"], duration_s=end-start)), out)


def direct_hide(exe, env, folder, seconds):
    """独立新进程直接关窗进托盘，无单独的最小化阶段，隐藏稳定后不轮询。"""
    with window(exe, env) as (handle, _, ui, msg):
        msg()
        time.sleep(5)
        initial = msg("poll")
        if not initial["visible"] or initial["minimized"] or not initial["frames"]:
            raise RuntimeError("独立窗口未显示")
        msg("tray")
        time.sleep(5)
        before = msg("poll")
        start = resources(handle, ui)
        time.sleep(seconds)
        end = resources(handle, ui)
        after = msg("poll")
        for state in (before, after):
            if state["visible"] or not state["minimized"] or state["simulated"]:
                raise RuntimeError("未进入隐藏状态")
        duration = end["t"] - start["t"]
        values = dict(cpu_total_pct=[100*(end["cpu"] - start["cpu"]) / duration],
                      ui_cpu_total_pct=[100*(end["ui"] - start["ui"]) / duration])
        values["updates_total_hz"] = [len(after["frames"]) / duration]
        values.update({k: [v] for k, v in cycle_rates(start, end).items()})
        print("  window_direct_hide %.2f%% CPU, %.2f%% UI" %
              (values["cpu_total_pct"][0], values["ui_cpu_total_pct"][0]), flush=True)
        with (folder / "window_direct_hide.json").open("x") as out:
            json.dump(dict(case="window_direct_hide", metrics=values, meta=dict(
                elapsed_s=duration, frames=len(after["frames"]), start=start, end=end,
                hidden=not after["visible"], polling=False, minimized=after["minimized"])), out)


def mixed(exe, env, folder, sample):
    """跨进程竞争。每轮轮换顺序，各自新建窗口，采样期间不发送控制命令。"""
    phases = ["minimized", "tray", "refresh"]
    offset = (int(env["KT_PERF_ROUND"]) - 1) % len(phases)
    for phase in phases[offset:] + phases[:offset]:
        print("  sampling +", phase, flush=True)
        with window(exe, env) as (handle, _, ui, msg):
            setup = msg()
            time.sleep(2)
            if not msg("poll")["frames"]:
                raise RuntimeError("未完成窗口初始化")
            msg(phase)
            time.sleep(5)
            before = msg("poll")
            start = resources(handle, ui)
            subdir = folder / ("mixed_" + phase)
            subdir.mkdir()
            sample(dict(env, KT_PERF_DIR=str(subdir)))
            end = resources(handle, ui)
            after = msg("poll")
            for status in (before, after):
                if (status["minimized"] != (phase in ("minimized", "tray"))
                        or status["visible"] != (phase != "tray")
                        or status["simulated"] != (phase == "refresh")):
                    raise RuntimeError("组合测试窗口状态不正确")
            seconds = end["t"] - start["t"]
            hz = len(after.pop("frames")) / seconds
            if phase == "refresh" and not hz:
                raise RuntimeError("压力窗口未重绘")
            cpu = (end["cpu"] - start["cpu"]) * 100 / seconds
            metrics = dict(cpu_total_pct=[cpu], updates_total_hz=[hz])
            metrics.update({k: [v] for k, v in cycle_rates(start, end).items()})
            with (subdir / "window.json").open("x") as out:
                json.dump(dict(case="window", metrics=metrics,
                               meta=dict(status=after, renderer=setup["renderer"], elapsed_s=seconds)), out)
