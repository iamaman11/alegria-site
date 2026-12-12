# Site Architect — Astro / Cloudflare Workers Static Assets

Canonical repository: `iamaman11/alegria-site`. Subject scope: issue #94;
single completion plan: issue #150. Stage 8 implementation: PR #199.
This is the existing publication transport, not another CMS or workflow.

## Use the installed MCP tools

Use the existing `execute` / `get_run` interface and discover the exact
operation schemas in the installed catalog. Select explicit CMS page and
design revisions. Do not construct output paths, provider commands, grants
or manifests manually.

| Operation (revision 1) | Input | Result |
| --- | --- | --- |
| `publishing.preview.build` | Site scope, design revision, exact page/revision selection | Confirmed private candidate |
| `publishing.preview.read` | Confirmed candidate reference, page key, byte offset | Exact bounded HTML readback |
| `quality.browser.observe_private` | Confirmed page reference at offset zero, viewport | Actual local browser and resource observations |
| `publishing.release.prepare` | Confirmed private candidate reference | Public-mode Astro bytes, still privately staged, manifest and approval hashes |
| `publishing.release.check_astro` | Confirmed preparation reference and manifest hash | Exact durable admission |
| `publishing.release.deliver_astro` | Exact admission | Provider activation receipt, not final publication |
| `publishing.release.verify_astro` | Exact delivery receipt | Independent HTTPS byte verification and atomic CMS/Outbox finalization |

A candidate reference contains `scope`, `build_run_id`, `dispatch_key`
and `snapshot_hash`. For a preparation reference, use the completed
preparation's run and dispatch, not the original preview's run and dispatch.
Obtain the exact result and dispatch from `get_run`. An accepted Start
is not a completed effect. If a Start outcome is uncertain, observe that
request; do not submit another upload. A prepared candidate is not public
and has no delivery authority. Reapproval, stale design, modified source
or revoked evidence may invalidate preparation or admission.

The current native browser observer supplies geometry, actual resource
and alt observations; it does not yet return a screenshot to ChatGPT.
Use the existing planning route operation for Move or Retire. A private
preview projects a Move at its planned destination; omit a retired page
explicitly and remove its authored links. Release preflight requires exact
live route base, current decisions and complete live-page coverage.
The same native release manifest binds old-address effects; verification
requires exact 301 Location or 410 before the existing CMS/Outbox transaction.
Previously verified routes are recovered from finalized release evidence
and projected directly to the current address or Gone, not a redirect chain.
These new route paths require CI and controlled physical acceptance.

## One-time installed destination configuration

The operator provisions the existing Publishing owner's private
`publishing.env`. Example bindings (illustrative, not authorized uploads):

```dotenv
SEO_STATIC_SITE_DESTINATIONS_JSON=[{"scope":{"tenant_id":"tenant","site_key":"travel"},"origin":"https://alegria-seo-travel.alegria-site.workers.dev"},{"scope":{"tenant_id":"tenant","site_key":"catalog"},"origin":"https://alegria-seo-catalog.alegria-site.workers.dev"}]
```

The dedicated Cloudflare account is `site-alegria`; static Workers use the
`alegria-seo-*` namespace on `alegria-site.workers.dev`. Do not modify the
`alegria.by` zone or unrelated CRM, OKX or sing-box accounts. The MCP Worker
is not a static publication destination. No Pages project, nginx, R2 or
additional service is required.

One installed exact tenant/site binding selects the origin at preparation,
admission, delivery and verification. Each site has its own pointer and
pending journal below the existing release root in
`site-output-<site_key>/`. Absent configuration allows private preview,
not release preparation or public delivery. No fallback to a fixed staging
Worker. An already reserved site cannot change origins by editing this
configuration. Provider credentials and the installed site policy are
required; the caller never supplies credentials or chooses the origin.

The existing Temporal image installs the pinned Astro dependencies using
`npm ci`, supplies absolute `ALEGRIA_ASTRO_NODE` and
`ALEGRIA_ASTRO_ENTRYPOINT` paths and uses the exact `WORKER_BUILD_ID`.
Keep the installed catalog, binary and builder on the same source revision.
Use the restricted Publishing authority LOGIN separately from the trusted
runtime database identity. Do not grant the restricted LOGIN private SQL
or raw table access.

## Native transport and proof

The existing immutable release writer projects the exact admitted Astro
bytes into the existing Cloudflare adapter. Its `--upload-only` mode uses
child-local `SEO_STATIC_BASE_URL` and the installed scoped
`CLOUDFLARE_API_TOKEN` / `CLOUDFLARE_ACCOUNT_ID`. Never invoke the adapter
directly to claim a native operation result.

The pinned native cf CLI and Cloudflare Vite plugin run `cf build` then
`cf deploy --prebuilt --mode production` against invocation-local assets.
Only the pinned project inputs and installed dependencies are reused;
Vite caches and prebuilt outputs are private to the invocation. Private
metadata, snapshots, build logs and `alegria-static-manifest.json` are
not served. The full manifest binds all HTML, CSS, binary media, robots
and sitemap bytes. The existing reservation and origin lock fence upload;
an ambiguous external effect is never automatically repeated. Startup
reconciles journal and committed proof without uploading.

Verify independently reads the exact public HTTP bytes and native route
status/Location, commits proof, CMS revisions, graph link evidence and
canonical protobuf Outbox in the existing transaction, and only then
clears the pending journal. Delivery acknowledgement alone is not proof
of publication. The old file-only readback must never certify a native
release with route effects.

## Evidence and physical acceptance

Stage 8 source checkpoint: [CI #2091](https://github.com/iamaman11/alegria-site/actions/runs/49037567281), exact `78537f6cf15ac6541496c7edc7c8d78877fcf6ac`, 50 successful jobs, 15 skipped, zero failures. The [native PostgreSQL job](https://github.com/iamaman11/alegria-site/actions/runs/49037567281/job/150837580424) emits `CI_ASTRO_FIRST_PG_HTTP=PASS` and two `CI_ASTRO_JOINT_PG_HTTP=PASS` markers: first publication from an empty site and two sequential updates (Move, Retire), actual site delivery and verification core, real PostgreSQL, actual signed Astro preparation, independent loopback HTTP, refusal before reservation, lost acknowledgement, one upload per release, independent verification, committed CMS/Outbox, historical receipts and journal cleanup/replay. No synthetic delivery predecessor. These are source acceptance proofs, not a live Cloudflare deployment or installed MCP acceptance.


Source evidence: [CI #2024](https://github.com/iamaman11/alegria-site/actions/runs/48891253316),
exact SHA `ea5277b4fbc10f6c80750392c9e793d9a7ae57a1`, 50 successful jobs,
15 skipped, zero failures. The
[PG integration job](https://github.com/iamaman11/alegria-site/actions/runs/48891253316/job/150361116363)
confirms real Astro output through signed MCP, two viewports, HTML/media
readback, preparation, manifest-bound admission, stale/revoked approval
refusal, exact verification SQL, atomic CMS/Outbox constraints and
refusal before reservation without an installed provider. The SQL
publication fixture is discarded and does not claim public delivery.
The native cf dry-run covers two technical origins without uploading.

Before controlled physical acceptance, install an exact accepted source
revision and obtain authorization for the dedicated destinations and actual
approved site revisions. Prove the existing delivery/verify owner and
site/environment isolation, with an update and independent readback.
The full installed Gate A/B and two substantially different end-to-end
product sites belong to stages 11–13 of issue #150; they are not additional
stage 8 architecture or separate publication workflows. Record exact request/run/dispatch
IDs, build SHA, manifest and approval hashes, actual delivery and
verification receipts, HTTPS observations, finalization and Outbox, plus
Temporal history replay. Confirm isolation and unchanged live pages.
Never publish disposable CI data. Do not reset a live database or release
root, redeploy a previous version automatically, or claim success when
provider acknowledgement or independent proof is absent.

**Physical publication acceptance remains open (stage 11 of #150).** CI #2091 accepts the first publication and two updates with real PostgreSQL and local HTTP, not an external deployment. The obsolete global finalizer, automatic recovery and implicit provider rollback are removed in the next source slice; exact CI for that deletion is required. The old page-specific renderer and its remaining low-level fixtures still require retirement. The six old
page-publication effects have been removed from the native owner catalog,
typed decoder, execution adapter and planning matrix; SQL start rejects
them. The empty former admission worker is removed; the same publication
runtime owns all eleven current effects while PostgreSQL retains the
transactional admission invariants. The remaining old renderer, legacy CLI/workflow paths and shared
file contracts must still be audited and removed or narrowed to their
actual Astro use under issue #150. Do not maintain a second user workflow. See [runtime setup](../../site_architect/README.md).
