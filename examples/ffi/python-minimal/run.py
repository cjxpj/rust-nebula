"""端到端冒烟：通过 ctypes 调用 nebula.dll 的 ABI 握手与词库执行。"""

from __future__ import annotations

import sys
from pathlib import Path

from nebula_binding import load_binding


def main() -> int:
    """校验 ABI 信息并执行示例词库。"""
    here = Path(__file__).resolve().parent
    nebula = load_binding()
    info = nebula.abi_info()
    if not info.get("ok", False):
        print(f"AbiInfo 失败：{info}", file=sys.stderr)
        return 1
    data = info.get("data", {})
    if not data.get("abiVersion"):
        print(f"AbiInfo 缺少 abiVersion：{info}", file=sys.stderr)
        return 1
    init = nebula.init()
    if not init.get("ok", False):
        print(f"Init 失败：{init}", file=sys.stderr)
        return 1
    script = (here / "script.n").read_text(encoding="utf-8")
    out = nebula.dic_run("script.n", script, "main")
    if not out.get("ok", False):
        print(f"DicRun 失败：{out}", file=sys.stderr)
        return 1
    text = str(out.get("data", ""))
    if "结果=42" not in text:
        print(f"输出不符：{text!r}", file=sys.stderr)
        return 1
    nebula.close()
    print(f"python-minimal OK (abiVersion={data.get('abiVersion')})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
