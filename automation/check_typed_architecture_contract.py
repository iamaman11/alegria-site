#!/usr/bin/env python3
"""Reject drift among Rust native action enum, Cloudflare MCP and typed spec.

Static metadata-only check: successful result never certifies owner installation,
Temporal Start/History, Cloudflare deployment or candidate user acceptance.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NATIVE_RUST = ROOT / "app/rust/crates/operation_protocol/src/signed_native_mcp_v1.rs"
NATIVE_TYPESCRIPT = ROOT / "infra/cloudflare/site-architect-mcp/src/native.ts"
NATIVE_TOOLS = ROOT / "infra/cloudflare/site-architect-mcp/src/native_tools.ts"
TYPED_SPEC = ROOT / "docs/SITE_ARCHITECT_TYPED_EXECUTION_CONTRACT.md"

EXPECTED_ACTIONS = {
    "list_operations", "get_operation", "validate", "execute", "execute_dag",
    "get_run", "cancel_run", "diagnostics", "compare_runs",
}


def matching_actions(source: str, pattern: str) -> list[str]:
    return re.findall(pattern, source, flags=re.MULTILINE)


def check(rust: str, typescript: str, tools: str, spec: str) -> list[str]:
    errors: list[str] = []
    rust_block = re.search(
        r"impl NativeMcpAction\s*\{(?P<body>.*?)\n\}", rust, flags=re.DOTALL
    )
    rust_actions = matching_actions(
        rust_block["body"] if rust_block else "",
        r'Self::[A-Za-z]+\s*=>\s*"([a-z_]+)"',
    )
    ts_block = re.search(
        r"export const nativeActionSchema\s*=\s*z\.enum\(\[(?P<body>.*?)\]\)",
        typescript, flags=re.DOTALL,
    )
    ts_actions = matching_actions(ts_block["body"] if ts_block else "", r'"([a-z_]+)"')
    tool_table = spec.split("## 3. Девять инструментов", 1)[-1].split("## 4.", 1)[0]
    docs_actions = matching_actions(tool_table, r'^\| `([a-z_]+)` \|')

    blocks = list(re.finditer(
        r'server\.registerTool\("site_architect_([a-z_]+)"', tools
    ))
    tool_actions: list[str] = []
    for index, match in enumerate(blocks):
        body = tools[match.end(): blocks[index + 1].start() if index + 1 < len(blocks) else len(tools)]
        invoked = matching_actions(body, r'\binvoke\("([a-z_]+)"')
        if invoked != [match.group(1)]:
            errors.append(
                f"tool site_architect_{match.group(1)} must invoke exactly its own native action, got {invoked}"
            )
        tool_actions.append(match.group(1))

    for label, values in (
        ("Rust NativeMcpAction", rust_actions),
        ("Cloudflare z.enum", ts_actions),
        ("Cloudflare registered tools", tool_actions),
        ("Normative typed document", docs_actions),
    ):
        if set(values) != EXPECTED_ACTIONS or len(values) != len(EXPECTED_ACTIONS):
            errors.append(
                f"{label}: expected exactly {sorted(EXPECTED_ACTIONS)}, got {values}"
            )

    # Guard the two most important separation-of-trust boundaries. The test
    # only verifies their presence; Rust/TS tests prove actual rejection.
    if "verify_signed_native_mcp_command_v1" not in rust:
        errors.append("Rust native signature verifier is missing")
    if "z.strictObject" not in typescript:
        errors.append("Cloudflare boundary has no strict object schema")
    if "schema-only **не runnable**" not in spec:
        errors.append("typed spec must distinguish schema-only from installed routes")
    if "не заявление, что effectful native execution уже" not in spec:
        errors.append("typed spec must not claim effectful native execution as implemented")
    return errors


def main() -> int:
    failures = check(
        NATIVE_RUST.read_text(encoding="utf-8"),
        NATIVE_TYPESCRIPT.read_text(encoding="utf-8"),
        NATIVE_TOOLS.read_text(encoding="utf-8"),
        TYPED_SPEC.read_text(encoding="utf-8"),
    )
    if failures:
        for failure in failures:
            print(f"TYPED_ARCHITECTURE_CONTRACT FAIL: {failure}", file=sys.stderr)
        return 1
    print("TYPED_ARCHITECTURE_CONTRACT PASS: nine pinned Rust/Cloudflare/document actions; static only")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
