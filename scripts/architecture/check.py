#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Astra Architecture Guard — crate 分层 / 依赖方向 / 循环依赖 / 复杂度 Ratchet 检查。

用法（在仓库根或任意目录执行）：
    python3 check.py --workspace <path-to-cargo-workspace> \
                     --rules rules.toml --baseline baseline.json

    --update-baseline   用当前现状重写基线（人工显式操作，基线只应下降）
    --json              机器可读输出

规则来源参考 anomalyco/opencode-rune 的 arch-check（分层从 cargo metadata 实时计算，
基线 ratchet 只降不升）。零第三方依赖，兼容 Python 3.9。
"""

import argparse
import datetime
import json
import os
import re
import subprocess
import sys

# ---------------------------------------------------------------- minimal TOML

class TomlError(Exception):
    pass


def _balanced(text):
    depth = 0
    in_str = False
    prev = ""
    for ch in text:
        if in_str:
            if ch == '"' and prev != "\\":
                in_str = False
        elif ch == '"':
            in_str = True
        elif ch == "[":
            depth += 1
        elif ch == "]":
            depth -= 1
        prev = ch
    return depth <= 0


def _parse_value(raw, lines, i):
    """解析一行值；多行数组时向后消费 lines，返回 (value, next_i)。"""
    raw = raw.strip()
    if not raw:
        raise TomlError(f"第 {i + 1} 行: 缺少值")
    if raw.startswith("["):  # 数组，可能多行
        buf = [raw]
        while not _balanced("".join(buf)):
            i += 1
            if i >= len(lines):
                raise TomlError("数组未闭合（缺少 ]）")
            buf.append(lines[i])
        text = " ".join(x.split("#", 1)[0] for x in buf)
        inner = text.strip()[1:-1].strip()
        items = [] if not inner else [
            s.strip().strip('"').strip("'")
            for s in inner.split(",")
            if s.strip()
        ]
        return items, i
    if raw.startswith('"'):
        return raw.strip('"'), i
    if raw.startswith("'"):
        return raw.strip("'"), i
    if raw in ("true", "false"):
        return raw == "true", i
    try:
        return int(raw), i
    except ValueError:
        raise TomlError(f"第 {i + 1} 行: 不支持的值语法: {raw[:40]}")


def parse_toml(path):
    """极简 TOML：仅支持本工具 schema（[表]、字符串、bool、数字、字符串数组、注释）。"""
    with open(path, "r", encoding="utf-8") as f:
        lines = f.read().splitlines()
    data = {}
    current = data
    i = 0
    while i < len(lines):
        line = lines[i].strip()
        if not line or line.startswith("#"):
            i += 1
            continue
        if line.startswith("["):
            if not line.endswith("]"):
                raise TomlError(f"第 {i + 1} 行: 表头语法错误: {line}")
            name = line[1:-1].strip()
            parts = [p.strip() for p in name.split(".")]
            current = data
            for p in parts:
                current = current.setdefault(p, {})
            i += 1
            continue
        if "=" not in line:
            raise TomlError(f"第 {i + 1} 行: 无法解析: {line[:60]}")
        key, _, rest = line.partition("=")
        key = key.strip().strip('"')
        value, i = _parse_value(rest, lines, i)
        current[key] = value
        i += 1
    return data


# ------------------------------------------------------------- cargo metadata

def load_metadata(workspace):
    cmd = ["cargo", "metadata", "--format-version", "1", "--no-deps"]
    try:
        out = subprocess.run(
            cmd, cwd=os.path.realpath(workspace), capture_output=True, text=True,
            check=True
        )
    except subprocess.CalledProcessError as e:
        sys.exit(f"✗ cargo metadata 失败: {(e.stderr or '').strip()[:300]}")
    except FileNotFoundError:
        sys.exit("✗ 找不到 cargo，请确认已安装 Rust 工具链")
    return json.loads(out.stdout)


def internal_graph(metadata):
    """返回 ({pkg_name: set(dep_pkg_names)}, [rename 事件])，依赖名一律取真实 package 名。"""
    names = {p["name"] for p in metadata["packages"]}
    graph = {}
    renames = []
    for p in metadata["packages"]:
        deps = set()
        for d in p["dependencies"]:
            if d["name"] in names:
                deps.add(d["name"])
                if d.get("rename"):
                    renames.append(f"{p['name']} 依赖 {d['name']}（重命名为 {d['rename']}）")
        graph[p["name"]] = deps
    return graph, renames


# ------------------------------------------------------------------- checks

def check_coverage(layers_map, packages):
    """每个 workspace 成员必须声明且仅声明一次；防止新 crate 不声明就绕过分层。"""
    violations = []
    declared = {}
    for layer, crates in layers_map.items():
        for c in crates:
            if c in declared:
                violations.append(f"crate `{c}` 同时声明在 `{declared[c]}` 和 `{layer}`")
            else:
                declared[c] = layer
    for p in sorted(packages):
        if p not in declared:
            violations.append(
                f"crate `{p}` 未在 rules.toml [layers] 中声明（新 crate 必须声明分层）"
            )
    return violations, declared


def check_layer_edges(graph, declared, layers_map, allow_same_layer):
    violations = []
    order = {name: idx for idx, name in enumerate(layers_map.keys())}

    def lvl(c):
        return order[declared[c]]

    for src in sorted(graph):
        if src not in declared:
            continue
        for dep in sorted(graph[src]):
            if dep not in declared:
                continue
            if lvl(dep) > lvl(src):
                violations.append(
                    f"依赖方向违规: `{src}`({declared[src]}) -> `{dep}`({declared[dep]})，"
                    f"只能依赖更低层"
                )
            elif lvl(dep) == lvl(src) and not allow_same_layer:
                violations.append(
                    f"同层依赖被禁止: `{src}`({declared[src]}) -> `{dep}`({declared[dep]})"
                )
    return violations


def check_cycles(graph):
    """迭代式三色 DFS，报告第一条环路径。"""
    WHITE, GRAY, BLACK = 0, 1, 2
    color = {n: WHITE for n in graph}
    parent = {}
    violations = []

    for start in sorted(graph):
        if color[start] != WHITE:
            continue
        stack = [(start, iter(sorted(graph[start])))]
        color[start] = GRAY
        while stack:
            node, it = stack[-1]
            advanced = False
            for nxt in it:
                if nxt not in color:
                    continue
                if color[nxt] == WHITE:
                    color[nxt] = GRAY
                    parent[nxt] = node
                    stack.append((nxt, iter(sorted(graph[nxt]))))
                    advanced = True
                    break
                if color[nxt] == GRAY:
                    path = [nxt, node]
                    while path[-1] != nxt and path[-1] in parent:
                        path.append(parent[path[-1]])
                    chain = " -> ".join(reversed(path))
                    violations.append(f"循环依赖: {chain}")
                    return violations
            if not advanced:
                color[node] = BLACK
                stack.pop()
    return violations


# ------------------------------------------------------------ rust 扫描（ratchet）

def _strip_noise(src):
    """去掉注释与字符串字面量（保留换行偏移），供结构体解析使用。"""
    out = []
    i, n = 0, len(src)
    mode = None  # None | 'line' | 'block' | 'str' | 'char'
    while i < n:
        ch = src[i]
        nxt = src[i + 1] if i + 1 < n else ""
        if mode is None:
            if ch == "/" and nxt == "/":
                mode = "line"
                i += 2
                continue
            if ch == "/" and nxt == "*":
                mode = "block"
                out.append("  ")
                i += 2
                continue
            if ch == '"':
                mode = "str"
                out.append('"')
                i += 1
                continue
            if ch == "'":
                mode = "char"
                out.append("'")
                i += 1
                continue
            out.append(ch)
            i += 1
        elif mode == "line":
            if ch == "\n":
                mode = None
                out.append("\n")
            i += 1
        elif mode == "block":
            if ch == "*" and nxt == "/":
                mode = None
                out.append("  ")
                i += 2
                continue
            if ch == "\n":
                out.append("\n")
            i += 1
        elif mode == "str":
            if ch == "\\":
                i += 2
                continue
            if ch == '"':
                mode = None
                out.append('"')
            i += 1
        else:  # char
            if ch == "\\":
                i += 2
                continue
            if ch == "'":
                mode = None
                out.append("'")
            i += 1
    return "".join(out)


_STRUCT_RE = re.compile(r"\bstruct\s+([A-Za-z_][A-Za-z0-9_]*)")


def scan_structs(clean_src):
    """返回 [(struct 名, 字段数, 行号)]。tuple/unit struct 不计入（返回列表不含）。"""
    results = []
    n = len(clean_src)
    for m in _STRUCT_RE.finditer(clean_src):
        name = m.group(1)
        i = m.end()
        depth_angle = 0
        while i < n:
            ch = clean_src[i]
            if ch == "<":
                depth_angle += 1
            elif ch == ">":
                depth_angle -= 1
            elif depth_angle <= 0 and ch in "{(;":
                break
            i += 1
        if i >= n or clean_src[i] != "{":
            continue  # tuple struct（(..)）或 unit struct（;）
        depth_brace, depth_paren, depth_bracket = 1, 0, 0
        commas = 0
        has_content = False
        attr = False
        j = i + 1
        while j < n and depth_brace > 0:
            ch = clean_src[j]
            if ch == "#" and j + 1 < n and clean_src[j + 1] == "[" and depth_brace == 1:
                attr = True
            elif ch == "[":
                depth_bracket += 1
            elif ch == "]":
                depth_bracket -= 1
                if attr and depth_bracket == 0 and depth_brace == 1:
                    attr = False
            elif ch == "(":
                depth_paren += 1
            elif ch == ")":
                depth_paren -= 1
            elif ch == "{":
                depth_brace += 1
            elif ch == "}":
                depth_brace -= 1
            elif ch == ",":
                if depth_brace == 1 and depth_paren == 0 and depth_bracket == 0 and not attr:
                    commas += 1
            elif not ch.isspace():
                if depth_brace == 1 and not attr:
                    has_content = True
            j += 1
        fields = commas + 1 if has_content else 0
        line_no = clean_src.count("\n", 0, m.start()) + 1
        results.append((name, fields, line_no))
    return results


def scan_workspace(metadata, workspace_root):
    """扫描每个成员 crate 的 src/**/*.rs：返回 (files{rel: lines}, structs{rel::Name: fields})。"""
    files = {}
    structs = {}
    root = os.path.realpath(workspace_root)
    for pkg in metadata["packages"]:
        manifest = os.path.dirname(os.path.abspath(pkg["manifest_path"]))
        src_dir = os.path.join(manifest, "src")
        for dirpath, _, filenames in os.walk(src_dir):
            for fn in filenames:
                if not fn.endswith(".rs"):
                    continue
                full = os.path.join(dirpath, fn)
                rel = os.path.relpath(full, root).replace(os.sep, "/")
                with open(full, "r", encoding="utf-8", errors="replace") as f:
                    text = f.read()
                files[rel] = len(text.splitlines())
                clean = _strip_noise(text)
                for s_name, s_fields, _line in scan_structs(clean):
                    structs[f"{rel}::{s_name}"] = s_fields
    return files, structs


def check_ratchet(files, structs, baseline, caps):
    violations = []
    b_files = baseline.get("files", {})
    b_structs = baseline.get("structs", {})
    cap_lines = caps.get("max_file_lines")
    cap_fields = caps.get("max_struct_fields")

    for path, now in sorted(files.items()):
        if path in b_files:
            base = b_files[path]
            if now > base:
                violations.append(
                    f"文件行数增长: {path} {base} -> {now}（基线只降不升）"
                )
        elif cap_lines and now > cap_lines:
            violations.append(f"新文件超过行数上限: {path} {now} > {cap_lines}")

    for key, now in sorted(structs.items()):
        if key in b_structs:
            base = b_structs[key]
            if now > base:
                violations.append(
                    f"结构体字段增长: {key} {base} -> {now}（基线只降不升）"
                )
        elif cap_fields and now > cap_fields:
            violations.append(f"新结构体超过字段数上限: {key} {now} > {cap_fields}")
    return violations


def write_baseline(metadata, workspace_root, baseline_path):
    files, structs = scan_workspace(metadata, workspace_root)
    old_files = {}
    if os.path.exists(baseline_path):
        with open(baseline_path, "r", encoding="utf-8") as f:
            old_files = json.load(f).get("files", {})
    payload = {
        "generated_at": datetime.datetime.now(datetime.timezone.utc).isoformat(
            timespec="seconds"
        ),
        "files": dict(sorted(files.items())),
        "structs": dict(sorted(structs.items())),
    }
    with open(baseline_path, "w", encoding="utf-8") as f:
        json.dump(payload, f, ensure_ascii=False, indent=2)
        f.write("\n")
    grew = [
        f"  {p}: {old_files[p]} -> {files[p]}"
        for p in sorted(files)
        if p in old_files and files[p] > old_files[p]
    ]
    print(f"✓ 基线已写入 {baseline_path}（{len(files)} 个文件 / {len(structs)} 个 struct）")
    if grew:
        print("⚠ 以下条目相比旧基线出现增长（更新基线请三思，基线只应下降）：")
        print("\n".join(grew))


# ---------------------------------------------------------------------- main

def main():
    ap = argparse.ArgumentParser(description="Astra Architecture Guard")
    ap.add_argument("--workspace", default=".", help="Cargo workspace 根目录")
    ap.add_argument("--rules", default=None, help="rules.toml 路径（默认与脚本同目录）")
    ap.add_argument("--baseline", default=None, help="baseline.json 路径（默认与脚本同目录）")
    ap.add_argument("--update-baseline", action="store_true")
    ap.add_argument("--json", action="store_true")
    args = ap.parse_args()

    here = os.path.dirname(os.path.abspath(__file__))
    rules_path = args.rules or os.path.join(here, "rules.toml")
    baseline_path = args.baseline or os.path.join(here, "baseline.json")

    if not os.path.exists(rules_path):
        sys.exit(f"✗ 找不到规则文件 {rules_path}")

    rules = parse_toml(rules_path)
    layers_map = rules.get("layers", {})
    rule_cfg = rules.get("rules", {})
    caps = rules.get("ratchet", {})
    allow_same = bool(rule_cfg.get("allow_same_layer", True))

    metadata = load_metadata(args.workspace)
    packages = sorted(p["name"] for p in metadata["packages"])
    graph, renames = internal_graph(metadata)

    if args.update_baseline:
        write_baseline(metadata, args.workspace, baseline_path)
        return

    violations = []

    if layers_map:
        cov, declared = check_coverage(layers_map, packages)
        violations += cov
        violations += check_layer_edges(graph, declared, layers_map, allow_same)
    violations += check_cycles(graph)

    if os.path.exists(baseline_path):
        with open(baseline_path, "r", encoding="utf-8") as f:
            baseline = json.load(f)
        files, structs = scan_workspace(metadata, args.workspace)
        violations += check_ratchet(files, structs, baseline, caps)
    else:
        print(f"⚠ 未找到基线 {baseline_path}，跳过 ratchet（先跑 --update-baseline 生成）")

    label = os.path.realpath(metadata.get("workspace_root", args.workspace))
    n_edge = sum(len(v) for v in graph.values())
    if not args.json:
        print(f"Architecture Guard: {label}")
        print(f"  crates={len(packages)}  内部依赖边={n_edge}  "
              f"分层={'有' if layers_map else '无'}  "
              f"基线={'有' if os.path.exists(baseline_path) else '无'}")
        for r in renames:
            print(f"  rename: {r}")

    if args.json:
        print(json.dumps({"violations": violations}, ensure_ascii=False, indent=2))
    elif violations:
        print(f"\n✗ {len(violations)} 项架构违规：")
        for v in violations:
            print(f"  ✗ {v}")
    else:
        print("✓ 架构检查通过")

    sys.exit(1 if violations else 0)


if __name__ == "__main__":
    main()
