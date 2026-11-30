# #94 PR CI: measured critical path and failed PR write-through cache trial

Source: [successful run #534](https://github.com/iamaman11/alegria-site/actions/runs/45623135814),
head `c19fed70d9fbeb62629b9d09b409bebe764e3272`, GitHub REST
`actions/runs/45623135814` and `actions/runs/45623135814/jobs?per_page=100`.
This run is an observation, **not** evidence for a future source revision.
All times are UTC on 2026-11-25 and use GitHub's actual job and step timestamps.

| Boundary | Started | Finished | Duration |
| --- | --- | --- | ---: |
| Workflow creation → first mandatory runner | 13:23:46 | 13:24:12 | 26 s |
| Impact plan, including runner | 13:24:12 | 13:24:21 | 9 s |
| Temporal exact-source E2E compiler | 13:24:24 | 13:27:30 | 186 s |
| Temporal `cargo test --no-run` inside compiler | 13:24:33 | 13:27:24 | 171 s |
| Legacy manual Temporal shard, with real containers | 13:27:32 | 13:28:48 | 76 s |
| Actual manual test execution | 13:27:40 | 13:28:47 | 67 s |
| Final mandatory aggregate gate | 13:28:51 | 13:28:57 | 6 s |
| **End-to-end source → green gate** | **13:23:46** | **13:28:58** | **312 s** |

The compiler's native `CARGO_FEEDBACK_JSON` reported 170.381 seconds,
29 rebuilt workspace targets, and one exact-source 136,619,632-byte Temporal
E2E test executable. Native `sccache 0.16` reported 307 Rust hits,
202 Rust misses, 148 C/C++ misses, and 54 seconds cumulative cache-read time.
The compiler uses **read-only** trusted-main cache in the baseline. It never
compiles or runs the existing full-stack scenario with a fake provider.

The 180-second full-CI SLA therefore needs **at least 132 seconds of actual
critical-path improvement**, not a faster policy step or a reduced live-test
inventory. The impact job's own steps consumed only 9 seconds; 26 seconds was
initial GitHub runner provisioning, so removing `needs: impact` would not
reliably save the 30 seconds sometimes attributed to it.

## V6.1 independent source-SHA experiment: PR cache writes regressed the cold build

[V6.1 CI run #45627832681](https://github.com/iamaman11/alegria-site/actions/runs/45627832681),
head `c2054f12d0ff74bf15faab2439f18cc7f5c6bfc9`, used the same exact-source
Temporal E2E compiler but made that one job the sole PR-local `sccache`
`READ_WRITE` writer with `CARGO_BUILD_JOBS=3`. Parallel PR compilers remained
read-only. This run includes additional legitimate V6 PostgreSQL/Qdrant code,
so source diff is a confounder; timings below are measurements rather than an
isolated controlled causal experiment.

The run finished fully green: 32 jobs succeeded, and eight conditional jobs
were correctly skipped (including optional Truth certification). The
mandatory aggregate gate passed. The event-to-aggregate
gate took **413 seconds**, from 13:51:22 to 13:58:15 UTC (versus 312 seconds
for V5). The critical path was impact (10 s), Temporal compiler job (294 s,
including the 270.596-second Cargo compilation), real manual Temporal E2E
(90 s), and the aggregate gate (9 s). Real `verify_d` exercised 10 PostgreSQL
tests, and the `vector` shard exercised both required Qdrant/PG tests.

| Temporal E2E compiler measurement | V5 read-only | V6.1 write-through |
| --- | ---: | ---: |
| Actual `cargo test --locked --no-run` elapsed | 170.381 s | **270.596 s** |
| Rust compiler object cache hits / misses | 307 / 202 | 366 / 143 |
| Cache hit-read cumulative duration | 54.174 s | **153.331 s** |
| Cache write cumulative duration | 0 s | **138.757 s** |
| Cache writes / errors / HTTP429 | 0 / 0 / 0 | 253 / 0 / 0 |
| Cumulative actual compiler execution | 217.365 s | 192.705 s |

The write-through compiler was **100.215 seconds slower**, although it had
more cache hits and less compiler work. Its cumulative cache-read time was
99.157 seconds higher; concurrent GHA cache read/write contention is a
plausible explanation, but cannot be proved from one different-source pair.
Zero HTTP429 errors did **not** imply a low-latency cache backend. Increasing
`CARGO_BUILD_JOBS` to 6/8 might overlap waits but could instead increase
provider pressure and memory contention; no evidence supports an automatic
speedup. This experiment **failed its wall-clock objective**.

**V6.2 response:** restore `SCCACHE_GHA_RW_MODE=READ_ONLY` for the Temporal
compiler, remove its special `CARGO_BUILD_JOBS=3`, debug logging and cache
reporting step. All PR Rust compilers return to the accepted-main read-only
cache policy. The exact-source Cargo command, artifact SHA verification and
every real E2E shard remain unchanged. This is a *conservative regression
revert*, **not** a claim that the complete CI meets ≤180 seconds.

The V6.1 run independently proved both new mandatory external-provider tests:
`vector` executed two real Qdrant/PG tests (`CI_E2E_SHARD=PASS tests=2`), and
`verify_d` executed 10 real PG tests (`CI_E2E_SHARD=PASS tests=10`), including
native tenant LOGIN/RLS and cross-tenant TRUNCATE rejection.

## Future measurement required before an SLA claim

Collect three **different immutable PR head SHAs** with comparable source
changes, use the event timestamp and **final gate completion** (not only Rust
compiler time), and capture:

1. `CI_CARGO_FEEDBACK_JSON` compilation seconds and rebuilt workspace units.
2. Native sccache object hit/miss/read counters (without enabling a PR writer).
3. Actual temporal harness, manual/blocked/draft, and full gate completion.
4. All real E2E counted by exact test-name filters, no skipped required rows.

The first cold SHA may remain slow. Neither cache hits nor three reruns of
the *same* source SHA prove ≤180 seconds for changed code. A substantial
remaining opportunity is the provider-free V3 harness split and ultimately
the legacy/manual E2E compiler's 29-crate full-provider dependency closure;
neither change is silently substituted for mandatory real tests. No industrial
SLA pass is claimed before independent remote green-gate measurements.

## V6.2 source-SHA measurement: critical path moved to canonical Worker compilation

[Full green V6.2 run #45629313364](https://github.com/iamaman11/alegria-site/actions/runs/45629313364),
head `cf6e886aba54df4aafd7031b4425b0247e2526c5`, finished all required
source and real-provider jobs with the restored read-only PR compiler cache.
Source event 14:00:09 → mandatory green gate 14:04:47 UTC = **278 seconds**.
This is a different immutable source from the other observations; it is a
single actual measurement, not an SLA distribution.

| V6.2 full-gate critical path | Measured elapsed |
| --- | ---: |
| `rust-e2e-legacy-binaries` compiler job | 174 s |
| Rust `cargo build --locked -p temporal_worker -p outbox_worker` step | **153 s** |
| `rust-temporal-legacy-e2e (temporal_manual)` job after binaries | 79 s |
| Actual manual test process | 69.46 s |
| `rust-e2e-temporal-harness` Cargo compiler (parallel, **not** now critical) | 114.941 s |
| Mandatory aggregate gate | 6 s |
| **Source event → full green** | **278 s** |

The manual draft-only acceptance test **actually launches both** the canonical
Temporal Worker and Outbox Worker: it proves pending Qdrant projection without
an Outbox ACK, then starts the real Outbox and observes durable completion.
Consequently, making the `temporal_manual` shard ignore its Outbox binary is
an invalid shortcut, not a safe latency optimization.

## V7 split study and new three-provider E2E owner: experiment, not SLA attainment

The repository now offers an **optional** `workflow_dispatch` physical study
`operation=physical-study`, `physical_study=legacy-worker-split`. It accepts
only a previously fully green exact PR SHA and verifies its tree; its Python
driver creates a Git archive, starts three separate cold Cargo targets for
the combined Worker+Outbox build, Temporal-only build, and Outbox-only build,
and records real locked compiler artifact units, timings, CPU and peak RSS.
`sccache` and incremental reuse are explicitly disabled for this study, so
sequential samples cannot be mistaken for the production PR READ_ONLY cache
critical path. This is **measurement infrastructure**, not a mandatory runner
or a replacement for any E2E check.

A static conservative Rust Cargo.toml dependency inspection of the V6.2
source found 24 local crates in the legacy Temporal Worker closure versus
13 in the Outbox closure, with 12 local crates shared between them. Isolating
Outbox's link may save its tail, but duplicate compilation and cached object
latency remain unknown. No physical split or full-CI speed claim is made
before the exact-SHA study output and subsequent changed-SHA full CI run.

V7 also adds **one mandatory native Temporal→PostgreSQL→Qdrant parent/child
E2E** to the prior 47 real-provider tests: a distinct Rust E2E executable,
independent Qdrant-effect binary, the existing provider-free parent binary,
and three SHA/content-attested bundles on an isolated real-container runner.
The previous Qdrant REST/gRPC shards have no new Worker dependency. The
full-scope count is **48 mandatory** tests, or **49** if optional Truth
certification is impact-selected. Compiler and green-gate times for this
new immutable V7 source must be recorded from GitHub CI; **the ≤180-second
criterion remains NO-GO** until it is actually demonstrated.

## V7 follow-up: fail-fast compiler gating and machine-readable critical paths

The first V7 run on `03425d62` ([#538](https://github.com/iamaman11/alegria-site/actions/runs/45633939168))
reported three distinct failures: Rust formatting, the new direct Temporal SDK
consumer missing an exact boundary exception, and a missing `futures` dependency
in `temporal_qdrant_effects`. Crucially, the new Qdrant effect compiler continued
until its compile error around 14:29 UTC even though `verify` had already
reported the cheap source-policy error around 14:26:47 UTC.

The current candidate **adds no compiler or runner** to the gating graph.
The existing `impact` job, which every mandatory compiler already needs,
performs `cargo fmt --all -- --check` and the Rust external-SDK boundary audit
immediately after its exact-source decision. They remain in their old owners
for standalone diagnostics. Scoped/no-Rust impact skips this preflight; every
relevant Rust-impact failure stops expensive compilers before they begin.
This trades a few seconds on a green Rust PR for minutes of avoided compile
waste on a deterministic red PR. It does **not** make correct-source full CI
faster or claim to solve the 180-second industrial SLA.

For each later fully selected-job-gated PR the existing `CI` job makes a
read-only, source-SHA-bound GitHub REST snapshot and prints `CI_CRITICAL_PATH`
plus a GitHub Step Summary. It reports actual runner durations and arrival
times of legacy/manual, native-Qdrant and Outbox compiler→real-E2E paths;
it never estimates test durations or marks a skipped job PASS. Offline tests
cover dependency ordering, missing compiler jobs and the explicit non-proof
of a `≤180 seconds` result. The authoritative measurement is still the
**completed** gate timestamp in GitHub Actions, not this pre-completion
diagnostic; a transient metrics API outage cannot create a false release PASS.

**Architecture conclusion:** the legacy `temporal_worker` still imports
24 local workspace crates, including provider-linked infrastructure, while
its manual E2E truly requires both the Worker and Outbox binaries. The
existing optional `legacy-worker-split` physical study must measure any
separate-link proposal before altering required PR artifact ownership.
The remaining big latency reduction requires removing provider-linked
implementation from the mandatory legacy runtime's compilation closure
while keeping identical live behavior under test. No default production
rollout or migration is implied.

## V8: step-level critical path, locked Worker ownership and green-source integrity

The failed V7 CI [#539](https://github.com/iamaman11/alegria-site/actions/runs/45638645756)
stopped in the mandatory `impact` Rust formatting preflight before any costly
compiler or real E2E runner started. This is a correctly red result, **not** a
data point in the full-green ≤180-second distribution. In particular, there
is no valid new V7/V8 green compilation time to extrapolate from this run.

Three refinements are now in the **existing** CI/workflow topology:

1. The pre-gate `report_ci_critical_path.py` checks the specific run, attempt,
   PR source SHA, checked-out CI SHA, upstream success and **exact named Cargo
   and live E2E steps**. Its new table separates compiler job setup, observed
   Cargo step, artifact-pack/upload tail, E2E runner download/setup, real E2E
   step and epilogue. It rejects malformed, inverted and mixed-run records;
   no skipped/failing step can produce a successful route measurement. These
   are GitHub Actions wall times, **not** actual individual `rustc` CPU times
   or full post-gate SLA evidence. The read-only REST step remains in the
   already required aggregate gate and cannot mask a failed gate.
2. Optional `legacy-worker-split` now invokes Cargo with its required JSON
   compiler-artifact format (previously missing), verifies **actual cold
   non-fresh Worker and Outbox binaries**, SHA-256/mtime snapshots, then times
   a same-target warm build for each of the three independently isolated
   variants. It records a separately labeled, host-filtered `cargo metadata
   --locked` *resolved* normal/build dependency graph including vendor crates,
   not merely the workspace Cargo.toml overapproximation. Workspace feature
   unification is explicitly a possible upper bound. sccache and Cargo
   incremental outputs stay disabled in this optional study; PR READ_ONLY
   compiler performance must be measured in the actual accepted CI instead.
3. Before the optional physical study starts, the authorized GitHub API step
   verifies an earlier successful PR run at the requested **PR trigger HEAD**,
   including the successful aggregate gate, mandatory real E2E markers and an
   untruncated Jobs page. This is only `PHYSICAL_STUDY_GREEN_PR_RUN=FOUND`,
   **not** an assertion that the historical green run checked out the same
   source tree. GitHub Actions job `head_sha` describes the trigger head and
   is not an independent witness to the synthetic PR merge Git tree. The
   physical build itself still checks its own immutable checkout/tree with
   `verify_pr_source_provenance()` and archives only that source. To equate
   the *historical green run* with the study, a future implementation must
   additionally verify a trusted exact-checkout artifact from that run,
   including run/attempt provenance; until then this equivalence is unproved.

The fast contracts and existing architecture owner additionally run the exact
**73-Activity legacy SDK owner-inventory** check plus its negative tests. A
new unowned multi-provider Activity cannot hide inside the preexisting legacy
Worker registry while architectural decomposition proceeds; this is a static
gate, not proof of physical provider independence.

To close the 180-second P1 CI criterion without suppressing real E2E, repeat
full PR CI after the current Rust sources format/compile cleanly. For each of
three different immutable green SHAs, record the **final** gate end and named
step durations: V6.2's 278-second path gives a rough improvement requirement
of 174→≤76 seconds for the legacy binary job if the other legs remain near
19+79+6 seconds. The independent source-proven physical Worker split study
must then measure whether a Rust owner-dependency cut reduces that compiler
job. A successful isolated warm build is not yet a green event→gate result.

## 2026-11-30: measured scoped CI after parallel physical E2E split

[PR #134](https://github.com/iamaman11/alegria-site/pull/134) merged the
source-selected parallel scoped Cargo and native E2E runners, with
[full CI #878](https://github.com/iamaman11/alegria-site/actions/runs/46378313814)
green. Its temporary draft
[canary PR #135](https://github.com/iamaman11/alegria-site/pull/135)
exercised six source-selected native Temporal suites on independent
physical runners: [scoped CI #879](https://github.com/iamaman11/alegria-site/actions/runs/46379315462)
was green, including dependent Cargo checks, direct unit tests, Windows,
security and the mandatory aggregate gate. The canary was closed unmerged.

On these different source revisions, the former serial scoped Cargo/E2E
step took **12m44s** in [#875](https://github.com/iamaman11/alegria-site/actions/runs/46373593416),
while parallel scoped CI #879 reached its green gate in approximately
**5m56s**, an approximately **53% improvement**. These are individual
observations, not a statistically validated ≤180-second result. The strict
≤300-second end-to-end threshold was still missed.

The longest #879 scoped semantic runner took about 327 seconds: roughly
145.7 seconds of owner compilation, 124 seconds of test-harness compilation,
and 31.4 seconds of physical test execution. Six physical runners duplicated
the same harness compiler and overlapping owner dependency graphs. The next
CI revision therefore moves runtime and E2E harness compilation into **two
independently scheduled, SHA/content-verified producer jobs**. Physical scoped
runners consume both immutable bundles, then execute the centrally selected
tests. Provider-free V3 and legacy feature-enabled Qdrant parents remain
distinct binary artifacts and build modes; no required tests or gate may be
skipped for speed.

The two-producer variant must be validated by a real scoped CI canary and at
least three independent immutable green heads before claiming sustained
≤180-second acceptance. No improvement is assumed from code shape alone.
