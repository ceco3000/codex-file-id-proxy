#!/bin/sh
# 轮转 launchd 标准输出/错误日志：超过阈值时归档、压缩并截断当前文件。
set -eu

LOG_DIR=${1:?用法: rotate-logs.sh <日志目录> [单文件字节上限] [保留份数]}
MAX_BYTES=${2:-10485760}
KEEP=${3:-7}

[ -d "$LOG_DIR" ] || exit 0

file_size() {
    stat -f%z "$1" 2>/dev/null || wc -c <"$1" | tr -d ' '
}

rotate_one() {
    file=$1
    [ -f "$file" ] || return 0
    size=$(file_size "$file")
    [ "$size" -gt "$MAX_BYTES" ] || return 0
    stamp=$(date +%Y%m%d-%H%M%S)
    archive="$file.$stamp"
    cp -p "$file" "$archive"
    gzip -f "$archive"
    : >"$file"
    printf 'rotated=%s size=%s archive=%s.gz\n' "$file" "$size" "$archive"
}

prune_one() {
    base=$1
    ls -1t "$LOG_DIR/$base".*.gz 2>/dev/null | tail -n "+$((KEEP + 1))" | while IFS= read -r old; do
        rm -f -- "$old"
        printf 'pruned=%s\n' "$old"
    done
}

rotate_one "$LOG_DIR/proxy.out.log"
rotate_one "$LOG_DIR/proxy.err.log"
prune_one proxy.out.log
prune_one proxy.err.log
exit 0
