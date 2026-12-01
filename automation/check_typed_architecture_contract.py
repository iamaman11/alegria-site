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
NATIVE_ADAPTER = ROOT / "app/rust/services/temporal_orchestrator/src/native_mcp.rs"
NATIVE_TYPESCRIPT = ROOT / "infra/cloudflare/site-architect-mcp/src/native.ts"
NATIVE_TOOLS = ROOT / "infra/cloudflare/site-architect-mcp/src/native_tools.ts"
TYPED_SPEC = ROOT / "docs/SITE_ARCHITECT_TYPED_EXECUTION_CONTRACT.md"

EXPECTED_ACTIONS = {
    "list_operations", "get_operation", "validate", "execute", "execute_dag",
    "get_run", "cancel_run", "diagnostics", "compare_runs",
}
WORKER_LOCAL_ERROR_CODES = {
    "invalid_identity_or_request", "private_native_route_not_configured",
    "native_signing_key_not_configured", "invalid_or_oversized_native_command",
    "native_command_refused", "native_reply_too_large", "native_reply_unattested",
    "native_command_outcome_unconfirmed",
}


def matching_actions(source: str, pattern: str) -> list[str]:
    return re.findall(pattern, source, flags=re.MULTILINE)


def rust_wire_enum(source: str, enum_name: str) -> list[str]:
    """Decode only simple serde snake_case unit variants, never guess renames."""
    match = re.search(
        rf'#\[serde\(rename_all = "snake_case"\)\]\s*enum {enum_name}\s*\{{(?P<body>[^{{}}]*)\}}',
        source,
    )
    if not match:
        return []
    body = re.sub(r"(?m)//[^\n]*", "", match["body"])
    variants = [variant.strip() for variant in body.split(",") if variant.strip()]
    if not variants or any(
        not re.fullmatch(r"[A-Z][A-Za-z0-9]*", variant)
        or re.search(r"[A-Z]{2}", variant)
        for variant in variants
    ):
        return []
    return [re.sub(r"(?<!^)([A-Z])", r"_\1", variant).lower() for variant in variants]


def ts_literal_enum(source: str, enum_name: str) -> list[str]:
    match = re.search(
        rf"\bconst {enum_name}\s*=\s*z\.enum\(\[(?P<body>.*?)\]\)",
        source, flags=re.DOTALL,
    )
    if not match or not re.fullmatch(
        r'\s*"[a-z_]+"(?:\s*,\s*"[a-z_]+")*\s*,?\s*', match["body"]
    ):
        return []
    return re.findall(r'"([a-z_]+)"', match["body"])


def check_wire_status_parity(native_adapter: str, typescript: str) -> list[str]:
    """Static serde/Zod status and closed error-code parity; not runtime proof."""
    errors: list[str] = []
    result = rust_wire_enum(native_adapter, "NativeObservationStatus")
    failure = rust_wire_enum(native_adapter, "NativeErrorStatus")
    codes = rust_wire_enum(native_adapter, "NativeErrorCode")
    ts_codes = ts_literal_enum(typescript, "nativeErrorCodeSchema")
    ts_result = ts_literal_enum(typescript, "resultStatus")
    ts_failure = ts_literal_enum(typescript, "errorStatus")
    for label, left, right in (
        ("observed result statuses", result, ts_result),
        ("error statuses", failure, ts_failure),
    ):
        if not left or not right or len(left) != len(set(left)) or len(right) != len(set(right)) \
                or set(left) != set(right):
            errors.append(f"native Rust/TypeScript {label} drift: Rust={left}, TypeScript={right}")

    # `NativeReply` is a closed two-variant Rust enum, not one struct with two
    # optional fields. The Worker must reject each opposite-variant field.
    reply = re.search(
        r'(?s)#\[serde\(untagged\)\]\s*enum NativeReply\s*\{'
        r'\s*Observation\s*\{(?P<observation>[^{}]*)\},'
        r'\s*Error\s*\{(?P<error>[^{}]*)\},\s*\}',
        native_adapter,
    )
    if not reply:
        errors.append("native Rust reply must have untagged Observation/Error variants")
    else:
        observation = reply["observation"]
        error = reply["error"]
        if not re.search(r"\bstatus:\s*NativeObservationStatus\b", observation) \
                or not re.search(r"\bresult:\s*Value\b", observation) \
                or re.search(r"\bcode\s*:", observation):
            errors.append("native Rust Observation must contain result but no code")
        if not re.search(r"\bstatus:\s*NativeErrorStatus\b", error) \
                or not re.search(r"\bcode:\s*NativeErrorCode\b", error) \
                or re.search(r"\bresult\s*:", error):
            errors.append("native Rust Error must contain code but no result")

    response = re.search(
        r'export const nativeResponseSchema\s*=\s*z\.discriminatedUnion\("status",\s*\['
        r'(?P<body>.*?)\]\);', typescript, flags=re.DOTALL,
    )
    if not response:
        errors.append("Cloudflare native reply must use a status-discriminated union")
    else:
        body = response["body"]
        observation = next((line for line in body.splitlines() if "status: resultStatus" in line), "")
        error = next((line for line in body.splitlines() if "status: errorStatus" in line), "")
        if body.count("z.strictObject(") != 2 or not all((
            "result: z.record(" in observation,
            "code: z.never().optional()" in observation,
            "code: nativeErrorCodeSchema" in error,
            "result: z.never().optional()" in error,
        )):
            errors.append("Cloudflare result/error reply shape or closed error-code drift")
    if not codes or len(codes) != len(set(codes)) or not ts_codes \
            or len(ts_codes) != len(set(ts_codes)) \
            or set(ts_codes) != set(codes) | WORKER_LOCAL_ERROR_CODES:
        errors.append(
            f"native error-code vocabulary drift: Rust={codes}, "
            f"Worker={ts_codes}, Worker-local={sorted(WORKER_LOCAL_ERROR_CODES)}"
        )

    # A status may be valid in the wire union but invalid for a particular
    # action. Preserve action allowlists without accepting unknown additions.
    allowed_block = re.search(
        r'const allowedReplyStatuses\s*:\s*Record<.*?>\s*=\s*\{(?P<body>.*?)\n\};',
        typescript, flags=re.DOTALL,
    )
    allowed = {} if not allowed_block else {
        match["action"]: re.findall(r'"([a-z_]+)"', match["statuses"])
        for match in re.finditer(
            r'(?m)^\s*(?P<action>[a-z_]+):\s*new Set\(\[(?P<statuses>[^\]]*)\]\)',
            allowed_block["body"],
        )
    }
    all_statuses = set(result) | set(failure)
    if set(allowed) != EXPECTED_ACTIONS or any(
        not statuses or len(statuses) != len(set(statuses))
        or not set(statuses) <= all_statuses
        for statuses in allowed.values()
    ) or not all_statuses <= set().union(*(set(row) for row in allowed.values())):
        errors.append("Cloudflare per-action native reply status allowlist drift")
    return errors


def check(rust: str, native_adapter: str, typescript: str, tools: str, spec: str) -> list[str]:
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
    errors.extend(check_wire_status_parity(native_adapter, typescript))
    return errors


def main() -> int:
    failures = check(
        NATIVE_RUST.read_text(encoding="utf-8"),
        NATIVE_ADAPTER.read_text(encoding="utf-8"),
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
