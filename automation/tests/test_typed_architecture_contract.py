"""Mutation-focused tests for the static native tool-drift guard."""

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "automation"))

import check_typed_architecture_contract as contract  # noqa: E402


class TypedArchitectureContractTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.rust = contract.NATIVE_RUST.read_text(encoding="utf-8")
        cls.ts = contract.NATIVE_TYPESCRIPT.read_text(encoding="utf-8")
        cls.tools = contract.NATIVE_TOOLS.read_text(encoding="utf-8")
        cls.spec = contract.TYPED_SPEC.read_text(encoding="utf-8")

    def test_repository_has_exactly_one_native_action_surface(self) -> None:
        self.assertEqual(contract.check(self.rust, self.ts, self.tools, self.spec), [])

    def test_tool_cannot_silently_invoke_different_action(self) -> None:
        changed = self.tools.replace('invoke("cancel_run", request_id', 'invoke("get_run", request_id', 1)
        self.assertIn("must invoke exactly", " ".join(contract.check(self.rust, self.ts, changed, self.spec)))

    def test_cannot_drop_one_action_from_worker_enum(self) -> None:
        changed = self.ts.replace('"cancel_run", ', "", 1)
        self.assertIn("Cloudflare z.enum", " ".join(contract.check(self.rust, changed, self.tools, self.spec)))

    def test_cannot_claim_effectful_execution_in_spec(self) -> None:
        changed = self.spec.replace("не заявление, что effectful native execution уже", "нечто иное", 1)
        self.assertIn("effectful", " ".join(contract.check(self.rust, self.ts, self.tools, changed)))


if __name__ == "__main__":
    unittest.main()
