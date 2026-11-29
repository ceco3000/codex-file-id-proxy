# 运行与清理

本文记录代理的启动清扫、周期清扫、临时文件安全边界和故障处理。资源预算与请求体限制见 `docs/files-api.md` 和协议文档。

## 入站预算与资源上限

| 配置 | 默认值 | 作用 |
|---|---:|---|
| `MAX_REQUEST_BYTES` | 48 MiB | 单个入站请求体上限，超过时在解析和上传前返回 413 |
| `MAX_IMAGE_BYTES` | 32 MiB | 单张解码图片上限，不得超过图片总预算 |
| `MAX_TOTAL_IMAGE_BYTES` | 32 MiB | 单请求图片总字节上限 |
| `MAX_IMAGES` | 32 | 单请求图片数量上限 |
| `UPLOAD_CONCURRENCY` | 2 | 全局同时上传数上限 |
| `MAX_ERROR_BODY_BYTES` | 1 MiB | 上游错误响应在内存中保留的上限；超过后继续流式转发，不截断响应 |

默认资源回归负载为 `8 × 4 MiB` 图片，单轮峰值 RSS 预算 `256 MiB`。本轮在 macOS arm64 上的实测值为 `62.6 MiB`，8 张图片均以 `file_id` 到达 mock 上游，`upstream_base64=0`。完整命令和输出见 `docs/verification.md`。

调优原则：

- 不要为了让超大入站请求通过而直接提高 `MAX_REQUEST_BYTES`。Codex 发往本机代理的历史仍可能持续增长，应先确认磁盘空间、临时文件清理和上游回退路径。
- `MAX_IMAGE_BYTES` 不能大于 `MAX_TOTAL_IMAGE_BYTES`。多图请求按顺序处理，但仍受全局上传并发限制。
- 只有在 Files API 允许更高并发且资源回归仍低于预算时，才提高 `UPLOAD_CONCURRENCY`。
- 预算和超时都是启动时配置。修改后先运行 `check-config`，再重启代理。

## 启动顺序

`cargo run` 的固定顺序是：

1. 加载并校验配置。
2. 创建缓存目录、数据库并执行迁移。
3. 在绑定监听端口前执行一次 `Retention::sweep_once()`。
4. 启动后台周期清扫任务。
5. 绑定监听地址并开始接受请求。
6. 收到 Ctrl-C 或 SIGTERM 后停止 HTTP 服务，发送关闭信号并等待后台任务结束。

启动清扫完成后才开始接受模型请求，避免旧缓存元数据被新请求命中。启动清扫本身失败时只记录计数类别，不阻止服务启动。

## 周期清扫

后台任务按 `CACHE_SWEEP_INTERVAL_SECS` 周期执行：

- 删除 `expires_at + CACHE_RETENTION_GRACE_SECS < now` 的缓存条目。
- 当条目数超过 `CACHE_MAX_ENTRIES` 时执行 LRU 淘汰。
- 扫描临时目录并删除超过 `TEMP_ORPHAN_MAX_AGE_SECS` 的代理残留文件。

周期使用 `MissedTickBehavior::Skip`。如果进程因休眠或阻塞错过多个周期，不会连续补跑积压 tick。

## 临时文件边界

代理临时文件统一使用前缀 `codex-file-id-proxy-`，当前包括：

- `codex-file-id-proxy-body-`：入站请求体 spool 文件。
- `codex-file-id-proxy-image-`：解码后的图片文件。
- `codex-file-id-proxy-json-`：改写后的 JSON 请求文件。

临时目录由 `TEMP_DIR` 配置，默认值是平台的 `std::env::temp_dir()`。它不保证是代理专用目录：Linux 通常是共享 `/tmp`，macOS 通常是当前用户的 `$TMPDIR`。代理创建的临时文件在 Unix 下是 `0600`，但清扫不校验文件所有者 UID。

清扫只读取该目录的一层，不递归进入子目录，并逐项执行：

1. 文件名必须是合法 UTF-8 且以 `codex-file-id-proxy-` 开头。
2. 必须是普通文件；符号链接、目录、设备文件和其他特殊文件全部跳过。
3. 修改时间必须可读取，且年龄严格大于 `TEMP_ORPHAN_MAX_AGE_SECS`。
4. 单个扫描或删除失败只累计失败计数，不中断其他文件清理。

不要把 `TEMP_DIR` 指向需要递归清理的目录，也不要让其他程序把普通文件放进该目录并复用同一前缀。

建议把 `TEMP_DIR` 显式设置为当前用户的私有目录，例如：

```bash
mkdir -p "$HOME/.cache/codex-file-id-proxy/tmp"
chmod 700 "$HOME/.cache/codex-file-id-proxy/tmp"
TEMP_DIR="$HOME/.cache/codex-file-id-proxy/tmp" codex-file-id-proxy run
```

这能减少同机其他用户创建同前缀文件导致的清理误伤，但代理不会代替用户校验该目录的 UID 或权限。

## 清理配置

| 配置 | 默认值 | 作用 |
|---|---:|---|
| `CACHE_SWEEP_INTERVAL_SECS` | `3600` | 周期清扫间隔，允许 `60..=86400` |
| `CACHE_RETENTION_GRACE_SECS` | `3600` | 过期后物理删除宽限，不延长命中 |
| `CACHE_MAX_ENTRIES` | `10000` | 缓存条目上限 |
| `TEMP_ORPHAN_MAX_AGE_SECS` | `86400` | 临时文件安全时限，允许 `60..=2592000` |

配置项也可以加 `CODEX_FILE_ID_PROXY_` 前缀；同一变量同时存在时无前缀优先。

## 手动操作

```bash
cargo run -- cache stats
cargo run -- cache sweep
cargo run -- cache clear
```

`cache sweep` 输出：

```text
expired_removed=… capacity_removed=… temp_removed=… temp_failed=… cache_failed=…
```

输出不包含缓存路径、临时文件名、`file_id`、图片摘要或凭据。`cache_failed=true` 表示数据库清扫失败；`temp_failed` 大于零表示临时目录扫描或删除存在失败，代理主循环仍应继续运行。

## 故障处理

- `cache_failed=true`：检查 `CACHE_PATH` 所在磁盘空间、目录权限和数据库是否被其他进程长期锁住。不要直接编辑 SQLite 文件。
- `temp_failed>0`：检查 `TEMP_DIR` 是否存在、是否可读、是否有权限删除旧文件，以及扫描期间是否出现权限或 I/O 错误。
- 缓存条目异常增长：检查 `CACHE_MAX_ENTRIES`、`CACHE_SWEEP_INTERVAL_SECS` 和上游是否持续返回无法校验的上传结果。
- 图片反复重新上传：检查 `FILE_TTL_SECS`、`CACHE_REFRESH_MARGIN_SECS`、API Key 是否变化，以及上游端点是否变化。缓存键包含凭据摘要和端点，任一变化都会导致未命中。
- 怀疑残留临时文件：先停止代理，再执行 `cache sweep`；不要手工递归删除整个系统临时目录。

## 日志边界

清扫日志只允许记录组件类别、错误类别和计数，例如 `sweep_component=cache|temp`、`error_kind=sqlite|io`、`failed=N`。不得记录完整路径、文件名、`file_id`、图片摘要、API Key 或请求体。

## 验证

```bash
cargo test --test retention
cargo test --test cli
bash scripts/resource-regression.sh
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
```

实际峰值 RSS、请求体大小、耗时和 release 冒烟结果见 `docs/verification.md`。
