#!/bin/sh
# codex-file-id-proxy 的 macOS LaunchAgent 安装与运维入口。
set -eu

LABEL=${CODEX_PROXY_SERVICE_LABEL:-local.codex-file-id-proxy}
ROTATE_LABEL="$LABEL.logrotate"
STATE_DIR=${CODEX_PROXY_SERVICE_STATE_DIR:-"$HOME/Library/Application Support/codex-file-id-proxy"}
LOG_DIR=${CODEX_PROXY_SERVICE_LOG_DIR:-"$HOME/Library/Logs/codex-file-id-proxy"}
AGENTS_DIR=${CODEX_PROXY_SERVICE_AGENTS_DIR:-"$HOME/Library/LaunchAgents"}

BIN="$STATE_DIR/bin/codex-file-id-proxy"
ENV_FILE="$STATE_DIR/env"
RUN_SCRIPT="$STATE_DIR/run.sh"
ROTATE_SCRIPT="$STATE_DIR/rotate-logs.sh"
PLIST="$AGENTS_DIR/$LABEL.plist"
ROTATE_PLIST="$AGENTS_DIR/$ROTATE_LABEL.plist"
DOMAIN="gui/$(id -u)"
REPO_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)

MAX_LOG_BYTES=${CODEX_PROXY_LOG_MAX_BYTES:-10485760}
KEEP_LOGS=${CODEX_PROXY_LOG_KEEP:-7}
ROTATE_HOUR=${CODEX_PROXY_LOG_ROTATE_HOUR:-3}
ROTATE_MINUTE=${CODEX_PROXY_LOG_ROTATE_MINUTE:-30}

say() { printf '%s\n' "$*"; }
die() {
    printf '错误: %s\n' "$*" >&2
    exit 1
}

xml() {
    printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g'
}

require_darwin() {
    [ "$(uname -s)" = Darwin ] || die "该脚本仅支持 macOS"
    command -v launchctl >/dev/null 2>&1 || die "未找到 launchctl"
}

is_loaded() {
    launchctl print "$DOMAIN/$1" >/dev/null 2>&1
}

bootout_label() {
    if is_loaded "$1"; then
        launchctl bootout "$DOMAIN/$1" >/dev/null 2>&1 || true
    fi
}

prepare_log_files() {
    mkdir -p "$LOG_DIR"
    chmod 700 "$LOG_DIR"
    for name in proxy.out.log proxy.err.log rotate.out.log rotate.err.log; do
        touch "$LOG_DIR/$name"
        chmod 600 "$LOG_DIR/$name"
    done
}

is_disabled() {
    launchctl print-disabled "$DOMAIN" 2>/dev/null | grep -q "\"$1\" => disabled"
}

ensure_enabled() {
    if is_disabled "$1"; then
        launchctl enable "$DOMAIN/$1" >/dev/null 2>&1 || true
    fi
}

write_service_plist() {
    mkdir -p "$AGENTS_DIR"
    tmp="$PLIST.tmp.$$"
    {
        printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?>'
        printf '%s\n' '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">'
        printf '%s\n' '<plist version="1.0">' '<dict>'
        printf '\t<key>Label</key><string>%s</string>\n' "$(xml "$LABEL")"
        printf '\t<key>ProgramArguments</key>\n\t<array>\n'
        printf '\t\t<string>/bin/sh</string>\n'
        printf '\t\t<string>%s</string>\n' "$(xml "$RUN_SCRIPT")"
        printf '\t</array>\n'
        printf '\t<key>WorkingDirectory</key><string>%s</string>\n' "$(xml "$STATE_DIR")"
        printf '\t<key>RunAtLoad</key><true/>\n'
        printf '\t<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key><false/>\n\t</dict>\n'
        printf '\t<key>Umask</key><integer>63</integer>\n'
        printf '\t<key>ThrottleInterval</key><integer>10</integer>\n'
        printf '\t<key>ExitTimeOut</key><integer>60</integer>\n'
        printf '\t<key>StandardOutPath</key><string>%s</string>\n' "$(xml "$LOG_DIR/proxy.out.log")"
        printf '\t<key>StandardErrorPath</key><string>%s</string>\n' "$(xml "$LOG_DIR/proxy.err.log")"
        printf '%s\n' '</dict>' '</plist>'
    } >"$tmp"
    plutil -lint "$tmp" >/dev/null || {
        rm -f "$tmp"
        die "生成的 plist 校验失败: $PLIST"
    }
    chmod 644 "$tmp"
    mv -f "$tmp" "$PLIST"
}

write_rotate_plist() {
    mkdir -p "$AGENTS_DIR"
    tmp="$ROTATE_PLIST.tmp.$$"
    {
        printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?>'
        printf '%s\n' '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">'
        printf '%s\n' '<plist version="1.0">' '<dict>'
        printf '\t<key>Label</key><string>%s</string>\n' "$(xml "$ROTATE_LABEL")"
        printf '\t<key>ProgramArguments</key>\n\t<array>\n'
        printf '\t\t<string>/bin/sh</string>\n'
        printf '\t\t<string>%s</string>\n' "$(xml "$ROTATE_SCRIPT")"
        printf '\t\t<string>%s</string>\n' "$(xml "$LOG_DIR")"
        printf '\t\t<string>%s</string>\n' "$MAX_LOG_BYTES"
        printf '\t\t<string>%s</string>\n' "$KEEP_LOGS"
        printf '\t</array>\n'
        printf '\t<key>RunAtLoad</key><false/>\n'
        printf '\t<key>Umask</key><integer>63</integer>\n'
        printf '\t<key>StartCalendarInterval</key>\n\t<dict>\n'
        printf '\t\t<key>Hour</key><integer>%s</integer>\n' "$ROTATE_HOUR"
        printf '\t\t<key>Minute</key><integer>%s</integer>\n' "$ROTATE_MINUTE"
        printf '\t</dict>\n'
        printf '\t<key>StandardOutPath</key><string>%s</string>\n' "$(xml "$LOG_DIR/rotate.out.log")"
        printf '\t<key>StandardErrorPath</key><string>%s</string>\n' "$(xml "$LOG_DIR/rotate.err.log")"
        printf '%s\n' '</dict>' '</plist>'
    } >"$tmp"
    plutil -lint "$tmp" >/dev/null || {
        rm -f "$tmp"
        die "生成的轮转 plist 校验失败: $ROTATE_PLIST"
    }
    chmod 644 "$tmp"
    mv -f "$tmp" "$ROTATE_PLIST"
}

write_env_template() {
    tmp="$ENV_FILE.tmp.$$"
    {
        say '# codex-file-id-proxy 服务环境变量'
        say '# 权限必须保持 0600；安装脚本不会覆盖已存在的文件。'
        say 'DEEPSEEK_API_KEY='
        say 'CODEX_FILE_ID_PROXY_LISTEN=127.0.0.1:8787'
        say 'RUST_LOG=codex_file_id_proxy=info'
    } >"$tmp"
    chmod 600 "$tmp"
    mv -f "$tmp" "$ENV_FILE"
}

env_value() {
    [ -f "$ENV_FILE" ] || return 0
    (
        set -a
        # shellcheck disable=SC1090
        . "$ENV_FILE"
        set +a
        printenv "$1" 2>/dev/null || true
    )
}

key_present() {
    var=$(env_value CODEX_FILE_ID_PROXY_API_KEY_ENV)
    [ -n "$var" ] || var=DEEPSEEK_API_KEY
    value=$(env_value "$var")
    [ -n "$value" ]
}

listen_host() {
    listen=$(env_value CODEX_FILE_ID_PROXY_LISTEN)
    [ -n "$listen" ] || listen=$(env_value LISTEN)
    [ -n "$listen" ] || listen=127.0.0.1:8787
    host=${listen%:*}
    host=${host#[}
    host=${host%]}
    printf '%s' "$host"
}

listen_port() {
    listen=$(env_value CODEX_FILE_ID_PROXY_LISTEN)
    [ -n "$listen" ] || listen=$(env_value LISTEN)
    [ -n "$listen" ] || listen=127.0.0.1:8787
    printf '%s' "${listen##*:}"
}

port_reachable() {
    nc -z -G 1 -w 1 "$(listen_host)" "$(listen_port)" >/dev/null 2>&1
}

wait_ready() {
    i=0
    while [ "$i" -lt 40 ]; do
        if port_reachable; then
            return 0
        fi
        i=$((i + 1))
        sleep 0.25
    done
    return 1
}

cmd_install() {
    build=1
    for arg in "$@"; do
        case $arg in
            --no-build) build=0 ;;
            *) die "未知参数: $arg" ;;
        esac
    done
    require_darwin

    if [ "$build" -eq 1 ]; then
        command -v cargo >/dev/null 2>&1 || die "未找到 cargo，无法构建 release 二进制"
        say "==> 构建 release 二进制"
        (cd "$REPO_ROOT" && cargo build --release --locked)
    fi
    [ -x "$REPO_ROOT/target/release/codex-file-id-proxy" ] ||
        die "缺少 $REPO_ROOT/target/release/codex-file-id-proxy，请去掉 --no-build"

    say "==> 安装到 $STATE_DIR"
    mkdir -p "$STATE_DIR/bin" "$STATE_DIR/cache" "$STATE_DIR/tmp" "$LOG_DIR" "$AGENTS_DIR"
    chmod 700 "$STATE_DIR" "$STATE_DIR/bin" "$STATE_DIR/cache" "$STATE_DIR/tmp" "$LOG_DIR"
    prepare_log_files

    install -m 755 "$REPO_ROOT/target/release/codex-file-id-proxy" "$BIN.tmp.$$"
    mv -f "$BIN.tmp.$$" "$BIN"
    install -m 755 "$REPO_ROOT/scripts/service/run.sh" "$RUN_SCRIPT"
    install -m 755 "$REPO_ROOT/scripts/service/rotate-logs.sh" "$ROTATE_SCRIPT"

    if [ ! -f "$ENV_FILE" ]; then
        write_env_template
        say "==> 已创建环境文件模板: $ENV_FILE"
    fi
    chmod 600 "$ENV_FILE"

    write_service_plist
    write_rotate_plist

    bootout_label "$ROTATE_LABEL"
    bootout_label "$LABEL"

    ensure_enabled "$ROTATE_LABEL"
    launchctl bootstrap "$DOMAIN" "$ROTATE_PLIST" || die "无法加载日志轮转服务"
    "$ROTATE_SCRIPT" "$LOG_DIR" "$MAX_LOG_BYTES" "$KEEP_LOGS" >/dev/null 2>&1 || true

    if ! key_present; then
        launchctl disable "$DOMAIN/$LABEL" >/dev/null 2>&1 || true
        say ""
        say "已安装但未启动：$ENV_FILE 中缺少 API Key。"
        say "请编辑该文件填入 DEEPSEEK_API_KEY 后执行: $0 start"
        say "（登录自启已暂时禁用，start 时会自动恢复）"
        return 1
    fi

    ensure_enabled "$LABEL"
    launchctl bootstrap "$DOMAIN" "$PLIST" || die "无法加载服务"
    wait_ready || die "服务已加载但端口未就绪，请查看 $LOG_DIR/proxy.err.log"
    say "==> 服务已启动"
    cmd_status
}

cmd_start() {
    require_darwin
    [ -f "$PLIST" ] || die "未安装服务，请先执行 install"
    key_present || die "$ENV_FILE 中缺少 API Key"
    prepare_log_files
    if is_loaded "$LABEL"; then
        launchctl kickstart "$DOMAIN/$LABEL" || die "启动失败"
    else
        ensure_enabled "$LABEL"
        launchctl bootstrap "$DOMAIN" "$PLIST" || die "加载服务失败"
    fi
    wait_ready || die "端口未就绪，请查看 $LOG_DIR/proxy.err.log"
    cmd_status
}

cmd_stop() {
    require_darwin
    bootout_label "$LABEL"
    say "服务已停止并卸载（重新登录后会再次自动启动；长期停用请执行 uninstall）"
}

cmd_restart() {
    require_darwin
    [ -f "$PLIST" ] || die "未安装服务，请先执行 install"
    prepare_log_files
    if is_loaded "$LABEL"; then
        launchctl kickstart -k "$DOMAIN/$LABEL" || die "重启失败"
    else
        cmd_start
        return 0
    fi
    wait_ready || die "端口未就绪，请查看 $LOG_DIR/proxy.err.log"
    cmd_status
}

cmd_status() {
    require_darwin
    info=$(launchctl print "$DOMAIN/$LABEL" 2>/dev/null || true)
    if [ -n "$info" ]; then
        say "loaded=yes"
    else
        say "loaded=no"
    fi
    state=$(printf '%s\n' "$info" | sed -n 's/^[[:space:]]*state = //p' | head -n 1)
    [ -n "$state" ] || state=not_loaded
    service_pid=$(printf '%s\n' "$info" | sed -n 's/^[[:space:]]*pid = //p' | head -n 1)
    runs=$(printf '%s\n' "$info" | sed -n 's/^[[:space:]]*runs = //p' | head -n 1)
    last_exit=$(printf '%s\n' "$info" |
        sed -n -e 's/^[[:space:]]*last exit code = //p' \
            -e 's/^[[:space:]]*last exit status = //p' \
            -e 's/^[[:space:]]*last exit reason = //p' | head -n 1)
    say "state=$state"
    say "pid=${service_pid:-none}"
    say "runs=${runs:--}"
    [ -n "$last_exit" ] && say "last_exit=$last_exit"
    if port_reachable; then
        say "listen=$(listen_host):$(listen_port) reachable=yes"
    else
        say "listen=$(listen_host):$(listen_port) reachable=no"
    fi
    say "state_dir=$STATE_DIR"
    say "log_dir=$LOG_DIR"
    if [ -f "$LOG_DIR/proxy.err.log" ]; then
        say "err_log_bytes=$(wc -c <"$LOG_DIR/proxy.err.log" | tr -d ' ')"
    fi
}

cmd_logs() {
    follow=0
    for arg in "$@"; do
        case $arg in
            --follow | -f) follow=1 ;;
            *) die "未知参数: $arg" ;;
        esac
    done
    mkdir -p "$LOG_DIR"
    [ -f "$LOG_DIR/proxy.out.log" ] || : >"$LOG_DIR/proxy.out.log"
    [ -f "$LOG_DIR/proxy.err.log" ] || : >"$LOG_DIR/proxy.err.log"
    if [ "$follow" -eq 1 ]; then
        exec tail -n 20 -f "$LOG_DIR/proxy.out.log" "$LOG_DIR/proxy.err.log"
    fi
    tail -n "${CODEX_PROXY_LOG_LINES:-100}" "$LOG_DIR/proxy.out.log" "$LOG_DIR/proxy.err.log"
}

cmd_rotate() {
    [ -x "$ROTATE_SCRIPT" ] || die "未安装服务，请先执行 install"
    exec "$ROTATE_SCRIPT" "$LOG_DIR" "$MAX_LOG_BYTES" "$KEEP_LOGS"
}

cmd_cli() {
    [ -x "$RUN_SCRIPT" ] || die "未安装服务，请先执行 install"
    exec "$RUN_SCRIPT" "$@"
}

cmd_uninstall() {
    purge=0
    for arg in "$@"; do
        case $arg in
            --purge) purge=1 ;;
            *) die "未知参数: $arg" ;;
        esac
    done
    require_darwin
    bootout_label "$LABEL"
    bootout_label "$ROTATE_LABEL"
    rm -f "$PLIST" "$ROTATE_PLIST" "$RUN_SCRIPT" "$ROTATE_SCRIPT"
    rm -rf "$STATE_DIR/bin"
    if [ "$purge" -eq 1 ]; then
        case $STATE_DIR in
            "" | "/" | "$HOME") die "拒绝删除不安全的路径: $STATE_DIR" ;;
        esac
        case $LOG_DIR in
            "" | "/" | "$HOME") die "拒绝删除不安全的路径: $LOG_DIR" ;;
        esac
        rm -rf "$STATE_DIR" "$LOG_DIR"
        say "服务与全部数据已删除"
        return 0
    fi
    say "服务已卸载；缓存、环境文件与日志保留在 $STATE_DIR 和 $LOG_DIR"
}

usage() {
    cat <<'EOF'
用法: macos-service.sh <命令> [参数]

命令:
  install [--no-build]   构建并安装为 LaunchAgent（首次安装生成 env 模板）
  start                  启动服务
  stop                   停止并卸载本次会话的服务（重新登录会再次自启）
  restart                重启服务
  status                 查看加载状态、PID、端口可达性与日志大小
  logs [--follow]        查看日志（默认最近 100 行）
  rotate                 立即轮转日志
  cli <参数...>          以服务环境执行二进制，如 cli cache stats
  uninstall [--purge]    卸载服务；--purge 同时删除缓存、环境文件与日志
EOF
}

main() {
    [ "$#" -gt 0 ] || {
        usage
        exit 2
    }
    command_name=$1
    shift
    case $command_name in
        install) cmd_install "$@" ;;
        start) cmd_start ;;
        stop) cmd_stop ;;
        restart) cmd_restart ;;
        status) cmd_status ;;
        logs) cmd_logs "$@" ;;
        rotate) cmd_rotate ;;
        cli) cmd_cli "$@" ;;
        uninstall) cmd_uninstall "$@" ;;
        help | -h | --help) usage ;;
        *) usage; exit 2 ;;
    esac
}

main "$@"
