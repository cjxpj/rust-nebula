"""Nebula C ABI 的最小 Python 绑定（ctypes），演示非 C 宿主调用方式。"""

from __future__ import annotations

import ctypes
import json
import os
import sys
from pathlib import Path


def default_library_path() -> Path:
    """按仓库布局与常见发布目录查找动态库。"""
    override = os.environ.get("NEBULA_DLL")
    if override:
        return Path(override)
    here = Path(__file__).resolve().parent
    root = here.parents[2]
    names = ["nebula.dll", "libnebula.so", "libnebula.dylib"]
    candidates = []
    for name in names:
        candidates += [
            root / "target" / "debug" / name,
            root / "target" / "release" / name,
            root / "dist" / "win" / name,
            root / "dist" / "linux" / "sdk" / name,
            root / "dist" / "mac" / name,
        ]
    for path in candidates:
        if path.is_file():
            return path
    return candidates[0]


class Nebula:
    """Nebula 引擎动态库的最小封装：只覆盖 ABI 握手与词库执行。"""

    def __init__(self, library: str | Path | None = None) -> None:
        self.lib = ctypes.CDLL(str(library or default_library_path()))
        self.lib.NebulaAbiInfo.restype = ctypes.c_void_p
        self.lib.NebulaAbiInfo.argtypes = []
        self.lib.NebulaInit.restype = ctypes.c_void_p
        self.lib.NebulaInit.argtypes = [ctypes.c_char_p]
        self.lib.NebulaDicRun.restype = ctypes.c_void_p
        self.lib.NebulaDicRun.argtypes = [
            ctypes.c_char_p,
            ctypes.c_char_p,
            ctypes.c_char_p,
        ]
        self.lib.NebulaFreeString.restype = None
        self.lib.NebulaFreeString.argtypes = [ctypes.c_void_p]
        if hasattr(self.lib, "NebulaClose"):
            self.lib.NebulaClose.restype = ctypes.c_void_p
            self.lib.NebulaClose.argtypes = []

    def _take_string(self, ptr: int | None) -> dict:
        if not ptr:
            raise RuntimeError("Nebula C ABI 返回了 NULL")
        try:
            raw = ctypes.string_at(ptr).decode("utf-8", errors="replace")
        finally:
            self.lib.NebulaFreeString(ptr)
        return json.loads(raw)

    def abi_info(self) -> dict:
        """读取引擎版本、ABI 版本与缓冲上限。"""
        return self._take_string(self.lib.NebulaAbiInfo())

    def init(self, config: dict | None = None) -> dict:
        """初始化引擎（幂等）。"""
        cfg = json.dumps(config or {}, ensure_ascii=False).encode("utf-8")
        return self._take_string(self.lib.NebulaInit(cfg))

    def dic_run(self, path: str, content: str, trigger: str = "main") -> dict:
        """编译并执行词库内容，返回 JSON 信封。"""
        ptr = self.lib.NebulaDicRun(
            path.encode("utf-8"),
            content.encode("utf-8"),
            trigger.encode("utf-8"),
        )
        return self._take_string(ptr)

    def close(self) -> None:
        """可选关闭：回收注入函数与全局表。"""
        if hasattr(self.lib, "NebulaClose"):
            self._take_string(self.lib.NebulaClose())


def load_binding() -> Nebula:
    """自动定位仓库内动态库并构造绑定。"""
    return Nebula()
