# Tasks

- [x] 1. 编写 `scripts/service/run.sh` 包装脚本（加载环境文件、填默认值、exec 二进制）
- [x] 2. 编写 `scripts/service/rotate-logs.sh`（阈值轮转、gzip 归档、保留份数）
- [x] 3. 由 `macos-service.sh` 直接生成 LaunchAgent 与日志轮转 plist（免模板替换）
- [x] 4. 编写 `scripts/macos-service.sh`（install/start/stop/restart/status/logs/rotate/cli/uninstall）
- [x] 5. 编写 `docs/macos-service.md` 并从 README 链接
- [x] 6. 编写并在隔离目录运行 `scripts/verify-macos-service.sh`（24 项检查通过）
- [x] 7. 回归：`cargo fmt --check`、`cargo clippy -D warnings`、`cargo test`

执行状态: 已完成并验证。
