#!/bin/sh
# LaunchAgent 入口：载入私有环境文件后 exec 代理二进制。
set -eu

umask 077

SELF_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ENV_FILE=${CODEX_PROXY_SERVICE_ENV_FILE:-"$SELF_DIR/env"}

if [ -f "$ENV_FILE" ]; then
    set -a
    # shellcheck disable=SC1090
    . "$ENV_FILE"
    set +a
fi

: "${CODEX_FILE_ID_PROXY_CACHE_PATH:=$SELF_DIR/cache/cache.sqlite}"
: "${CODEX_FILE_ID_PROXY_TEMP_DIR:=$SELF_DIR/tmp}"
: "${RUST_LOG:=codex_file_id_proxy=info}"
export CODEX_FILE_ID_PROXY_CACHE_PATH CODEX_FILE_ID_PROXY_TEMP_DIR RUST_LOG

if [ "$#" -gt 0 ]; then
    exec "$SELF_DIR/bin/codex-file-id-proxy" "$@"
fi
exec "$SELF_DIR/bin/codex-file-id-proxy" run
