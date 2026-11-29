#!/bin/zsh
# 在隔离目录中端到端验证 macOS 服务安装、自启、崩溃重启、日志与卸载。
# 需要 macOS 图形登录会话；会在 gui 域临时加载带 -test 后缀的 LaunchAgent。
set -euo pipefail

REPO_ROOT=$(cd -- "$(dirname -- "$0")/.." && pwd)
SERVICE="$REPO_ROOT/scripts/macos-service.sh"
TMP=$(mktemp -d "${TMPDIR:-/tmp}/codex-svc-verify.XXXXXX")
SUFFIX=$$
LABEL="local.codex-file-id-proxy-verify-$SUFFIX"
MOCK_PORT=$((19000 + SUFFIX % 400))
PROXY_PORT=$((18500 + SUFFIX % 400))

export CODEX_PROXY_SERVICE_LABEL="$LABEL"
export CODEX_PROXY_SERVICE_STATE_DIR="$TMP/state"
export CODEX_PROXY_SERVICE_LOG_DIR="$TMP/logs"
export CODEX_PROXY_SERVICE_AGENTS_DIR="$TMP/agents"

failures=0
pass() { printf 'PASS %s\n' "$1"; }
fail() { printf 'FAIL %s\n' "$1"; failures=$((failures + 1)); }
expect() { if eval "$2"; then pass "$1"; else fail "$1"; fi; }

cleanup() {
    "$SERVICE" uninstall --purge >/dev/null 2>&1 || true
    [ -n "${MOCK_PID:-}" ] && kill "$MOCK_PID" >/dev/null 2>&1 || true
    rm -rf "$TMP"
}
trap cleanup EXIT

[ "$(uname -s)" = Darwin ] || {
    printf 'SKIP 仅支持 macOS\n'
    exit 0
}

python3 -m http.server "$MOCK_PORT" --bind 127.0.0.1 >"$TMP/mock.log" 2>&1 &
MOCK_PID=$!
sleep 1

printf '== 安装（无 Key 时应拒绝启动） ==\n'
set +e
"$SERVICE" install --no-build >"$TMP/install.log" 2>&1
install_rc=$?
set -e
expect "install 在缺少 Key 时返回非零" "[ $install_rc -ne 0 ]"
expect "env 文件已创建" "[ -f \"$TMP/state/env\" ]"
expect "env 权限为 0600" "[ \"$(stat -f '%Lp' "$TMP/state/env")\" = 600 ]"
expect "服务 plist 校验通过" "plutil -lint \"$TMP/agents/$LABEL.plist\" >/dev/null"
expect "轮转 plist 校验通过" "plutil -lint \"$TMP/agents/$LABEL.logrotate.plist\" >/dev/null"
expect "服务 plist 设置 Umask 077" "[ \"$(plutil -extract Umask raw -o - "$TMP/agents/$LABEL.plist")\" = 63 ]"
expect "轮转 plist 设置 Umask 077" "[ \"$(plutil -extract Umask raw -o - "$TMP/agents/$LABEL.logrotate.plist")\" = 63 ]"
expect "plist 不含测试 Key" "! grep -q 'DEEPSEEK_API_KEY' \"$TMP/agents/$LABEL.plist\""
expect "缺少 Key 时登录自启被禁用" "launchctl print-disabled gui/$(id -u) | grep -q \"\\\"$LABEL\\\" => disabled\""

cat >"$TMP/state/env" <<ENV
DEEPSEEK_API_KEY=verify-key-not-real
CODEX_FILE_ID_PROXY_LISTEN=127.0.0.1:$PROXY_PORT
CODEX_FILE_ID_PROXY_UPSTREAM_BASE=http://127.0.0.1:$MOCK_PORT
CODEX_FILE_ID_PROXY_FILES_API_URL=http://127.0.0.1:$MOCK_PORT/files
ENV
chmod 600 "$TMP/state/env"

printf '\n== 启动与转发 ==\n'
"$SERVICE" start >"$TMP/start.log" 2>&1
expect "服务状态为 running" "launchctl print \"gui/$(id -u)/$LABEL\" | grep -q 'state = running'"
expect "start 后解除禁用" "! launchctl print-disabled gui/$(id -u) | grep -q \"\\\"$LABEL\\\" => disabled\""
expect "端口可连接" "nc -z -G 1 -w 1 127.0.0.1 $PROXY_PORT >/dev/null 2>&1"
expect "日志文件权限为 0600" "[ \"$(stat -f '%Lp' "$TMP/logs/proxy.err.log")\" = 600 ] && [ \"$(stat -f '%Lp' "$TMP/logs/proxy.out.log")\" = 600 ]"
code=$(curl -s -o /dev/null -w '%{http_code}' -X POST "http://127.0.0.1:$PROXY_PORT/v1/models" -d '{}')
expect "请求被转发到上游（501）" "[ \"$code\" = 501 ]"
expect "上游收到请求" "grep -q 'POST /v1/models' \"$TMP/mock.log\""

printf '\n== 崩溃自动重启 ==\n'
pid1=$(launchctl print "gui/$(id -u)/$LABEL" | sed -n 's/^[[:space:]]*pid = //p' | head -n 1)
kill -9 "$pid1"
sleep 13
pid2=$(launchctl print "gui/$(id -u)/$LABEL" | sed -n 's/^[[:space:]]*pid = //p' | head -n 1)
expect "崩溃后 PID 变化" "[ -n \"$pid2\" ] && [ \"$pid1\" != \"$pid2\" ]"
expect "重启后端口恢复" "nc -z -G 1 -w 1 127.0.0.1 $PROXY_PORT >/dev/null 2>&1"
expect "launchd 记录多次运行" "launchctl print \"gui/$(id -u)/$LABEL\" | grep -Eq 'runs = [2-9]'"

printf '\n== 日志与轮转 ==\n'
expect "错误日志有内容" "[ -s \"$TMP/logs/proxy.err.log\" ]"
CODEX_PROXY_LOG_MAX_BYTES=1 "$SERVICE" rotate >"$TMP/rotate.log" 2>&1
expect "生成压缩归档" "ls \"$TMP/logs\"/proxy.err.log.*.gz >/dev/null 2>&1"
expect "当前日志被截断" "[ \"$(wc -c <"$TMP/logs/proxy.err.log" | tr -d ' ')\" = 0 ]"

printf '\n== 重装与停止 ==\n'
"$SERVICE" install --no-build >"$TMP/reinstall.log" 2>&1
expect "重装保留 Key" "grep -q '^DEEPSEEK_API_KEY=verify-key-not-real$' \"$TMP/state/env\""
"$SERVICE" stop >"$TMP/stop.log" 2>&1
sleep 3
expect "stop 后不再加载" "! launchctl print \"gui/$(id -u)/$LABEL\" >/dev/null 2>&1"
expect "stop 后端口关闭" "! nc -z -G 1 -w 1 127.0.0.1 $PROXY_PORT >/dev/null 2>&1"

printf '\n== 卸载 ==\n'
"$SERVICE" uninstall --purge >"$TMP/uninstall.log" 2>&1
expect "状态目录已删除" "[ ! -d \"$TMP/state\" ]"
expect "日志目录已删除" "[ ! -d \"$TMP/logs\" ]"
expect "plist 已删除" "[ ! -f \"$TMP/agents/$LABEL.plist\" ]"

printf '\nfailures=%d\n' "$failures"
[ "$failures" -eq 0 ]
