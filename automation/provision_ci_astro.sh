#!/usr/bin/env bash
set -euo pipefail
npm ci --prefix infra/cloudflare/seo-static/astro --no-audit --no-fund
echo "ALEGRIA_ASTRO_NODE=$(command -v node)" >> "$GITHUB_ENV"
echo "ALEGRIA_ASTRO_ENTRYPOINT=$GITHUB_WORKSPACE/infra/cloudflare/seo-static/astro/build.mjs" >> "$GITHUB_ENV"
