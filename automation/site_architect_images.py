#!/usr/bin/env python3
"""One native image inventory for Bake, offline checks and release receipts."""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import re
import subprocess
from typing import NotRequired, TypedDict


@dataclass(frozen=True)
class Image:
    owner: str
    binary: str

    def tag(self, source: str) -> str:
        return f"alegria-site-architect-{self.owner}:{source}"


IMAGES = (
    Image("pg", "temporal_pg_effects"),
    Image("orchestrator", "temporal_orchestrator"),
    Image("acquisition", "temporal_acquisition_pure"),
    Image("semantic", "temporal_semantic_pure"),
    Image("request-issuer", "one_step_request_issuer"),
    Image("source-issuer", "acquisition_source_issuer"),
    Image("seo-steps", "temporal_seo_steps_pure"),
    Image("truth", "temporal_truth_pure"),
    Image("dataforseo", "temporal_dataforseo"),
    Image("web", "temporal_web_fetch"),
    Image("knowledge-vector", "temporal_knowledge_vector"),
    Image("graph", "temporal_graph_owner"),
    Image("editorial-provider", "temporal_editorial_provider"),
    Image("google", "gsc_sync"),
    Image("access-approver", "one_step_access_approver"),
)
BY_OWNER = {image.owner: image for image in IMAGES}
WORKER_CACHE = "type=gha,scope=alegria-temporal-worker"
NATIVE_CACHE = "type=gha,scope=site-architect-native"
WORKER_FILE = "app/rust/services/temporal/Dockerfile"


class Receipt(TypedDict):
    owner: str
    tag: str
    image_id: str


BakeTarget = TypedDict("BakeTarget", {
    "context": str, "dockerfile": str, "target": str, "platforms": list[str],
    "cache-from": list[str], "cache-to": NotRequired[list[str]],
    "contexts": NotRequired[dict[str, str]], "labels": NotRequired[dict[str, str]],
    "tags": NotRequired[list[str]], "output": NotRequired[list[str]],
})


class BakePlan(TypedDict):
    group: dict[str, dict[str, list[str]]]
    target: dict[str, BakeTarget]


def bake_plan(source: str, context: str, *, complete: bool = True,
              cache_export: bool = True) -> BakePlan:
    """Build publishing and selected native owners in one dependency graph."""
    if len(BY_OWNER) != len(IMAGES) or "orchestrator" not in BY_OWNER or "dependencies" in BY_OWNER:
        raise ValueError("duplicate native owner or missing policy client")
    targets: dict[str, BakeTarget] = {
        "dependencies": {
            "context": context, "dockerfile": "Dockerfile.dependencies",
            "target": "release-deps", "platforms": ["linux/amd64"],
            "cache-from": [WORKER_CACHE, NATIVE_CACHE],
        },
    }
    publishing: BakeTarget = {
        "context": context, "dockerfile": "Dockerfile.dependencies",
        "target": "publishing", "platforms": ["linux/amd64"],
        "tags": ["alegria-seo-temporal:ci"], "cache-from": [WORKER_CACHE, NATIVE_CACHE],
        "labels": {"org.opencontainers.image.revision": source, "by.alegria.source-head-sha": source},
        "output": ["type=docker"],
    }
    if cache_export:
        publishing["cache-to"] = [WORKER_CACHE + ",mode=max,compression=zstd,compression-level=1"]
    targets["publishing"] = publishing
    for image in IMAGES if complete else ():
        target: BakeTarget = {
            "context": ".", "dockerfile": "infra/site_architect/Dockerfile.images",
            "contexts": {"release-deps": "target:dependencies"},
            "target": image.owner, "platforms": ["linux/amd64"],
            "tags": [image.tag(source)], "cache-from": [NATIVE_CACHE],
            "labels": {"org.opencontainers.image.revision": source, "by.alegria.source-head-sha": source},
            "output": ["type=docker"],
        }
        # The orchestrator also depends on the isolated native-policy stage.
        if image.owner == "orchestrator":
            target["cache-to"] = [NATIVE_CACHE + ",mode=max,compression=zstd,compression-level=1"]
        targets[image.owner] = target
    return {"group": {"default": {"targets": ["publishing", *(BY_OWNER if complete else ())]}}, "target": targets}


class Config(TypedDict):
    Labels: dict[str, str]
    Entrypoint: list[str]


class InspectedImage(TypedDict):
    Id: str
    Config: Config


def receipt(image: Image, source: str, inspected: InspectedImage) -> Receipt:
    tag = image.tag(source)
    config = inspected["Config"]
    labels = config["Labels"]
    for key in ("org.opencontainers.image.revision", "by.alegria.source-head-sha"):
        if labels.get(key) != source:
            raise ValueError(f"{image.owner}: {key} does not match {source}")
    entry = f"/usr/local/bin/{image.binary}"
    if config.get("Entrypoint") != [entry]:
        raise ValueError(f"{image.owner}: expected {entry}, got {config.get('Entrypoint')!r}")
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", inspected.get("Id", "")):
        raise ValueError(f"{image.owner}: invalid image ID")
    return {"owner": image.owner, "tag": tag, "image_id": inspected["Id"]}


def verify(source: str) -> list[Receipt]:
    rows: list[Receipt] = []
    for image in IMAGES:
        tag = image.tag(source)
        data: list[InspectedImage] = json.loads(subprocess.check_output(["docker", "image", "inspect", tag]))
        inspected, = data
        rows.append(receipt(image, source, inspected))
        subprocess.run(["docker", "run", "--rm", "--network", "none", "--read-only",
                        "--cap-drop", "ALL", "--entrypoint", "/bin/sh", tag,
                        "-ec", 'test -x "$1"', "verify", f"/usr/local/bin/{image.binary}"], check=True)
        print(f"NATIVE_IMAGE=PASS owner={image.owner} binary={image.binary} id={rows[-1]['image_id']}")
    return rows


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-sha", required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--plan", type=Path, help="Prepared Worker context under the checkout")
    mode.add_argument("--verify", type=Path, help="Write verified image receipt")
    parser.add_argument("--publishing-only", action="store_true")
    parser.add_argument("--skip-publishing-cache-export", action="store_true")
    args = parser.parse_args()
    if args.verify and (args.publishing_only or args.skip_publishing_cache_export):
        parser.error("build selection flags require --plan")
    source = args.source_sha
    if not re.fullmatch("[0-9a-f]{40}", source) or subprocess.check_output(
        ["git", "rev-parse", "HEAD"], text=True,
    ).strip() != source:
        raise ValueError("native image source differs from checkout")
    if args.plan:
        context = args.plan
        if json.loads((context / "worker-context.json").read_text())["source_sha"] != source:
            raise ValueError("Worker dependency context differs from native image source")
        (context / "Dockerfile.dependencies").write_bytes(Path(WORKER_FILE).read_bytes())
        plan = bake_plan(source, str(context), complete=not args.publishing_only,
                         cache_export=not args.skip_publishing_cache_export)
        (context / "bake.json").write_text(json.dumps(plan, indent=2) + "\n")
    else:
        manifest = {"schema_revision": 1, "source_sha": source, "images": verify(source)}
        args.verify.write_text(json.dumps(manifest, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
