#!/usr/bin/env python3
"""One native image inventory for Bake, offline checks and release receipts."""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile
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
RUNTIME_CACHE = "type=gha,scope=alegria-temporal-worker-runtime"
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
              cache_export: bool = True, release_binaries: str | None = None) -> BakePlan:
    """Build publishing and selected native owners in one dependency graph."""
    if len(BY_OWNER) != len(IMAGES) or "orchestrator" not in BY_OWNER or "dependencies" in BY_OWNER:
        raise ValueError("duplicate native owner or missing policy client")
    if complete != (release_binaries is not None):
        raise ValueError("complete packaging requires the verified PR binary context")
    targets: dict[str, BakeTarget] = {}
    if not complete:
        targets["dependencies"] = {
            "context": context, "dockerfile": "Dockerfile.dependencies",
            "target": "release-deps", "platforms": ["linux/amd64"],
            "cache-from": [WORKER_CACHE, NATIVE_CACHE],
        }
    publishing: BakeTarget = {
        "context": context, "dockerfile": "Dockerfile.dependencies",
        "target": "publishing-prebuilt" if complete else "publishing", "platforms": ["linux/amd64"],
        "tags": ["alegria-seo-temporal:ci"],
        "cache-from": [RUNTIME_CACHE, WORKER_CACHE, NATIVE_CACHE] if complete
        else [WORKER_CACHE, RUNTIME_CACHE, NATIVE_CACHE],
        "labels": {"org.opencontainers.image.revision": source, "by.alegria.source-head-sha": source},
        "output": ["type=docker"],
    }
    if release_binaries is not None:
        publishing["contexts"] = {"release-binaries": release_binaries}
    if cache_export:
        scope = RUNTIME_CACHE if complete else WORKER_CACHE
        publishing["cache-to"] = [scope + ",mode=max,compression=zstd,compression-level=1"]
    targets["publishing"] = publishing
    for image in IMAGES if complete else ():
        target: BakeTarget = {
            "context": ".", "dockerfile": "infra/site_architect/Dockerfile.images",
            "contexts": {"release-binaries": release_binaries or ""},
            "target": image.owner, "platforms": ["linux/amd64"],
            "tags": [image.tag(source)], "cache-from": [NATIVE_CACHE],
            "labels": {"org.opencontainers.image.revision": source, "by.alegria.source-head-sha": source},
            "output": ["type=docker"],
        }
        # All native owners share only runtime layers; never compile in Bake.
        if image.owner == "orchestrator":
            target["cache-to"] = [NATIVE_CACHE + ",mode=max,compression=zstd,compression-level=1"]
        targets[image.owner] = target
    return {"group": {"default": {"targets": ["publishing", *(BY_OWNER if complete else ())]}}, "target": targets}


# Names of the immutable bundles produced by the existing full PR jobs.
# Each manifest's inventory comes from rust_ci_artifacts.KINDS.
RELEASE_ARTIFACTS = {
    "legacy": "rust-e2e-legacy",
    "catalog_cli": "native-catalog-cli",
    "release_starter": "native-release-starter",
    "release_access_approver": "native-release-access-approver",
    "v3": "rust-e2e-v3",
    "acquisition_pure": "rust-e2e-acquisition-pure",
    "semantic_pure": "rust-e2e-semantic-pure",
    "seo_steps_pure": "rust-e2e-seo-steps-pure",
    "truth_pure": "rust-e2e-truth-pure",
    "dataforseo_effects": "rust-e2e-dataforseo-effects",
    "editorial_provider": "rust-e2e-editorial-provider",
    "google_owner": "rust-e2e-google-owner",
    "knowledge_vector": "rust-e2e-knowledge-vector",
    "graph_owner": "rust-e2e-graph-owner",
    "web_owner": "rust-e2e-web-owner",
    "one_step_request_issuer": "rust-e2e-one-step-request-issuer",
    "acquisition_source_issuer": "rust-e2e-acquisition-source-issuer",
}


def shipped_binaries() -> set[str]:
    return {image.binary for image in IMAGES} | {
        "temporal_worker", "temporal_starter", "cli_tools",
        "temporal_orchestrator_native_policy",
    }


class ReleaseArtifact(TypedDict):
    name: str
    expired: bool


class ReleaseArtifactListing(TypedDict):
    total_count: int
    artifacts: list[ReleaseArtifact]


class AcceptedWorkflowRun(TypedDict):
    id: int
    name: str
    event: str
    status: str
    conclusion: str
    head_sha: str


class GitTree(TypedDict):
    sha: str


class GitCommit(TypedDict):
    tree: GitTree


def select_release_checkout(artifacts: list[ReleaseArtifact]) -> str:
    """The successful full PR preflight names its actual checkout, not PR head."""
    matches = [
        match.group(1) for item in artifacts
        if not item["expired"]
        and (match := re.fullmatch(r"native-catalog-preflight-([0-9a-f]{40})", item["name"]))
    ]
    if len(matches) != 1:
        raise ValueError("accepted PR must have exactly one unexpired catalog preflight")
    return matches[0]


def require_same_tree(source_tree: str, pr_tree: str) -> None:
    if not re.fullmatch(r"[0-9a-f]{40}", source_tree) or pr_tree != source_tree:
        raise ValueError("PR executable tree differs from accepted main tree")


def install_release_bundles(checkout: str, bundles: Path, destination: Path) -> None:
    from rust_ci_artifacts import KINDS, install_verified_source

    expected = {binary for kind in RELEASE_ARTIFACTS for binary in KINDS[kind]}
    if not shipped_binaries() <= expected or sum(len(KINDS[kind]) for kind in RELEASE_ARTIFACTS) != len(expected):
        raise ValueError("release executable inventory is incomplete or ambiguous")
    if destination.exists():
        raise ValueError("release binary context already exists")
    destination.mkdir(parents=True)
    for kind, prefix in RELEASE_ARTIFACTS.items():
        install_verified_source(kind, checkout, bundles / f"{prefix}-{checkout}",
                                target=destination, expected_profile="release")
    if {path.name for path in destination.iterdir()} != expected:
        raise ValueError("staged executable inventory differs from producer manifests")


def stage_pr_release(source: str, run_id: int, repository: str, destination: Path) -> None:
    if run_id <= 0 or not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository):
        raise ValueError("invalid accepted PR run identity")

    def api(path: str) -> bytes:
        return subprocess.check_output(["gh", "api", f"repos/{repository}/{path}"])

    def tree(sha: str) -> str:
        if not re.fullmatch(r"[0-9a-f]{40}", sha):
            raise ValueError("invalid accepted PR checkout SHA")
        commit: GitCommit = json.loads(api(f"git/commits/{sha}"))
        return commit["tree"]["sha"]

    run: AcceptedWorkflowRun = json.loads(api(f"actions/runs/{run_id}"))
    if (run["id"] != run_id or run["name"] != "ci" or run["event"] != "pull_request"
            or run["status"] != "completed" or run["conclusion"] != "success"):
        raise ValueError("release executable source is not an accepted PR CI")
    main_tree = subprocess.check_output(["git", "rev-parse", f"{source}^{{tree}}"], text=True).strip()
    require_same_tree(main_tree, tree(run["head_sha"]))
    listing: ReleaseArtifactListing = json.loads(api(f"actions/runs/{run_id}/artifacts?per_page=100"))
    artifacts = listing["artifacts"]
    if listing["total_count"] != len(artifacts):
        raise ValueError("incomplete accepted PR artifact inventory")
    checkout = select_release_checkout(artifacts)
    require_same_tree(main_tree, tree(checkout))
    names = [f"{prefix}-{checkout}" for prefix in RELEASE_ARTIFACTS.values()]
    for name in names:
        if sum(item["name"] == name and not item["expired"] for item in artifacts) != 1:
            raise ValueError(f"missing or ambiguous accepted PR executable bundle: {name}")
    with tempfile.TemporaryDirectory(prefix="native-pr-release-") as directory:
        command = ["gh", "run", "download", str(run_id), "--repo", repository, "--dir", directory]
        for name in names:
            command.extend(["--name", name])
        subprocess.run(command, check=True)
        install_release_bundles(checkout, Path(directory), destination)
    print(f"NATIVE_PR_RELEASE=PASS run={run_id} checkout={checkout} main={source} tree={main_tree} "
          f"executables={len(shipped_binaries())}", flush=True)


def verify_shipped_bytes(source: str, staged: Path) -> None:
    """Every delivered executable must have exactly the bytes accepted in PR."""
    images = {"alegria-seo-temporal:ci": ["temporal_worker", "temporal_starter", "cli_tools"]}
    for image in IMAGES:
        images[image.tag(source)] = [image.binary]
    images[BY_OWNER["orchestrator"].tag(source)].append("temporal_orchestrator_native_policy")
    for tag, binaries in images.items():
        for binary in binaries:
            path = staged / binary
            with path.open("rb") as stream:
                expected = hashlib.file_digest(stream, "sha256").hexdigest()
            result = subprocess.check_output([
                "docker", "run", "--rm", "--network", "none", "--read-only",
                "--cap-drop", "ALL", "--entrypoint", "/usr/bin/sha256sum", tag,
                f"/usr/local/bin/{binary}",
            ], text=True).split()
            if not result or result[0] != expected:
                raise ValueError(f"release image executable differs from accepted PR: {tag}/{binary}")
    print(f"NATIVE_RELEASE_BYTES=PASS executables={len(shipped_binaries())}", flush=True)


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
    mode.add_argument("--stage-pr-run", type=int, help="Stage executables from the accepted PR CI")
    mode.add_argument("--verify-pr-bytes", action="store_true")
    parser.add_argument("--release-binaries", type=Path)
    parser.add_argument("--repository")
    parser.add_argument("--publishing-only", action="store_true")
    parser.add_argument("--skip-publishing-cache-export", action="store_true")
    args = parser.parse_args()
    if not args.plan and (args.publishing_only or args.skip_publishing_cache_export):
        parser.error("build selection flags require --plan")
    if (args.stage_pr_run is not None or args.verify_pr_bytes) and args.release_binaries is None:
        parser.error("PR executable operations require --release-binaries")
    if args.stage_pr_run is not None and not args.repository:
        parser.error("PR executable staging requires --repository")
    if args.plan and (args.release_binaries is None) != args.publishing_only:
        parser.error("only full release uses the verified PR executable context")
    source = args.source_sha
    if not re.fullmatch("[0-9a-f]{40}", source) or subprocess.check_output(
        ["git", "rev-parse", "HEAD"], text=True,
    ).strip() != source:
        raise ValueError("native image source differs from checkout")
    if args.stage_pr_run is not None:
        stage_pr_release(source, args.stage_pr_run, args.repository, args.release_binaries)
    elif args.verify_pr_bytes:
        verify_shipped_bytes(source, args.release_binaries)
    elif args.plan:
        context = args.plan
        envelope = json.loads((context / "worker-context.json").read_text())
        if envelope["source_sha"] != source:
            raise ValueError("Worker context differs from native image source")
        if envelope.get("context_kind", "compiler") != ("compiler" if args.publishing_only else "prebuilt"):
            raise ValueError("Worker context kind does not match release packaging mode")
        (context / "Dockerfile.dependencies").write_bytes(Path(WORKER_FILE).read_bytes())
        plan = bake_plan(source, str(context), complete=not args.publishing_only,
                         cache_export=not args.skip_publishing_cache_export,
                         release_binaries=str(args.release_binaries) if args.release_binaries else None)
        (context / "bake.json").write_text(json.dumps(plan, indent=2) + "\n")
    else:
        manifest = {"schema_revision": 1, "source_sha": source, "images": verify(source)}
        args.verify.write_text(json.dumps(manifest, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
