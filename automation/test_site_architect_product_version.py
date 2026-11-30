#!/usr/bin/env python3
"""Negative checks for the single siteArchitect product release source."""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from check_site_architect_product_version import checked_version


class ProductVersionTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="site-version-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.write("app/rust/Cargo.toml", """
[workspace]
members = ["crates/operation_protocol"]
[workspace.package]
version = "0.1.0"
""")
        self.write("app/rust/crates/operation_protocol/Cargo.toml", """
[package]
name = "operation_protocol"
version.workspace = true
""")
        self.write("infra/cloudflare/site-architect-mcp/package.json", json.dumps({"version": "0.1.0"}))
        self.write("infra/cloudflare/site-architect-mcp/package-lock.json", json.dumps({
            "version": "0.1.0", "packages": {"": {"version": "0.1.0"}},
        }))
        self.write("infra/cloudflare/site-architect-mcp/src/index.ts", """
import packageInfo from "../package.json" with { type: "json" };
const server = { version: packageInfo.version };
""")

    def write(self, name: str, value: str) -> None:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(value, encoding="utf-8")

    def test_single_product_release(self) -> None:
        self.assertEqual(checked_version(self.root), ("0.1.0", 1))

    def test_crate_local_version_is_rejected(self) -> None:
        self.write("app/rust/crates/operation_protocol/Cargo.toml", """
[package]
name = "operation_protocol"
version = "0.2.0"
""")
        with self.assertRaisesRegex(ValueError, "inherit workspace"):
            checked_version(self.root)

    def test_mcp_version_drift_is_rejected(self) -> None:
        self.write("infra/cloudflare/site-architect-mcp/package.json", json.dumps({"version": "0.2.0"}))
        with self.assertRaisesRegex(ValueError, "versions differ"):
            checked_version(self.root)

    def test_mcp_server_must_use_package_version(self) -> None:
        self.write("infra/cloudflare/site-architect-mcp/src/index.ts", 'const server = { version: "0.1.0" };')
        with self.assertRaisesRegex(ValueError, "serverInfo version"):
            checked_version(self.root)


if __name__ == "__main__":
    unittest.main()
