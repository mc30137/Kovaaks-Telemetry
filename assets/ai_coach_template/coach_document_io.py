"""教练文档的读取、同目录暂存和写锁。不依赖遥测分析或游戏路径探测。"""
import json
import math
import os
import re
import tempfile
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import Any, Dict, Iterator


def _finite_float(token: str) -> float:
    number = float(token)
    if not math.isfinite(number):
        raise ValueError("JSON 数值必须有限")
    return number


def read_json(stream: Any) -> Any:
    try:
        return json.load(stream, parse_float=_finite_float, parse_constant=_finite_float)
    except RecursionError as exc:
        raise ValueError("JSON 嵌套过深") from exc


def load_json(path: str, default: Any = None) -> Any:
    try:
        with open(path, encoding="utf-8-sig") as f:
            return read_json(f)
    except (OSError, ValueError):
        return default


def safe_windows_filename(name: str) -> bool:
    """检查单个 Windows 文件名，长度按 UTF-16 码元计算。"""
    if (not isinstance(name, str) or not name or name.endswith((" ", "."))
            or any(ch in '<>:"/\\|?*' or ord(ch) < 32 for ch in name)):
        return False
    try:
        return len(name.encode("utf-16-le")) <= 510 and not re.fullmatch(
            r"CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[0-9¹²³]",
            name.split(".", 1)[0].rstrip(" "), re.IGNORECASE)
    except UnicodeEncodeError:
        return False


def _strict_object(path: Path) -> Dict[str, Any]:
    """仅不存在才是空初始状态；损坏/未来协议必须保留并停止写入。"""
    try:
        with path.open(encoding="utf-8-sig") as f:
            value = read_json(f)
    except FileNotFoundError:
        return {}
    if not isinstance(value, dict):
        raise ValueError(f"{path.name} 顶层必须是对象")
    version = value.get("schema_version", 1)
    if type(version) is not int or version != 1:
        raise ValueError(f"{path.name} 未知协议版本，保留原文件")
    return value


def _sibling_tmp(path: Path, cleanup: ExitStack, *, create_parent: bool = True) -> Path:
    """在同一文件系统内暂存，以便原子替换；失败或成功均清理临时文件。"""
    if create_parent:
        path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, suffix=".tmp", delete=False) as f:
        tmp = Path(f.name)
    cleanup.callback(tmp.unlink, missing_ok=True)
    return tmp


def _stage_json(path: Path, data: Dict[str, Any], cleanup: ExitStack) -> Path:
    tmp = _sibling_tmp(path, cleanup)
    with tmp.open("w", encoding="utf-8") as f:
        json.dump(data, f, ensure_ascii=False, indent=2, allow_nan=False)
    return tmp


@contextmanager
def _coach_state_write_lock(ledger: Path) -> Iterator[None]:
    """串行化 Python 端对同一账本的读改写，避免处方与分析标记互相覆盖。"""
    ledger.parent.mkdir(parents=True, exist_ok=True)
    if os.name == "nt":
        # 独占临时文件随句柄关闭自动删除，进程异常退出也会释放。
        try:
            fd = os.open(str(ledger) + ".lock.tmp", os.O_CREAT | os.O_EXCL | os.O_RDWR | os.O_TEMPORARY)
        except FileExistsError as exc:
            raise OSError("教练账本正在写入，请稍后重试") from exc
    else:
        import fcntl
        fd = os.open(str(ledger.parent), os.O_RDONLY)
    try:
        if os.name != "nt":
            fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)
