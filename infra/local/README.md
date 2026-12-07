# Local Runtime Credentials

Этот каталог держит **локальные** runtime credentials, которые не должны уходить в git.

Канонический файл для business DB:

- `infra/local/dev_db.env`

Канонический файл для локальных runtime/provider credentials:

- `infra/local/dev_runtime.env`

Минимальный usage:

```bash
cd /home/bose/projects/alegria-site
set -a
. infra/local/dev_db.env
set +a
```

После этого `DATABASE_URL` и `ALEGRIA_DATABASE_URL` указывают на локальную business DB для automation и локальных runtime-команд.

Если нужен полный local runtime env:

```bash
cd /home/bose/projects/alegria-site
set -a
. infra/local/dev_db.env
. infra/local/dev_runtime.env
set +a
```

## Windows staging — existing Docker Desktop Hyper-V on B:

### One-command Docker stack lifecycle (GitHub-only)

`windows_stack.ps1` is the operator's **single entry point** for four routine
actions on Docker Desktop (Hyper-V, B:). It never compiles an image on Windows.
The two application Workers are pulled as exact-source GitHub Actions artifacts,
SHA256 checked, and GitHub-attestation verified **before container deletion**.
The fourteen siteArchitect native-owner release images are imported independently
with `windows_site_architect_images.ps1`; importing them is not permission to
start protected pilot effects or alter Cloudflare policies.

### One safe siteArchitect pilot Docker CONTROL view

For the separate Cloudflare transport and Temporal pure-owner pilot, use a
single **read-only** entrypoint from an exact GitHub checkout on Windows B:

```powershell
pwsh -NoProfile -File infra/local/windows_site_architect_control.ps1 -Action Doctor -Format Json
pwsh -NoProfile -File infra/local/windows_site_architect_control.ps1 -Action Status
pwsh -NoProfile -File infra/local/windows_site_architect_control.ps1 -Action Status -Format Json
pwsh -NoProfile -File infra/local/windows_site_architect_control.ps1 -Action Plan `
  -Commit '<40-hex-imported-GitHub-owner-image-SHA>' -Format Json
```

`Doctor` performs only three bounded read-only Docker Engine checks (`info`,
`ps`, `volume ls`); JSON includes latency, timeout, command result and inventory
counts. The default limit is 10 seconds **per check** (configurable via
`-TimeoutSeconds 2..30`). It stops on the first failed/hung Docker call, returns
`docker_engine_no_go` and exit code 2, and never automatically retries a call
whose effects are unknown. A healthy Doctor means only that the Docker API
answered; it is **not** a siteArchitect or authorization readiness claim.
`Status` bounds its two child status readers and its direct Docker inventory
queries with the same process-tree timeout mechanism; a hung status exits
without invoking any installer.

`Plan` is a **read-only preview**, not a deployment authorization. It checks the
exact Windows B Docker Desktop Linux Engine context, desired Compose hashes,
existing container ownership/confinement, current health, imported image
identities and versioned native healthcheck capability. It lists only the
four scoped pilot services as `no_op`, `replace`, or `blocked`; if ingress
changes, its cloudflared namespace must be refreshed too. It compares
`cloudflared` against Compose's effective `container:<ingress ID>`
configuration hash (computed from the clean Compose source through stdin),
so an unchanged connector is not falsely marked for recreation immediately
after Install. Source changes and ingress replacement still invalidate no-op.
The output always sets `safe_to_apply=false` and `ready_to_start=false`: local tags and labels
are **not** proof of signed GitHub provenance or SQL/Access/Temporal admission.
Do not run Install/Update automatically on a Plan result. The binding of an
approved plan to a particular mutating operation remains open in issue #107.

The command checks both native pilot Compose lifecycles and reports four
container states, running Docker count and preserved-volume count. Its schema
explicitly marks user identity, SQL grants and Temporal History as `not_checked`:
**running containers are not an authorization or a verified site operation**.
This status reader never installs images, starts a Workflow, manages grants,
changes container state or reads credentials. Image import, transport and pure
owner Install/Update/Remove remain separately guarded workflows in
`infra/site_architect/README.md`; never collapse their security principals.

Native transport and pure-owner `Update` now use Compose reconciliation for
**changed image/config only**: they do not force-recreate unchanged services
and do not silently remove project orphans. `Remove` remains scoped to the
known Compose services and preserves all external volumes. The native pilot
images must include `by.alegria.site-architect-healthcheck-v1=true` to run
the new Compose healthchecks: **historical imported images do not have this
capability and cannot be started under the new Compose files**. New images
must be built and attested on GitHub; Windows never recompiles them. Docker
write operations are bounded and serialized by project; a timeout means
`TIMEOUT_UNKNOWN_EFFECT`, requiring readback and human reconciliation, not a
blind retry. The guarded installers refuse remote Docker contexts or `DOCKER_*`
target overrides. A failed Docker operation is *not* grounds for blindly
replaying an Install or Update. Design and outstanding acceptance criteria are
tracked in [Docker CONTROL issue #107](https://github.com/iamaman11/alegria-site/issues/107).

Use a clean `git` checkout of the **current main** on `B:`. Supply the SHA
of the most recent *certified Worker image release* to `-Commit`; it may be an
ancestor of main when later commits only change operator scripts or docs.
Thus lifecycle-only changes do not trigger another Rust image build. For example:

```powershell
$source = '<40-character-current-main-SHA>'
$workerRelease = '<40-character-certified-worker-release-SHA>'
$script = 'B:\Alegria\runtime\alegria-site-' + $source + '\infra\local\windows_stack.ps1'

# Inspect without changes.
pwsh -NoProfile -File $script -Action Status

# One-time clean installation with isolated, new Docker volumes. Existing
# Alegria containers are removed, but all old volumes and DB dumps survive.
pwsh -NoProfile -File $script -Action Install -Commit $workerRelease `
  -ReplaceOldContainers -BackupDirectory 'B:\Alegria\secrets\docker-reinstall-20261128'

# Future updates (same project, outbox first, then Temporal Worker).
$plan = pwsh -NoProfile -File $script -Action Plan -Commit $workerRelease | ConvertFrom-Json
pwsh -NoProfile -File $script -Action Update -Commit $workerRelease -PlanId $plan.plan_id

# Remove only this project's containers and networks; all volumes survive.
pwsh -NoProfile -File $script -Action Remove
```

`Install` uses only an explicit ten-service Compose allowlist, including the
two Temporal initialization one-shots, rather than activating every service in
`docker-compose.yml`. It fetches only missing explicitly pinned vendor images
*before* cleanup, and every `up` uses `--no-build --pull never`; optional
analytics, Grafana, evaluation profiles and release owners cannot be compiled
or launched accidentally. It checks the installer against current GitHub main,
the Worker release as an ancestor of main, and both signed
Worker releases, binds host ports to loopback, preserves an inventory of old
volumes, then applies **only post-baseline SQL migrations** selected by the
inclusive marker in `app/db/schema.sql`, before starting either Worker. This
avoids replaying historical tenant constraints already folded into initdb.
It verifies the resulting eight runtime containers. If the old
project's volumes or project name already exist, use `Update` or a **new**
Compose project name for another clean installation; a repeat of `Install`
never silently reuses a previous database.
After `Remove`, choose e.g. `-Project alegria-site-clean2` for the next
fresh install and use that same `-Project` for subsequent `Status`, `Update`,
and `Remove` commands. This deliberately leaves each previous volume set
available for recovery.

`Update` delegates to the existing guarded `windows_staging.ps1` release
promotions. If a previous rollback image is absent, it refuses the update and
requires restoring the original GitHub-built image; **no Windows rebuild
fallback** is allowed. It does not run database migrations. Incompatible schema changes
still require a separately tested migration or an explicit new clean install.

`Plan` returns the current Worker identities and binds them to the requested
release and effective Compose configuration. Prepare the exact GitHub release
checkout under `B:\Alegria\runtime\alegria-site-<release SHA>` before planning.
Run it with the same
`-Project`, `-HomeOnB` and `-EnvFile` as `Update`. If an update reports
`RECOVERY_REQUIRED`, run `Plan` to read back both Workers and the last recorded
stage. Confirm that the prior Engine operation has settled before applying a
fresh plan with `-ConfirmReconciled`. A timeout alone cannot establish that.

`Remove` stops and removes the known services of the exact Compose project.
Named volumes and project networks are retained. `Status` reads project
containers and the volume count. `Doctor` reports Engine reachability and
explicitly leaves fresh container start untested.

### Per-Worker guarded staging

`windows_staging.ps1` is the lower-level, guarded **single-Worker promotion**
called by `windows_stack.ps1 -Action Update`. It uses the Windows Docker CLI and `gh`
(the canonical remote `iamaman11/alegria-site`), no WSL or second service.
Run it from any exact-commit GitHub checkout on `B:`:

```powershell
pwsh -NoProfile -File infra/local/windows_staging.ps1
pwsh -NoProfile -File infra/local/windows_staging.ps1 -Action Deploy -Commit <CI-green-full-40-character-GitHub-SHA> -Service temporal-worker
pwsh -NoProfile -File infra/local/windows_staging.ps1 -Action Deploy -Commit <CI-green-full-40-character-GitHub-SHA> -Service outbox-worker
```

**Rollback uses the same Deploy command** with the previously installed
CI-green SHA shown by Status, rather than an additional deployment mode.
The script requires the single exact-commit `ci` workflow's `CI` gate to
succeed, detects the live project from PostgreSQL's Compose label, preserves
existing named volumes, and retrieves source only from canonical GitHub.

For `temporal-worker`, CI builds and smoke-tests the real Docker image once
for the **accepted PR HEAD**, publishes an immutable per-run artifact for
that exact source SHA, and Windows **downloads, SHA256-checks, loads, verifies the immutable
image ID and source labels, then retags it** for the existing Compose project.
Before Docker load, the installer also requires a valid GitHub Sigstore/SLSA
attestation for the **archive's bytes**, signed by exactly this repository's
`.github/workflows/ci.yml` workflow; checksum metadata alone is not trusted.
No new Windows Rust/Docker compilation occurs on the normal candidate path.
After merging the PR, deploy by its accepted **PR-head SHA**, not the distinct
two-parent merge SHA. The `main` gate checks provenance without compiling or
pretending that the PR image was built from the merge commit.
A missing, expired or mismatched image artifact is a hard NO-GO: never fall back
to an uncertified local candidate build. The previous worker image is preserved
under its rollback tag before retagging the candidate. The previous-image
recovery path can still rebuild **only the previously deployed source** if its
image metadata has disappeared; its seven required runtime files must match
the running container before it can become a rollback candidate.

`outbox-worker` now has a separate accepted-main `package-outbox` release owner
inside the **same** `ci.yml`. Dispatch `worker-image` on `main` to build both
Worker images independently on GitHub; each emits its own immutable archive,
SHA256 manifest and signed GitHub provenance. The Windows installer refuses
to compile either Worker when its release artifact is missing. Each deployment
uses `docker compose ... up --no-build` for container recreation and verifies
the selected image, source checkout, environment and runtime readback.
**Never** run `docker compose down -v` during update/rollback.

All staging Docker inspections, Compose configuration checks, image load/tag
operations, active-run SQL readback and reconciliation commands now use the
bounded native-process adapter against the explicit `desktop-linux` context.
Readbacks normally have a 15-second deadline; image import allows 300 seconds,
Temporal reconciliation 90 seconds, and Compose config 30 seconds. Any timeout
or unknown native-process effect reports `TIMEOUT_UNKNOWN_EFFECT`: stop the
promotion, inspect the exact image tags and running Worker identity, then
reconcile the Stack journal/Plan before authorizing another operation. Do not
assume an image load/tag failed merely because its Docker CLI timed out, and do
not automatically retry it. The wrapper does not mutate existing containers
or volumes as part of error handling.

This is intentionally a **no-active-runs staging** procedure: if the
`pipeline.execution_runs` registry is nonempty, Deploy refuses to restart
a worker. Genuine production runs require a separate supervised drain
and backup/restore acceptance, not weakening this restriction. CI alone
does not prove a live content release or approved HITL.

For future real providers, copy the committed **template only**
`infra/local/dev_runtime.env.example` to a private file **outside the repo**,
for example `B:\Alegria\secrets\staging.env`, populate values through an
approved secret channel, restrict file ACLs to the administrator, and pass
`-EnvFile B:\Alegria\secrets\staging.env` to Deploy. Compose resolves this
env-file; the script never prints its contents. Without secrets, provider
preflight must remain `NOT_READY` (not faked `PASS`).

Do not confuse the long-running Docker containers with Git HEAD: Status
prints each container's actual source checkout; different historical SHAs
may coexist for unchanged infrastructure services without a second project.
An old source SHA whose full CI was cancelled is **not** considered green;
it cannot be redeployed using this guarded process until properly certified.

### Restore testing without risking existing data

`infra/backups/restore_drill.sh` restores real business and Temporal backups
to **temporary databases in the same existing PostgreSQL containers**.
It validates the restored table inventory and queries selected row counts, then
drops only those temporary databases. Live row counts are not compared because
they can change after the dump snapshot. New dumps preserve object ownership
and grants. Provision cluster-level roles separately and verify service-role
access before returning a service to operation. The drill never drops schemas in the running
`alegria` or `temporal` databases, never starts a second Docker project,
and does not run fixture-seeding production gates. Separate
`restore_business_pg.sh` and `restore_temporal_pg.sh` remain destructive
recovery tools and are **not** a routine staging diagnostic.

**Destructive disaster recovery** is deliberately separate from the isolated
drill. The two `restore_*_pg.sh` commands reject invocation without
`ALEGRIA_ALLOW_DESTRUCTIVE_RESTORE=YES` and a nonempty dump file. Schema drops
and dump loading run in one transaction and roll back on SQL errors.
Only use that explicit confirmation in a supervised maintenance/incident
procedure with a separate verified backup, never in a routine chat health check.

The complete release deployment topology is `infra/site_architect/compose.release.yml`.
The original pilot scripts remain scoped to `site-architect-pilot`; the release
uses the separate `site-architect-release` namespace and the attested catalog
volume from the existing image importer. Seven provider-free processes are the
default group; effects require explicit profiles and their separately provisioned
roles/configuration. See `docs/OPS_SITE_ARCHITECT_OPERATOR_V1.md` before activation.
No role grants or Workflow Starts are issued by Compose.
