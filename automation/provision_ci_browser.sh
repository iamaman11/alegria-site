#!/usr/bin/env bash
set -euo pipefail
# The installed Worker and CI share the exact Playwright manifest pin.
# Accepted main may cache downloaded bytes without installing or launching.
if (( $# > 1 )); then exit 2; fi
case "${1:-}" in
  "") downloads_only=false ;;
  --downloads-only) downloads_only=true ;;
  *) echo "unknown browser provisioning mode" >&2; exit 2 ;;
esac
repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
version="$(node -p 'require(process.argv[1]).devDependencies["playwright-core"]' "$repo_root/infra/cloudflare/seo-static/package.json")"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
# Cache only downloaded dependencies, not the privileged installation or
# security evidence. A cache hit must still pass every native probe below.
timed() {
  local phase="$1" started=$SECONDS rc=0
  shift
  printf 'CI_BROWSER_PHASE_BEGIN=%s\n' "$phase"
  "$@" || rc=$?
  printf 'CI_BROWSER_PHASE_END=%s elapsed_seconds=%s exit_code=%s\n' "$phase" "$((SECONDS - started))" "$rc"
  return "$rc"
}
timed npm timeout --kill-after=5s 60s npm install --prefix "$RUNNER_TEMP/qa-playwright" \
  --cache "$RUNNER_TEMP/qa-playwright-npm" --prefer-offline --no-audit --no-fund --save-exact "playwright@$version"
cli="$RUNNER_TEMP/qa-playwright/node_modules/playwright/cli.js"
test "$(node "$cli" --version)" = "Version $version"
export PLAYWRIGHT_BROWSERS_PATH="$RUNNER_TEMP/qa-chromium"
# Playwright 1.64 returns 1 for missing apt dependencies in dry-run mode.
# Do not update/install the entire apt set if the host already satisfies it.
if ! "$downloads_only"; then
  deps_report="$RUNNER_TEMP/qa-playwright-deps.txt"
  if timed deps_check timeout --kill-after=5s 20s node "$cli" install-deps --dry-run chromium 2>&1 | tee "$deps_report"; then
    echo CI_BROWSER_SYSTEM_DEPS=present
  else
    rc=$?
    test "$rc" -eq 1
    # The pinned driver's dry-run is authoritative. Install only the missing
    # package names, not the whole browser dependency list (which may upgrade
    # already installed Ubuntu packages). Reject an unexpected report format.
    missing_packages="$(python3 - "$deps_report" <<'PY_MISSING'
import re
import sys
from pathlib import Path

lines = Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()
headers = [(i, int(match.group(1))) for i, line in enumerate(lines)
           if (match := re.fullmatch(r"Missing system dependencies \(([0-9]+)\):", line))]
if len(headers) != 1:
    raise SystemExit("unrecognized Playwright dependency report")
start, count = headers[0]
end = start + 1 + count
packages = lines[start + 1:end]
if (count < 1 or end >= len(lines)
        or not lines[end].startswith("CI_BROWSER_PHASE_END=deps_check ")
        or len(set(packages)) != count
        or any(not re.fullmatch(r"  [a-z0-9](?:[a-z0-9+.-]*[a-z0-9])?(?::[a-z0-9][a-z0-9-]*)?", p)
               for p in packages)):
    raise SystemExit("invalid Playwright missing package inventory")
print("\n".join(p.strip() for p in packages))
PY_MISSING
)"
    mapfile -t missing <<< "$missing_packages"
    test "${#missing[@]}" -gt 0
    printf 'CI_BROWSER_MISSING_PACKAGES=%s\n' "${#missing[@]}"
    timed deps_update timeout --kill-after=5s 30s sudo apt-get update
    timed deps_install timeout --kill-after=5s 120s sudo apt-get install -y --no-install-recommends --no-upgrade "${missing[@]}"
    timed deps_recheck timeout --kill-after=5s 20s node "$cli" install-deps --dry-run chromium
  fi
fi
# The official installer resolves the exact browser revision on every run.
# On a warm cache it does not download the installed revision again.
timed chromium timeout --kill-after=5s 90s node "$cli" install chromium
if "$downloads_only"; then
  mapfile -t downloaded < <(find "$PLAYWRIGHT_BROWSERS_PATH" -type f \( -name chrome -o -name chrome-headless-shell \) -executable | sort)
  test "${#downloaded[@]}" -eq 2
  echo "CI_BROWSER_DOWNLOADS_ONLY=PASS version=$version"
  exit 0
fi
# Ubuntu's AppArmor userns restriction also applies to downloaded
# Chromium. Permit user namespaces only for the exact installed
# root-owned executables, not for the runner or arbitrary processes.
# Keep Chromium's own namespace/seccomp sandbox enabled.
sudo install -d -o root -g root -m 0755 /usr/lib/alegria-ci-chromium
timed protected_copy sudo cp -a "$PLAYWRIGHT_BROWSERS_PATH/." /usr/lib/alegria-ci-chromium/
sudo chown -R root:root /usr/lib/alegria-ci-chromium
sudo chmod -R go-w /usr/lib/alegria-ci-chromium
export PLAYWRIGHT_BROWSERS_PATH=/usr/lib/alegria-ci-chromium
mapfile -t browsers < <(find "$PLAYWRIGHT_BROWSERS_PATH" -type f \( -name chrome -o -name chrome-headless-shell \) -executable | sort)
test "${#browsers[@]}" -eq 2
# Hosted runners may have writable /opt. Verify the complete
# root-owned executable path before loading its kernel profile;
# do not change permissions of shared system directories.
python3 - "${browsers[@]}" <<'PY'
import stat
import sys
from pathlib import Path
for executable in map(Path, sys.argv[1:]):
    for component in (executable, *executable.parents):
        metadata = component.lstat()
        assert metadata.st_uid == 0, component
        assert not metadata.st_mode & 0o022, component
        assert not stat.S_ISLNK(metadata.st_mode), component
print('CI_BROWSER_PROTECTED_PATH=PASS')
PY
# Probe native OS-level egress isolation without enabling page JS
# in the production adapter. An unconfined userns profile is not
# evidence of network confinement. Require an enforcing profile
# for the exact root-owned browser executable, not the Rust owner.
command -v apparmor_parser
command -v aa-exec
profile="$RUNNER_TEMP/alegria-ci-chromium.apparmor"
{
  printf '#include <tunables/global>\n'
  for executable in "${browsers[@]}"; do
    test "$(stat -c '%u' "$executable")" = 0
    # Explicit enforce: default_allow was reported unconfined on
    # the runner. Preserve ordinary browser file/IPC operations
    # and Chromium's userns sandbox; no unconfined exec or profile
    # transition is granted. This probes direct socket confinement,
    # not a complete filesystem/IPC security policy.
    printf 'profile "%s" flags=(enforce) {\n' "$executable"
    printf '  /** mrwklix,\n  / r,\n  capability,\n  signal,\n  ptrace,\n  mount,\n  umount,\n  pivot_root,\n  userns,\n  network unix,\n  network netlink,\n  unix,\n'
    printf '  audit deny network inet,\n  audit deny network inet6,\n  audit deny network packet,\n}\n'
  done
} > "$profile"
sudo apparmor_parser -r "$profile"
for executable in "${browsers[@]}"; do
  aa-exec -p "$executable" -- python3 - "$executable" <<'PY'
import errno
import socket
import sys
from pathlib import Path
label = Path('/proc/self/attr/current').read_text().strip()
print(f'CI_BROWSER_OS_PROFILE={label}', flush=True)
assert label.endswith(' (enforce)'), label
assert sys.argv[1] in label.removesuffix(' (enforce)').split('//&'), label
for family in (socket.AF_INET, socket.AF_INET6):
    for kind in (socket.SOCK_STREAM, socket.SOCK_DGRAM):
        try:
            sock = socket.socket(family, kind)
        except OSError as error:
            assert error.errno in (errno.EACCES, errno.EPERM), error
        else:
            sock.close()
            raise AssertionError(f'IP socket permitted: {family=} {kind=}')
print('CI_BROWSER_OS_IP_SOCKET_DENIAL=PASS')
PY
done
echo CI_BROWSER_USERNS_PROFILE=INSTALLED_EXACT_EXECUTABLES
# Real, sandboxed startup preflight; never pass --no-sandbox.
timed sandbox_preflight timeout --kill-after=5s 60s node - "$RUNNER_TEMP/qa-playwright/node_modules/playwright" <<'NODE'
const { chromium } = require(process.argv[2]);
(async () => {
  const browser = await chromium.launch({headless:true, chromiumSandbox:true, timeout:30000});
  try {
    const page = await browser.newPage({offline:true});
    await page.goto('about:blank');
    console.log('CI_BROWSER_SANDBOX_PREFLIGHT=PASS version=' + browser.version());
    // A separate online, JS-enabled capability probe: do not rely
    // on Playwright offline emulation or route interception to deny
    // the connection. Production page scripts remain disabled.
    const assert = require('node:assert/strict');
    const fs = require('node:fs');
    const http = require('node:http');
    const cdp = await browser.newBrowserCDPSession();
    const { processInfo } = await cdp.send('SystemInfo.getProcessInfo');
    const main = processInfo.find(p => p.type === 'browser');
    assert.ok(main, 'browser PID is required');
    const label = fs.readFileSync('/proc/' + main.id + '/attr/current', 'utf8').trim();
    assert.ok(label.startsWith('/usr/lib/alegria-ci-chromium/') && label.endsWith(' (enforce)'), label);
    let connections = 0;
    const sentinel = http.createServer((request, response) => {
      response.setHeader('Access-Control-Allow-Origin', '*');
      response.end('unexpected browser egress');
    });
    sentinel.on('connection', () => connections++);
    await new Promise((resolve, reject) => {
      sentinel.once('error', reject);
      sentinel.listen(0, '127.0.0.1', resolve);
    });
    try {
      const target = 'http://127.0.0.1:' + sentinel.address().port + '/probe';
      // Positive control proves the local sentinel is reachable
      // independently of Chromium. Top-level navigation is not
      // subject to cross-origin fetch restrictions.
      const control = await fetch(target, {headers:{connection:'close'}});
      assert.equal(control.status, 200);
      assert.equal(await control.text(), 'unexpected browser egress');
      assert.equal(connections, 1);
      connections = 0;
      // A failed navigation can still commit Chromium's error
      // document asynchronously. Close that page before starting
      // the independent script probe; no sleeps or retries.
      const deniedPage = await browser.newPage({offline:false, javaScriptEnabled:true});
      try {
        await assert.rejects(deniedPage.goto(target, {timeout:5000}), /net::ERR_/);
        assert.equal(connections, 0);
        console.log('CI_BROWSER_OS_DIRECT_NAVIGATION_DENIED=PASS');
      } finally {
        await deniedPage.close();
      }
      const dynamic = await browser.newPage({offline:false, javaScriptEnabled:true});
      try {
        await dynamic.setContent('<main id="state">initial</main>');
        const result = await dynamic.evaluate(async url => {
          document.querySelector('#state').textContent = 'executed';
          try {
            await fetch(url, {signal:AbortSignal.timeout(3000)});
            return 'network-permitted';
          } catch (error) {
            return error.name;
          }
        }, target);
        assert.equal(await dynamic.locator('#state').textContent(), 'executed');
        assert.equal(result, 'TypeError');
        assert.equal(connections, 0);
        console.log('CI_BROWSER_OS_CONFINED_JS_PROBE=PASS');
      } finally {
        await dynamic.close();
      }
    } finally {
      await new Promise(resolve => sentinel.close(resolve));
      await cdp.detach();
    }
  } finally {
    await browser.close();
  }
})().catch(error => { console.error(error.message); process.exitCode = 1; });
NODE
echo "PLAYWRIGHT_BROWSERS_PATH=$PLAYWRIGHT_BROWSERS_PATH" >> "$GITHUB_ENV"
echo "PLAYWRIGHT_NODE_EXE=$(command -v node)" >> "$GITHUB_ENV"
echo "PLAYWRIGHT_CLI_JS=$cli" >> "$GITHUB_ENV"
