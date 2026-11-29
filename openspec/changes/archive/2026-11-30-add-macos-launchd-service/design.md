# Design

## 服务形态：用户级 LaunchAgent，而非 LaunchDaemon

代理服务于当前用户的 Codex 会话，需要读取该用户家目录下的缓存、临时目录和 API Key 环境文件。`LaunchAgent` 在用户登录会话内运行，天然满足权限边界，也不需要 root 安装。

| 方案 | 结论 | 原因 |
|---|---|---|
| `LaunchAgent`（用户域） | 采用 | 无 root、随登录启动、可访问用户目录与 `gui/$UID` 域 |
| `LaunchDaemon`（系统域） | 不采用 | 需 root，运行身份与用户数据目录不一致，扩大权限面 |
| `launchctl setenv` 注入凭据 | 不采用 | 对全用户会话可见，无法持久且泄露面更大 |

开机（未登录）阶段不启动服务，属于预期行为：没有登录会话时也没有 Codex 客户端需要代理。

## 进程模型：包装脚本 + 环境文件

LaunchAgent 直接 `exec` 一个 `run` 包装脚本，由脚本完成三件事：

1. 以 `set -a; . "$ENV_FILE"; set +a` 载入 `0600` 环境文件。
2. 为未显式配置的 `CODEX_FILE_ID_PROXY_CACHE_PATH`、`CODEX_FILE_ID_PROXY_TEMP_DIR` 和 `RUST_LOG` 填入服务专用默认值。
3. `exec` release 二进制并执行 `run` 子命令。

这样 plist 与 `launchctl print` 输出都不包含明文密钥；密钥只存在于用户私有环境文件（`0600`）和进程环境。

## 自动重启语义

- `RunAtLoad = true`：加载即启动。
- `KeepAlive = { SuccessfulExit = false }`：异常退出（panic、被信号杀死、非零退出码）后由 launchd 重建进程；用户 `stop` 触发的优雅退出（退出码 0）不会被误拉起。
- `ThrottleInterval = 10`：崩溃循环至少间隔 10 秒，避免配置错误时打满 CPU、刷爆日志。
- `ExitTimeOut = 60`：`stop` 时先发 SIGTERM，代理已有优雅关闭逻辑；超过 60 秒仍未退出才 SIGKILL。

不使用 `KeepAlive = true`，因为它会让“手动停止”也被立刻拉起，失去可运维性。

## 日志与轮转

- `StandardOutPath` 与 `StandardErrorPath` 分别写入 `~/Library/Logs/codex-file-id-proxy/proxy.out.log` 与 `proxy.err.log`。
- 代理自身使用 `tracing` 写 stderr，级别由 `RUST_LOG` 控制，默认 `codex_file_id_proxy=info`；日志字段已做脱敏，不输出 Key、base64 或请求体。
- launchd 不做日志轮转，因此提供 `rotate-logs.sh`：文件超过阈值时复制为带时间戳的归档、`gzip` 压缩、原地 `truncate -s 0` 截断，并只保留最近 N 份。截断依赖 launchd 以追加方式打开标准输出；若未来行为变化，`status` 输出的文件大小会立即暴露异常。
- 轮转由独立 `LaunchAgent` 每日 03:30 触发，并在服务启动前由安装脚本执行一次，避免长期运行后日志无界增长。

## 路径与权限

| 内容 | 路径 | 权限 |
|---|---|---|
| 状态根目录 | `~/Library/Application Support/codex-file-id-proxy` | `0700` |
| 二进制 | `.../codex-file-id-proxy/bin/codex-file-id-proxy` | `0755` |
| 包装脚本 | `.../codex-file-id-proxy/run.sh` | `0755` |
| 环境文件 | `.../codex-file-id-proxy/env` | `0600` |
| 缓存 | `.../codex-file-id-proxy/cache/cache.sqlite` | 父目录 `0700`（代理自身要求） |
| 临时目录 | `.../codex-file-id-proxy/tmp` | `0700` |
| 日志 | `~/Library/Logs/codex-file-id-proxy/` | 目录 `0700`，文件 `0600` |
| LaunchAgent | `~/Library/LaunchAgents/local.codex-file-id-proxy.plist` | `0644`（不含密钥） |

把二进制放在状态目录内，包装脚本只依赖自身所在目录，不依赖 launchd 传入的 `HOME`，也让卸载可以整体回滚。安装使用 `install -m` 与临时文件 `mv`，避免半写入的二进制被 launchd 加载。安装脚本不覆盖已存在的 `env` 文件，避免升级时丢失用户凭据。

plist 由安装脚本直接生成（不做模板替换），生成后立即用 `plutil -lint` 校验。为支持隔离验证，`CODEX_PROXY_SERVICE_LABEL`、`CODEX_PROXY_SERVICE_STATE_DIR`、`CODEX_PROXY_SERVICE_LOG_DIR`、`CODEX_PROXY_SERVICE_AGENTS_DIR` 可覆盖默认值。

## 健康检查

代理会把未知路径转发到上游，因此不新增 `/health` 路由，避免遮蔽真实上游路径。安装后的就绪判定使用 `nc -z 127.0.0.1 <port>`，证明监听已建立；`status` 另外输出 `launchctl print` 的 `state` 与 `pid`。

## 测试与验证

- `sh -n` 校验全部脚本语法；`plutil -lint` 校验渲染后的 plist。
- 在隔离的 `HOME` 下以测试标签安装、加载、请求、停止、卸载，确认不污染真实用户配置。
- 请求一次 `/v1/models`，上游返回 401 说明代理链路已通（测试使用占位 Key）。
- 确认日志文件有内容、轮转脚本能产出归档并截断、`uninstall` 清理 plist 与进程。
