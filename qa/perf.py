"""Windows Release 基准。用 python qa/perf.py --help 查看用法。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from datetime import datetime, timezone

ROOT = Path(__file__).resolve().parents[1]


def write(path, obj):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(obj, ensure_ascii=False, indent=2, allow_nan=False), encoding="utf8")
    tmp.replace(path)


def snapshot(src, dst):
    """仅拷贝根和下一层的普通 JSON 文件，拒绝重解析点和外部侧车引用。"""
    def linked(path):
        return bool(getattr(path.lstat(), "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)

    if linked(src) or not src.is_dir():
        raise ValueError("需要普通 sessions 目录")
    digests, rates, flags = [], [], {}
    reports = sides = size = matched = 0
    entries = list(src.iterdir())
    files = [p for p in entries if not linked(p) and p.is_file()]
    for p in entries:
        if not linked(p) and p.is_dir():
            files.extend(p.iterdir())
    for path in sorted(files):
        if linked(path) or path.suffix.lower() != ".json" or not path.is_file():
            continue
        raw = path.read_bytes()
        obj = json.loads(raw)
        if not isinstance(obj, dict):
            continue
        if "session_meta" in obj:
            ref = obj.get("replay_file")
            if ref and (not isinstance(ref, str) or ref in (".", "..")
                        or any(c in ref for c in ":/\\")):
                raise ValueError("拒绝外部回放路径")
            reports += 1
            meta = obj["session_meta"]
            ic = meta.get("integrity_check", {})
            matched += int(bool(ic.get("perf_file_matched")))
            hz = meta.get("sampling_rate_hz")
            if isinstance(hz, (int, float)) and hz > 0:
                rates.append(hz)
            for key in ("pause_detected", "incomplete_frame_data", "duration_unverified"):
                counts = flags.setdefault(key, [0, 0])
                counts[0] += int(key in ic)
                counts[1] += int(bool(ic.get(key)))
        elif "replay_version" in obj:
            sides += 1
        else:
            continue
        out = dst / path.relative_to(src)
        out.parent.mkdir(exist_ok=True, parents=True)
        with out.open("xb") as f:
            f.write(raw)
        size += len(raw)
        digests.append(hashlib.sha256(raw).digest())
    if not reports:
        raise ValueError("没有可用报告")
    return dict(reports=reports, sidecars=sides, bytes=size, matched=matched,
                digest=hashlib.sha256(b"".join(sorted(digests))).hexdigest(),
                reported_hz=sorted(rates), integrity_available_true=flags)


@contextmanager
def fixtures(source):
    env = {k: v for k, v in os.environ.items() if not k.startswith("KT_PERF_")}
    with tempfile.TemporaryDirectory(prefix="KTPerf-") as temp:
        corpus = None
        if source:
            dst = Path(temp) / "sessions"
            corpus = snapshot(source, dst)
            env["KT_PERF_SESSIONS"] = str(dst)
        yield env, corpus



def text(*args):
    return subprocess.check_output(args, cwd=ROOT, encoding="utf8", errors="replace").strip()


def ensure_toolchain():
    # 桌面应用派生的 PowerShell 有时尚未继承 rustup 的 PATH，修改仅限本次进程。
    if not shutil.which("cargo") or not shutil.which("rustc"):
        tools = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo") / "bin"
        if (tools / "cargo.exe").is_file() and (tools / "rustc.exe").is_file():
            os.environ["PATH"] = os.environ.get("PATH", "") + os.pathsep + str(tools)
        else:
            raise RuntimeError("请先安装 Rust 并确认 cargo、rustc 在 PATH 或 CARGO_HOME/bin 中")


def environment():
    import winreg
    import ctypes as c
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE,
                        r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
        cpu = winreg.QueryValueEx(key, "ProcessorNameString")[0].strip()
    mem = (c.c_ulonglong * 8)()
    mem[0] = c.sizeof(mem)
    if not c.windll.kernel32.GlobalMemoryStatusEx(c.byref(mem)):
        raise c.WinError()
    video = None
    try:
        video = text("nvidia-smi", "--query-gpu=name,driver_version", "--format=csv,noheader")
    except (OSError, subprocess.CalledProcessError):
        pass
    return dict(cpu=cpu, logical=os.cpu_count(), ram_mib=mem[1] // 2**20, gpu=video,
                power=text("powercfg", "/getactivescheme").split(":")[-1].strip().split()[0],
                os=platform.version(), rust=text("rustc", "-vV"), cargo=text("cargo", "-V"),
                python=platform.python_version(), profile="release", rustflags=os.getenv("RUSTFLAGS", ""))


def build(suite, env):
    # 不覆盖正式 target/release，先完成全部编译，再单独运行测试 exe。
    target = ROOT / "target/perf"
    targets = {}
    if suite in ("core", "full", "history", "sampling", "mixed"):
        args = ["test", "--no-run"]
        if suite not in ("sampling", "mixed"):
            args += ["--lib", "--test", "performance_audit_test"]
        if suite != "history":
            args += ["--test", "perf_sampling"]
        targets.update(compile_targets(args, env, target))
    if suite in ("window", "full", "soak", "mixed"):
        targets.update(compile_targets(["build", "--example", "perf_window"], env, target))
    return targets


def compile_targets(args, env, target):
    cmd = ["cargo"] + args + ["--locked", "--release", "-j", "4", "--target-dir", str(target),
                             "--message-format=json-render-diagnostics"]
    log = subprocess.check_output(cmd, env=env, cwd=ROOT)
    targets = {}
    for line in log.splitlines():
        row = json.loads(line)
        if row.get("executable") and (row["profile"]["test"] or "example" in row["target"]["kind"]):
            targets[row["target"]["name"]] = row["executable"]
    return targets


def workloads(suite):
    jobs = []
    if suite in ("sampling", "core", "full", "mixed"):
        jobs.append(("perf_sampling", "measure_daemon_sampling"))
    if suite in ("history", "core", "full"):
        jobs.extend([("performance_audit_test", "measure_500hz_component_costs"),
                     ("kovaaks_telemetry", "measure_diagnosis_cache_audit56"),
                     ("kovaaks_telemetry", "measure_ui_v2_history_drawer"),
                     ("kovaaks_telemetry", "measure_windows_history")])
    if suite in ("window", "full", "soak"):
        jobs.append(("perf_window", "native"))
    return jobs


def run_test(cmd, env, corpus):
    res = subprocess.run(cmd, env=env, cwd=ROOT, capture_output=True, timeout=900)
    if res.returncode or b"1 passed;" not in res.stdout:
        # 失败日志可能含私有路径，不写入结果或报告。
        if not corpus:
            sys.stderr.buffer.write(res.stdout + res.stderr)
        raise RuntimeError("基准未成功执行 " + cmd[1] + " (exit %s)" % res.returncode)


def benchmark(args):
    import perf_windows as win
    import perf_report
    suite = args.suite
    stamp = datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%SZ")
    out = ROOT / "target" / "perf-results" / ("%s-%s" % (stamp, suite))
    out.mkdir(parents=True)
    print("Results", out, flush=True)
    cfg = dict(suite=suite, rounds=args.rounds, seconds=args.seconds,
               window_seconds=args.window_seconds, cycles=args.cycles if suite == "soak" else 0)
    info = dict(schema=1, start_utc=stamp, config=cfg, environment=environment(), completed=False,
                commit=text("git", "rev-parse", "HEAD"), dirty=bool(text("git", "status", "--porcelain")),
                lock_sha256=hashlib.sha256((ROOT/"Cargo.lock").read_bytes()).hexdigest(), runs=[])
    if suite in ("window", "soak", "full", "mixed"):
        info["environment"].update(win.display())
    write(out / "manifest.json", info)
    with fixtures(args.sessions) as (env, corpus):
        info["snapshot"] = corpus
        targets = build(suite, env)
        info["executables"] = {k: hashlib.sha256(Path(p).read_bytes()).hexdigest()
                               for k, p in targets.items()}
        write(out / "manifest.json", info)
        time.sleep(5)
        for r in range(1, cfg["rounds"] + 1):
            folder = out / ("round-%02d" % r)
            folder.mkdir()
            env.update(KT_PERF_DIR=str(folder), KT_PERF_ROUND=str(r), KT_PERF_SECONDS=str(args.seconds))
            jobs = workloads(suite)
            if r % 2 == 0:
                jobs.reverse()
            for target, test in jobs:
                print("Round", r, test, flush=True)
                before = win.system_times()
                t = time.monotonic()
                if test == "native":
                    win.measure(targets[target], env, folder, args.window_seconds, cfg["cycles"])
                    if not cfg["cycles"]:
                        win.direct_hide(targets[target], env, folder, args.window_seconds)
                else:
                    cmd = [targets[target], test, "--ignored", "--test-threads=1"]
                    if suite == "mixed":
                        win.mixed(targets["perf_window"], env, folder, lambda e: run_test(cmd, e, corpus))
                    else:
                        run_test(cmd, env, corpus)
                busy = win.system_pct(before, win.system_times())
                info["runs"].append(dict(round=r, test=test, wall_s=time.monotonic()-t,
                                         system_busy_pct=busy))
                write(out / "manifest.json", info)
                time.sleep(1)
    result = perf_report.summarize(out, info)
    write(out / "summary.json", result)
    perf_report.write_tables(out, info, result)
    info["completed"] = True
    write(out / "manifest.json", info)
    print("Completed", out, flush=True)
    codes = []
    if args.baseline:
        codes.append(perf_report.compare(args.baseline, out))
    if args.check_tray:
        codes.append(perf_report.check_tray(out))
    return 1 if 1 in codes else 2 if 2 in codes else 0


def main():
    if not sys.stdout.isatty():
        sys.stdout.reconfigure(encoding="utf8")
    parser = argparse.ArgumentParser(description="Windows Release 性能专项，默认仅合成数据，无需启动游戏")
    parser.add_argument("--suite", choices=("core", "sampling", "history", "window", "full", "soak", "mixed"),
                        default="core", help="full 增加原生隔离桌面；soak 循环四种原生状态")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--seconds", type=int, default=20, help="每段采集时长")
    parser.add_argument("--window-seconds", type=int, default=None, help="每个窗口状态的采样秒数")
    parser.add_argument("--cycles", type=int, default=10, help="长测循环次数")
    parser.add_argument("--sessions", type=Path, help="可选，只读复制指定目录的报告和回放 JSON")
    parser.add_argument("--baseline", type=Path, help="可选，和已有结果目录比较")
    parser.add_argument("--summarize", type=Path, help="根据原始结果重建报告")
    parser.add_argument("--compare", nargs=2, type=Path, metavar=("OLD", "NEW"), help="只比较两个结果目录")
    parser.add_argument("--check-tray", type=Path, nargs="?", const=True, metavar="RESULT",
                        help="在 window/full 后检查隐藏 UI 占用，或提供已有结果目录只读检查。0 通过，1 疑似回归，2 复核")
    args = parser.parse_args()
    if args.check_tray:
        if args.summarize or args.compare:
            parser.error("--check-tray 不与 --summarize、--compare 混用")
        if isinstance(args.check_tray, Path):
            if args.baseline:
                parser.error("只读检查已有结果时不能指定 --baseline")
            import perf_report
            return perf_report.check_tray(args.check_tray)
        if args.suite not in ("window", "full") or args.rounds < 3:
            parser.error("--check-tray 需要 --suite window 或 full，至少三轮")
    if args.summarize:
        import perf_report
        info = perf_report.read(args.summarize / "manifest.json")
        result = perf_report.summarize(args.summarize, info)
        write(args.summarize / "summary.json", result)
        perf_report.write_tables(args.summarize, info, result)
        return 0
    if args.compare:
        import perf_report
        return perf_report.compare(*args.compare)
    if args.suite == "soak":
        args.rounds = 1
    if args.window_seconds is None:
        args.window_seconds = 40 if args.suite == "soak" else 20
    if not (1 <= args.rounds <= 50 and 1 <= args.seconds <= 300 and
            1 <= args.window_seconds <= 600 and 1 <= args.cycles <= 100):
        parser.error("轮次、时长或循环次数超出范围")
    ensure_toolchain()
    return benchmark(args)


if __name__ == "__main__":
    sys.exit(main())
