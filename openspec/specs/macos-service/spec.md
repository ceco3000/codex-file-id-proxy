# macos-service Specification

## Purpose
让本机代理以 macOS 用户级服务运行：登录后自动启动、异常退出自动恢复、运行日志可追溯且有界、凭据不落盘到共享配置。

## Requirements

### Requirement: 安装为当前用户的服务

安装脚本 MUST 构建 release 二进制、将其安装到用户目录，并生成与加载当前用户 `gui` 域的 `LaunchAgent`；MUST NOT 要求 root 权限。

#### Scenario: 首次安装

- **WHEN** 用户在存在 `DEEPSEEK_API_KEY` 环境文件的前提下执行安装
- **THEN** 二进制被安装到 `~/.local/bin/codex-file-id-proxy`，plist 被写入 `~/Library/LaunchAgents`，服务被加载并开始监听配置的回环地址

#### Scenario: 重复安装

- **WHEN** 用户再次执行安装且环境文件已存在
- **THEN** 脚本更新二进制与 plist，保留原环境文件内容，并重启服务使新版本生效

### Requirement: 登录自动启动

服务 MUST 在用户登录时由 launchd 自动加载并运行，无需手动执行命令。

#### Scenario: 重新登录

- **WHEN** 用户注销后重新登录
- **THEN** 代理在无人工干预的情况下恢复监听，`status` 显示服务处于运行状态

### Requirement: 异常退出自动重启

服务 MUST 在进程异常退出后由 launchd 自动重启，并 MUST NOT 在用户主动停止后重启。

#### Scenario: 进程崩溃

- **WHEN** 代理进程以非零状态退出或被信号终止
- **THEN** launchd 在节流间隔之后重新启动代理，日志中可见新的启动记录

#### Scenario: 用户主动停止

- **WHEN** 用户执行 `stop`
- **THEN** 服务被卸载且保持停止，不会被自动拉起

### Requirement: 凭据不出现在共享配置与日志中

API Key MUST 只从权限 `0600` 的用户私有环境文件读取；plist、日志和 `status` 输出 MUST NOT 包含明文 Key。

#### Scenario: 检查 plist

- **WHEN** 安装完成后读取生成的 plist
- **THEN** 其中只包含二进制路径、包装脚本路径、日志路径与运行参数，不含 API Key

### Requirement: 运行日志可追溯且有界

服务的标准输出与错误输出 MUST 写入固定日志目录；日志 MUST 按大小轮转并限制保留份数，避免无限增长。

#### Scenario: 日志超过阈值

- **WHEN** 日志文件超过配置的单文件上限
- **THEN** 生成压缩归档、截断当前文件，并删除超出保留份数的旧归档

### Requirement: 可运维与可回滚

脚本 MUST 提供 `start`、`stop`、`restart`、`status`、`logs` 和 `uninstall` 子命令；卸载默认保留用户数据，`--purge` 才删除缓存、临时文件与日志。

#### Scenario: 卸载

- **WHEN** 用户执行 `uninstall`
- **THEN** 服务被停止并移除 plist 与二进制，缓存、环境文件与日志保留

#### Scenario: 彻底清理

- **WHEN** 用户执行 `uninstall --purge`
- **THEN** 除上述内容外，缓存、环境文件、临时目录与日志一并删除
