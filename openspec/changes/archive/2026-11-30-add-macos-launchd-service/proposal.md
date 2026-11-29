# Proposal

## Why

当前代理只能在终端前台运行：关闭终端或注销后服务即停止，进程异常退出后不会自动恢复，运行输出也只留在终端里，无法事后排查。用户需要把它作为本机常驻服务使用，并在无人值守时保持可用。

## What Changes

- 新增 macOS 安装脚本：构建 release 二进制、安装到用户目录、生成并加载 `LaunchAgent`。
- 服务随用户登录自动加载并启动；进程异常退出后自动重启，干净退出或手动停止后不重启。
- 凭据只从权限 `0600` 的环境文件读取，LaunchAgent 配置和日志中不出现明文 API Key。
- 标准输出与错误输出写入固定日志目录，并提供按大小阈值轮转、按份数保留的清理机制。
- 提供 `start`、`stop`、`restart`、`status`、`logs`、`uninstall` 运维子命令。
- 卸载默认保留缓存与日志，显式 `--purge` 才删除。

## Capabilities

### New Capabilities

- `macos-service`: 在 macOS 上安装、启动、自动拉起、记录日志和卸载本机代理服务。

### Modified Capabilities

无。代理自身的请求改写与文件生命周期行为不变。

## Impact

- 只新增 `scripts/service/` 下的脚本、LaunchAgent 模板和部署文档，不改动 Rust 源码与既有验证结论。
- 安装会写入 `~/Library/LaunchAgents`、`~/Library/Application Support`、`~/Library/Logs` 与 `~/.local/bin`。
- 服务端口仍为 `127.0.0.1:8787`，不新增对外暴露面；`launchctl` 操作限定在当前用户 gui 域。
