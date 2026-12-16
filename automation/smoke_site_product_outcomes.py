"""Probe a configured Direct Pure installation using synthetic, offline inputs.

Run with a local temporal_orchestrator binary, or pass e.g.
docker exec -i CONTAINER /binapp/temporal_orchestrator as positional arguments.
Every invocation starts real workflows in the configured test namespace.
"""

import json
import subprocess
import sys


def expect(actual, expected, label):
    if actual != expected:
        raise ValueError(f"{label}: expected {expected!r}, received {actual!r}")


def check(command):
    def run(operation, output="output", **ports):
        step = {
            "id": "probe",
            "operation": {"id": operation, "revision": 1},
            "inputs": {
                key: {"kind": "literal", "value": value}
                for key, value in ports.items()
            },
        }
        response = subprocess.run(
            [*command, "--run-pure-recipe"],
            input=json.dumps({"steps": [step]}).encode(),
            stdout=subprocess.PIPE,
            timeout=120,
            check=True,
        )
        artifacts = json.loads(response.stdout)["receipt"]["artifacts"]
        payload = artifacts[f"produced:probe:{output}"]["payload"]
        return json.loads(bytes(payload))

    section = {
        "section_id": "alder",
        "raw_text": (
            "Price $1,249.99. Цена 12 990,50 ₽. Сервисный сбор 500 руб. "
            "Гарантия 90 дней. Срок доставки — 2 дня. Возврат 14 дней."
        ),
    }
    spans = run("semantic.entity_spans", input=section)
    mapped = run("semantic.canonicalize_mentions", input=spans)
    expect(
        [(m["raw_text"], m["canonical_key"]) for m in mapped["mappings"]],
        [
            ("$1,249.99", "price"),
            ("12 990,50 ₽", "price"),
            ("500 руб", "fee"),
            ("90 дней", "warranty_period"),
            ("2 дня", "delivery_time"),
            ("14 дней", "return_window"),
        ],
        "catalog terms after mapping",
    )
    print("PASS  amounts, fees and product durations")

    inventory = {
        **section,
        "source_numeric_tokens": ["1,249.99", "12 990,50", "500", "90", "2", "14"],
        "extracted_numeric_tokens": ["1249.99", "12990.50", "500", "90", "2", "14"],
        "extracted_rule_keys": [],
    }
    full = run("truth.judge_completeness", input=inventory)
    expect(full["missing_elements"], [], "all numbers present")
    inventory["extracted_numeric_tokens"][1] = "990.50"
    gaps = run("truth.judge_completeness", input=inventory)
    expect(gaps["needs_hitl"], True, "lost thousands require review")
    missing = [g["raw_fragment"] for g in gaps["missing_elements"] if g["loss_type"] == "number"]
    expect(missing, ["12990.50"], "whole missing price")
    print("PASS  accurate inventory and deliberately truncated price")

    scope = {"market": "global", "locale": "ru", "site_key": "atelier", "topic_key": "desks"}
    normalized = run("seo_steps.normalize_serp_queries", input={
        "scope": scope,
        "run_id": "catalog",
        "queries": ["Стол Alder", "стол  alder", "Купить стол", "купить стол", "Высота стола"],
    })
    expect(normalized["normalized_query_count"], 3, "deduplicated queries")
    result = run("seo_steps.build_seo_opportunities", input={
        "scope": scope,
        "serp_patterns": normalized["serp_patterns"],
    })
    clusters = result["keyword_clusters"]
    expect(len(clusters), 3, "cluster count")
    expect([c["dominant_intent"] for c in clusters if c["seed_keyword"] == "купить стол"],
           ["commercial"], "buying intent after clustering")
    print("PASS  query normalization and commercial intent")

    pages = [
        {"page_node_key": key, "revision_id": "r1", "dependency_keys": [dep]}
        for key, dep in [("alder", "material"), ("guide", "material"), ("office", "design")]
    ]
    impact = run("publishing.rebuild_impact.detect", output="impact",
                 change={"changed_dependency_keys": ["material"]}, lineage={"pages": pages})
    expect(impact["evidence_basis"], "caller_supplied", "dependency provenance")
    expect(sorted(i["page_node_key"] for i in impact["impacts"]), ["alder", "guide"], "rebuild")
    print("PASS  two affected pages in the supplied inventory")

    def window(start, value):
        return {
            "identity": {"subject": "https://atelier.example/desks/alder/",
                         "segment": "mobile", "metric": "search_console_clicks"},
            "start_utc_seconds": start,
            "end_utc_seconds": start + 86400,
            "samples": [{"observed_at_utc_seconds": start + 60, "value": value}],
        }

    change = run("monitoring.series.compare", input={
        "baseline": window(172800, 60), "current": window(259200, 15),
    })
    expect(change["relative_change_ratio"], -0.75, "synthetic click change")
    expect(change["evidence_basis"], "caller_supplied_observed_samples", "sample provenance")
    print("PASS  synthetic measurement comparison")


if __name__ == "__main__":
    check(sys.argv[1:] or ["temporal_orchestrator"])
