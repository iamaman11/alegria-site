# Alegria SEO staging — native Cloudflare Static Assets

**Canonical source:** `iamaman11/alegria-site`, Draft PR #28. This is only the
isolated *deployment adapter* for the generated site, not a new site builder or
a replacement for the canonical Temporal SEO workflow.

## Isolation

- Dedicated Cloudflare account: `site-alegria` (`78e5fcb3762c1473113d51838556da74`).
- Dedicated Worker: `alegria-seo-staging`.
- Technical staging hostname: `https://alegria-seo-staging.alegria-site.workers.dev`.
- The account subdomain is `alegria-site.workers.dev`; `workersDev: true` is
  the only Worker route. No custom domain or DNS zone is required.
- Never modify the `alegria.by` zone or the CRM, OKX, sing-box accounts.
  No Pages project, nginx, R2, or extra container is required.
- The only deployed input is the complete immutable `*-published` directory
  produced by the canonical Rust renderer **after real human approval**.

## Native CLI / explicit deployment

The supported provider is **Cloudflare Workers Static Assets** using the
native `cf` CLI plus the Cloudflare Vite plugin (cf Build Output). The deployment command uses the existing
canonical public static-output validator and the existing independent HTTPS
byte-for-byte readback. A synthetic fixture can only run in offline CI; it is
**not** production evidence.

Install CLI dependencies once under this directory (Node.js 26; `npm install`);
do not commit any credentials. The deployment adapter prepares an ephemeral
public-only directory, omitting `.alegria_static_site` and
`alegria-static-manifest.json`. `cf build` runs against those assets,
then `cf deploy --prebuilt --mode production` publishes the exact build.
There is no raw directory argument to `cf deploy` and no unsupported
`--no-provision` option. CI performs a real CLI dry run without uploading.
Set `CLOUDFLARE_ACCOUNT_ID` to the account ID from `cloudflare.config.ts`.
Provide a scoped `CLOUDFLARE_API_TOKEN` via runtime secrets. The script
has two explicit modes:

```sh
python3 automation/deploy_seo_static_cloudflare.py \
  /path/to/.alegria-static-releases/<release>-published \
  --release-root /path/to/.alegria-static-releases

python3 automation/deploy_seo_static_cloudflare.py \
  /path/to/.alegria-static-releases/<release>-published \
  --release-root /path/to/.alegria-static-releases \
  --previous-release /path/to/.alegria-static-releases/<previous>-published \
  --deploy --report /path/to/independent-readback.json
```

The **first command never publishes**; it only verifies the release. The
second is an explicit staging deployment, with best-effort redeploy of the old
version if deployment/readback fails. A first publication with no previous
release must be checked independently after any ambiguous failure. The script
is *not* a replacement for CMS finalization.

## Canonical Temporal integration — implemented, not physically certified

The Rust finalizer in PR #28 calls the **same** Cloudflare adapter under the
PostgreSQL site-wide publish lock, after recording a durable journal and
before independent HTTPS readback and atomic CMS/outbox commit. On rollback it
attempts to re-deploy the previous version. After an ambiguous COMMIT or
worker crash, worker startup reconciles **both** the Cloudflare deployment and
the local journal against PostgreSQL. A first failed deployment with no prior
release deliberately stops automatic recovery for human inspection.

The Temporal worker image contains Python 3 + the pinned native `cf` CLI as
part of **the existing container**; no new daemon or runtime process.
Environment/secrets are passed by `docker-compose.yml` with empty defaults.
Missing credentials fail closed before changing the live symlink.

**Production decision remains NO-GO.** This code has not been deployed and
physically tested. The system may not report a successful first published site
until the full CI passes and a true expert-approved, non-empty release is
served on `alegria-seo-staging.alegria-site.workers.dev` and verified. First-publication failures
have no remote predecessor: the journal intentionally requires manual
reconciliation rather than claiming a safe rollback.

For staging acceptance, use the canonical first-site certification runner
with an approved staging environment. Begin with
`bash automation/e2e_supersite_certification.sh --first-site --dry-run`.
Record the exact run ID and approved revision. The live gate must complete
the Temporal run and verify the non-empty release through independent HTTPS
readback. Preserve its certification report alongside the run and revision
before updating the release decision.

Tracking: Issue #3 (hosting), #6 (E2E), #10 (master NO-GO), #19 (evidence).

## Current independent Publishing acceptance (issues #94 / #150)

The native Publishing owner separates `publishing.release.deliver@1`,
`publishing.release.verify@1` and `publishing.release.rollback@1`. The old
combined deployment CLI example above is not a substitute for these three
independent Starts. The native owner invokes the canonical Python adapter in
`--upload-only` mode; never invoke it directly to claim a native Start result.

**Do not publish synthetic CI pages to the fixed staging Worker.** The offline
native PG/immutable-file/loopback scenario and credential-free adapter
preflight are prerequisite evidence, not live certification. Before a live
trial obtain explicit authorization for the dedicated staging origin, two
actual expert-approved revisions of the same page, and the complete canonical
current release. Preserve the existing SQL ledger and release root; never
reset a live site using a disposable test database or directory. An existing
unresolved journal, mismatched origin or unverified predecessor blocks the
trial. Do not overwrite another site's content. Use installed exact-source
worker binaries and the root-owned catalog, and the existing separate
business, governance, approval, grant issuer, Start and Publishing-owner
identities; no broad credentials in recipes or MCP arguments.

The live acceptance sequence is:

1. For the first actual approved revision, separately Start Render, Materialize
   and Check or read their existing exact durable typed outputs. Prepare the
   exact one-node Deliver request with admission + artifact. A separate
   independent approval and one-use grant must seal the payload hashes, plan,
   command, context and tenant. Use the existing native local operator
   `temporal_pg_effects --operator-start-granted-single-v1 /absolute/private/intent.json`
   once; never submit the same intent again after an ambiguous acknowledgement.
2. Read grant status through
   `--operator-read-granted-single-v1 /absolute/private/request-locator.json`
   and the exact native execution with
   `--operator-read-dag-run-v2 /absolute/private/run-locator.json`. Read the
   canonical delivery receipt and exact owner result independently in SQL.
   Delivery success proves activation, not public verification or CMS publish.
3. Prepare a distinct one-node Verify request from the authentic delivery
   receipt and artifact, with its own grant and Start. Require exact HTTPS
   bytes for every public file, SQL verification/finalization receipts,
   matching CMS revision and outbox, and the independent owner result. Retain
   the actual validated predecessor receipt and immutable release.
4. Repeat for the second actual expert-approved revision on the same origin,
   using a new grant/run for every operation. Require its successful independent
   Deliver and Verify before considering Rollback.
5. Obtain explicit authorization for one Rollback of the second release to the
   recorded verified predecessor. Start a distinct one-node Rollback with the
   second DeliveryReceiptV1 and first ReleaseVerificationV1. Require exact
   restored HTTPS bytes and matching durable rollback receipt, canonical CMS
   revision and outbox. No arbitrary historical release or implicit fallback.
6. Export both actual Child Histories for each tested operation and replay
   using the matching installed Publishing owner:
   `temporal_worker --publishing-owner --replay-history publication_runtime /absolute/private/history.json`.
   Compare the exact independent Child result with the Parent result and the
   immutable SQL result bytes/hash. Record run IDs, source hashes, build SHA,
   operation/revision, typed result, receipt hashes, readback and replay
   results; do not export secrets. Only these real observations justify
   positive live acceptance. Any missing or ambiguous external effect remains
   unresolved; preserve its ledger and journal rather than retrying.

No new runtime, public target, provider endpoint override or test-mode
production transport is required. Actual release inputs, credentials and
separate explicit staging publication authorization remain operator-provided.

### Native destination identity

The native `--upload-only` adapter receives the exact installed site's
origin via its child-local `SEO_STATIC_BASE_URL` (not from page content or a
caller's deployment argument). A Workers.dev name must be in the dedicated `alegria-seo-*`
namespace of the `alegria-site.workers.dev` subdomain. The owner checks the
account, exact origin, installed site identity and pinned CLI before delivery
reservation. The same origin selects the native cf Worker name and must match
the immutable release manifest. Missing/mismatched destinations fail closed;
there is no native staging fallback. The separate MCP Worker is not a static
publication destination. This allows different authorized installed static
destinations without changing source code. One Publishing owner selects
the exact binding from `SEO_STATIC_SITE_DESTINATIONS_JSON`, and uses separate
site-output directories and pending journals. Physical provider acceptance
and explicit changes to an already reserved site's public origin remain open.

Native cf build output is invocation-local. The deployment adapter copies
only the four pinned project inputs into a private temporary project and
reuses installed dependencies through package-level links. Vite caches,
asset inventory and prebuilt output cannot be shared between releases.
CI exercises the real `cf build` byte gate and native
`cf deploy --prebuilt --mode production --dry-run` for two technical origins
with HTML, CSS and binary media, with no external upload. The
private metadata is never part of the public tree. No additional build
service, dependency installation or alternative deployer is introduced.
