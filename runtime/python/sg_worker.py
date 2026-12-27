#!/usr/bin/env python3
"""SG 脚本节点工作进程：受限执行用户 Python 函数，按片收发 NumPy 数组。

协议（stdin/stdout 逐行 JSON，stdout 仅用于协议；用户 print 重定向到 stderr）：
  首行 init: {"cmd":"init","source":..., "entry":..., "contract":..., "params":{...}, "var_init":{...}, "sandbox_dir":...}
  之后 call: {"cmd":"call","frames":N,"inputs":{port: {...}}}
  响应:      {"ok":true,"outputs":{port:{...}},"readings":{...},"vars":{...}}
             {"ok":false,"error":{"type":...,"message":...,"line":...,"traceback":...}}
"""
import base64
import builtins
import json
import os
import sys
import traceback

import numpy as np

PROTO_OUT = sys.stdout
PROTO_IN = sys.stdin
# 用户脚本的 print 不得污染协议
sys.stdout = sys.stderr

ALLOWED_MODULES = {
    "math", "cmath", "numpy", "random", "statistics", "collections", "itertools",
    "functools", "json", "re", "struct", "array", "typing", "numbers", "decimal",
    "fractions", "string", "operator", "dataclasses", "enum", "bisect", "heapq", "copy",
}

REAL_IMPORT = builtins.__import__


def guarded_import(name, globals=None, locals=None, fromlist=(), level=0):
    if level != 0:
        raise ImportError("脚本不支持相对导入")
    root = name.split(".")[0]
    if root not in ALLOWED_MODULES:
        raise ImportError(f"模块 {root!r} 不在沙箱导入白名单中")
    return REAL_IMPORT(name, globals, locals, fromlist, level)


def make_safe_open(work_dir, sandbox_dir):
    def safe_open(file, mode="r", *args, **kwargs):
        if not isinstance(file, (str, bytes, os.PathLike)):
            raise TypeError("open 只支持路径参数")
        path = os.fspath(file)
        if isinstance(path, bytes):
            path = path.decode("utf-8", "replace")
        writing = any(c in mode for c in ("w", "a", "x", "+"))
        target = os.path.realpath(os.path.join(work_dir, path) if not os.path.isabs(path) else path)
        if writing:
            root = os.path.realpath(sandbox_dir)
            if os.path.commonpath([root, target]) != root:
                raise PermissionError(f"沙箱只允许写入临时目录：{root}")
        else:
            roots = [os.path.realpath(work_dir), os.path.realpath(sandbox_dir)]
            allowed = False
            for root in roots:
                try:
                    if os.path.commonpath([root, target]) == root:
                        allowed = True
                        break
                except ValueError:
                    pass
            if not allowed:
                raise PermissionError("沙箱只允许读取工程目录与临时目录内的文件")
        return builtins.open(target, mode, *args, **kwargs)

    return safe_open


def make_builtins(work_dir, sandbox_dir):
    safe_open = make_safe_open(work_dir, sandbox_dir)
    allowed = {
        "abs": abs, "all": all, "any": any, "ascii": ascii, "bin": bin, "bool": bool,
        "bytearray": bytearray, "bytes": bytes, "callable": callable, "chr": chr,
        "complex": complex, "dict": dict, "divmod": divmod, "enumerate": enumerate,
        "filter": filter, "float": float, "format": format, "frozenset": frozenset,
        "getattr": getattr, "hasattr": hasattr, "hash": hash, "hex": hex, "id": id,
        "int": int, "isinstance": isinstance, "issubclass": issubclass, "iter": iter,
        "len": len, "list": list, "map": map, "max": max, "min": min, "next": next,
        "object": object, "oct": oct, "ord": ord, "pow": pow, "print": print,
        "range": range, "repr": repr, "reversed": reversed, "round": round,
        "set": set, "slice": slice, "sorted": sorted, "str": str, "sum": sum,
        "tuple": tuple, "type": type, "zip": zip, "open": safe_open,
        "Exception": Exception, "BaseException": BaseException, "ValueError": ValueError,
        "TypeError": TypeError, "RuntimeError": RuntimeError, "IndexError": IndexError,
        "KeyError": KeyError, "ZeroDivisionError": ZeroDivisionError, "ArithmeticError": ArithmeticError,
        "OverflowError": OverflowError, "StopIteration": StopIteration, "NotImplementedError": NotImplementedError,
        "AssertionError": AssertionError, "AttributeError": AttributeError, "NameError": NameError,
        "ImportError": ImportError, "PermissionError": PermissionError, "FileNotFoundError": FileNotFoundError,
        "True": True, "False": False, "None": None,
        "__build_class__": builtins.__build_class__, "__import__": guarded_import,
        "__name__": "sg_script",
    }
    return allowed


class RealStream:
    def __class_getitem__(cls, item):
        return cls


class ComplexStream:
    def __class_getitem__(cls, item):
        return cls


class Spectrum:
    pass


class Control:
    pass


class SampleRate:
    pass


class Frames:
    pass


class SpecArray(np.ndarray):
    """谱帧数组：形状 (频点, 通道)，带只读元信息 meta。"""

    def __new__(cls, arr, meta=None):
        obj = np.asarray(arr).view(cls)
        obj.meta = dict(meta or {})
        return obj

    def __array_finalize__(self, obj):
        if obj is None:
            return
        self.meta = getattr(obj, "meta", {})


def error_payload(e):
    line = 0
    tb = e.__traceback__
    while tb is not None:
        if tb.tb_frame.f_code.co_filename == "<sg-script>":
            line = tb.tb_lineno
        tb = tb.tb_next
    text = "".join(traceback.format_exception_only(type(e), e)).strip()
    short_tb = "".join(traceback.format_tb(e.__traceback__)[-3:])
    return {
        "type": type(e).__name__,
        "message": str(e),
        "line": line,
        "traceback": (short_tb + text)[-1200:],
    }


def to_float(value):
    return float(value)


class Session:
    def __init__(self, init):
        self.contract = init.get("contract") or {}
        self.entry_name = init.get("entry") or self.contract.get("entry") or ""
        self.work_dir = os.path.realpath(init.get("work_dir") or ".")
        self.sandbox_dir = os.path.realpath(init.get("sandbox_dir") or ".")
        os.makedirs(self.sandbox_dir, exist_ok=True)
        self.g = {
            "__builtins__": make_builtins(self.work_dir, self.sandbox_dir),
            "__name__": "sg_script",
            "RealStream": RealStream, "ComplexStream": ComplexStream,
            "Spectrum": Spectrum, "Control": Control,
            "SampleRate": SampleRate, "Frames": Frames,
        }
        source = init.get("source") or ""
        code = compile(source, "<sg-script>", "exec")
        exec(code, self.g)
        self.entry = self.g.get(self.entry_name)
        if not callable(self.entry):
            raise RuntimeError(f"找不到入口函数 {self.entry_name}")
        # 标量参数：契约默认值 + 工程覆盖值
        self.params = {}
        for p in self.contract.get("params", []):
            self.params[p["name"]] = p.get("default")
        for k, v in (init.get("params") or {}).items():
            self.params[k] = v
        # 节点变量初值：契约默认值 + 工程覆盖值
        for var in self.contract.get("variables", []):
            self.g[var["name"]] = var.get("default")
        for k, v in (init.get("var_init") or {}).items():
            if k in self.g or any(var["name"] == k for var in self.contract.get("variables", [])):
                self.g[k] = v

    def decode_input(self, port, payload):
        kind = port.get("kind")
        if kind == "control":
            return float(payload.get("value", 0.0))
        if kind == "stream":
            raw = base64.b64decode(payload.get("data") or "")
            dtype = "<c8" if port.get("format") == "complex" else "<f4"
            arr = np.frombuffer(raw, dtype=dtype)
            ch = int(port.get("channels") or 1)
            frames = int(payload.get("frames") or 0)
            if frames <= 0:
                frames = arr.size // max(ch, 1)
            return arr.reshape(frames, ch).astype(np.complex64 if dtype == "<c8" else np.float32, copy=True)
        if kind == "spectrum":
            raw = base64.b64decode(payload.get("data") or "")
            arr = np.frombuffer(raw, dtype="<c8")
            meta = payload.get("meta") or {}
            bins = int(meta.get("fft_size") or 0)
            ch = int(port.get("channels") or 1)
            if bins <= 0:
                bins = arr.size // max(ch, 1)
            arr = arr.reshape(bins, ch).astype(np.complex64, copy=True)
            return SpecArray(arr, meta)
        raise ValueError(f"未知输入端口类别 {kind!r}")

    def encode_output(self, port, value, expected_frames, spectrum_meta):
        kind = port.get("kind")
        ch = int(port.get("channels") or 1)
        if kind == "control":
            return {"kind": "control", "value": float(np.asarray(value).reshape(-1)[0])}
        if kind == "stream":
            dtype = np.complex64 if port.get("format") == "complex" else np.float32
            arr = np.asarray(value, dtype=dtype)
            if arr.ndim == 1:
                arr = arr.reshape(-1, 1)
            if arr.ndim != 2:
                raise ValueError(f"输出端口 {port['name']} 需要二维数组（帧数, 通道数），实际形状 {arr.shape}")
            if arr.shape[1] != ch:
                raise ValueError(f"输出端口 {port['name']} 需要 {ch} 个通道，实际 {arr.shape[1]}")
            if arr.shape[0] != expected_frames:
                raise ValueError(f"输出端口 {port['name']} 需要 {expected_frames} 帧，实际 {arr.shape[0]} 帧")
            arr = np.ascontiguousarray(arr, dtype=dtype)
            return {
                "kind": "stream", "format": port.get("format", "real"), "channels": ch,
                "frames": int(arr.shape[0]),
                "data": base64.b64encode(arr.tobytes()).decode("ascii"),
            }
        if kind == "spectrum":
            arr = np.asarray(value, dtype=np.complex64)
            if arr.ndim != 2:
                raise ValueError(f"谱帧输出端口 {port['name']} 需要二维数组（频点, 通道），实际形状 {arr.shape}")
            bins = int((spectrum_meta or {}).get("fft_size") or 0)
            if bins and arr.shape[0] != bins:
                raise ValueError(f"谱帧输出端口 {port['name']} 需要 {bins} 个频点，实际 {arr.shape[0]}")
            if arr.shape[1] != ch:
                raise ValueError(f"谱帧输出端口 {port['name']} 需要 {ch} 个通道，实际 {arr.shape[1]}")
            arr = np.ascontiguousarray(arr, dtype=np.complex64)
            return {
                "kind": "spectrum", "channels": ch,
                "frames_count": int(arr.shape[0]),
                "data": base64.b64encode(arr.tobytes()).decode("ascii"),
            }
        raise ValueError(f"未知输出端口类别 {kind!r}")

    def call(self, msg):
        frames = int(msg.get("frames") or 0)
        raw_inputs = msg.get("inputs") or {}
        # 由 mod 控制端口驱动的运行期参数覆盖值
        overrides = msg.get("params") or {}
        kwargs = {}
        # 标量参数（含 SampleRate 注入值）
        for p in self.contract.get("params", []):
            name = p["name"]
            if p.get("inject") == "frames":
                kwargs[name] = frames
            elif name in overrides:
                kwargs[name] = overrides[name]
            else:
                kwargs[name] = self.params.get(name, p.get("default"))
        spectrum_meta = None
        for port in self.contract.get("inputs", []):
            payload = raw_inputs.get(port["name"])
            if payload is None:
                raise ValueError(f"缺少输入端口 {port['name']} 的数据")
            kwargs[port["name"]] = self.decode_input(port, payload)
            if port.get("kind") == "spectrum" and spectrum_meta is None:
                spectrum_meta = payload.get("meta") or {}
        result = self.entry(**kwargs)

        outputs_spec = self.contract.get("outputs", [])
        outputs = {}
        readings = {}
        if not outputs_spec:
            if result is None:
                readings = {}
            elif isinstance(result, dict):
                readings = {str(k): to_float(v) for k, v in result.items()}
            elif isinstance(result, (int, float, np.number)) and not isinstance(result, bool):
                readings = {"value": float(result)}
            else:
                raise TypeError("输出类脚本只应返回 None、数值或 dict[str, float]")
        else:
            if len(outputs_spec) == 1:
                values = [result]
            else:
                if not isinstance(result, (tuple, list)):
                    raise TypeError(f"函数声明了 {len(outputs_spec)} 个输出，必须返回等长元组")
                if len(result) != len(outputs_spec):
                    raise ValueError(f"函数声明了 {len(outputs_spec)} 个输出，实际返回 {len(result)} 个")
                values = list(result)
            for port, value in zip(outputs_spec, values):
                outputs[port["name"]] = self.encode_output(port, value, frames, spectrum_meta)

        variables = {}
        for var in self.contract.get("variables", []):
            name = var["name"]
            try:
                variables[name] = float(self.g.get(name, var.get("default", 0.0)))
            except (TypeError, ValueError):
                pass
        return {"ok": True, "outputs": outputs, "readings": readings, "vars": variables}


def main():
    for line in PROTO_IN:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except Exception as e:
            PROTO_OUT.write(json.dumps({"ok": False, "error": {"type": "ProtocolError", "message": str(e), "line": 0, "traceback": ""}}) + "\n")
            PROTO_OUT.flush()
            continue
        cmd = msg.get("cmd")
        if cmd == "init":
            try:
                session = Session(msg)
                response = {"ok": True}
            except Exception as e:
                session = None
                response = {"ok": False, "error": error_payload(e)}
            PROTO_OUT.write(json.dumps(response, ensure_ascii=False) + "\n")
            PROTO_OUT.flush()
            continue
        if cmd == "shutdown":
            break
        if cmd == "call":
            if session is None:
                response = {"ok": False, "error": {"type": "RuntimeError", "message": "脚本会话未成功初始化", "line": 0, "traceback": ""}}
            else:
                try:
                    response = session.call(msg)
                except Exception as e:
                    response = {"ok": False, "error": error_payload(e)}
            PROTO_OUT.write(json.dumps(response, ensure_ascii=False) + "\n")
            PROTO_OUT.flush()
            continue
        PROTO_OUT.write(json.dumps({"ok": False, "error": {"type": "ProtocolError", "message": f"未知命令 {cmd!r}", "line": 0, "traceback": ""}}) + "\n")
        PROTO_OUT.flush()


if __name__ == "__main__":
    main()
