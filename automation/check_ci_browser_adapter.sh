#!/usr/bin/env bash
set -euo pipefail
executable=app/rust/target/debug/deps/infrastructure-ci-exact
log="$RUNNER_TEMP/native-browser-adapter-test.log"
"$executable" --ignored --exact --nocapture \
  adapters::playwright_rs_adapter::tests::native_cdp_render_replays_redirected_css_at_final_url 2>&1 | tee "$log"
grep -Fx 'CI_RUST_BROWSER_REDIRECT_RENDER=PASS' "$log"
grep -Fx 'CI_RUST_BROWSER_ISOLATED_MEASUREMENT=PASS' "$log"
grep -Fx 'CI_RUST_BROWSER_DYNAMIC_METRICS=PASS' "$log"
grep -Fx 'CI_RUST_BROWSER_MEDIATED_SCRIPT=PASS' "$log"
grep -Fx 'CI_RUST_BROWSER_PROCESS_PROFILES=PASS' "$log"
grep -E '^test result: ok\. 1 passed; 0 failed;' "$log"
echo "ALEGRIA_ASTRO_PHYSICAL_TEST_BIN=$PWD/$executable" >> "$GITHUB_ENV"
