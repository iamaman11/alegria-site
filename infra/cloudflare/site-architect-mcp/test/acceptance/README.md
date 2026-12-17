# Stage 2.5 Worker MCP evidence (#240)

From `infra/cloudflare/site-architect-mcp`, run the installed Worker dependencies and the build from the same clean checkout as the native binaries:

```sh
npm run build >&2 && node --experimental-strip-types test/acceptance/run.mjs /path/to/fixture.json > /path/to/report.json
```

Use an isolated PostgreSQL and Temporal installation. Install the exact-source owner
catalog and active routes. Start the native policy listener on loopback with the
issuer, resource, subject and signing key below. The Worker runs in Miniflare.
The fixture supplies the Access identity locally. Native signatures, admissions,
Temporal history and owners use the installed application.

The fixture is an operator input. The editor calls MCP with names and choices.
The test carries returned typed references between calls. Use a fresh `run_name`
for each trial. The local signing key file is disposable and contains 32 bytes
encoded as lowercase hex. Set `STAGE25_OBSERVER_SERVICE` for E to a PostgreSQL
service with read access to the three counted tables in the disposable fixture.
The tester needs the PostgreSQL client on PATH. The observer only performs reads.

```json
{
  "source_sha": "<git rev-parse HEAD>",
  "run_name": "stage25-1",
  "cases": ["catalog", "E"],
  "native": {
    "address": "http://127.0.0.1:3100/v1/site-architect/command",
    "issuer": "https://stage-25-auth.example.test",
    "resource": "https://stage-25.example.test/mcp",
    "subject": "32085907-1ada-4de0-89da-642cb58cbcba",
    "keyFile": "/path/to/disposable-key.hex"
  },
  "site": {"site_key": "catalog", "topic_key": "delivery"},
  "authored_source": {
    "edition": {"market": "ch", "language": "de"},
    "request": {"kind": "text", "material": {
      "origin": "author_statement",
      "origin_reference": "Stage 2.5 test delivery policy",
      "observed_at_utc_seconds": 1797465600,
      "permission": "internal_research",
      "text": "Delivery within three days."
    }}
  }
}
```

Provision the fixture scopes and permissions as an operator before running:

| Case | Fixture data |
|---|---|
| catalog | Catalog exports for all stage 2 E/K owners at `source_sha`. The table checks all 36 exact versions and reports shape support and advertised examples. A row marked `catalog: passed` confirms MCP discovery and schema readback. |
| A | Two accessible projects with titles matching `site_title_filter`, `site` and `similar_site`, each with a crawl-enabled topic. `crawl.first` and `crawl.other` are short E02 inputs. Use an admitted link-bearing public seed with a page limit of one for the former and an admitted one-page seed for the latter. Keep the two scopes distinct and use only the operator-approved hosts. |
| B | `sources.page` and `sources.pdf` each contain `input` for E01's short form and `expected_quote` from the first section. Enable web capture, registration, reading and authored import in the chosen topic. Use actual publicly reachable HTTPS sources with readable and stable contents, along with `authored_source`. |
| C | `compatibility.editions` contains at least three items spanning two markets sharing a language and two languages sharing a market. Each item contains an `edition`, `verified_count` and `question_count` from the isolated fixture. Optionally supply `compatibility.question` with the short K08 input to record a new question in one edition before reopening the session. Include that question in the expected count. |
| D | `reviews` contains six items in ascending size. Each has `scope`, the short `input` for K12 review, `count`, the expected number of comparisons `pair_count`, and optionally the two expected claim keys `expected_pair`. Prepare fixture sets of 100, 1,025, 9,999, 10,000, 10,001 and 10,011 rows using [the sparse SQL fixture](../../../../../app/rust/crates/integration_pg_v3_e2e/src/tests/verified_review_capacity.sql) as a model. Count rows and self-join by subject separately in the isolated database to derive the expected first and last claim keys. |
| E | Use a fresh topic with E03 text import allowed, `authored_source` as shown, and the independent observer service. |

Run the cases independently so one external failure does not hide other
results. The report counts tool calls, internal reads, polling, response
bytes and elapsed wall time. It records cost as unknown. Each workflow
uses only MCP for user operations. Reads performed by the observer do
not feed inputs to the Worker. A failed assertion sets a nonzero exit
status.

The catalog case and targeted scenario checks report their own level of
evidence. Cases A–E are partial. Per-version execution remains open.
The native `public-web-acceptance` workflow is a separate
diagnostic for HTTPS, archive bytes and PostgreSQL receipts.
