# macOS 服务部署

把代理安装为当前用户的 `LaunchAgent`，随登录自动启动，异常退出自动重启，并把运行日志写入固定目录。

## 前置条件

- macOS，且当前会话有图形登录环境（`launchctl` 使用 `gui/$UID` 域）。
- 安装时默认用 `cargo build --release --locked` 构建；也可用 `--no-build` 复用已有 `target/release/codex-file-id-proxy`。
- DeepSeek API Key。

## 首次安装

```bash
cd /path/to/codex-file-id-proxy
scripts/macos-service.sh install
```

如果环境文件不存在，安装会生成 `~/Library/Application Support/codex-file-id-proxy/env` 模板并停止，不会带着空 Key 启动：

```文本
DEEPSEEK_API_KEY=
CODEX_FILE_ID_PROXY_LISTEN=127.0.0.1:8787
RUST_LOG=codex_file_id_proxy=info
```

填入 Key 后启动：

```bash
chmod 600 "$HOME/Library/Application Support/codex-file-id-proxy/env"
scripts/macos-service.sh start
```

再次执行 `install` 会更新二进制和 plist，保留已有环境文件，并重启服务。

安装时如果没有 Key，会同时 `disable` 该 Label，避免下次登录后空 Key 崩溃循环；执行 `start` 会自动 `enable` 并启动。

## 安装位置

| 内容 | 路径 | 权限 |
|---|---|---|
| 状态目录 | `~/Library/Application Support/codex-file-id-proxy` | `0700` |
| 二进制 | `<状态目录>/bin/codex-file-id-proxy` | `0755` |
| 包装脚本 | `<状态目录>/run.sh` | `0755` |
| 环境文件 | `<状态目录>/env` | `0600` |
| 缓存 | `<状态目录>/cache/cache.sqlite` | 父目录 `0700` |
| 临时文件 | `<状态目录>/tmp` | `0700` |
| 日志 | `~/Library/Logs/codex-file-id-proxy/` | 目录 `0700`，文件 `0600` |
| LaunchAgent | `~/Library/LaunchAgents/local.codex-file-id-proxy.plist` | `0644` |
| 日志轮转 Agent | `~/Library/LaunchAgents/local.codex-file-id-proxy.logrotate.plist` | `0644` |

plist 不包含 API Key；Key 只从 `0600` 环境文件经包装脚本注入进程环境。

## 启动、停止与重启语义

- 登录后自动加载并启动（`RunAtLoad`）。
- 进程异常退出（非零退出码或被信号杀死）后，launchd 在 `ThrottleInterval=10` 秒后重启。
- `stop` 会 `bootout` 当前会话的服务，因此**重新登录后会再次自动启动**；要长期停用请执行 `uninstall`。
- 停止时先发 `SIGTERM`，代理执行优雅关闭；超过 `ExitTimeOut=60` 秒才强杀。
- 代理绑定失败、Key 缺失等启动错误会让 launchd 每 10 秒重试，避免快速崩溃循环刷爆日志。

## 日志与轮转

```bash
scripts/macos-service.sh logs           # 最近 100 行
scripts/macos-service.sh logs --follow  # 持续跟踪
scripts/macos-service.sh rotate         # 立即轮转
```

- `proxy.out.log` 与 `proxy.err.log` 由 launchd 追加写入；代理的 `tracing` 输出走 stderr。
- 两个 LaunchAgent 都设置 `Umask=077`，安装/启动时也会预创建日志文件为 `0600`。
- 默认单文件超过 10 MiB 时复制归档、`gzip` 压缩并原地截断，保留最近 7 份。
- 独立 LaunchAgent 每天 03:30 触发轮转；安装时会先轮转一次。
- 可用 `CODEX_PROXY_LOG_MAX_BYTES`、`CODEX_PROXY_LOG_KEEP`、`CODEX_PROXY_LOG_ROTATE_HOUR`、`CODEX_PROXY_LOG_ROTATE_MINUTE` 调整。

## 常用命令

```bash
scripts/macos-service.sh install [--no-build]
scripts/macos-service.sh start
scripts/macos-service.sh stop
scripts/macos-service.sh restart
scripts/macos-service.sh status
scripts/macos-service.sh logs [--follow]
scripts/macos-service.sh rotate
scripts/macos-service.sh cli cache stats
scripts/macos-service.sh cli cache sweep
scripts/macos-service.sh uninstall [--purge]
```

`status` 输出加载状态、PID、最近退出码、端口可达性、日志大小。`cli` 以服务相同的环境（含缓存与临时目录）执行二进制子命令。

## 升级

```bash
git pull                 # 或替换源码
scripts/macos-service.sh install
```

`install` 会重新构建、原子替换二进制、重写 plist 并重启；环境文件、缓存和日志保留。

## 卸载

```bash
scripts/macos-service.sh uninstall           # 保留缓存、环境文件与日志
scripts/macos-service.sh uninstall --purge   # 一并删除
```

卸载会停止并移除两个 LaunchAgent，再清理 `<状态目录>/bin`、`run.sh` 与 `rotate-logs.sh`。

## 排障

| 现象 | 处理 |
|---|---|
| `install` 提示已安装但未启动 | 编辑 `env` 填入 `DEEPSEEK_API_KEY`，再执行 `start` |
| `bootstrap` 失败或 `launchctl` 报 `5: Input/output error` | 确认在已有图形登录的终端执行；远程 SSH 会话通常没有 `gui/$UID` 域 |
| 服务反复重启 | 看 `proxy.err.log`；常见原因是 Key 为空、缓存目录权限不是 `0700`、端口被占用 |
| 构建时报 `You have not agreed to the Xcode license agreements` | 执行 `sudo xcodebuild -license`，或用 `DEVELOPER_DIR=/Library/Developer/CommandLineTools scripts/macos-service.sh install` |
| `state = exited` 且无新日志 | 检查 `~/Library/LaunchAgents/*.plist` 是否被手工改坏，执行 `plutil -lint` |
| 端口冲突 | 修改 `env` 中的 `CODEX_FILE_ID_PROXY_LISTEN`，同步修改 Codex `base_url`，再 `restart` |
| 想临时前台调试 | `scripts/macos-service.sh logs --follow`，或用 `CODEX_PROXY_SERVICE_ENV_FILE=... <状态目录>/run.sh` 前台运行 |

## 验证

在隔离目录中执行端到端验证，不会触碰真实的 `~/Library/LaunchAgents` 与状态目录：

```bash
scripts/verify-macos-service.sh
```

需要 `python3` 提供 mock 上游。本轮 macOS arm64 端到端检查全部通过（`failures=0`，约 20 秒），覆盖：

- 缺少 Key 时安装拒绝启动，`env` 权限为 `0600`，plist `plutil -lint` 通过且不含 Key
- 缺少 Key 时 `disable` 登录自启，`start` 后自动 `enable`
- 启动后 `state = running`、端口可连接、请求被转发到 mock 上游并返回下游状态码
- `kill -9` 后 launchd 自动重建进程（PID 变化、`runs` 增加、端口恢复）
- 日志写入、强制轮转生成 `*.gz` 归档并截断当前文件
- 重装保留 `env`，`stop` 后服务不加载且端口关闭
- `uninstall --purge` 删除状态目录、日志与 plist
