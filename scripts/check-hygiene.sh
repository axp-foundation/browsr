#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

python3 - <<'PY'
import hashlib
import pathlib
import re
import sys
import tomllib

ROOT = pathlib.Path(".").resolve()
CRATES_DIR = ROOT / "crates"
errors: list[str] = []

MAX_NON_TEST_LINES = 800
MAX_MAIN_LINES = 30
UNSAFE_ALLOWED_CRATES = {
    "browsr-ipc",
    "browsr-sandbox",
    "browsr-macos-events",
}

ALLOWED_WORKSPACE_DEPS: dict[str, set[str]] = {
    "browsr-proto": set(),
    "browsr-sandbox": set(),
    "browsr-macos-events": set(),
    "browsr-store": set(),
    "browsr-ui": {"browsr-proto"},
    "browsr-app": {"browsr-proto"},
    "browsr-compositor": {
        "browsr-proto",
        "browsr-present",
        "browsr-ui",
        "rastr",
    },
    "browsr-offscreen": {
        "browsr-proto",
        "browsr-present",
        "browsr-ui",
        "browsr-compositor",
    },
    "browsr-ipc": {"browsr-proto"},
    "browsr-engine-dom": {"browsr-proto"},
    "browsr-engine-style": {"browsr-proto", "browsr-engine-dom", "shapr", "stylr"},
    "browsr-engine-layout": {"browsr-proto", "browsr-engine-dom", "browsr-engine-style", "shapr", "stylr"},
    "browsr-engine-paint": {
        "browsr-proto",
        "browsr-engine-dom",
        "browsr-engine-style",
        "browsr-engine-layout",
        "rastr",
        "shapr",
        "stylr",
    },
    "browsr-engine-webapi": {
        "browsr-proto",
        "browsr-engine-dom",
        "browsr-engine-style",
        "shapr",
        "stylr",
        "ecmar-wasm",
    },
    "browsr-engine-core": {
        "browsr-proto",
        "browsr-ipc",
        "browsr-engine-dom",
        "browsr-engine-style",
        "browsr-engine-layout",
        "browsr-engine-paint",
        "browsr-engine-webapi",
        "shapr",
        "rastr",
        "stylr",
    },
    "shapr": set(),
    "ecmar-wasm": set(),
    "rastr": set(),
    "stylr": set(),
    "browsr-net": {"browsr-proto"},
    "browsr-projection": {"browsr-proto"},
    "browsr-present": {"browsr-proto", "browsr-ipc", "rastr"},
    "browsr-host": {
        "browsr-proto",
        "browsr-ipc",
        "browsr-sandbox",
        "browsr-store",
        "browsr-net",
        "browsr-projection",
        "browsr-present",
        "browsr-ui",
        "browsr-app",
        "browsr-compositor",
        "browsr-sync",
        "browsr-ai",
        "browsr-ext",
    },
    "browsr-client": {"browsr-proto"},
    "browsr-sync": {"browsr-proto"},
    "browsr-ai": {"browsr-proto", "browsr-net"},
    "browsr-ext": {
        "browsr-proto",
        "browsr-ipc",
        "browsr-sandbox",
        "browsr-net",
    },
    "browsr-shell": {"browsr-proto", "browsr-present", "browsr-ui", "rastr"},
    "browsr-media": {"browsr-proto", "browsr-ipc", "browsr-sandbox"},
    "browsr-bin": {
        "browsr-proto",
        "browsr-ipc",
        "browsr-engine-core",
        "browsr-sandbox",
        "browsr-macos-events",
        "browsr-net",
        "browsr-projection",
        "browsr-present",
        "browsr-host",
        "browsr-media",
        "browsr-shell",
        "browsr-offscreen",
        "browsr-compositor",
        "browsr-ui",
        "browsr-app",
    },
}

FORBIDDEN_DEPS: dict[str, set[str]] = {
    "browsr-proto": {
        "axp-core",
        "axp-transport",
        "axp-sandbox",
        "rkyv",
        "landlock",
        "seccompiler",
        "tokio",
        "reqwest",
        "axum",
        "redb",
        "v8",
        "mozjs",
        "servo",
        "libservo",
        "skia",
        "tiny-skia",
        "vello",
        "webrender",
    },
    "browsr-projection": {
        "axp-core",
        "axp-transport",
        "axp-sandbox",
        "browsr-net",
        "browsr-present",
        "browsr-ipc",
        "browsr-sandbox",
        "browsr-host",
        "rkyv",
        "landlock",
        "seccompiler",
        "tokio",
        "reqwest",
        "axum",
        "v8",
        "mozjs",
        "servo",
        "libservo",
        "skia",
        "tiny-skia",
        "vello",
        "webrender",
    },
    "browsr-net": {
        "browsr-projection",
        "browsr-present",
        "browsr-host",
        "v8",
        "mozjs",
        "servo",
        "libservo",
        "html5ever",
        "cssparser",
    },
    "browsr-engine-dom": {
        "browsr-ipc",
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-bin",
        "browsr-net",
        "ecmar",
        "wasmtime",
        "vello_cpu",
        "skrifa",
        "winit",
        "wgpu",
        "redb",
        "tokio",
        "taffy",
        "cssparser",
    },
    "browsr-engine-style": {
        "browsr-ipc",
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-bin",
        "browsr-net",
        "ecmar",
        "wasmtime",
        "vello_cpu",
        "skrifa",
        "taffy",
        "winit",
        "wgpu",
        "redb",
        "tokio",
    },
    "browsr-engine-layout": {
        "browsr-ipc",
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-bin",
        "browsr-net",
        "ecmar",
        "wasmtime",
        "vello_cpu",
        "winit",
        "wgpu",
        "redb",
        "tokio",
    },
    "browsr-engine-paint": {
        "browsr-ipc",
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-bin",
        "browsr-net",
        "ecmar",
        "wasmtime",
        "winit",
        "wgpu",
        "redb",
        "tokio",
    },
    "browsr-engine-webapi": {
        "browsr-ipc",
        "browsr-engine-layout",
        "browsr-engine-paint",
        "browsr-engine-core",
        "rastr",
        "vello_cpu",
        "image",
        "taffy",
        "browsr-host",
        "browsr-net",
        "tokio",
        "wasmtime",
        "browsr-shell",
        "browsr-bin",
        "winit",
        "wgpu",
        "redb",
    },
    "browsr-engine-core": {
        "browsr-host",
        "browsr-net",
        "browsr-sandbox",
        "browsr-present",
        "browsr-projection",
        "axp-core",
        "axp-transport",
        "axp-sandbox",
        "servo",
        "libservo",
        "mozjs",
        "v8",
        "skia",
        "webrender",
        "http",
        "http-body-util",
        "hyper",
        "hyper-util",
        "reqwest",
    },
    "browsr-client": {
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-host",
        "browsr-ipc",
        "browsr-net",
        "browsr-present",
        "browsr-projection",
        "browsr-sandbox",
    },
    "browsr-sync": {
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-ipc",
        "browsr-net",
        "browsr-sandbox",
        "browsr-present",
        "browsr-projection",
        "winit",
        "wgpu",
    },
    "browsr-ai": {
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-present",
        "browsr-projection",
        "browsr-sandbox",
        "browsr-ipc",
        "browsr-sync",
        "browsr-client",
        "browsr-bin",
        "winit",
        "wgpu",
    },
    "browsr-ext": {
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-present",
        "browsr-projection",
        "browsr-ai",
        "browsr-sync",
        "browsr-client",
        "browsr-bin",
        "winit",
        "wgpu",
    },
    "browsr-host": {
        "winit",
        "wgpu",
        "html5ever",
        "cssparser",
        "boa_engine",
        "ecmar",
        "image",
        "vello_cpu",
        "skrifa",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-bin",
    },
    "browsr-shell": {
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-net",
        "browsr-sandbox",
        "browsr-ipc",
        "browsr-projection",
        "html5ever",
        "cssparser",
        "boa_engine",
    },
    "browsr-media": {
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-net",
        "browsr-shell",
        "browsr-present",
        "browsr-projection",
        "browsr-ai",
        "browsr-sync",
        "browsr-ext",
        "winit",
        "wgpu",
    },
    "browsr-store": {
        "browsr-host",
        "browsr-bin",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-present",
        "browsr-projection",
        "browsr-net",
        "browsr-ipc",
        "browsr-sandbox",
        "winit",
        "wgpu",
    },
    "browsr-ui": {
        "winit",
        "wgpu",
        "rendr",
        "vello_cpu",
        "skrifa",
        "tokio",
        "redb",
        "browsr-shell",
        "browsr-host",
        "browsr-bin",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-net",
        "browsr-ipc",
        "browsr-sandbox",
        "browsr-present",
        "browsr-projection",
        "browsr-store",
    },
    "browsr-app": {
        "browsr-store",
        "redb",
        "browsr-host",
        "browsr-shell",
        "browsr-bin",
        "winit",
        "wgpu",
        "rendr",
        "vello_cpu",
        "skrifa",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-net",
        "browsr-ipc",
        "browsr-sandbox",
    },
    "browsr-compositor": {
        "winit",
        "wgpu",
        "rendr",
        "browsr-shell",
        "browsr-host",
        "browsr-bin",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-net",
        "browsr-ipc",
        "browsr-sandbox",
        "browsr-store",
        "redb",
    },
    "browsr-offscreen": {
        "winit",
        "wgpu",
        "rendr",
        "browsr-shell",
        "browsr-host",
        "browsr-bin",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-net",
        "browsr-ipc",
        "browsr-sandbox",
        "browsr-store",
        "redb",
    },
    "browsr-sandbox": {
        "browsr-proto",
        "browsr-host",
        "browsr-bin",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-present",
        "browsr-projection",
        "browsr-net",
        "browsr-ipc",
        "browsr-store",
        "browsr-ui",
    },
    "browsr-macos-events": {
        "browsr-proto",
        "browsr-host",
        "browsr-bin",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-present",
        "browsr-projection",
        "browsr-net",
        "browsr-ipc",
        "browsr-sandbox",
        "browsr-store",
        "browsr-ui",
    },
    "browsr-ipc": {
        "browsr-host",
        "browsr-bin",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-present",
        "browsr-projection",
        "browsr-net",
        "browsr-sandbox",
        "browsr-store",
        "browsr-ui",
    },
    "browsr-present": {
        "browsr-host",
        "browsr-bin",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-net",
        "browsr-sandbox",
        "browsr-store",
        "browsr-ui",
    },
    "browsr-bin": set(),
    "shapr": {
        "browsr-proto",
        "browsr-ipc",
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-bin",
        "winit",
        "wgpu",
        "vello_cpu",
        "ecmar",
        "wasmtime",
        "redb",
        "tokio",
    },
    "ecmar-wasm": {
        "browsr-proto",
        "browsr-ipc",
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-bin",
        "browsr-ext",
        "winit",
        "wgpu",
        "vello_cpu",
        "skrifa",
        "redb",
        "tokio",
    },
    "rastr": {
        "browsr-proto",
        "browsr-ipc",
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-bin",
        "browsr-net",
        "ecmar",
        "wasmtime",
        "redb",
        "tokio",
        "winit",
    },
    "stylr": {
        "browsr-proto",
        "browsr-ipc",
        "browsr-host",
        "browsr-engine-core",
        "browsr-engine-webapi",
        "browsr-shell",
        "browsr-bin",
        "browsr-net",
        "ecmar",
        "wasmtime",
        "vello_cpu",
        "skrifa",
        "winit",
        "wgpu",
        "redb",
        "tokio",
    },
}


def strip_rust_comments_and_strings(text: str) -> str:
    """Replace comments, strings, raw/byte strings, and char literals with spaces."""
    out: list[str] = []
    i = 0
    n = len(text)
    block_depth = 0
    in_line_comment = False
    in_string = False
    raw_hashes: int | None = None

    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        if in_line_comment:
            if ch == "\n":
                in_line_comment = False
                out.append("\n")
            else:
                out.append(" ")
            i += 1
            continue

        if block_depth > 0:
            if ch == "/" and nxt == "*":
                block_depth += 1
                out.extend([" ", " "])
                i += 2
            elif ch == "*" and nxt == "/":
                block_depth -= 1
                out.extend([" ", " "])
                i += 2
            else:
                out.append("\n" if ch == "\n" else " ")
                i += 1
            continue

        if raw_hashes is not None:
            if ch == '"' and text.startswith("#" * raw_hashes, i + 1):
                out.extend([" "] * (1 + raw_hashes))
                i += 1 + raw_hashes
                raw_hashes = None
            else:
                out.append("\n" if ch == "\n" else " ")
                i += 1
            continue

        if in_string:
            if ch == "\\" and i + 1 < n:
                out.append(" ")
                out.append("\n" if nxt == "\n" else " ")
                i += 2
            elif ch == '"':
                in_string = False
                out.append(" ")
                i += 1
            else:
                out.append("\n" if ch == "\n" else " ")
                i += 1
            continue

        if ch == "/" and nxt == "/":
            in_line_comment = True
            out.extend([" ", " "])
            i += 2
            continue
        if ch == "/" and nxt == "*":
            block_depth = 1
            out.extend([" ", " "])
            i += 2
            continue

        is_ident_start = i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")
        if is_ident_start and (ch == "r" or (ch == "b" and nxt == "r")):
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"':
                raw_hashes = hashes
                out.extend([" "] * (j + 1 - i))
                i = j + 1
                continue

        if is_ident_start and ch == "b" and nxt == '"':
            in_string = True
            out.extend([" ", " "])
            i += 2
            continue

        if ch == '"':
            in_string = True
            out.append(" ")
            i += 1
            continue

        # Char and byte-char literals (e.g. '"', '\'', '\x41', b'"'), skipping lifetimes ('a).
        quote_idx = i + 1 if (is_ident_start and ch == "b" and nxt == "'") else (i if ch == "'" else -1)
        if quote_idx != -1:
            if quote_idx + 1 < n and text[quote_idx + 1] == "\\":
                j = quote_idx + 2
                while j < n and text[j] != "'":
                    if text[j] == "\n":
                        break
                    j += 2 if text[j] == "\\" else 1
                if j < n and text[j] == "'":
                    out.extend([" "] * (j + 1 - i))
                    i = j + 1
                    continue
            elif quote_idx + 2 < n and text[quote_idx + 2] == "'" and text[quote_idx + 1] != "\n":
                out.extend([" "] * (quote_idx + 3 - i))
                i = quote_idx + 3
                continue

        out.append(ch)
        i += 1

    return "".join(out)


CFG_TEST_RE = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
INNER_CFG_TEST_RE = re.compile(r"^\s*#\s*!\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")


def non_test_lines_brace_aware(cleaned_lines: list[str]) -> list[tuple[int, str]]:
    """Return (1-based lineno, line) excluding #[cfg(test)] blocks and #![cfg(test)] files."""
    brace_depth = 0
    for line in cleaned_lines:
        if brace_depth == 0 and INNER_CFG_TEST_RE.match(line):
            return []
        brace_depth += line.count("{") - line.count("}")
    out: list[tuple[int, str]] = []
    i = 0
    n = len(cleaned_lines)
    while i < n:
        if CFG_TEST_RE.search(cleaned_lines[i]):
            depth = 0
            seen_brace = False
            j = i
            while j < n:
                s = cleaned_lines[j]
                if not seen_brace:
                    if "{" in s:
                        seen_brace = True
                        depth += s.count("{") - s.count("}")
                        if depth <= 0:
                            j += 1
                            break
                    elif ";" in s:
                        j += 1
                        break
                else:
                    depth += s.count("{") - s.count("}")
                    if depth <= 0:
                        j += 1
                        break
                j += 1
            i = j
            continue
        out.append((i + 1, cleaned_lines[i]))
        i += 1
    return out


def non_test_raw_pairs(raw_lines: list[str]) -> list[tuple[int, str]]:
    """Return (1-based lineno, raw_line) for lines outside #[cfg(test)] blocks."""
    cleaned = strip_rust_comments_and_strings("\n".join(raw_lines)).splitlines()
    keep = {ln for ln, _ in non_test_lines_brace_aware(cleaned)}
    return [(idx + 1, line) for idx, line in enumerate(raw_lines) if (idx + 1) in keep]


# 1. Module-root wiring-only + file size caps + unsafe confinement
ROOT_ITEM_RE = re.compile(
    r"\b(?:fn|struct|enum|trait|impl|const|static|type|union|macro_rules!)\b"
)
UNSAFE_RE = re.compile(r"\bunsafe\b")
ALLOW_UNSAFE_RE = re.compile(r"allow\s*\(\s*unsafe_code\s*\)")

if not CRATES_DIR.is_dir():
    errors.append("Missing crates/ directory")
else:
    for rs_file in sorted(CRATES_DIR.rglob("*.rs")):
        rel = rs_file.relative_to(ROOT)
        crate_name = rel.parts[1]
        raw = rs_file.read_text(encoding="utf-8")
        lines = raw.splitlines()
        cleaned = strip_rust_comments_and_strings(raw)

        # Max non-test source line cap (brace-aware across all #[cfg(test)] blocks)
        if "src" in rel.parts:
            non_test_lines = len(non_test_lines_brace_aware(cleaned.splitlines()))
            if non_test_lines > MAX_NON_TEST_LINES:
                errors.append(
                    f"{rel}: {non_test_lines} non-test lines exceeds max {MAX_NON_TEST_LINES}"
                )

        # Minimal main.rs check
        if rel == pathlib.Path("crates/browsr-bin/src/main.rs"):
            if len(lines) > MAX_MAIN_LINES:
                errors.append(
                    f"{rel}: {len(lines)} lines exceeds max {MAX_MAIN_LINES}"
                )

        # Module-root wiring-only (src/lib.rs and src/**/mod.rs)
        if "src" in rel.parts and rs_file.name in {"lib.rs", "mod.rs"}:
            for lineno, line in enumerate(cleaned.splitlines(), start=1):
                match = ROOT_ITEM_RE.search(line)
                if match:
                    errors.append(
                        f"{rel}:{lineno}: module root must be wiring-only "
                        f"(found `{match.group(0)}`)"
                    )

        # Unsafe confinement
        if crate_name not in UNSAFE_ALLOWED_CRATES:
            for lineno, line in enumerate(cleaned.splitlines(), start=1):
                if ALLOW_UNSAFE_RE.search(line):
                    errors.append(
                        f"{rel}:{lineno}: allow(unsafe_code) forbidden outside "
                        f"{sorted(UNSAFE_ALLOWED_CRATES)}"
                    )
                if UNSAFE_RE.search(line):
                    errors.append(
                        f"{rel}:{lineno}: `unsafe` forbidden outside "
                        f"{sorted(UNSAFE_ALLOWED_CRATES)}"
                    )

        # Extension broker: forbid unsafe precompiled wasm deserialization
        if crate_name == "browsr-ext" and "src" in rel.parts:
            for lineno, line in enumerate(cleaned.splitlines(), start=1):
                if "Module::deserialize" in line:
                    errors.append(
                        f"{rel}:{lineno}: `Module::deserialize` is forbidden in `browsr-ext`"
                    )
                if "Component::deserialize" in line:
                    errors.append(
                        f"{rel}:{lineno}: `Component::deserialize` is forbidden in `browsr-ext`"
                    )
            for lineno, line in enumerate(lines, start=1):
                stripped = line.strip()
                if stripped.startswith("//"):
                    continue
                if ".cwasm" in line:
                    errors.append(
                        f"{rel}:{lineno}: `.cwasm` precompiled artifacts are forbidden in `browsr-ext`"
                    )

# 2. Crate layer boundaries + lockstep AGENTS.md/Cargo.toml sync + consolidated tests/all.rs check
workspace_crates = {
    p.name for p in CRATES_DIR.iterdir() if p.is_dir() and (p / "Cargo.toml").is_file()
}

# Lockstep sync across AGENTS.md, Cargo.toml, ALLOWED_WORKSPACE_DEPS, and FORBIDDEN_DEPS
agents_path = ROOT / "AGENTS.md"
if agents_path.is_file():
    agents_text = agents_path.read_text(encoding="utf-8")
    agents_dag: dict[str, str] = {}
    for match in re.finditer(
        r"^\| `((?:browsr-[a-z0-9-]+|shapr|ecmar-wasm|rastr|stylr))` \| ([^|]+) \|",
        agents_text,
        re.MULTILINE,
    ):
        agents_dag[match.group(1)] = match.group(2).strip()
    if set(agents_dag) != workspace_crates:
        missing_in_agents = sorted(workspace_crates - set(agents_dag))
        extra_in_agents = sorted(set(agents_dag) - workspace_crates)
        errors.append(
            f"AGENTS.md crate DAG table out of sync with crates/ "
            f"(missing: {missing_in_agents}, extra: {extra_in_agents})"
        )
    for cname in sorted(workspace_crates & set(agents_dag)):
        raw_cell = agents_dag[cname]
        if raw_cell == "Any library crate" or raw_cell == "None":
            agents_deps: set[str] | None = set() if raw_cell == "None" else None
        else:
            agents_deps = set(
                re.findall(r"`((?:browsr-[a-z0-9-]+|shapr|ecmar-wasm|rastr|stylr))`", raw_cell)
            )
        if agents_deps is not None and agents_deps != ALLOWED_WORKSPACE_DEPS.get(cname, set()):
            errors.append(
                f"AGENTS.md allowed deps for `{cname}` ({sorted(agents_deps)}) differ from "
                f"ALLOWED_WORKSPACE_DEPS ({sorted(ALLOWED_WORKSPACE_DEPS.get(cname, set()))})"
            )

root_manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
ws_dep_names = set(root_manifest.get("workspace", {}).get("dependencies", {}))
for cname in sorted(workspace_crates - {"browsr-bin", "browsr-client"}):
    if cname not in ws_dep_names:
        errors.append(f"Cargo.toml: missing `[workspace.dependencies]` entry for `{cname}`")

if set(ALLOWED_WORKSPACE_DEPS) != workspace_crates:
    errors.append(
        f"scripts/check-hygiene.sh ALLOWED_WORKSPACE_DEPS out of sync with crates/ "
        f"(missing: {sorted(workspace_crates - set(ALLOWED_WORKSPACE_DEPS))}, "
        f"extra: {sorted(set(ALLOWED_WORKSPACE_DEPS) - workspace_crates)})"
    )
if set(FORBIDDEN_DEPS) != workspace_crates:
    errors.append(
        f"scripts/check-hygiene.sh FORBIDDEN_DEPS out of sync with crates/ "
        f"(missing: {sorted(workspace_crates - set(FORBIDDEN_DEPS))}, "
        f"extra: {sorted(set(FORBIDDEN_DEPS) - workspace_crates)})"
    )

for crate_dir in sorted(CRATES_DIR.iterdir()):
    manifest_path = crate_dir / "Cargo.toml"
    if not manifest_path.is_file():
        continue

    crate_name = crate_dir.name
    rel_manifest = manifest_path.relative_to(ROOT)
    manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))

    # Check crate does not weaken unsafe_code or clippy lints
    lints_rust = manifest.get("lints", {}).get("rust", {})
    if isinstance(lints_rust, dict) and lints_rust.get("unsafe_code") == "allow":
        errors.append(f"{rel_manifest}: crate must not set lints.rust.unsafe_code = allow")
    lints_clippy = manifest.get("lints", {}).get("clippy", {})
    if isinstance(lints_clippy, dict):
        for denied_lint in (
            "unwrap_used",
            "expect_used",
            "panic",
            "todo",
            "unimplemented",
            "unreachable",
        ):
            if lints_clippy.get(denied_lint) == "allow":
                errors.append(
                    f"{rel_manifest}: crate must not weaken lints.clippy.{denied_lint} = allow"
                )

    # Collect dependencies (normal, dev, build + target-specific variants)
    dep_keys = ("dependencies", "dev-dependencies", "build-dependencies")
    dep_tables = [manifest.get(key, {}) for key in dep_keys]
    for target_cfg in manifest.get("target", {}).values():
        if isinstance(target_cfg, dict):
            for key in dep_keys:
                if key in target_cfg:
                    dep_tables.append(target_cfg[key])

    all_deps: dict[str, object] = {}
    for table in dep_tables:
        if isinstance(table, dict):
            all_deps.update(table)

    # Check allowed workspace deps
    if crate_name in ALLOWED_WORKSPACE_DEPS:
        allowed_ws = ALLOWED_WORKSPACE_DEPS[crate_name]
        for dep_name in sorted(all_deps):
            if dep_name in workspace_crates and dep_name not in allowed_ws:
                errors.append(
                    f"{rel_manifest}: workspace dependency `{dep_name}` violates layer boundary"
                )
            if dep_name == "browsr-bin":
                errors.append(
                    f"{rel_manifest}: library crate must not depend on `browsr-bin`"
                )

    # Check forbidden dependencies
    forbidden = FORBIDDEN_DEPS.get(crate_name, set())
    for dep_name in sorted(all_deps):
        if dep_name in forbidden:
            errors.append(
                f"{rel_manifest}: forbidden dependency `{dep_name}` for `{crate_name}`"
            )

    # Check browsr-proto never enables axp-proto preview feature
    if crate_name == "browsr-proto" and "axp-proto" in all_deps:
        spec = all_deps["axp-proto"]
        if isinstance(spec, dict) and "preview" in spec.get("features", []):
            errors.append(
                f"{rel_manifest}: `browsr-proto` must not enable `axp-proto/preview`"
            )

    # Check consolidated tests/all.rs rule
    tests_dir = crate_dir / "tests"
    if tests_dir.is_dir():
        top_rs = sorted(p.name for p in tests_dir.glob("*.rs"))
        if len(top_rs) > 1 or (len(top_rs) == 1 and top_rs[0] != "all.rs"):
            errors.append(
                f"{tests_dir.relative_to(ROOT)}: expected single `tests/all.rs` binary, "
                f"found {top_rs}"
            )

# 2b. Structural anti-cheat hygiene gates (non-test code only, brace-aware)


# (a) Synthetic artifact ban outside browsr-media, browsr-present, and rastr
SYNTHETIC_ARTIFACT_ALLOWED_CRATES = {"browsr-media", "browsr-present", "rastr"}
RAW_PNG_MAGIC_RE = re.compile(
    r"\b(?:0x89\s*,\s*0x50\s*,\s*0x4[Ee]\s*,\s*0x47|137\s*,\s*80\s*,\s*78\s*,\s*71)\b"
)
if CRATES_DIR.is_dir():
    for rs_file in sorted(CRATES_DIR.rglob("*.rs")):
        rel = rs_file.relative_to(ROOT)
        if "tests" in rel.parts:
            continue
        crate_name = rel.parts[1]
        if crate_name in SYNTHETIC_ARTIFACT_ALLOWED_CRATES:
            continue
        raw_lines = rs_file.read_text(encoding="utf-8").splitlines()
        for lineno, line in non_test_raw_pairs(raw_lines):
            if line.strip().startswith("//"):
                continue
            for token in ("MINIMAL_PNG", "%PDF-1."):
                if token in line:
                    errors.append(
                        f"{rel}:{lineno}: synthetic artifact `{token}` is forbidden outside "
                        f"{sorted(SYNTHETIC_ARTIFACT_ALLOWED_CRATES)}"
                    )
            match = RAW_PNG_MAGIC_RE.search(line)
            if match:
                errors.append(
                    f"{rel}:{lineno}: hardcoded raw PNG magic bytes `{match.group(0)}` "
                    f"are forbidden outside {sorted(SYNTHETIC_ARTIFACT_ALLOWED_CRATES)}"
                )

# (b) Inline base64 / data URL ban (HI-5) in provider non-test code
PROVIDER_DIR = CRATES_DIR / "browsr-host" / "src" / "server" / "provider"
if PROVIDER_DIR.is_dir():
    for rs_file in sorted(PROVIDER_DIR.rglob("*.rs")):
        rel = rs_file.relative_to(ROOT)
        if "tests" in rel.parts:
            continue
        raw_lines = rs_file.read_text(encoding="utf-8").splitlines()
        for lineno, line in non_test_raw_pairs(raw_lines):
            if line.strip().startswith("//"):
                continue
            for token in ('"image_base64"', '"pdf_base64"'):
                if token in line:
                    errors.append(
                        f"{rel}:{lineno}: inline base64 field {token} is forbidden in provider (HI-5)"
                    )
            for token in ("data:image/", "data:application/pdf"):
                if token in line:
                    errors.append(
                        f"{rel}:{lineno}: inline data URL `{token}` is forbidden in provider (HI-5)"
                    )

# (c) Desktop/shell split-brain ban
DESKTOP_SPLIT_BRAIN_RE = re.compile(
    r"\b(?:const\s+DESKTOP_TAB_ID|struct\s+DesktopNavState|next_tab_id)\b"
)
DIRECT_SEND_INPUT_RE = re.compile(r"\.adapter\(\)\s*\.\s*send_input\(")
SPLIT_BRAIN_SRC_DIRS = [
    CRATES_DIR / "browsr-bin" / "src",
    CRATES_DIR / "browsr-shell" / "src",
]
for src_dir in SPLIT_BRAIN_SRC_DIRS:
    if not src_dir.is_dir():
        continue
    for rs_file in sorted(src_dir.rglob("*.rs")):
        rel = rs_file.relative_to(ROOT)
        if "tests" in rel.parts:
            continue
        raw = rs_file.read_text(encoding="utf-8")
        cleaned_pairs = non_test_lines_brace_aware(strip_rust_comments_and_strings(raw).splitlines())
        for lineno, line in cleaned_pairs:
            match = DESKTOP_SPLIT_BRAIN_RE.search(line)
            if match:
                errors.append(
                    f"{rel}:{lineno}: desktop/shell split-brain symbol `{match.group(0)}` is forbidden"
                )
            if DIRECT_SEND_INPUT_RE.search(line):
                errors.append(
                    f"{rel}:{lineno}: direct `.adapter().send_input(` call is forbidden in {rel}"
                )

if PROVIDER_DIR.is_dir():
    for daily_dir in sorted(PROVIDER_DIR.rglob("daily*")):
        if daily_dir.is_dir():
            rel = daily_dir.relative_to(ROOT)
            errors.append(
                f"{rel}: quarantined `daily*` provider directory must not exist"
            )

# (d) Provider shadow-store ban (recursive across all provider/**/*.rs files)
if PROVIDER_DIR.is_dir():
    for rs_file in sorted(PROVIDER_DIR.rglob("*.rs")):
        rel = rs_file.relative_to(ROOT)
        if "tests" in rel.parts:
            continue
        raw_lines = rs_file.read_text(encoding="utf-8").splitlines()
        for lineno, line in non_test_raw_pairs(raw_lines):
            if line.strip().startswith("//"):
                continue
            for token in ("browsr_store::", "daily_store(", "persistent_store("):
                if token in line:
                    errors.append(
                        f"{rel}:{lineno}: direct `{token}` access is forbidden in provider "
                        f"files (delegate through `BrowserCommandService`)"
                    )

# (e) Orlo font asset SHA-256 parity between shapr and shell
ORLO_CORE_DIR = CRATES_DIR / "shapr" / "assets" / "fonts" / "orlo"
ORLO_SHELL_DIR = CRATES_DIR / "browsr-shell" / "assets" / "fonts" / "orlo"
if not ORLO_CORE_DIR.is_dir():
    errors.append(f"{ORLO_CORE_DIR.relative_to(ROOT)}: missing Orlo font asset directory")
elif not ORLO_SHELL_DIR.is_dir():
    errors.append(f"{ORLO_SHELL_DIR.relative_to(ROOT)}: missing Orlo font asset directory")
else:
    core_files = {
        p.relative_to(ORLO_CORE_DIR): p
        for p in sorted(ORLO_CORE_DIR.rglob("*"))
        if p.is_file()
    }
    shell_files = {
        p.relative_to(ORLO_SHELL_DIR): p
        for p in sorted(ORLO_SHELL_DIR.rglob("*"))
        if p.is_file()
    }
    if set(core_files) != set(shell_files):
        missing_in_shell = sorted(str(p) for p in set(core_files) - set(shell_files))
        missing_in_core = sorted(str(p) for p in set(shell_files) - set(core_files))
        errors.append(
            f"Orlo font asset file lists differ "
            f"(missing in shell: {missing_in_shell}, missing in core: {missing_in_core})"
        )
    for rel_font in sorted(set(core_files) & set(shell_files)):
        core_sha = hashlib.sha256(core_files[rel_font].read_bytes()).hexdigest()
        shell_sha = hashlib.sha256(shell_files[rel_font].read_bytes()).hexdigest()
        if core_sha != shell_sha:
            errors.append(
                f"Orlo font asset SHA-256 mismatch for `{rel_font}`: "
                f"core={core_sha} shell={shell_sha}"
            )

# (f) Ban cross-crate `include_bytes!("../../` under crates/*/src/**/*.rs
for rs_file in sorted(CRATES_DIR.glob("*/src/**/*.rs")):
    rel = rs_file.relative_to(ROOT)
    raw_lines = rs_file.read_text(encoding="utf-8").splitlines()
    for lineno, line in enumerate(raw_lines, start=1):
        if line.strip().startswith("//"):
            continue
        if 'include_bytes!("../../' in line:
            errors.append(
                f"{rel}:{lineno}: cross-crate `include_bytes!(\"../../` is forbidden"
            )

# (g) Shrink-only ratchet baselines from scripts/hygiene-baselines.toml
BASELINES_PATH = ROOT / "scripts" / "hygiene-baselines.toml"
if not BASELINES_PATH.is_file():
    errors.append("Missing scripts/hygiene-baselines.toml")
else:
    baselines = tomllib.loads(BASELINES_PATH.read_text(encoding="utf-8"))
    caps = baselines.get("caps", {})
    max_total_lines = int(caps.get("max_total_file_lines", 1500))
    bin_loc_cap = int(caps.get("browsr_bin_non_test_loc", 0))
    clippy_allow_cap = int(caps.get("clippy_allow_non_test_total", 0))

    # (g1) Total file line cap (including inline #[cfg(test)] blocks)
    legacy_total_lines: dict[str, int] = baselines.get("total_file_lines_legacy", {})
    seen_over_cap: set[str] = set()
    for rs_file in sorted(CRATES_DIR.rglob("*.rs")):
        rel_path = rs_file.relative_to(ROOT)
        if "src" not in rel_path.parts:
            continue
        rel_str = str(rel_path)
        total_lines = len(rs_file.read_text(encoding="utf-8").splitlines())
        if total_lines > max_total_lines:
            seen_over_cap.add(rel_str)
            allowed_max = legacy_total_lines.get(rel_str)
            if allowed_max is None:
                errors.append(
                    f"{rel_str}: {total_lines} total lines exceeds max {max_total_lines}"
                )
            elif total_lines > allowed_max:
                errors.append(
                    f"{rel_str}: {total_lines} total lines grew above baseline {allowed_max}"
                )
    for stale_path in sorted(set(legacy_total_lines) - seen_over_cap):
        errors.append(
            f"scripts/hygiene-baselines.toml: stale total_file_lines_legacy entry `{stale_path}` "
            f"(now <= {max_total_lines}; remove it)"
        )

    # (g2) browsr-bin/src total non-test LOC ceiling
    bin_nt_loc = 0
    for rs_file in sorted((CRATES_DIR / "browsr-bin" / "src").rglob("*.rs")):
        cl = strip_rust_comments_and_strings(rs_file.read_text(encoding="utf-8")).splitlines()
        bin_nt_loc += len(non_test_lines_brace_aware(cl))
    if bin_nt_loc > bin_loc_cap:
        errors.append(
            f"crates/browsr-bin/src: {bin_nt_loc} non-test lines exceeds ratchet ceiling {bin_loc_cap}"
        )

    # (g3) Durable persistence ban in shell/ui/app/bin (non-test)
    pers_allowed = set(baselines.get("persistence_allowed", {}).keys())
    pers_legacy: dict[str, int] = baselines.get("persistence_legacy", {})
    pers_re = re.compile(
        r"\b(?:fs::write|fs::rename|File::create|OpenOptions::new|redb::|browsr_store::)\b"
    )
    pers_seen: dict[str, int] = {}
    for cr in ("browsr-shell", "browsr-ui", "browsr-app", "browsr-bin"):
        cr_src = CRATES_DIR / cr / "src"
        if not cr_src.is_dir():
            continue
        for rs_file in sorted(cr_src.rglob("*.rs")):
            rel_str = str(rs_file.relative_to(ROOT))
            if rel_str in pers_allowed:
                continue
            cl = strip_rust_comments_and_strings(rs_file.read_text(encoding="utf-8")).splitlines()
            cnt = sum(1 for _, line in non_test_lines_brace_aware(cl) if pers_re.search(line))
            if cnt > 0:
                pers_seen[rel_str] = cnt
                if rel_str not in pers_legacy:
                    errors.append(
                        f"{rel_str}: {cnt} forbidden persistence write call(s) in `{cr}`"
                    )
                elif cnt > pers_legacy[rel_str]:
                    errors.append(
                        f"{rel_str}: persistence write count grew from {pers_legacy[rel_str]} to {cnt}"
                    )
    for stale_path in sorted(set(pers_legacy) - set(pers_seen)):
        errors.append(
            f"scripts/hygiene-baselines.toml: stale persistence_legacy entry `{stale_path}` (remove it)"
        )

    # (g4) Zoom/settings direct mutation ban in shell/ui/bin (non-test)
    mut_allowed = set(baselines.get("mutation_allowed", {}).keys())
    mut_legacy: dict[str, int] = baselines.get("mutation_legacy", {})
    mut_re = re.compile(
        r"(?:\.extra_settings\.[a-z0-9_]+\s*=(?!=)|\.settings\.[a-z0-9_]+\s*=(?!=)|"
        r"\.tab_zoom_milli\.(?:insert|remove|clear)\s*\(|"
        r"\b(?:persist_shell_settings_async|enqueue_settings_write|write_settings_atomic|save_extra_settings)\s*\()"
    )
    mut_seen: dict[str, int] = {}
    for cr in ("browsr-shell", "browsr-ui", "browsr-bin"):
        for rs_file in sorted((CRATES_DIR / cr / "src").rglob("*.rs")):
            rel_str = str(rs_file.relative_to(ROOT))
            if rel_str in mut_allowed:
                continue
            cl = strip_rust_comments_and_strings(rs_file.read_text(encoding="utf-8")).splitlines()
            cnt = sum(1 for _, line in non_test_lines_brace_aware(cl) if mut_re.search(line))
            if cnt > 0:
                mut_seen[rel_str] = cnt
                if rel_str not in mut_legacy:
                    errors.append(
                        f"{rel_str}: {cnt} forbidden zoom/settings mutation site(s) in `{cr}`"
                    )
                elif cnt > mut_legacy[rel_str]:
                    errors.append(
                        f"{rel_str}: mutation count grew from {mut_legacy[rel_str]} to {cnt}"
                    )
    for stale_path in sorted(set(mut_legacy) - set(mut_seen)):
        errors.append(
            f"scripts/hygiene-baselines.toml: stale mutation_legacy entry `{stale_path}` (remove it)"
        )

    # (g5) Signed *zoom_milli field ban (must shrink to empty)
    zoom_legacy: dict[str, int] = baselines.get("signed_zoom_legacy", {})
    zoom_i_re = re.compile(
        r"[a-z0-9_]*zoom_milli\s*:\s*(?:(?:HashMap|BTreeMap)<[^,>]+,\s*i(?:32|64)>|i(?:32|64)\b)"
    )
    zoom_seen: dict[str, int] = {}
    for rs_file in sorted(CRATES_DIR.rglob("*.rs")):
        rel_path = rs_file.relative_to(ROOT)
        if "src" not in rel_path.parts:
            continue
        rel_str = str(rel_path)
        cl = strip_rust_comments_and_strings(rs_file.read_text(encoding="utf-8")).splitlines()
        cnt = sum(1 for _, line in non_test_lines_brace_aware(cl) if zoom_i_re.search(line))
        if cnt > 0:
            zoom_seen[rel_str] = cnt
            if rel_str not in zoom_legacy or cnt > zoom_legacy[rel_str]:
                errors.append(
                    f"{rel_str}: signed `*zoom_milli` field forbidden (use `u32`)"
                )
    for stale_path in sorted(set(zoom_legacy) - set(zoom_seen)):
        errors.append(
            f"scripts/hygiene-baselines.toml: stale signed_zoom_legacy entry `{stale_path}` (remove it)"
        )

    # (g6) Expanded browsr_store:: / persistent_store() access ban in browsr-host/src
    host_store_legacy: dict[str, int] = baselines.get("host_store_legacy", {})
    host_store_re = re.compile(r"\b(?:browsr_store::|daily_store\(|persistent_store\()")
    host_store_seen: dict[str, int] = {}
    host_src = CRATES_DIR / "browsr-host" / "src"
    if host_src.is_dir():
        for rs_file in sorted(host_src.rglob("*.rs")):
            rel_str = str(rs_file.relative_to(ROOT))
            if (
                "/commands/" in rel_str
                or rel_str.endswith("server/persistent_store.rs")
                or rel_str.endswith("/src/lib.rs")
            ):
                continue
            cl = strip_rust_comments_and_strings(rs_file.read_text(encoding="utf-8")).splitlines()
            cnt = sum(
                1 for _, line in non_test_lines_brace_aware(cl) if host_store_re.search(line)
            )
            if cnt > 0:
                host_store_seen[rel_str] = cnt
                if rel_str not in host_store_legacy:
                    errors.append(
                        f"{rel_str}: {cnt} direct store access(es) outside host commands/"
                    )
                elif cnt > host_store_legacy[rel_str]:
                    errors.append(
                        f"{rel_str}: direct store access grew from "
                        f"{host_store_legacy[rel_str]} to {cnt}"
                    )
    for stale_path in sorted(set(host_store_legacy) - set(host_store_seen)):
        errors.append(
            f"scripts/hygiene-baselines.toml: stale host_store_legacy entry `{stale_path}` (remove it)"
        )

    # (g7) Non-test #[allow(clippy::...)] count ratchet
    allow_clippy_re = re.compile(r"#!?\s*\[\s*allow\s*\([^]]*clippy::")
    allow_clippy_total = 0
    for rs_file in sorted(CRATES_DIR.rglob("*.rs")):
        if "src" not in rs_file.relative_to(ROOT).parts:
            continue
        cl = strip_rust_comments_and_strings(rs_file.read_text(encoding="utf-8")).splitlines()
        allow_clippy_total += sum(
            1 for _, line in non_test_lines_brace_aware(cl) if allow_clippy_re.search(line)
        )
    if allow_clippy_total > clippy_allow_cap:
        errors.append(
            f"Non-test #[allow(clippy::...)] count {allow_clippy_total} exceeds ratchet ceiling "
            f"{clippy_allow_cap}"
        )

    # (g8) Bypass-flag ban across tests/, .github/workflows/, scripts/, assess/
    bypass_legacy: dict[str, int] = baselines.get("bypass_flag_legacy", {})
    bypass_re = re.compile(
        r"(?:--unsafe-disable-grants|\bunsafe_disable_grants\b|--allow-degraded-sandbox)"
    )
    bypass_seen: dict[str, int] = {}
    scan_paths: list[pathlib.Path] = []
    for p in sorted(CRATES_DIR.glob("*/tests/**/*.rs")):
        scan_paths.append(p)
    for sub in (ROOT / ".github" / "workflows", ROOT / "scripts", ROOT / "assess"):
        if sub.is_dir():
            for p in sorted(sub.rglob("*")):
                if not p.is_file():
                    continue
                if p.name in {"check-hygiene.sh", "hygiene-baselines.toml", "engine-core-cycles.toml"}:
                    continue
                scan_paths.append(p)
    for p in scan_paths:
        rel_str = str(p.relative_to(ROOT))
        text = p.read_text(encoding="utf-8", errors="ignore")
        cnt = len(bypass_re.findall(text))
        if cnt > 0:
            bypass_seen[rel_str] = cnt
            if rel_str not in bypass_legacy:
                errors.append(
                    f"{rel_str}: {cnt} forbidden bypass flag occurrence(s)"
                )
            elif cnt > bypass_legacy[rel_str]:
                errors.append(
                    f"{rel_str}: bypass flag count grew from {bypass_legacy[rel_str]} to {cnt}"
                )
    for stale_path in sorted(set(bypass_legacy) - set(bypass_seen)):
        errors.append(
            f"scripts/hygiene-baselines.toml: stale bypass_flag_legacy entry `{stale_path}` (remove it)"
        )

    # (g9) Mock* ban in graphical_parity / acceptance tests
    mock_parity_re = re.compile(r"\b(?:Mock[A-Z]\w*|spawn_\w*_mock|handle_mock_connection)\b")
    for rs_file in sorted(CRATES_DIR.rglob("*.rs")):
        rel_str = str(rs_file.relative_to(ROOT))
        if "/tests/graphical_parity/" not in rel_str and "/tests/acceptance/" not in rel_str:
            continue
        cl = strip_rust_comments_and_strings(rs_file.read_text(encoding="utf-8")).splitlines()
        for lineno, line in enumerate(cl, start=1):
            m = mock_parity_re.search(line)
            if m:
                errors.append(
                    f"{rel_str}:{lineno}: mock symbol `{m.group(0)}` forbidden in parity/acceptance tests"
                )

# (h) browsr-engine-core internal module cycle ratchet
CYCLES_PATH = ROOT / "scripts" / "engine-core-cycles.toml"
CORE_SRC_DIR = CRATES_DIR / "browsr-engine-core" / "src"
if not CYCLES_PATH.is_file():
    errors.append("Missing scripts/engine-core-cycles.toml")
elif CORE_SRC_DIR.is_dir():
    cycles_cfg = tomllib.loads(CYCLES_PATH.read_text(encoding="utf-8"))
    allowed_dir_cycles = set(cycles_cfg.get("top_level_dir_cycles", []))
    top_dirs = {p.name for p in CORE_SRC_DIR.iterdir() if p.is_dir()}
    use_mod_re = re.compile(r"\bcrate::([a-z_][a-z0-9_]*)\b")
    mod_edges: dict[str, set[str]] = {d: set() for d in top_dirs}
    for rs_file in sorted(CORE_SRC_DIR.rglob("*.rs")):
        rel_core = rs_file.relative_to(CORE_SRC_DIR)
        if len(rel_core.parts) < 2:
            continue
        src_mod = rel_core.parts[0]
        if src_mod not in top_dirs:
            continue
        cl = strip_rust_comments_and_strings(rs_file.read_text(encoding="utf-8")).splitlines()
        for _, line in non_test_lines_brace_aware(cl):
            for match in use_mod_re.finditer(line):
                dst_mod = match.group(1)
                if dst_mod != src_mod and dst_mod in top_dirs:
                    mod_edges[src_mod].add(dst_mod)
    found_dir_cycles = {
        f"{a}<->{b}"
        for a in mod_edges
        for b in mod_edges[a]
        if a < b and a in mod_edges[b]
    }
    for new_cyc in sorted(found_dir_cycles - allowed_dir_cycles):
        errors.append(
            f"crates/browsr-engine-core/src: new internal module cycle `{new_cyc}`"
        )
    for stale_cyc in sorted(allowed_dir_cycles - found_dir_cycles):
        errors.append(
            f"scripts/engine-core-cycles.toml: resolved cycle `{stale_cyc}` must be removed"
        )

# (i) Ban hardcoded `allow_jit: true` in runtime isolation entrypoints (non-test code)
ALLOW_JIT_TRUE_RE = re.compile(r"\ballow_jit\s*:\s*true\b")
ALLOW_JIT_CHECK_FILES = [
    CRATES_DIR / "browsr-bin" / "src" / "oopif_setup.rs",
    CRATES_DIR / "browsr-bin" / "src" / "page_engine.rs",
    CRATES_DIR / "browsr-bin" / "src" / "serve.rs",
    CRATES_DIR / "browsr-host" / "src" / "runtime_factory.rs",
]
for jit_file in ALLOW_JIT_CHECK_FILES:
    if not jit_file.is_file():
        continue
    rel_jit = jit_file.relative_to(ROOT)
    cl = strip_rust_comments_and_strings(jit_file.read_text(encoding="utf-8")).splitlines()
    for lineno, line in non_test_lines_brace_aware(cl):
        if ALLOW_JIT_TRUE_RE.search(line):
            errors.append(
                f"{rel_jit}:{lineno}: hardcoded `allow_jit: true` is forbidden in runtime entrypoint"
            )

# (j) W7 single-layout / single-compositor / no-heuristic-split bans (non-test code)
W7_BANNED_PATTERNS: list[tuple[pathlib.Path, re.Pattern[str], str]] = [
    (
        CRATES_DIR / "browsr-shell" / "src" / "shell" / "layout.rs",
        re.compile(r"(?:\blayout\.panes\s*=|\blayout\.devtools_dock\s*=|\bclamp_top_tab_strip_rects\b)"),
        "post-layout override forbidden in shell layout.rs (compute in browsr-ui)",
    ),
    (
        CRATES_DIR / "browsr-compositor" / "src" / "scene.rs",
        re.compile(r"\b(?:COLOR_CHROME_LIGHT|COLOR_OMNIBOX_LIGHT)\b"),
        "hardcoded placeholder chrome color forbidden in compositor scene.rs",
    ),
    (
        CRATES_DIR / "browsr-bin" / "src" / "shell_chrome_renderer.rs",
        re.compile(r"\bbuild_split_node_from_panes\b"),
        "heuristic `build_split_node_from_panes` forbidden in shell_chrome_renderer.rs",
    ),
]
for target_file, pat, msg in W7_BANNED_PATTERNS:
    if not target_file.is_file():
        continue
    rel_t = target_file.relative_to(ROOT)
    cl = strip_rust_comments_and_strings(target_file.read_text(encoding="utf-8")).splitlines()
    for lineno, line in non_test_lines_brace_aware(cl):
        if pat.search(line):
            errors.append(f"{rel_t}:{lineno}: {msg}")

# (k) W10 zero-raster guarantee inside engine inspect query modules
INSPECT_RASTER_RE = re.compile(r"\b(?:vello_cpu|render_rgba|render_layout_rgba)\b")
for inspect_file in sorted((CRATES_DIR / "browsr-engine-core" / "src" / "engine").glob("inspect*.rs")):
    rel_i = inspect_file.relative_to(ROOT)
    cl = strip_rust_comments_and_strings(inspect_file.read_text(encoding="utf-8")).splitlines()
    for lineno, line in non_test_lines_brace_aware(cl):
        match = INSPECT_RASTER_RE.search(line)
        if match:
            errors.append(
                f"{rel_i}:{lineno}: `{match.group(0)}` forbidden in zero-raster inspect module"
            )

# (l) W11 Slice 3 single OffsetFlipPen ownership (must live only in crates/rastr/src/)
OFFSET_FLIP_PEN_RE = re.compile(r"\bstruct\s+OffsetFlipPen\b")
for rs_file in sorted(CRATES_DIR.rglob("*.rs")):
    rel_o = rs_file.relative_to(ROOT)
    if "src" not in rel_o.parts or rel_o.parts[1] == "rastr":
        continue
    cl = strip_rust_comments_and_strings(rs_file.read_text(encoding="utf-8")).splitlines()
    for lineno, line in non_test_lines_brace_aware(cl):
        if OFFSET_FLIP_PEN_RE.search(line):
            errors.append(
                f"{rel_o}:{lineno}: duplicate `struct OffsetFlipPen` forbidden outside `crates/rastr/src/`"
            )

# (m) Ban empty no-op `DisplayOp::... => {}` match arms in rastr cpu_backend.rs
RASTR_CPU_BACKEND = CRATES_DIR / "rastr" / "src" / "cpu_backend.rs"
if RASTR_CPU_BACKEND.is_file():
    rel_r = RASTR_CPU_BACKEND.relative_to(ROOT)
    cl_text = "\n".join(
        line
        for _, line in non_test_lines_brace_aware(
            strip_rust_comments_and_strings(
                RASTR_CPU_BACKEND.read_text(encoding="utf-8")
            ).splitlines()
        )
    )
    EMPTY_OP_ARM_RE = re.compile(r"\bDisplayOp::[A-Za-z0-9_]+\b[^{};,]*=>\s*\{\s*\}")
    for match in EMPTY_OP_ARM_RE.finditer(cl_text):
        lineno = cl_text[: match.start()].count("\n") + 1
        errors.append(
            f"{rel_r}:{lineno}: empty no-op `DisplayOp` match arm is forbidden in cpu_backend.rs"
        )

# 3. Public-doc hygiene
PUBLIC_DOCS = [
    ROOT / "README.md",
    ROOT / "CHANGELOG.md",
    ROOT / "CONTRIBUTING.md",
    ROOT / ".github" / "pull_request_template.md",
]
COMMON_LEAKS = [
    (re.compile(r"\.agents/"), ".agents/"),
    (re.compile(r"\.claude/"), ".claude/"),
    (re.compile(r"\bCLAUDE\.md\b"), "CLAUDE.md"),
    (re.compile(r"\bAGENTS\.md\b"), "AGENTS.md"),
    (re.compile(r"/data/Projects/"), "/data/Projects/"),
    (re.compile(r"/mnt/"), "/mnt/"),
    (re.compile(r"crates/browsr-"), "crates/browsr-"),
    (re.compile(r"\bsrc/"), "src/"),
]
STRICT_PUBLIC_DOCS = {ROOT / "README.md", ROOT / "CHANGELOG.md"}
STRICT_LEAKS = [
    (re.compile(r"\bcrates/"), "crates/"),
]

for doc_path in PUBLIC_DOCS:
    if not doc_path.is_file():
        continue
    rel_doc = doc_path.relative_to(ROOT)
    patterns = list(COMMON_LEAKS)
    if doc_path in STRICT_PUBLIC_DOCS:
        patterns.extend(STRICT_LEAKS)
    for lineno, line in enumerate(doc_path.read_text(encoding="utf-8").splitlines(), start=1):
        for pat, label in patterns:
            if pat.search(line):
                errors.append(
                    f"{rel_doc}:{lineno}: public doc contains forbidden internal reference `{label}`"
                )

if errors:
    print("Hygiene check failed:", file=sys.stderr)
    for err in errors:
        print(f"  - {err}", file=sys.stderr)
    sys.exit(1)

print("Hygiene check passed.")
PY
