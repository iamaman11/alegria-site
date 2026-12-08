#!/usr/bin/env python3
"""Verify the native Compose release topology with the real Docker CLI.

Only resolves a synthetic configuration. No images, containers, secrets,
namespace, grants, provider effects or business workflows are created.
"""
from pathlib import Path
import json
import os
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SHA = "a" * 40
WORKER_ID = "sha256:" + "b" * 64
PURE = {
    "orchestrator": "orchestrator", "acquisition": "acquisition",
    "semantic": "semantic", "seo-signals": "semantic",
    "commercial-signals": "semantic", "seo-steps": "seo-steps", "truth": "truth",
}
EFFECT = {
    "pg": ("pg", "postgres", {"temporal-pg"}),
    "web": ("web", "web", {"temporal-pg", "web-egress"}),
    "dataforseo": ("dataforseo", "dataforseo", {"temporal-pg", "dataforseo-egress"}),
    "knowledge-vector": ("knowledge-vector", "vector", {"temporal-pg", "vector-data", "vector-egress"}),
    "editorial-provider": ("editorial-provider", "editorial", {"temporal-pg", "editorial-egress"}),
    "google": ("google", "google", {"temporal-pg", "google-egress"}),
    "publishing-admission": (None, "publishing", {"temporal-pg", "publication-egress"}),
    "publishing-runtime": (None, "publishing", {"temporal-pg", "publication-egress"}),
}


def check() -> None:
    with tempfile.TemporaryDirectory() as directory:
        for name in ("web", "dataforseo", "knowledge-vector", "editorial-provider", "google", "publishing"):
            (Path(directory) / f"{name}.env").write_text("", encoding="utf-8")
        env = {
            **os.environ,
            "SITE_ARCHITECT_OWNER_IMAGE_SHA": SHA,
            "SITE_ARCHITECT_WORKER_IMAGE_ID": WORKER_ID,
            "SITE_ARCHITECT_RELEASE_CONFIG_DIR": directory,
            "SITE_ARCHITECT_TEMPORAL_CONTROL_NETWORK": "ci-temporal-control",
            "SITE_ARCHITECT_TEMPORAL_PG_NETWORK": "ci-temporal-pg",
            "SITE_ARCHITECT_VECTOR_DATA_NETWORK": "ci-vector-data",
        }
        args = ["docker", "compose", "-f", str(ROOT / "infra/site_architect/compose.release.yml")]
        data = json.loads(subprocess.check_output(
            args + ["--profile", "*", "config", "--format", "json"], env=env, text=True,
        ))
        default = subprocess.check_output(args + ["config", "--services"], env=env, text=True)
    services = data["services"]
    assert set(services) == set(PURE) | set(EFFECT)
    assert set(default.splitlines()) == set(PURE)
    assert data["name"] == "alegria-site-architect-release"
    for name, service in services.items():
        env = service["environment"]
        assert env["WORKER_BUILD_ID"] == SHA
        assert env["TEMPORAL_NAMESPACE"] == "site-architect-release"
        assert env["TEMPORAL_URL"] == "http://temporal-server:7233"
        assert env["TEMPORAL_OPERATION_DAG_CATALOG_PATH"] == "/etc/alegria/trusted-owner-catalog.json"
        assert service["user"] == "65532:65532"
        assert service["read_only"] is True
        assert service["pull_policy"] == "never"
        assert service["restart"] == "no"
        assert "ALL" in service["cap_drop"]
        assert "no-new-privileges:true" in service["security_opt"]
        assert not any(service.get(key) for key in ("build", "ports", "privileged", "network_mode", "cap_add"))
        mounts = {row["target"]: row for row in service["volumes"]}
        assert mounts["/etc/alegria"]["source"] == "trusted-catalog"
        assert mounts["/etc/alegria"]["read_only"] is True
        if name in PURE:
            assert service["image"] == f"alegria-site-architect-{PURE[name]}:{SHA}"
            assert set(service["networks"]) == {"temporal-control"}
            assert not service.get("profiles")
            assert set(mounts) == {"/etc/alegria"}
            assert not any("DATABASE_URL" in key or "API_KEY" in key for key in env)
        else:
            image, profile, networks = EFFECT[name]
            assert service["image"] == (f"alegria-site-architect-{image}:{SHA}" if image else WORKER_ID)
            assert service["profiles"] == [profile]
            assert set(service["networks"]) == networks
    pg = services["pg"]
    assert pg["environment"]["ALEGRIA_ENABLE_PG_OWNER_V1"] == "true"
    dsns = [value for key, value in pg["environment"].items() if key.endswith("_DATABASE_URL_FILE")]
    assert len(dsns) == len(set(dsns))
    assert set(dsns) == {f"/run/alegria/pg/{name}.dsn" for name in (
        "effect", "truth-source", "manual-editorial", "truth-review-request",
        "truth-review-submit", "raw-source", "verified-truth-commit",
        "verified-truth-reader", "serp-snapshot", "site-plan", "verified-support",
        "scoped-observation", "monitoring-writer", "monitoring-reader",
        "cms-review", "knowledge-schema-writer", "knowledge-schema-reader",
        "knowledge-entity-writer", "knowledge-entity-reader",
        "authored-source-writer", "authored-source-reader",
        "source-policy-writer", "source-policy-reader", "knowledge-candidate-writer",
    )}
    assert pg["environment"]["PG_KNOWLEDGE_SCHEMA_WRITER_DATABASE_URL_FILE"] == (
        "/run/alegria/pg/knowledge-schema-writer.dsn"
    )
    assert pg["environment"]["PG_KNOWLEDGE_SCHEMA_READER_DATABASE_URL_FILE"] == (
        "/run/alegria/pg/knowledge-schema-reader.dsn"
    )
    assert all(value.startswith("/run/alegria/pg/") for value in dsns)
    assert "DATABASE_URL" not in pg["environment"]
    assert {row["target"]: row for row in pg["volumes"]}["/var/lib/alegria/web"]["read_only"]
    assert not {row["target"]: row for row in services["web"]["volumes"]}["/var/lib/alegria/web"].get("read_only", False)
    assert services["dataforseo"]["environment"]["ALEGRIA_ENABLE_DATAFORSEO_STUB_OWNER_V1"] == "false"
    assert services["publishing-admission"]["command"] == ["--publishing-owner", "postgres_store"]
    assert services["publishing-runtime"]["command"] == ["--publishing-owner", "publication_runtime"]
    assert {services[name]["environment"]["ALEGRIA_SEMANTIC_PURE_WORKER_KIND"]
            for name in ("semantic", "seo-signals", "commercial-signals")} == {
                "semantic", "seo_signals", "commercial_signals",
            }
    assert all(volume["external"] for volume in data["volumes"].values())
    assert data["volumes"]["trusted-catalog"]["name"] == f"alegria_site_architect_catalog_release_{SHA}"
    assert all(data["networks"][name]["external"] for name in ("temporal-control", "temporal-pg", "vector-data"))
    print("SITE_ARCHITECT_RELEASE_COMPOSE=PASS pure=7 effects=8 external_effects=NOT_EXECUTED")


if __name__ == "__main__":
    check()
