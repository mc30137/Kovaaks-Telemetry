#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""游玩清单解析 + `.sce` 自动归档脚本（QA 基建，零第三方依赖，Python 3.8+）。

为 `qa/sce_census.py` 和 `tests/sce_bulk_parse_test.rs` 准备场景语料：

1. 读取本机 KovaaK's 游玩清单目录中的**全部**清单 JSON（含 `PlaylistInProgress.json`），
   容忍字段缺失，提取并按项目同款归一化规则（仅 ASCII 字母数字转小写）去重全部项目名，
   生成清单索引表（Markdown + JSON）。
2. 优先从本机 KovaaK's 目录（官方 `Scenarios` + Steam 创意工坊 `content/824270`）匹配并复制
   已有 `.sce` 到 `tests/fixtures/scenarios/`，同时写 `_manifest.json` 记录来源与 SHA-256。
3. 对本机缺失的项目名：自动查询对应的 Steam Workshop ID（AppID 824270）。
   - 若本机已安装 `steamcmd` **且**存在已登录缓存凭证（`config/loginusers.vdf`），
     则调用 `workshop_download_item 824270 <ID>` 自动拉取并归档；
   - 否则生成一份可直接粘贴进 Steam 控制台的 `download_item 824270 <ID>` 批量命令文件。

安全红线：
- **严禁在任何代码、参数或日志中写入 Steam 密码**：本脚本只读取 `loginusers.vdf` 中的
  `AccountName`（用户名），从不读取 / 传递 / 打印密码；steamcmd 输出中的 password 相关行会被脱敏。
- 全程**只读**游戏目录；仅向 `--dest`（默认 `tests/fixtures/scenarios/`）与 `qa/` 写文件。
- 不修改任何业务代码，不触碰 `output/sessions/` 真实对局数据。

用法：
    py scripts/sync_playlist_scenarios.py                     # 全量同步 + 归档 + 索引
    py scripts/sync_playlist_scenarios.py --dry-run           # 只解析与报告，不复制
    py scripts/sync_playlist_scenarios.py --no-network        # 离线（缺失项只写控制台命令文件）
    py scripts/sync_playlist_scenarios.py --selftest          # 自检（临时隔离目录，不碰真实数据）
"""
from __future__ import annotations

import argparse
import hashlib
import html as html_mod
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Dict, List, Optional, Tuple

APP_ID = 824270
REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_DEST = os.path.join(REPO_ROOT, "tests", "fixtures", "scenarios")
DEFAULT_INDEX_MD = os.path.join(REPO_ROOT, "qa", "playlist_scenario_index.md")
DEFAULT_INDEX_JSON = os.path.join(REPO_ROOT, "qa", "playlist_scenario_index.json")
DEFAULT_CONSOLE_OUT = os.path.join(REPO_ROOT, "qa", "steam_console_download_commands.txt")
DEFAULT_OVERRIDES = os.path.join(REPO_ROOT, "qa", "workshop_id_overrides.json")

WORKSHOP_SEARCH_URL = "https://steamcommunity.com/workshop/browse/"
USER_AGENT = "kovaaks-telemetry-qa/1.0 (+local offline QA sync)"


# ---------------------------------------------------------------------------
# 基础工具
# ---------------------------------------------------------------------------

def normalize_name(raw: str) -> str:
    """与 `src/collector/sce_map_loader.rs::normalize_name` 完全一致的归一化规则。

    仅保留 ASCII 字母数字并转小写；这样 `1wall 6targets small` 与 `1Wall6TargetsSmall`
    会被视为同一项目名（与项目回放几何查找口径一致）。
    """
    return "".join(ch for ch in str(raw) if ch.isascii() and ch.isalnum()).lower()


def rel_to_repo(path: str) -> str:
    """公共索引只存仓库内相对路径；仓库外或跨盘路径仅保留文件名。"""
    fallback = os.path.basename(os.path.normpath(path))
    try:
        rel = os.path.relpath(path, REPO_ROOT)
    except ValueError:
        return fallback
    if rel == os.pardir or rel.startswith(os.pardir + os.sep):
        return fallback
    return rel.replace(chr(92), "/")


def sha256_of(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _sf(v: Any, default: float = 0.0) -> float:
    try:
        return float(v)
    except Exception:
        return default


def _si(v: Any, default: int = 0) -> int:
    try:
        return int(round(float(v)))
    except Exception:
        return default


def redact_secrets(text: str) -> str:
    """脱敏：任何包含 password / 密码 的行整行替换，避免凭证进入终端与报告。"""
    out = []
    for line in str(text).splitlines():
        if re.search(r"(?i)pass\s*word|密码", line):
            out.append("[REDACTED: password-related line]")
        else:
            out.append(line)
    return "\n".join(out)


# ---------------------------------------------------------------------------
# 目录探测
# ---------------------------------------------------------------------------

def _steam_library_roots() -> List[str]:
    roots: List[str] = []
    steam_path = None
    try:
        import winreg  # type: ignore

        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Valve\Steam") as key:
            steam_path, _ = winreg.QueryValueEx(key, "SteamPath")
    except Exception:
        steam_path = None

    if not steam_path:
        for guess in (r"C:\Program Files (x86)\Steam", r"D:\STEAM", r"D:\Steam", r"C:\Steam"):
            if os.path.isdir(guess):
                steam_path = guess
                break
    if not steam_path:
        return roots

    roots.append(steam_path)
    vdf = os.path.join(steam_path, "steamapps", "libraryfolders.vdf")
    if os.path.isfile(vdf):
        try:
            with open(vdf, encoding="utf-8", errors="ignore") as f:
                for m in re.finditer(r'"path"\s+"([^"]+)"', f.read()):
                    p = m.group(1).replace("\\\\", "\\")
                    if os.path.isdir(p) and p not in roots:
                        roots.append(p)
        except OSError:
            pass
    return roots


def detect_game_dir(explicit: Optional[str]) -> Optional[str]:
    """定位 KovaaK's 安装目录（`<library>/steamapps/common/FPSAimTrainer`）。"""
    if explicit:
        return explicit if os.path.isdir(explicit) else None
    env = os.environ.get("KOVAAKS_GAME_DIR")
    if env and os.path.isdir(env):
        return env
    for lib in _steam_library_roots():
        cand = os.path.join(lib, "steamapps", "common", "FPSAimTrainer")
        if os.path.isdir(cand):
            return cand
    return None


def savegames_dir(game_dir: str) -> Optional[str]:
    for rel in (("FPSAimTrainer", "Saved", "SaveGames"), ("Saved", "SaveGames")):
        cand = os.path.join(game_dir, *rel)
        if os.path.isdir(cand):
            return cand
    return None


def sce_roots(game_dir: str) -> List[str]:
    """与 `sce_map_loader::find_sce_file` 一致的三个搜索根（官方优先）。"""
    roots: List[str] = []
    sg = savegames_dir(game_dir)
    if sg:
        roots.append(os.path.join(sg, "Scenarios"))
    roots.append(os.path.join(game_dir, "Scenarios"))
    steamapps = os.path.dirname(os.path.dirname(os.path.abspath(game_dir)))
    roots.append(os.path.join(steamapps, "workshop", "content", str(APP_ID)))
    return roots


def index_local_sce(roots: List[str]) -> Dict[str, str]:
    """扫描本机 `.sce`，按归一化名建立索引；官方目录优先于创意工坊。"""
    index: Dict[str, str] = {}
    for root in roots:
        if not os.path.isdir(root):
            continue
        for dirpath, _dirnames, filenames in os.walk(root):
            for fn in filenames:
                if not fn.lower().endswith(".sce"):
                    continue
                stem = os.path.splitext(fn)[0]
                key = normalize_name(stem)
                if not key or key in index:
                    continue
                index[key] = os.path.join(dirpath, fn)
    return index


# ---------------------------------------------------------------------------
# 清单解析
# ---------------------------------------------------------------------------

def collect_playlist_files(playlist_dir: Optional[str], savegames: Optional[str],
                           extra_dirs: List[str]) -> List[str]:
    files: List[str] = []
    seen = set()

    def _add(p: str) -> None:
        ap = os.path.abspath(p)
        if ap not in seen and os.path.isfile(ap):
            seen.add(ap)
            files.append(ap)

    for d in [playlist_dir] + list(extra_dirs):
        if not d or not os.path.isdir(d):
            continue
        for fn in sorted(os.listdir(d)):
            if fn.lower().endswith(".json"):
                _add(os.path.join(d, fn))
    if savegames:
        _add(os.path.join(savegames, "PlaylistInProgress.json"))
    return files


def parse_playlist_file(path: str) -> Tuple[List[Dict[str, Any]], Optional[str]]:
    """返回 (条目列表, 错误信息)。字段缺失一律容忍（`AI_Coach_Daily.json` 即缺 5 个字段）。"""
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            data = json.load(f)
    except Exception as exc:  # 畸形 JSON 不得中断整体流程
        return [], "JSON 解析失败: %s" % exc

    if isinstance(data, list):
        # 少数工具会写出裸数组清单
        entries = []
        for item in data:
            if isinstance(item, dict) and item.get("scenario_name"):
                entries.append(item)
        return entries, None
    if not isinstance(data, dict):
        return [], "顶层不是对象/数组"

    raw = data.get("scenarioList")
    if raw is None:
        return [], None  # 清单可以为空列表或字段缺失
    if not isinstance(raw, list):
        return [], "scenarioList 不是数组"

    entries = []
    for item in raw:
        if not isinstance(item, dict):
            continue
        name = item.get("scenario_name")
        if not isinstance(name, str) or not name.strip():
            continue
        entries.append({
            "scenario_name": name,
            "play_count": _si(item.get("play_Count"), 0),
        })
    return entries, None


def build_playlist_index(files: List[str]) -> Tuple[Dict[str, Dict[str, Any]], List[str]]:
    """聚合全部清单条目 → `{归一化键: {...}}`，同时记录解析错误。"""
    index: Dict[str, Dict[str, Any]] = {}
    errors: List[str] = []
    for path in files:
        entries, err = parse_playlist_file(path)
        if err:
            errors.append("%s: 清单读取失败" % os.path.basename(path))
            continue
        try:
            with open(path, encoding="utf-8", errors="replace") as f:
                raw = json.load(f)
            playlist_name = raw.get("playlistName") if isinstance(raw, dict) else None
        except Exception:
            playlist_name = None
        label = playlist_name or os.path.splitext(os.path.basename(path))[0]
        for e in entries:
            name = e["scenario_name"]
            key = normalize_name(name)
            if not key:
                errors.append("%s: 项目名归一化后为空" % os.path.basename(path))
                continue
            rec = index.setdefault(key, {
                "key": key,
                "name": name,
                "aliases": [],
                "sources": [],
                "entries": 0,
                "play_count_total": 0,
            })
            if name not in rec["aliases"]:
                rec["aliases"].append(name)
            if label not in rec["sources"]:
                rec["sources"].append(label)
            rec["entries"] += 1
            rec["play_count_total"] += e["play_count"]
    return index, errors


# ---------------------------------------------------------------------------
# Steam Workshop ID 查询
# ---------------------------------------------------------------------------

def load_overrides(path: str) -> Dict[str, str]:
    if not os.path.isfile(path):
        return {}
    try:
        with open(path, encoding="utf-8") as f:
            data = json.load(f)
    except Exception:
        return {}
    out: Dict[str, str] = {}
    if isinstance(data, dict):
        for k, v in data.items():
            out[normalize_name(k)] = str(v)
    return out


def _extract_workshop_pairs(page_html: str) -> List[Tuple[str, str]]:
    """从创意工坊搜索页 HTML 提取 `(item_id, 标题)` 对。

    Steam 在 2026 年改版后类名已混淆，旧版 `workshopItemTitle` 不再出现；
    新版把标题放在条目缩略图 `<img alt="...">` 上。三套解析按优先级回退：
    1. `<a href="...filedetails/?id=ID"><img alt="TITLE">`（新版结构）；
    2. 旧版 `workshopItemTitle` 与链接数量一致时按序配对；
    3. 链接后 2000 字符窗口内的第一个 `alt` / `workshopItemTitle`。
    """
    pairs: List[Tuple[str, str]] = []
    for m in re.finditer(r'filedetails/\?id=(\d+)"[^>]*>\s*<img[^>]*alt="([^"]*)"', page_html, re.S):
        pairs.append((m.group(1), html_mod.unescape(m.group(2))))
    if pairs:
        return pairs

    ids = re.findall(r"filedetails/\?id=(\d+)", page_html)
    titles = re.findall(r'class="workshopItemTitle">([^<]*)<', page_html)
    if ids and len(ids) == len(titles):
        return [(i, html_mod.unescape(t)) for i, t in zip(ids, titles)]

    for m in re.finditer(r"filedetails/\?id=(\d+)", page_html):
        window = page_html[m.end(): m.end() + 2000]
        tm = re.search(r'alt="([^"]*)"', window) or re.search(
            r'class="workshopItemTitle">([^<]*)<', window)
        pairs.append((m.group(1), html_mod.unescape(tm.group(1)) if tm else ""))
    return pairs


def query_workshop_id(scenario_name: str, timeout: float = 20.0) -> Tuple[Optional[str], str]:
    """按项目名查询 Steam 创意工坊 ID（AppID 824270）。

    只接受**归一化名精确匹配**的条目；返回 `(id, 说明)`。网络不可用时返回 `(None, 原因)`。
    """
    params = {
        "appid": str(APP_ID),
        "browsesort": "textsearch",
        "section": "readytouseitems",
        "searchtext": scenario_name,
        "p": "1",
        "numperpage": "30",
    }
    url = WORKSHOP_SEARCH_URL + "?" + urllib.parse.urlencode(params)
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            page = resp.read().decode("utf-8", errors="replace")
    except (urllib.error.URLError, OSError, ValueError) as exc:
        return None, "网络查询失败: %s" % exc

    pairs = _extract_workshop_pairs(page)
    if not pairs:
        return None, "搜索结果为空"

    target = normalize_name(scenario_name)
    for item_id, title in pairs:
        if normalize_name(title) == target:
            return item_id, "workshop 搜索精确匹配"
    sample = ", ".join("%s(%s)" % (i, t.strip()[:32]) for i, t in pairs[:5])
    return None, "未找到归一化精确匹配（候选: %s）" % sample


# ---------------------------------------------------------------------------
# steamcmd（仅在已登录缓存凭证时调用，永不传密码）
# ---------------------------------------------------------------------------

def detect_steamcmd(explicit: Optional[str]) -> Optional[str]:
    cands: List[str] = []
    if explicit:
        cands.append(explicit)
    env = os.environ.get("KOVAAKS_STEAMCMD")
    if env:
        cands.append(env)
    which = shutil.which("steamcmd") or shutil.which("steamcmd.exe")
    if which:
        cands.append(which)
    cands += [
        r"C:\steamcmd\steamcmd.exe",
        r"D:\steamcmd\steamcmd.exe",
        os.path.join(os.path.expanduser("~"), "steamcmd", "steamcmd.exe"),
    ]
    for c in cands:
        if c and os.path.isfile(c):
            return os.path.abspath(c)
    return None


def cached_steam_account(steamcmd_path: str) -> Optional[str]:
    """仅读取 `config/loginusers.vdf` 中的 `AccountName`（用户名）。**绝不读取密码字段**。"""
    vdf = os.path.join(os.path.dirname(steamcmd_path), "config", "loginusers.vdf")
    if not os.path.isfile(vdf):
        return None
    try:
        with open(vdf, encoding="utf-8", errors="ignore") as f:
            text = f.read()
    except OSError:
        return None
    m = re.search(r'"AccountName"\s+"([^"]+)"', text)
    return m.group(1) if m else None


def steamcmd_download(steamcmd_path: str, account: str, item_id: str,
                      timeout: float = 600.0) -> Tuple[bool, str]:
    """调用 `workshop_download_item 824270 <ID>`；仅使用缓存登录，不传任何密码。"""
    cmd = [steamcmd_path, "+login", account,
           "+workshop_download_item", str(APP_ID), str(item_id), "+quit"]
    try:
        proc = subprocess.run(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return False, "steamcmd 超时（%.0fs）" % timeout
    except OSError as exc:
        return False, "steamcmd 无法启动: %s" % exc

    out = redact_secrets(proc.stdout.decode("utf-8", errors="replace"))
    tail = "\n".join(out.strip().splitlines()[-12:])
    if proc.returncode != 0:
        return False, "steamcmd 退出码 %d\n%s" % (proc.returncode, tail)
    if re.search(r"(?i)login failure|password|steam guard", out):
        return False, "缓存凭证不可用（需要交互登录）\n%s" % tail
    if "Downloading item" not in out and "Success" not in out:
        return False, "steamcmd 未确认下载成功\n%s" % tail
    return True, tail


def find_downloaded_sce(steamcmd_path: str, item_id: str) -> Optional[str]:
    roots = [
        os.path.join(os.path.dirname(steamcmd_path), "steamapps", "workshop", "content", str(APP_ID), str(item_id)),
    ]
    for root in roots:
        if not os.path.isdir(root):
            continue
        for dirpath, _d, filenames in os.walk(root):
            for fn in filenames:
                if fn.lower().endswith(".sce"):
                    return os.path.join(dirpath, fn)
    return None


# ---------------------------------------------------------------------------
# 主流程
# ---------------------------------------------------------------------------

def archive(path: str, dest_dir: str, dry_run: bool) -> Tuple[str, Optional[str]]:
    """复制到归档目录，返回 `(目标路径, 错误)`。"""
    target = os.path.join(dest_dir, os.path.basename(path))
    if dry_run:
        return target, None
    try:
        os.makedirs(dest_dir, exist_ok=True)
        shutil.copy2(path, target)
    except OSError as exc:
        return target, str(exc)
    return target, None


def write_index_md(path: str, rows: List[Dict[str, Any]], meta: Dict[str, Any]) -> None:
    lines = [
        "# 游玩清单 → `.sce` 归档索引（自动生成）",
        "",
        "> 由 `scripts/sync_playlist_scenarios.py` 生成，请勿手改；重跑即覆盖。",
        "",
        "- 清单文件数：%d" % meta["playlist_files"],
        "- 清单条目数：%d" % meta["entries_total"],
        "- 去重项目名：%d" % meta["unique_scenarios"],
        "- 本机命中 `.sce`：%d" % meta["local_hits"],
        "- 缺失待拉取：%d" % meta["missing"],
        "- 归档目录：`%s`" % meta["dest"],
        "",
        "| 项目名 | 归一化键 | 来源清单 | 条目 | play_Count 合计 | 本机 `.sce` | 归档状态 | Workshop ID |",
        "| :--- | :--- | :--- | ---: | ---: | :--- | :--- | :--- |",
    ]
    for r in rows:
        lines.append("| {name} | `{key}` | {sources} | {entries} | {plays} | {local} | {status} | {wid} |".format(
            name=r["name"].replace("|", "\\|"),
            key=r["key"],
            sources="、".join(r["sources"]).replace("|", "\\|") or "-",
            entries=r["entries"],
            plays=r["play_count_total"],
            local=("是" if r["local_sce"] else "否"),
            status=r["status"],
            wid=r["workshop_id"] or "-",
        ))
    if meta["errors"]:
        lines += ["", "## 解析告警", ""]
        for e in meta["errors"]:
            lines.append("- %s" % e)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")


def write_console_commands(path: str, items: List[Tuple[str, str]]) -> None:
    lines = [
        "# Steam 控制台批量下载命令（自动生成）",
        "# 用法：在 Steam 客户端按 ~ 打开控制台，逐行粘贴以下命令（每行一条）。",
        "# AppID %d = KovaaK's Aim Trainer" % APP_ID,
        "",
    ]
    for name, item_id in items:
        lines.append("# %s" % name)
        lines.append("download_item %d %s" % (APP_ID, item_id))
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")


def run_sync(args: argparse.Namespace) -> int:
    game_dir = detect_game_dir(args.game_dir)
    savegames = savegames_dir(game_dir) if game_dir else None
    playlist_dir = args.playlist_dir or (os.path.join(savegames, "Playlists") if savegames else None)

    files = collect_playlist_files(playlist_dir, savegames, args.extra_playlist_dir or [])
    if not files:
        print("[ERROR] 未找到任何清单 JSON（playlist_dir=%s, game_dir=%s）" % (playlist_dir, game_dir))
        return 2

    index, errors = build_playlist_index(files)
    if not index:
        print("[ERROR] 清单中未提取到任何项目名")
        for e in errors:
            print("  - %s" % e)
        return 2

    roots = sce_roots(game_dir) if game_dir else []
    local = index_local_sce(roots) if roots else {}
    overrides = load_overrides(args.overrides)

    rows: List[Dict[str, Any]] = []
    manifest: List[Dict[str, Any]] = []
    missing_with_id: List[Tuple[str, str]] = []
    entries_total = sum(r["entries"] for r in index.values())

    steamcmd_path = None if args.no_steamcmd else detect_steamcmd(args.steamcmd)
    account = cached_steam_account(steamcmd_path) if steamcmd_path else None

    for key in sorted(index.keys(), key=lambda k: index[k]["name"].lower()):
        rec = index[key]
        row = {
            "name": rec["name"],
            "key": key,
            "aliases": rec["aliases"],
            "sources": rec["sources"],
            "entries": rec["entries"],
            "play_count_total": rec["play_count_total"],
            "local_sce": None,
            "archived_path": None,
            "status": "MISSING",
            "workshop_id": None,
            "note": "",
        }
        src = local.get(key)
        if src:
            row["local_sce"] = os.path.basename(src)
            target, err = archive(src, args.dest, args.dry_run)
            if err:
                row["status"] = "COPY_FAILED"
                row["note"] = err
            else:
                row["archived_path"] = rel_to_repo(target)
                row["status"] = "DRY_RUN_HIT" if args.dry_run else "ARCHIVED"
                manifest.append({
                    "scenario_name": rec["name"],
                    "key": key,
                    "source_path": os.path.basename(src),
                    "archived_path": rel_to_repo(target),
                    "bytes": os.path.getsize(src),
                    "sha256": sha256_of(src),
                })
        else:
            wid = overrides.get(key)
            note = "overrides 命中" if wid else ""
            if not wid and not args.no_network:
                wid, note = query_workshop_id(rec["name"])
            row["workshop_id"] = wid
            row["note"] = note
            if wid:
                missing_with_id.append((rec["name"], str(wid)))
                if steamcmd_path and account and not args.dry_run:
                    ok, log = steamcmd_download(steamcmd_path, account, str(wid))
                    row["note"] = (row["note"] + " | " if row["note"] else "") + log
                    if ok:
                        sce = find_downloaded_sce(steamcmd_path, str(wid))
                        if sce:
                            target, err = archive(sce, args.dest, args.dry_run)
                            if err:
                                row["status"] = "COPY_FAILED"
                                row["note"] += " | 归档失败: %s" % err
                            else:
                                row["archived_path"] = rel_to_repo(target)
                                row["status"] = "DOWNLOADED"
                                manifest.append({
                                    "scenario_name": rec["name"],
                                    "key": key,
                                    "source_path": os.path.basename(sce),
                                    "archived_path": rel_to_repo(target),
                                    "bytes": os.path.getsize(sce),
                                    "sha256": sha256_of(sce),
                                })
                        else:
                            row["status"] = "DOWNLOADED_NO_SCE"
                    else:
                        row["status"] = "STEAMCMD_FAILED"
                else:
                    row["status"] = "PENDING_CONSOLE"
            else:
                row["status"] = "MISSING_UNRESOLVED"
        rows.append(row)

    local_hits = sum(1 for r in rows if r["local_sce"])
    missing = len(rows) - local_hits
    meta = {
        "playlist_files": len(files),
        "entries_total": entries_total,
        "unique_scenarios": len(rows),
        "local_hits": local_hits,
        "missing": missing,
        "dest": rel_to_repo(args.dest),
        "game_dir": None,
        "sce_roots": [],
        "steamcmd": None,
        "steamcmd_cached_account": None,
        "errors": errors,
    }

    if not args.dry_run:
        write_index_md(args.index_md, rows, meta)
        os.makedirs(os.path.dirname(args.index_json), exist_ok=True)
        with open(args.index_json, "w", encoding="utf-8") as f:
            # 路径和第三方错误文本仅在本机控制台展示。
            public_rows = [dict(r, note="") for r in rows]
            json.dump({"meta": meta, "rows": public_rows}, f, ensure_ascii=False, indent=2)
        if manifest:
            os.makedirs(args.dest, exist_ok=True)
            with open(os.path.join(args.dest, "_manifest.json"), "w", encoding="utf-8") as f:
                json.dump({"generated_by": "scripts/sync_playlist_scenarios.py",
                           "files": manifest}, f, ensure_ascii=False, indent=2)
        pending = [(n, i) for n, i in missing_with_id]
        if pending:
            write_console_commands(args.console_out, pending)
        elif missing == 0:
            write_console_commands(args.console_out, [])
            with open(args.console_out, "a", encoding="utf-8") as f:
                f.write("# 当前清单项目在本机全部就绪（缺失 0 项），无需执行任何下载命令。\n")

    print("清单文件 %d 份 / 条目 %d / 去重项目 %d" % (len(files), entries_total, len(rows)))
    print("本机命中 %d / 缺失 %d / 已归档 %d" % (local_hits, missing, len(manifest)))
    if game_dir:
        print("游戏目录: %s" % game_dir)
    if steamcmd_path:
        print("steamcmd: %s（缓存凭证: %s）" % (steamcmd_path, "有" if account else "无"))
    else:
        print("steamcmd: 未安装 → 缺失项走 Steam 控制台命令文件")
    for e in errors:
        print("[WARN] %s" % e)
    for r in rows:
        if r["status"] not in ("ARCHIVED", "DRY_RUN_HIT"):
            print("[MISS] %-46s status=%-20s wid=%s %s" % (
                r["name"], r["status"], r["workshop_id"] or "-", r["note"]))
    if missing_with_id and not args.dry_run:
        print("控制台命令文件: %s" % args.console_out)
    return 0


# ---------------------------------------------------------------------------
# 自检（临时隔离目录，绝不触碰真实数据）
# ---------------------------------------------------------------------------

def _selftest() -> int:
    tmp = tempfile.mkdtemp(prefix="kovaaks_qa_sync_")
    failures: List[str] = []
    try:
        game = os.path.join(tmp, "FPSAimTrainer")
        sg = os.path.join(game, "FPSAimTrainer", "Saved", "SaveGames")
        playlists = os.path.join(sg, "Playlists")
        scenarios = os.path.join(sg, "Scenarios")
        os.makedirs(playlists, exist_ok=True)
        os.makedirs(scenarios, exist_ok=True)

        with open(os.path.join(playlists, "A.json"), "w", encoding="utf-8") as f:
            json.dump({"playlistName": "A", "scenarioList": [
                {"scenario_name": "1wall 6targets small", "play_Count": 2},
                {"scenario_name": "No Such Scenario", "play_Count": 1},
            ]}, f)
        # 字段缺失清单（AI_Coach_Daily.json 同款）
        with open(os.path.join(playlists, "B.json"), "w", encoding="utf-8") as f:
            json.dump({"playlistName": "B", "scenarioList": [
                {"scenario_name": "1Wall6TargetsSmall", "play_Count": 3},
            ]}, f)
        # 畸形 JSON 不得中断
        with open(os.path.join(playlists, "broken.json"), "w", encoding="utf-8") as f:
            f.write("{not json")
        with open(os.path.join(sg, "PlaylistInProgress.json"), "w", encoding="utf-8") as f:
            json.dump({"playlistName": "Online", "scenarioList": [
                {"scenario_name": "No Such Scenario", "play_Count": 1},
            ]}, f)

        sce_path = os.path.join(scenarios, "1wall 6targets small.sce")
        with open(sce_path, "w", encoding="utf-8") as f:
            f.write("Name=1wall 6targets small\nTimelimit=60.0\n[Map Data]\nbrush\nvertices\n"
                    "0 0 0\n100 0 0\n100 100 0\nfaces\n")

        dest = os.path.join(tmp, "fixtures")
        args = argparse.Namespace(
            playlist_dir=None, game_dir=game, extra_playlist_dir=[],
            dest=dest, index_md=os.path.join(tmp, "index.md"),
            index_json=os.path.join(tmp, "index.json"),
            console_out=os.path.join(tmp, "console.txt"),
            overrides=os.path.join(tmp, "overrides.json"),
            steamcmd=None, no_steamcmd=True, no_network=True, dry_run=False,
        )
        with open(args.overrides, "w", encoding="utf-8") as f:
            json.dump({"No Such Scenario": "123456789"}, f)

        rc = run_sync(args)
        if rc != 0:
            failures.append("run_sync 返回 %d" % rc)

        with open(args.index_json, encoding="utf-8") as f:
            idx = json.load(f)
        keys = {r["key"] for r in idx["rows"]}
        if keys != {"1wall6targetssmall", "nosuchscenario"}:
            failures.append("去重结果不符: %s" % sorted(keys))
        hit = [r for r in idx["rows"] if r["key"] == "1wall6targetssmall"][0]
        if hit["entries"] != 2 or hit["play_count_total"] != 5:
            failures.append("条目/play_Count 聚合错误: %s" % hit)
        if hit["status"] != "ARCHIVED" or not os.path.isfile(os.path.join(dest, "1wall 6targets small.sce")):
            failures.append("未归档本机 .sce: %s" % hit)
        miss = [r for r in idx["rows"] if r["key"] == "nosuchscenario"][0]
        if miss["workshop_id"] != "123456789" or miss["status"] != "PENDING_CONSOLE":
            failures.append("缺失项 Workshop ID / 状态错误: %s" % miss)
        with open(args.console_out, encoding="utf-8") as f:
            console = f.read()
        if "download_item 824270 123456789" not in console:
            failures.append("控制台命令文件内容错误:\n%s" % console)
        if not any("broken.json" in e for e in idx["meta"]["errors"]):
            failures.append("畸形 JSON 未被记录为告警")
        if os.path.exists(os.path.join(dest, "_manifest.json")) is False:
            failures.append("未生成 _manifest.json")
        for artifact in (args.index_md, args.index_json, os.path.join(dest, "_manifest.json")):
            with open(artifact, encoding="utf-8") as public_file:
                text = public_file.read().replace(chr(92), "/")
            if os.path.basename(tmp) in text or os.path.abspath(tmp).replace(chr(92), "/") in text:
                failures.append("公开索引含临时目录：" + os.path.basename(artifact))
        # 脱敏自检
        redacted = redact_secrets("ok\nEnter password: hunter2\ndone")
        if "hunter2" in redacted or "REDACTED" not in redacted:
            failures.append("脱敏失败: %r" % redacted)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

    if failures:
        print("[SELFTEST FAILED]")
        for f in failures:
            print("  - %s" % f)
        return 1
    print("[SELFTEST OK] 清单去重 / 本机归档 / 缺失项控制台命令 / 畸形 JSON 容错 / 脱敏 全部通过")
    return 0


def main(argv: Optional[List[str]] = None) -> int:
    ap = argparse.ArgumentParser(description="游玩清单解析与 .sce 自动归档")
    ap.add_argument("--playlist-dir", default=None, help="清单目录（默认自动探测）")
    ap.add_argument("--extra-playlist-dir", action="append", default=None,
                    help="额外清单目录（可重复；用于批量下载目录）")
    ap.add_argument("--game-dir", default=None, help="KovaaK's 安装目录（默认自动探测）")
    ap.add_argument("--dest", default=DEFAULT_DEST, help="归档目录（默认 tests/fixtures/scenarios）")
    ap.add_argument("--index-md", default=DEFAULT_INDEX_MD)
    ap.add_argument("--index-json", default=DEFAULT_INDEX_JSON)
    ap.add_argument("--console-out", default=DEFAULT_CONSOLE_OUT)
    ap.add_argument("--overrides", default=DEFAULT_OVERRIDES,
                    help="项目名 → Workshop ID 覆盖表（离线可复现）")
    ap.add_argument("--steamcmd", default=None, help="steamcmd.exe 路径（默认自动探测）")
    ap.add_argument("--no-steamcmd", action="store_true", help="即使已安装 steamcmd 也不调用")
    ap.add_argument("--no-network", action="store_true", help="不查询 Steam Workshop（离线）")
    ap.add_argument("--dry-run", action="store_true", help="只解析与报告，不复制任何文件")
    ap.add_argument("--selftest", action="store_true", help="在临时隔离目录内自检")
    ap.add_argument("--probe-workshop", default=None,
                    help="只查询单个项目名的 Workshop ID（验证联网路径，不写任何文件）")
    args = ap.parse_args(argv)

    if args.probe_workshop:
        wid, note = query_workshop_id(args.probe_workshop)
        print("name=%s id=%s note=%s" % (args.probe_workshop, wid or "-", note))
        return 0 if wid else 1
    if args.selftest:
        return _selftest()
    return run_sync(args)


if __name__ == "__main__":
    sys.exit(main())
