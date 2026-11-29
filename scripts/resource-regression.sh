#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

LISTEN="127.0.0.1:18787"
PROXY_URL="http://${LISTEN}"
BIN="target/debug/codex-file-id-proxy"
MOCK="target/debug/examples/mock_upstream"
LOADGEN="target/debug/examples/loadgen"

tmp="$(mktemp -d /tmp/codex-file-id-proxy-rss.XXXXXX)"
proxy_pid=""
proxy_child_pid=""
mock_pid=""

cleanup() {
  if [[ -n "$proxy_child_pid" ]]; then kill "$proxy_child_pid" 2>/dev/null || true; fi
  if [[ -n "$proxy_pid" ]]; then kill "$proxy_pid" 2>/dev/null || true; fi
  if [[ -n "$mock_pid" ]]; then kill "$mock_pid" 2>/dev/null || true; fi
  wait 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT INT TERM

if ! cargo build --bin codex-file-id-proxy --examples >"$tmp/build.log" 2>&1; then
  cat "$tmp/build.log" >&2
  exit 1
fi

"$MOCK" >"$tmp/mock.log" 2>&1 &
mock_pid=$!

FILES_URL=""
MODEL_URL=""
for _ in $(seq 1 100); do
  FILES_URL="$(sed -n 's/^files=//p' "$tmp/mock.log" | head -1)"
  MODEL_URL="$(sed -n 's/^model=//p' "$tmp/mock.log" | head -1)"
  if [[ -n "$FILES_URL" && -n "$MODEL_URL" ]]; then break; fi
  sleep 0.1
done
if [[ -z "$FILES_URL" || -z "$MODEL_URL" ]]; then
  echo "mock upstream did not start" >&2
  cat "$tmp/mock.log" >&2
  exit 1
fi

time_args=(-l)
if [[ "$(uname -s)" != "Darwin" ]]; then time_args=(-v); fi
PROXY_CHILD_PID_FILE="$tmp/proxy-child.pid" \
/usr/bin/time "${time_args[@]}" -o "$tmp/time.log" env \
  LISTEN="$LISTEN" \
  UPSTREAM_BASE="$MODEL_URL" \
  FILES_API_URL="$FILES_URL/files" \
  DEEPSEEK_API_KEY="sk-load-test" \
  CACHE_PATH="$tmp/cache.sqlite" \
  TEMP_DIR="$tmp" \
  UPLOAD_RETRIES=0 \
  PROXY_CHILD_PID_FILE="$tmp/proxy-child.pid" \
  bash -c '"$1" run & child=$!; printf "%s\n" "$child" > "$PROXY_CHILD_PID_FILE"; wait "$child"' _ "$BIN" \
  >"$tmp/proxy.log" 2>&1 &
proxy_pid=$!

ready=0
for _ in $(seq 1 100); do
  if curl -fsS -o /dev/null -X POST "http://${LISTEN}/v1/responses" \
    -H 'content-type: application/json' -d '{}' 2>/dev/null; then
    ready=1
    break
  fi
  sleep 0.1
done
if [[ "$ready" -ne 1 ]]; then
  echo "proxy did not become ready within 10 seconds" >&2
  cat "$tmp/proxy.log" >&2
  exit 1
fi

if ! PROXY_URL="$PROXY_URL" "$LOADGEN" >"$tmp/load.log" 2>&1; then
  echo "load generator failed" >&2
  cat "$tmp/load.log" >&2
  cat "$tmp/proxy.log" >&2
  exit 1
fi
grep -v '^status=' "$tmp/load.log"
grep '^status=' "$tmp/load.log"

if ! grep -q '^upstream_base64=0$' "$tmp/load.log"; then
  echo "upstream still received base64 image data" >&2
  exit 1
fi
if ! grep -q '^upstream_file_ids=8$' "$tmp/load.log"; then
  echo "upstream file_id count is not 8" >&2
  exit 1
fi

for _ in $(seq 1 100); do
  if [[ -s "$tmp/proxy-child.pid" ]]; then break; fi
  sleep 0.05
done
proxy_child_pid="$(cat "$tmp/proxy-child.pid" 2>/dev/null || true)"
if [[ -z "$proxy_child_pid" ]]; then
  echo "could not determine proxy child process" >&2
  cat "$tmp/proxy.log" >&2
  exit 1
fi
kill "$proxy_child_pid" 2>/dev/null || true
wait "$proxy_pid" 2>/dev/null || true
proxy_pid=""
proxy_child_pid=""

if [[ "$(uname -s)" == "Darwin" ]]; then
  peak_bytes="$(awk '/maximum resident set size/ {print $1; exit}' "$tmp/time.log")"
  if [[ -z "$peak_bytes" ]]; then
    echo "could not parse macOS peak RSS" >&2
    cat "$tmp/time.log" >&2
    exit 1
  fi
  peak_mib="$(awk -v b="$peak_bytes" 'BEGIN {printf "%.1f", b/1048576}')"
else
  peak_kib="$(awk -F': ' '/Maximum resident set size/ {print $2; exit}' "$tmp/time.log")"
  if [[ -z "$peak_kib" ]]; then
    echo "could not parse Linux peak RSS" >&2
    cat "$tmp/time.log" >&2
    exit 1
  fi
  peak_mib="$(awk -v k="$peak_kib" 'BEGIN {printf "%.1f", k/1024}')"
fi

echo "peak_rss_mib=${peak_mib}"
if ! awk -v p="$peak_mib" 'BEGIN { exit (p <= 256.0) ? 0 : 1 }'; then
  echo "peak RSS exceeds budget: ${peak_mib} MiB > 256 MiB" >&2
  exit 1
fi
echo "peak_rss_budget_mib=256"
