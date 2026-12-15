FROM rust:1.100.0-slim-bookworm AS release-deps

WORKDIR /deps

RUN apt-get update && apt-get install -y --no-install-recommends \
    protobuf-compiler \
    libprotobuf-dev \
    libssl-dev \
    pkg-config \
    && rm -rf /var/lib/apt/lists/*

ENV SQLX_OFFLINE=true
# The final stage supplies its own pinned driver on the existing Node runtime.
ENV PLAYWRIGHT_SKIP_DRIVER_DOWNLOAD=1
# Experimental deployment: ship native binaries with a fast Rust codegen
# profile. Optimized release codegen was the cold Docker CI bottleneck.
ENV CARGO_PROFILE_RELEASE_OPT_LEVEL=0
ENV CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256
ENV CARGO_PROFILE_RELEASE_STRIP=symbols

# CI generates a stable, source-free Cargo skeleton from the *actual* workspace
# metadata. This native Cargo step caches third-party .rlib dependencies in an
# ordinary Docker layer, so `cache-to: type=gha,mode=max` exports the objects
# to future GitHub runners. BuildKit cache mounts alone would NOT survive.
# Only third-party artifacts cross this boundary. Skeleton sources live
# outside /app. Remove every local package's outputs before either real build.
ENV CARGO_TARGET_DIR=/app/app/rust/target
COPY dependency-skeleton/app ./app
RUN cargo build --release --locked \
    --manifest-path /deps/app/rust/Cargo.toml \
    -p temporal_worker -p cli_tools \
    --bin temporal_worker --bin temporal_starter --bin cli_tools \
    && xargs cargo clean --locked --offline --release --manifest-path /deps/app/rust/Cargo.toml < ./app/workspace-packages
WORKDIR /app

FROM release-deps AS builder

# A production Rust edit invalidates only this second COPY and actual codegen,
# not the preceding locked dependency compilation layer. Real build.rs files,
# generated-protobuf inputs and .sqlx queries enter only in this second phase.
COPY app ./app

# Build the real Worker, Starter and native CMS CLI in the SAME Cargo graph.
RUN cargo build --release --locked \
    --manifest-path /app/app/rust/Cargo.toml \
    -p temporal_worker -p cli_tools \
    --bin temporal_worker --bin temporal_starter --bin cli_tools

# The same Temporal worker owns native Cloudflare static release deployment.
# Node hosts the pinned official cf CLI and the canonical Astro builder.
FROM node:26.13.1-bookworm-slim AS publishing-base

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates python3 \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Native Cloudflare tooling changes only with its package manifest. Keep npm
# ahead of the Rust binaries, website assets and source SHA: neither a Worker
# rebuild nor an assets-only release should reinstall identical dependencies.
COPY infra/cloudflare/seo-static/package.json /app/infra/cloudflare/seo-static/package.json
RUN npm install --prefix /app/infra/cloudflare/seo-static --no-audit --no-fund

# The Rust browser adapter starts this driver as UID 65532 at runtime.
# Install only the headless Chromium shell. Runtime has a read-only root.
ENV PLAYWRIGHT_NODE_EXE=/usr/local/bin/node \
    PLAYWRIGHT_CLI_JS=/app/infra/cloudflare/seo-static/node_modules/playwright-core/cli.js \
    PLAYWRIGHT_BROWSERS_PATH=/opt/alegria-browsers
RUN node "$PLAYWRIGHT_CLI_JS" install --with-deps --only-shell chromium \
    && node "$PLAYWRIGHT_CLI_JS" --version \
    && find "$PLAYWRIGHT_BROWSERS_PATH" -type f -name chrome-headless-shell -executable -print | grep -q . \
    && rm -rf /var/lib/apt/lists/*

# Install exactly the committed Astro dependency graph once, at image build.
COPY infra/cloudflare/seo-static/astro/package.json infra/cloudflare/seo-static/astro/package-lock.json /app/infra/cloudflare/seo-static/astro/
RUN npm ci --prefix /app/infra/cloudflare/seo-static/astro --omit=dev --no-audit --no-fund
ENV ALEGRIA_ASTRO_NODE=/usr/local/bin/node \
    ALEGRIA_ASTRO_ENTRYPOINT=/app/infra/cloudflare/seo-static/astro/build.mjs

# Website config/assets and the exact-source release envelope are independent
# of the compiler and Node dependency layers. BuildKit COPY --link keeps their
# layers independent of earlier changes, and can rebase the unchanged native
# binaries instead of exporting them again for assets/provenance-only releases.
# These destinations are ordinary directories/files, never symlink targets.
COPY --link infra/cloudflare/seo-static /app/infra/cloudflare/seo-static
COPY --link automation/deploy_seo_static_cloudflare.py \
     automation/check_public_static_output.py \
     automation/check_public_http_readback.py \
     automation/check_first_site_release.py /app/automation/
COPY --link worker-context.json /app/worker-context.json
# Full accepted PR releases copy their already tested bytes, with no Rust build stage.
FROM publishing-base AS publishing-prebuilt
COPY --link --from=release-binaries /temporal_worker /usr/local/bin/temporal_worker
COPY --link --from=release-binaries /temporal_starter /usr/local/bin/temporal_starter
COPY --link --from=release-binaries /cli_tools /usr/local/bin/cli_tools
ENTRYPOINT ["/usr/local/bin/temporal_worker"]

# Explicit publishing-only releases keep the existing dependency-scoped builder.
FROM publishing-base AS publishing
COPY --link --from=builder /app/app/rust/target/release/temporal_worker /usr/local/bin/temporal_worker
COPY --link --from=builder /app/app/rust/target/release/temporal_starter /usr/local/bin/temporal_starter
COPY --link --from=builder /app/app/rust/target/release/cli_tools /usr/local/bin/cli_tools

ENTRYPOINT ["/usr/local/bin/temporal_worker"]
