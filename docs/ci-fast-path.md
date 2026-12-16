# CI for the experimental Alegria app

The pull-request gate is intentionally a **fast feedback** gate; deep runtime
certification runs on demand through GitHub Actions → `ci` →
**Run workflow** (`operation: comprehensive`), or locally with
`bash automation/ci_verify.sh all`. All PR checks, optional checks,
accepted-main packaging and dependency maintenance are defined in
`.github/workflows/ci.yml`; packaging is not part of PR feedback.

## Normal development and release

One workflow, one mandatory aggregate gate, and one impact planner
(`automation/ci_impact.py`). Do not maintain a second list of affected crates
or independently guess which operations need testing.

| Event | Work |
| --- | --- |
| PR with known scoped change | Select affected Rust owners, reverse consumers, unit tests and exact independent physical E2E suites. |
| PR with global/unknown input | Fail closed to full workspace and mandatory physical E2E. |
| Accepted main push | Verify exact tested Git tree, compute one accepted-main impact report, package selected images and share the same report with cache priming. |
| Explicit comprehensive run | Run deep runtime certification; not an alternative to mandatory PR checks. |

The impact job checks the exact synthetic merge source and publishes
`ci-owner-impact`. All PR owners consume that immutable plan; the architecture
owner verifies source/base/scope rather than recomputing it. Formatting is
checked once before expensive compiler jobs start, as are the source-only
impact, workflow, compiler-cache, artifact and Cargo command contracts. The physical E2E partition is
validated by source inventory and exact selected routes rather than fixed
numbers of shards. Scoped runtime and harness
compilers operate in parallel; the independent physical E2E jobs install
SHA-256-verified binaries, not a second Cargo build. A successful aggregate
gate requires every selected owner and rejects a missing, failed or unexpected
owner. A scoped skip is never a successful live test.

After merging, `gate` proves that the accepted Git tree equals the successful
PR tree. `select-image` creates the only main impact plan
(`worker-image-impact-<sha>`), including both image and cache decisions.
`package` and `rust-cache-prime` depend on that plan and can execute in
parallel. The compiler-cache job consumes the same verified report instead of
fetching the diff and resolving Cargo metadata again.

For a full native release, the accepted PR's release-profile executable
artifacts are downloaded from the exact successful run, verified against
their owner manifests and Git tree, then copied into Publishing and all
native owner images in one Buildx graph. The packaged executable digests are
checked inside the images before attestation. No Rust compilation or Cargo
metadata resolution is necessary in full packaging. The independent manual
or scoped Publishing-only path retains a dependency-scoped compilation when
the complete PR artifacts do not exist. Explicit Outbox packaging remains
separate. Windows installs signed exact-source images without local builds.

Rust is pinned to 1.100.1 in the root `rust-toolchain.toml`, and the native
runtime producers and Docker builders use the same official
`rust:1.100.1-slim-trixie` image. Scoped and full PR native runtime
executables use the single application release profile in
`app/rust/Cargo.toml`; the test/dev settings also live there rather than in
job-local environment overrides. The Cargo test harness is not a second
deployable application profile. Separate feature graphs remain deliberate
runtime ownership boundaries, not alternate compiler versions.
Debian Trixie preserves the native runtime glibc ABI.

The existing browser cache is keyed by the Playwright package and provisioning
script; a hit in main is lookup-only. Cargo source caches and sccache objects
are independent from Buildx runtime/compiler layers. The trusted main cache
primer only warms selected reusable library and release dependency objects
when Cargo manifests, lockfile, toolchain or compiler recipe change.
Ordinary Rust source changes, tests and cache diagnostics do not schedule
another compilation on main. The linked test and release binaries are never
primed. The same trusted writer prepares the release objects in the official
Debian compiler image. It uses the existing
dependency skeleton and exactly the commands shared with the full PR
runtime compilers; the scratch tree contains no application implementation
or installable artifact. Routine Rust body changes never trigger either compiler warm-up phase.
Cache hits and write diagnostics must still be measured on the next PR. The trusted writer explicitly proves a tiny
Rust library write and readback in each compiler environment before expensive
priming. It forwards the same GitHub cache service environment into Trixie
and reports the actual daemon snapshot before it exits. A failed or degraded
writer is not accepted as a successful cache population. Each Cargo graph checks the actual writer
before another graph is started; there are no retry sleeps or ignored
provider errors. The trusted writer uses two compiler slots, pending a
measured rate-limit-free run. Keep PR compiler cache access read-only:
past write-pressure experiments made the critical path slower.
Do not use a whole target-directory cache.

## Measured baseline

[CI #2420](https://github.com/iamaman11/alegria-site/actions/runs/49676735976)
passed 49 jobs with 14 explicit skips before the new shared-plan change.
Its longest independent jobs were Effect Owners (331s), Verify (299s),
V3 Binaries (291s) and PostgreSQL Site Plan (283s). In #2416, pure/effect
release sccache hit rates were 0%; the site-plan test itself took 260.72s.
[CI #2432](https://github.com/iamaman11/alegria-site/actions/runs/49690848337)
passed 50 jobs with 14 explicit skips in 588s; Effect Owners took 332s,
Legacy Binaries 330s and the longest PG shard 195s after splitting.
[Main #2433](https://github.com/iamaman11/alegria-site/actions/runs/49692487789)
packaged the full release in 189s, but its cache prime spent 1680s with 1567
native cache write errors. The host/container daemon counters were mixed in
the old diagnostic; neither compilation success nor zero counters prove reuse.
[Main #2442](https://github.com/iamaman11/alegria-site/actions/runs/49705342138)
proved two actual cache write/readback probes, but the subsequent nine dev
and six release graphs took 625s and 492s. They wrote 1196 and 1125 objects
and reported 413 and 240 write errors (652 HTTP 429s in total). The prime
failed correctly; the package passed in 230s with cold Trixie Buildx layers.
This is evidence to eliminate ordinary source-triggered priming, reduce
writer pressure, and stop at the first degraded graph, not to retry an
expensive full warm-up after every merge.
[CI #2443](https://github.com/iamaman11/alegria-site/actions/runs/49708623206)
passed 50 jobs, 14 conditional skips, no failures, in 602s measured job span.
Real independent Rust cache reuse: Temporal harness 49.6%, Qdrant Temporal
48.8%, V3 31.4%, Effect Owners 27.5%, Workspace Services 21.5%, Verify 16.1%.
Verify (324s) and PG Site Plan (219s) remained the critical path. Site Plan
spent 20s provisioning Chromium but executes only invalid-input publication
refusals (including browser observation), not successful browser activity.
Keep the actual Publishing owner and Astro prerequisites; provision the
protected Chromium browser only for CMS Planning and Site Workspace in full
and scoped physical acceptance. Keep the existing browser/CDP, sandbox,
egress and physical Astro proofs in their executing shards.
The 180s target is not yet demonstrated. Do not equate faster packaging,
offline contract tests, or reduced job count with an end-to-end timing proof.
Observe actual selected PR compiler/E2E critical paths and accepted-main
package timings. Improve genuine test/fixture boundaries rather than
dropping assertions or adding artificial delays.

## Deep verification and maintenance

Dispatch `ci` with `operation: comprehensive` for explicitly requested
deep certification. Dispatch `operation: worker-image` only on accepted
main for an explicit Publishing/Outbox package. Dispatch
`operation: dependency-refresh` on a non-main review branch; the lockfile
candidate must pass ordinary PR acceptance. Do not dispatch duplicate main
runs or use CI as a site-state store.

## Dependency strategy

- Cargo already uses 22 workspace members. Another crate split only helps if
  it actually removes a heavy transitive dependency from a frequently tested
  package; it does not improve a four-way rebuild of the same graph.
- Preserve one owner for Cargo registry cache writes and use `sccache` in the
  Rust owner. Avoid archiving multi-gigabyte `target/` directories.
- RustSec installs the official version-pinned, SHA-256-verified 6-MB
  `cargo-audit` executable, avoiding repeated 196-second tool compilation.
- Disposable Rust integration databases use the same PostgreSQL 18.7 major
  and patch version as the Docker Compose runtime, avoiding version drift.
- Keep reproducible `Cargo.lock` and `--locked` for compilation. Stable
  updates that change the lockfile require a separate resolve/compile pass.
- The bare `rig-core`/`rig-vertexai` re-export adapters were removed: the
  application uses its own reqwest-based Vertex path. These unused dependencies
  pulled duplicate Rig versions and Google Cloud Auth into the build graph.
  The dependency lock was regenerated on GitHub after removing these unused
  adapters; no separate TLS provider migration is assumed.
- `temporalio-sdk-core 0.10.2` requires `temporalio-client 1.1.x`, so the
  Temporal SDK/client/common group stays at compatible `1.1.2` even though a
  newer client exists. The rejected `1.2.0` resolution did not compile.
- Dependency refresh is now manually dispatched; changes to the lockfile must
  pass the same PR CI rather than being silently pushed by an automatic job.
- The `cf` CLI is still in a release-candidate cycle, and its `v1` Build Output
  differs from the current deployment artifact. Do not silently replace the
  pinned beta with an incompatible prerelease during a fast CI optimization.

### Compiler OS consolidation

The hosted Linux runner is pinned to Ubuntu 26.04; independent Rust release,
E2E harness, service and scoped test compiler jobs run in the same official
Rust 1.100.1 Debian 13 Trixie container. All first-party release/runtime
Dockerfiles use Trixie; the Node publishing runtime uses the matching Trixie
base. Mixed architecture/verify jobs run source policies on the host but execute
Cargo in the same Trixie image via the one CI container launcher. Both main
cache-prime phases use that launcher and the same absolute source path as the
PR compilers. The write token is exported with GitHub's actual cache mode from
the authenticated action; no shell step infers write authorization. Explicit
manual comprehensive and public Web acceptance still need separate review of
physical infrastructure access. Compiler-only physical studies use the same
Trixie image and retain cold/warm isolation and exact source provenance. No ABI compatibility claim or warm-cache timing is accepted
before the exact PR and package checks.
