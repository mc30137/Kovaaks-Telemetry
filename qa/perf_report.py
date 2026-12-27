"""比较独立轮次，保留原始长尾。不把同轮数千帧当作独立版本重复。"""
import json
import math
from collections import defaultdict
from statistics import median, mean


def read(path):
    return json.loads(path.read_text(encoding="utf8"))


def stats(samples):
    if not samples or not all(type(v) in (int, float) and math.isfinite(v) and v >= 0
                              for v in samples):
        raise ValueError("需要有限、非负、非空的计时或资源样本")
    ordered = sorted(samples)
    return dict(n=len(samples), mean=mean(samples), p50=median(samples),
                p95=ordered[math.ceil(.95 * len(samples))-1],
                p99=ordered[math.ceil(.99 * len(samples))-1], maximum=ordered[-1])


def required(info):
    cfg = info["config"]
    suite = cfg["suite"]
    cases = set()
    if suite == "mixed":
        cases.update("mixed_" + phase + "_" + case for phase in ("minimized", "tray", "refresh")
                     for case in ("window", "sampling_idle", "sampling_loaded", "sampling_diagnostic", "sampling_spill"))
    if suite in ("sampling", "core", "full"):
        cases.update("sampling_" + label for label in ("idle", "loaded", "diagnostic", "spill"))
    if suite in ("history", "core", "full"):
        cases.update("component_" + label for label in ("ring_push_batch", "ring_drain_batch",
                     "analyze_report", "replay_build_json", "replay_json_decode"))
        cases.update(("diagnosis_1000", "diagnosis_10000", "drawer_250", "drawer_2000",
                      "drawer_10000", "history_charts", "history_1000", "history_10000"))
        if info["snapshot"]:
            cases.add("history_snapshot")
    if suite in ("window", "full", "soak"):
        cases.add("window_start")
        phases = ["idle", "refresh", "challenge", "background"]
        if suite == "soak":
            cases.update("cycle_%03d_%s" % (i, p) for i in range(cfg["cycles"]) for p in phases)
        else:
            cases.update("window_" + p for p in phases + ["refresh33", "minimized", "tray", "direct_hide"])
    return cases


def sampling_tail(row, case, number):
    """极端间隔可能集中在一轮，跨轮中位数和 P99 都看不到。单独报告，不改门槛。"""
    intervals = row["metrics"].get("interval_us")
    if not intervals:
        return None
    late = sum(v > 4000 for v in intervals)
    if row["meta"].get("over_4ms", late) != late:
        raise ValueError("逐拍时序与超时计数不符 " + case)
    waits = sum(row["metrics"].get("wait_timeouts", []))
    if late or waits:
        return (f"第 {number} 轮 {case} 有 {late}/{len(intervals)} 个间隔超过 4 ms，"
                f"最长 {max(intervals)/1000:.3f} ms" +
                (f"，等待超时 {waits} 次" if waits else ""))
    return None


def summarize(folder, info):
    pool = defaultdict(list)
    rounds = defaultdict(list)
    warnings = []
    tails = []
    fixtures = {}
    count = info["config"]["rounds"]
    for n in range(count):
        current = folder / ("round-%02d" % (n+1))
        cases = set()
        mixed = info["config"]["suite"] == "mixed"
        for path in sorted(current.glob("mixed_*/*.json" if mixed else "*.json")):
            row = read(path)
            case = row["case"]
            if case != path.stem or not row["metrics"]:
                raise ValueError("无效数据 " + str(path))
            if mixed:
                case = path.parent.name + "_" + case
            cases.add(case)
            meta = row["meta"]
            # 数据规模、采集并发度、视口与显卡必须可比。耗时、编码结果字节数等可变。
            keys = ("sessions", "rows", "bots", "load_workers", "raw_frames",
                    "high_resolution_timer", "renderer", "spilled")
            workload = {k: meta[k] for k in keys if k in meta}
            status = meta.get("status", {})
            for k in ("size", "scale"):
                if k in status:
                    workload[k] = status[k]
            if fixtures.setdefault(case, workload) != workload:
                warnings.append("轮间负载条件变化 " + case)
            if "gpu_samples" in row["meta"] and row["meta"]["gpu_samples"] < info["config"]["window_seconds"]:
                warnings.append("GPU 计数器样本不全 " + case)
            for key, values in row["metrics"].items():
                name = case + "." + key
                rounds[name].append(stats(values))
                pool[name].extend(values)
            tail = sampling_tail(row, case, n + 1)
            if tail:
                tails.append(tail)
        missing = required(info) - cases
        if missing:
            raise ValueError("缺少工况 " + str(sorted(missing)))
    for run in info["runs"]:
        if run["system_busy_pct"] > 50:
            warnings.append("第 %s 轮 %s 系统总负载 %.2f%%，超过 50%%，建议在空闲时复测" %
                            (run.get("round", "?"), run.get("test", ""), run["system_busy_pct"]))
    result = {}
    for key, values in pool.items():
        result[key] = dict(pooled=stats(values), rounds=rounds[key])
    for warning in sorted(set(warnings)):
        print("WARNING", warning)
    return dict(metrics=result, workloads=fixtures, warnings=sorted(set(warnings)), tails=tails)


def rule(name):
    """返回方向、相对门槛、绝对门槛。其余数据只作诊断，避免批量误报。"""
    _, key = name.split(".")
    if key == "effective_hz":
        return -1, .02, 5
    if key == "over_4ms_pct":
        return 1, .5, .1
    if key in ("thread_cpu_pct", "cpu_total_pct", "gpu_3d_pct"):
        return 1, .20, .5 if key == "gpu_3d_pct" else 2
    if key == "private_mib":
        return 1, .10, 16
    if key == "thread_cycles_per_tick":
        return 1, .20, 20000
    if key in ("jitter_us", "read_us", "lookup_us", "elapsed_us", "update_us"):
        return 1, .20, 10
    if key.endswith("_ms") and key not in ("interval_ms", "diagnosis_step_ms", "drain_ms"):
        return 1, .20, .2
    return None


def check_metric(name, old, new, stat):
    direction, relative, floor = rule(name)

    def center(series):
        vals = [r[stat] for r in series]
        mid = median(vals)
        return mid, median(abs(v - mid) for v in vals)

    base, ma = center(old)
    current, mb = center(new)
    noise = 3 * 1.4826 * max(ma, mb)
    threshold = max(relative * base, floor)
    loss = direction * (current - base)
    state = "ok"
    if loss > threshold:
        if loss <= noise or min(len(old), len(new)) < 3:
            state = "recheck"
        else:
            state = "regression"
    return dict(name=name, statistic=stat, before=base, after=current,
                delta_pct=100*(current-base)/base if base else None,
                threshold=threshold, noise=noise, state=state)


def check_tray(folder):
    """QA-BUG-039。同轮普通最小化作对照，离线重读原始结果，不改写归档。"""
    try:
        info = read(folder / "manifest.json")
        cfg = info["config"]
        count = cfg["rounds"]
        if (info["completed"] is not True or cfg["suite"] not in ("window", "full")
                or count < 3 or cfg["window_seconds"] < 1):
            raise ValueError("需要至少三轮完整 window 或 full 测量")
        runs = [r for r in info["runs"] if r["test"] in ("window", "native")]
        if (sorted(r["round"] for r in runs) != list(range(1, count + 1))
                or stats([r["system_busy_pct"] for r in runs])["maximum"] > 50):
            raise ValueError("缺少窗口轮次或系统总负载超过 50%")

        def load_phase(phase):
            direct = phase == "direct_hide"
            case = "window_" + phase
            cpu, ui, cycles, frames = [], [], [], []
            for n in range(1, count + 1):
                row = read(folder / ("round-%02d" % n) / (case + ".json"))
                meta, values = row["meta"], row["metrics"]
                if (row["case"] != case or not math.isfinite(meta["elapsed_s"])
                        or meta["elapsed_s"] < cfg["window_seconds"] * .95):
                    raise ValueError("状态名称或测量时长不符 " + case)
                if direct:
                    valid = meta["hidden"] is True and meta["polling"] is False
                else:
                    st = meta["status"]
                    valid = (st["visible"] is False if phase == "tray"
                             else st["visible"] is True and st["minimized"] is True)
                if not valid:
                    raise ValueError("窗口状态或轮询条件不符 " + case)
                cpu.append(stats(values["cpu_total_pct"]))
                ui.append(stats(values["ui_cpu_total_pct"]))
                cycles.append(stats(values["ui_mcycles_s"]))
                frames.append(meta["frames"])
                if (cpu[-1]["n"] != 1 or ui[-1]["n"] != 1
                        or cycles[-1]["n"] != (1 if direct else cfg["window_seconds"])):
                    raise ValueError("CPU 或周期样本数不符 " + case)
            return cpu, median(v["p50"] for v in ui), median(v["p50"] for v in cycles), stats(frames)["maximum"]

        control, _, _, _ = load_phase("minimized")
        states = set()
        for phase in ("tray", "direct_hide"):
            cpu, ui, cycles, frames = load_phase(phase)
            key = "window_" + phase + ".cpu_total_pct"
            result = check_metric(key, control, cpu, "p50")
            floor = rule(key)[2]
            # 进程的其他线程也会工作。只有 UI 时间与周期同时支持时才判为 UI 持续高占用。
            if result["state"] == "regression" and ui > floor and cycles > 0:
                state = "regression"
            elif (result["state"] != "ok" or max(result["before"], ui) > floor
                  or any(r["p50"] > floor for r in cpu) or frames or (ui == 0 and cycles > 0)):
                state = "recheck"
            else:
                state = "ok"
            states.add(state)
            print("QA-BUG-039", phase, state, "minimized %.3f%%, hidden %.3f%%, "
                  "UI %.3f%% / %.3f Mcycles/s, max updates %d" %
                  (result["before"], result["after"], ui, cycles, frames))
        return 1 if "regression" in states else 2 if "recheck" in states else 0
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        print("QA-BUG-039 recheck", str(exc))
        return 2


def compare(old, new):
    a, b = [read(path / "manifest.json") for path in (old, new)]
    if not a["completed"] or not b["completed"]:
        raise ValueError("未完成测量不能参与比较")
    for k in ("schema", "config", "environment", "snapshot"):
        if a[k] != b[k]:
            print("INCOMPATIBLE", k)
            return 2
    if a["config"]["suite"] == "soak" or a["config"]["rounds"] < 3:
        print("INCONCLUSIVE 版本比较需要至少 3 轮独立进程")
        return 2
    x, y = summarize(old, a), summarize(new, b)
    results = []
    invalid = bool(x["warnings"] or y["warnings"])
    if x["workloads"] != y["workloads"]:
        print("INCOMPATIBLE workloads")
        return 2
    for name in sorted(set(x["metrics"]) | set(y["metrics"])):
        if name.endswith(("refresh.updates_total_hz", "refresh33.updates_total_hz", "refresh_window.updates_total_hz")):
            # 不能通过少画帧把 CPU/GPU 降低直接判作优化。
            a_hz, b_hz = [v["metrics"].get(name, {}).get("pooled", {}).get("p50", 0)
                          for v in (x, y)]
            if not a_hz or abs(b_hz / a_hz - 1) > .10:
                print("RECHECK", name, a_hz, b_hz)
                invalid = True
        if not rule(name):
            continue
        first, last = [r["metrics"].get(name, {}).get("rounds", []) for r in (x, y)]
        if min(len(first), len(last)) < a["config"]["rounds"]:
            print("MISSING", name)
            invalid = True
            continue
        for stat in ("p50", "p95"):
            if stat == "p95" and min(row["n"] for row in first + last) < 30:
                continue
            result = check_metric(name, first, last, stat)
            results.append(result)
            if result["state"] != "ok":
                print(result["state"], name, stat, "%.4g -> %.4g" %
                      (result["before"], result["after"]))
    code = 2 if invalid or not results else int(any(r["state"] == "regression" for r in results))
    if not code and any(r["state"] == "recheck" for r in results):
        code = 2
    file = new / ("comparison-" + a["start_utc"] + ".json")
    file.write_text(json.dumps(dict(results=results, code=code, baseline=a["commit"],
                                    candidate=b["commit"]), indent=2), encoding="utf8")
    print("Compared", len(results), "exit", code, file)
    return code


def write_tables(folder, info, result):
    cfg = info["config"]
    rows = ["# Windows Release 性能基准", "",
            "Git " + info["commit"] + ("（有未提交修改）" if info["dirty"] else ""),
            "", " · ".join([info["start_utc"], cfg["suite"], str(cfg["rounds"]) + " 轮",
                            info["environment"]["cpu"]]), "",
            "CPU 以单逻辑核为 100%。GPU 为该进程最忙的 3D 引擎。单位见指标后缀。",
            "分位数按所有原始样本汇总。P95 少于 20 个样本、P99 少于 100 个样本时省略。",
            "比较器另按轮计算。窗口 idle / refresh / refresh33 / challenge 是模拟焦点，非游戏帧率。", ""]
    rows += ["- " + w for w in result["warnings"]]
    if result.get("tails"):
        rows += ["", "## 逐轮采样长尾", "", "仅列出有长间隔或等待超时的工况，单次长间隔不能证明已采帧丢失。", ""]
        rows += ["- " + text for text in result["tails"]]
    metrics = result["metrics"]
    if cfg["suite"] in ("window", "full"):
        rows += ["", "## 窗口 CPU 交叉核验", "",
                 "前两列取每轮整段进程 CPU 的中位和范围。周期取进程与 UI 线程样本中位，单位为百万周期/秒。"
                 "接近零的 CPU 时间可能受计时量化影响，不能把周期直接换算成百分比。", "",
                 "|状态|单核 CPU %|各轮范围 %|进程周期|UI 周期|", "|---|---:|---|---:|---:|"]
        for key in sorted(metrics):
            if not key.startswith("window_") or not key.endswith(".cpu_total_pct"):
                continue
            phase = key.split(".")[0]
            cpu = [r["p50"] for r in metrics[key]["rounds"]]
            cycles = [phase + suffix for suffix in (".mcycles_s", ".ui_mcycles_s")]
            vals = [("%.2f" % metrics[k]["pooled"]["p50"]) if k in metrics else "—" for k in cycles]
            rows.append("|%s|%.2f|%.2f–%.2f|%s|%s|" %
                        (phase, median(cpu), min(cpu), max(cpu), *vals))
    if cfg["suite"] == "soak":
        cycles = cfg["cycles"]
        k = min(3, max(1, cycles // 3))
        rows += ["", "## 长测同状态变化", "",
                 "首尾各 %d 个周期的周期中位数再取中位数，末列为全部周期的线性斜率。"
                 "请结合原始时序判断平台期和阶跃。" % k, "",
                 "|状态|指标|首段|尾段|变化|每周期变化|",
                 "|---|---|---:|---:|---:|---:|"]
        for phase in ("idle", "refresh", "challenge", "background"):
            for key in ("private_mib", "working_mib", "handles", "gdi", "user",
                        "cpu_total_pct", "updates_total_hz", "update_us"):
                names = ["cycle_%03d_%s.%s" % (i, phase, key) for i in range(cycles)]
                if not all(n in metrics for n in names):
                    continue
                v = [metrics[n]["pooled"]["p50"] for n in names]
                a, b = median(v[:k]), median(v[-k:])
                center = (cycles - 1) / 2
                slope = sum((i-center)*y for i, y in enumerate(v)) / max(
                    .5, sum((i-center)**2 for i in range(cycles)))
                rows.append("|%s|%s|%.4g|%.4g|%+.4g|%+.4g|" % (phase, key, a, b, b-a, slope))
    rows += ["", "## 样本统计", "", "|工况.指标|N|均值|P50|P95|P99|最大|",
             "|---|---:|---:|---:|---:|---:|---:|"]
    for name, metric in sorted(metrics.items()):
        s = metric["pooled"]
        rows.append("|%s|%d|%.5g|%.5g|%s|%s|%.5g|" %
                    (name, s["n"], s["mean"], s["p50"],
                     "%.5g" % s["p95"] if s["n"] >= 20 else "—",
                     "%.5g" % s["p99"] if s["n"] >= 100 else "—", s["maximum"]))
    (folder / "summary.md").write_text("\n".join(rows) + "\n", encoding="utf8")
