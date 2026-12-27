#!/usr/bin/env python3
"""SG 脚本契约编译器：解析一个 Python 处理函数，提取端口 / 参数 / 变量 / 读数。

用法: sg_compile.py <source.py> <expected_category> [entry]
输出: 单行 JSON（契约），错误同样以 JSON 返回，退出码始终为 0。
注意：这里只做静态解析与校验，不执行用户代码。
"""
import ast
import json
import sys

SCALARS = {"int": int, "float": float, "bool": bool, "str": str}
CATEGORY_LABELS = {"input": "输入", "process": "处理", "output": "输出"}


class Diagnostics:
    def __init__(self):
        self.items = []
        self.warnings = []
        self._seen = set()

    def error(self, message, node=None):
        line = getattr(node, "lineno", 0) or 0
        col = getattr(node, "col_offset", 0) + 1 if node is not None else 0
        key = (line, col, message)
        if key in self._seen:
            return
        self._seen.add(key)
        self.items.append({"severity": "error", "line": line, "col": col, "message": message})

    def warn(self, message, node=None):
        line = getattr(node, "lineno", 0) or 0
        col = getattr(node, "col_offset", 0) + 1 if node is not None else 0
        self.warnings.append({"severity": "warning", "line": line, "col": col, "message": message})


def ann_to_expr(node):
    """把标注节点规约为可检查的表达式节点（字符串标注递归解析）。"""
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        try:
            return ast.parse(node.value, mode="eval").body
        except SyntaxError:
            return node
    return node


def name_of(expr):
    if isinstance(expr, ast.Name):
        return expr.id
    if isinstance(expr, ast.Attribute):
        return expr.attr
    return None


def parse_scalar(expr):
    """返回 (type, literal_options) 或 None。type: int/float/bool/str/enum。"""
    expr = ann_to_expr(expr)
    nm = name_of(expr)
    if isinstance(expr, ast.Name) and nm in SCALARS:
        return nm, None
    if isinstance(expr, ast.Subscript) and name_of(expr.value) == "Literal":
        sl = expr.slice
        elts = sl.elts if isinstance(sl, ast.Tuple) else [sl]
        opts = []
        for e in elts:
            try:
                v = ast.literal_eval(e)
            except Exception:
                return None
            if not isinstance(v, (str, int, float, bool)):
                return None
            opts.append(v)
        if not opts:
            return None
        kinds = {type(o) for o in opts}
        if kinds <= {int, bool}:
            ty = "bool" if kinds == {bool} else "int"
        elif kinds <= {int, float}:
            ty = "float"
        else:
            ty = "enum"
        return ("enum" if ty == "enum" else ty), opts
    return None


def parse_stream(expr):
    """解析流类型：返回 dict(kind, format, channels) 或 None。"""
    expr = ann_to_expr(expr)
    base = expr.value if isinstance(expr, ast.Subscript) else expr
    nm = name_of(base)
    if isinstance(expr, ast.Name):
        if nm == "RealStream":
            return {"kind": "stream", "format": "real", "channels": 1}
        if nm == "ComplexStream":
            return {"kind": "stream", "format": "complex", "channels": 1}
        if nm == "Spectrum":
            return {"kind": "spectrum", "format": "complex", "channels": 1}
        if nm == "Control":
            return {"kind": "control"}
        return None
    if isinstance(expr, ast.Subscript) and nm in ("RealStream", "ComplexStream"):
        sl = expr.slice
        if isinstance(sl, ast.Constant) and isinstance(sl.value, int) and not isinstance(sl.value, bool):
            ch = sl.value
            if ch < 1 or ch > 16:
                return {"error": "流通道数必须在 1..16 之间"}
            return {"kind": "stream", "format": "real" if nm == "RealStream" else "complex", "channels": ch}
        return {"error": "流标注的下标必须是整数通道数，例如 RealStream[2]"}
    return None


def parse_output_type(expr):
    """解析返回标注，返回 (outputs, readings, error)。"""
    if expr is None:
        return [], "none", None
    expr = ann_to_expr(expr)
    nm = name_of(expr)
    if (isinstance(expr, ast.Name) and nm in ("None",)) or (
        isinstance(expr, ast.Constant) and expr.value is None
    ):
        return [], "none", None
    # 标量 / 字典读数
    if parse_scalar(expr) is not None:
        return [], "scalar", None
    if isinstance(expr, ast.Subscript) and name_of(expr.value) in ("dict", "Dict"):
        sl = expr.slice
        if isinstance(sl, ast.Tuple) and len(sl.elts) == 2:
            k = ann_to_expr(sl.elts[0])
            v = ann_to_expr(sl.elts[1])
            if name_of(k) == "str" and name_of(v) in ("float", "int"):
                return [], "dict", None
        return None, None, "读数返回标注只支持 dict[str, float]"
    # 单个流
    st = parse_stream(expr)
    if st is not None:
        if "error" in st:
            return None, None, st["error"]
        return [st], "none", None
    # 元组流
    if isinstance(expr, ast.Subscript) and name_of(expr.value) in ("tuple", "Tuple"):
        sl = expr.slice
        elts = sl.elts if isinstance(sl, ast.Tuple) else [sl]
        outs = []
        for e in elts:
            s = parse_stream(e)
            if s is None or "error" in (s or {}):
                return None, None, "元组返回标注的每一项都必须是流或控制类型（RealStream / ComplexStream / Spectrum / Control）"
            outs.append(s)
        if not outs:
            return None, None, "元组返回标注不能为空"
        return outs, "none", None
    return None, None, "无法识别的返回标注（支持 RealStream / ComplexStream / Spectrum / Control / 元组 / dict[str, float]）"


def check_default(val, ty, opts, node, diag, label):
    py = SCALARS.get(ty)
    if opts is not None:
        if val not in opts or type(val) not in {type(o) for o in opts}:
            diag.error(f"{label} 的默认值 {val!r} 不在 Literal 选项 {opts!r} 中", node)
            return False
        return True
    if ty == "float":
        ok = isinstance(val, (int, float)) and not isinstance(val, bool)
    elif ty == "int":
        ok = isinstance(val, int) and not isinstance(val, bool)
    elif ty == "bool":
        ok = isinstance(val, bool)
    elif ty == "str":
        ok = isinstance(val, str)
    else:
        ok = py is not None and isinstance(val, py)
    if not ok:
        diag.error(f"{label} 的默认值 {val!r} 与标注类型 {ty} 不一致", node)
    return ok


def compile_script(source, expected_category="", entry_hint=""):
    diag = Diagnostics()
    contract = {
        "ok": False,
        "category": "",
        "entry": "",
        "name": "",
        "description": "",
        "inputs": [],
        "outputs": [],
        "params": [],
        "variables": [],
        "readings": "none",
        "diagnostics": diag.items,
        "warnings": diag.warnings,
        "functions": [],
    }

    try:
        tree = ast.parse(source)
    except SyntaxError as e:
        diag.items.append({"severity": "error", "line": e.lineno or 0, "col": e.offset or 0, "message": f"语法错误：{e.msg}"})
        return contract

    functions = [n for n in tree.body if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef))]
    contract["functions"] = [f.name for f in functions]
    if not functions:
        diag.error("脚本中没有任何顶层函数定义", tree)
        return contract

    entry = None
    if entry_hint:
        entry = next((f for f in functions if f.name == entry_hint), None)
        if entry is None:
            diag.error(f"找不到指定的入口函数 {entry_hint}", tree)
    else:
        entry = functions[0]

    if isinstance(entry, ast.AsyncFunctionDef):
        diag.error("入口函数不能是 async 函数；脚本每片同步调用一次", entry)
        return contract
    contract["entry"] = entry.name
    contract["name"] = entry.name
    doc = ast.get_docstring(entry) or ""
    contract["description"] = doc.strip().splitlines()[0].strip() if doc.strip() else ""
    if not doc.strip():
        diag.warn("入口函数没有文档字符串，节点描述为空", entry)

    # ---- 形参 ----
    args = entry.args
    if args.vararg or args.kwarg or args.kwonlyargs:
        diag.error("入口函数不支持 *args / **kwargs / 仅关键字参数，请使用普通位置形参", entry)
    pos_args = list(args.posonlyargs) + list(args.args)
    n_defaults = len(args.defaults)
    defaults = [None] * (len(pos_args) - n_defaults) + list(args.defaults)

    inputs = []
    params = []
    seen_names = set()

    for a, dnode in zip(pos_args, defaults):
        name = a.arg
        ann = a.annotation
        if ann is None:
            diag.error(f"形参 {name} 缺少类型标注", a)
            continue
        if name in seen_names:
            diag.error(f"形参 {name} 重复", a)
            continue
        seen_names.add(name)

        # 注入形参
        base = ann_to_expr(ann)
        bname = name_of(base)
        if isinstance(base, ast.Name) and bname == "SampleRate":
            try:
                dv = ast.literal_eval(dnode) if dnode is not None else None
            except Exception:
                dv = None
            if dnode is None:
                dv = 48000.0
                diag.warn("SampleRate 形参未给默认值，使用 48000", a)
            if not isinstance(dv, (int, float)) or isinstance(dv, bool) or dv <= 0:
                diag.error(f"SampleRate 形参 {name} 的默认值必须是正数", a)
                dv = 48000.0
            params.append({"name": name, "type": "float", "default": float(dv), "inject": "sample_rate", "unit": "Hz"})
            continue
        if isinstance(base, ast.Name) and bname == "Frames":
            params.append({"name": name, "type": "int", "default": 0, "inject": "frames"})
            continue

        st = parse_stream(ann)
        if st is not None:
            if "error" in st:
                diag.error(f"形参 {name}：{st['error']}", a)
                continue
            if dnode is not None:
                diag.error(f"流形参 {name} 不能有默认值", a)
            port = dict(st)
            port["name"] = name
            inputs.append(port)
            continue

        sc = parse_scalar(ann)
        if sc is None:
            diag.error(f"形参 {name} 的类型标注无法识别（支持 RealStream[n] / ComplexStream[n] / Spectrum / Control / SampleRate / Frames / int / float / bool / str / Literal）", a)
            continue
        ty, opts = sc
        if dnode is None:
            diag.error(f"标量形参 {name} 必须带默认值", a)
            continue
        try:
            dv = ast.literal_eval(dnode)
        except Exception:
            diag.error(f"标量形参 {name} 的默认值必须是字面量", a)
            continue
        check_default(dv, ty, opts, a, diag, f"形参 {name}")
        p = {"name": name, "type": ty, "default": dv}
        if opts is not None:
            p["options"] = opts
        params.append(p)

    # ---- 顶层变量 ----
    variables = []
    var_names = set()
    for stmt in tree.body:
        if not isinstance(stmt, ast.AnnAssign) or not isinstance(stmt.target, ast.Name):
            continue
        vname = stmt.target.id
        sc = parse_scalar(stmt.annotation)
        if sc is None:
            continue
        if stmt.value is None:
            diag.warn(f"顶层变量 {vname} 没有初始值，已忽略", stmt)
            continue
        try:
            dv = ast.literal_eval(stmt.value)
        except Exception:
            diag.warn(f"顶层变量 {vname} 的初始值不是字面量，已忽略", stmt)
            continue
        ty, opts = sc
        if not check_default(dv, ty, opts, stmt, diag, f"变量 {vname}"):
            continue
        if vname in var_names:
            diag.error(f"顶层变量 {vname} 重复定义", stmt)
            continue
        var_names.add(vname)
        variables.append({"name": vname, "type": ty, "default": dv})

    # ---- 返回标注 ----
    outputs, readings, rerr = parse_output_type(entry.returns)
    if rerr:
        diag.error(rerr, entry)
        outputs = []
        readings = "none"

    # ---- 类别判定 ----
    has_stream_in = any(i["kind"] in ("stream", "spectrum") for i in inputs)
    has_any_in = len(inputs) > 0
    has_stream_out = any(o["kind"] in ("stream", "spectrum") for o in outputs)
    has_any_out = len(outputs) > 0

    inferred = None
    if outputs is None:
        inferred = None
    elif not has_any_in and has_stream_out:
        inferred = "input"
    elif has_stream_in and (has_any_out and has_stream_out):
        inferred = "process"
    elif has_stream_in and has_any_out and not has_stream_out:
        inferred = "process"  # 流 → 控制
    elif has_stream_in and not has_any_out:
        inferred = "output"
    else:
        inferred = None

    if not has_any_in and not has_stream_out:
        diag.error("既没有输入端口、也没有采样流 / 谱帧输出：无法判定节点类别（需要至少一个采样流或谱帧输入/输出）", entry)
    elif inferred is None and has_any_in:
        diag.error("有输入但没有任何输出：请标注返回 RealStream / ComplexStream / Spectrum / Control，或作为输出类脚本只返回读数", entry)
    elif not has_any_in and any(o["kind"] != "stream" for o in outputs):
        diag.error("输入类脚本只能输出采样流（可另返回控制量）", entry)

    if inferred:
        contract["category"] = inferred
        if expected_category and expected_category != inferred and inferred is not None:
            diag.error(
                f"节点类别不匹配：函数签名判定为「{CATEGORY_LABELS.get(inferred, inferred)}节点」，但当前编辑器类别是「{CATEGORY_LABELS.get(expected_category, expected_category)}节点」",
                entry,
            )

    # 输入类约束
    if inferred == "input":
        if has_any_in:
            diag.error("输入类脚本不能有任何输入端口（包括控制输入）", entry)
        has_sr = any(p.get("inject") == "sample_rate" for p in params)
        has_fr = any(p.get("inject") == "frames" for p in params)
        if not has_sr:
            diag.error("输入类脚本必须声明一个 SampleRate 形参（例如 fs: SampleRate = 48000）", entry)
        if not has_fr:
            diag.error("输入类脚本必须声明一个 Frames 形参（例如 n: Frames = 0），由引擎注入本片帧数", entry)

    if inferred in ("process", "output"):
        if not inputs:
            diag.error("处理 / 输出类脚本至少需要一个输入端口", entry)

    # 谱帧输出需要谱帧输入
    if inferred != "input" and any(o["kind"] == "spectrum" for o in outputs):
        if not any(i["kind"] == "spectrum" for i in inputs):
            diag.error("脚本输出谱帧时必须至少有一个谱帧输入（输出谱帧沿用输入的 FFT 大小与帧率）", entry)

    # 输出命名
    named_outputs = []
    for idx, o in enumerate(outputs or []):
        port = dict(o)
        port["name"] = "out" if len(outputs) == 1 else f"out{idx + 1}"
        named_outputs.append(port)
    contract["outputs"] = named_outputs
    contract["inputs"] = inputs
    contract["params"] = params
    contract["variables"] = variables
    contract["readings"] = readings if readings else "none"

    if diag.items:
        contract["ok"] = False
        return contract

    # 错误级别的重复名检查（参数与输入端口共享调用命名空间）
    call_names = {p["name"] for p in params if p.get("inject") != "frames"} | {i["name"] for i in inputs}
    if len(call_names) != len([p for p in params if p.get("inject") != "frames"]) + len(inputs):
        diag.error("形参 / 输入端口重名：它们共享函数调用命名空间", entry)
    out_names = [o["name"] for o in named_outputs]
    if len(set(out_names)) != len(out_names):
        diag.error("输出端口重名", entry)
    if diag.items:
        contract["ok"] = False
        return contract

    contract["ok"] = True
    return contract


def main():
    if len(sys.argv) < 2:
        print(json.dumps({"ok": False, "diagnostics": [{"severity": "error", "line": 0, "col": 0, "message": "缺少脚本文件路径"}]}, ensure_ascii=False))
        return
    path = sys.argv[1]
    expected = sys.argv[2] if len(sys.argv) > 2 else ""
    entry = sys.argv[3] if len(sys.argv) > 3 else ""
    try:
        with open(path, "r", encoding="utf-8") as f:
            source = f.read()
    except Exception as e:
        print(json.dumps({"ok": False, "diagnostics": [{"severity": "error", "line": 0, "col": 0, "message": f"无法读取脚本：{e}"}]}, ensure_ascii=False))
        return
    try:
        result = compile_script(source, expected, entry)
    except Exception as e:  # 编译器自身异常也要可读
        result = {"ok": False, "diagnostics": [{"severity": "error", "line": 0, "col": 0, "message": f"编译器内部错误：{type(e).__name__}: {e}"}]}
    print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    main()
