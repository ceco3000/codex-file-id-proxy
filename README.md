# codex-file-id-proxy

一个仅监听本机的 DeepSeek Files API 图片卸载代理。它接收 Codex 发往 DeepSeek 的请求，把对话历史中的内联 base64 图片上传为 `file_id`，后续轮次只重放文件标识，避免完整图片字节反复进入请求体并触发上游 413。

当前实现包含配置模型、本机 HTTP 入口、流式透传、DeepSeek Files API 上传、内容寻址的 `file_id` 元数据缓存、整请求回退、失效重试、安全清理和发布验证。`cargo run -- run` 会加载并校验配置，在 `127.0.0.1:8787` 启动代理；`cargo run -- check-config` 或兼容入口 `cargo run -- --check-config` 只做脱敏配置检查后退出。

## 为什么使用 Rust

- 没有垃圾回收器，大请求体处理时的内存峰值和尾延迟更可预测。
- `bytes::Bytes`、临时文件和流式上传可以明确控制复制次数。
- 编译器能对纯数据转换做跨函数优化，便于把图片识别和请求改写保持为可测试的借用式转换。
- 单二进制发布，部署时不依赖运行时或额外服务。

## 设计边界

纯数据转换优先使用不可变借用、迭代器、`Option`/`Result` 组合子，减少中间集合和可变状态。文件读写、网络上传、取消传播和缓存生命周期属于显式 I/O 状态，使用 Tokio 异步状态机表达，不把副作用藏进递归或高阶抽象。

函数式风格只是降低错误和内存开销的手段；最终性能以资源回归测试和剖析结果为准，不能把代码风格本身当作优化保证。

## 默认资源预算

| 配置 | 默认值 | 用途 |
|---|---:|---|
| `MAX_REQUEST_BYTES` | 48 MiB | 单个入站请求体上限 |
| `MAX_IMAGE_BYTES` | 32 MiB | 单张图片上限 |
| `MAX_TOTAL_IMAGE_BYTES` | 32 MiB | 单请求图片总字节上限 |
| `MAX_IMAGES` | 32 | 单请求图片数量上限 |
| `UPLOAD_CONCURRENCY` | 2 | 全局同时上传数上限 |
| `MAX_ERROR_BODY_BYTES` | 1 MiB | 上游错误体最多读取量 |
| `CACHE_REFRESH_MARGIN_SECS` | 300 | 失效前停止命中并准备重新上传的余量 |
| `CACHE_SWEEP_INTERVAL_SECS` | 3600 | 后台缓存和临时文件清扫间隔 |
| `CACHE_RETENTION_GRACE_SECS` | 3600 | 过期后物理删除宽限，不延长缓存命中 |
| `CACHE_MAX_ENTRIES` | 10000 | SQLite 元数据条目上限 |
| `TEMP_ORPHAN_MAX_AGE_SECS` | 86400 | 代理临时文件残留清理安全时限 |

资源回归目标为 `8 × 4 MiB` 图片、单轮请求下峰值 RSS 不超过 256 MiB。上传并发默认保持 2，只有在 Files API 允许更高并发且资源测试通过时才提高。

## 关键依赖

| 依赖 | 用途 |
|---|---|
| `axum` / `hyper` | 本机 HTTP 服务、请求体读取和流式响应 |
| `reqwest`（rustls） | 上游转发与 Files API 上传，不依赖系统 OpenSSL |
| `tokio` | 异步运行时、网络、文件、信号和取消 |
| `serde_json` | 保留原始 JSON 字段和顺序的请求改写 |
| `base64` / `sha2` | 图片解码与内容寻址摘要 |
| `rusqlite` / `tokio-rusqlite` | 最小 SQLite 元数据缓存 |
| `tempfile` | 大图片和改写请求的安全临时文件 |
| `tracing` / `tracing-subscriber` | 结构化、可脱敏的运行日志 |
| `secrecy` | 降低凭据被意外格式化输出的风险 |
| `thiserror` | 不携带敏感上下文的稳定错误分类 |
| `clap` / `uuid` / `url` / `bytes` | CLI、请求 ID、配置 URL 与低拷贝字节缓冲 |

## 前置条件

- macOS arm64 开发环境，Rust 1.96 或兼容的 stable 工具链。
- 运行完整代理前需要 `DEEPSEEK_API_KEY` 环境变量；API Key 只从环境读取，不写入仓库、缓存或日志。
- 缓存默认位于 `$HOME/.cache/codex-file-id-proxy/cache.sqlite`，只保存摘要和 `file_id` 等元数据，不保存图片字节或明文凭据。
- 缓存直接父目录必须是 `0700`。首次运行时若不存在会创建；若已存在但不是 `0700`，代理会拒绝启动而不会修改现有权限。

## 安装

从源码构建发布二进制，并安装到当前用户的 `PATH` 目录。以下命令在仓库根目录执行：

```bash
cargo build --release --locked
shasum -a 256 target/release/codex-file-id-proxy
install -d "$HOME/.local/bin"
install -m 755 target/release/codex-file-id-proxy "$HOME/.local/bin/"
```

确认 `~/.local/bin` 在 `PATH` 中：

```bash
command -v codex-file-id-proxy
```

如果命令不存在，可把 `export PATH="$HOME/.local/bin:$PATH"` 加入 shell 配置，或直接使用 `$HOME/.local/bin/codex-file-id-proxy`。发布二进制不依赖 Cargo 或 Rust 工具链运行。

## 配置与启动

配置项均可直接使用原名，或加上 `CODEX_FILE_ID_PROXY_` 前缀；同时存在时无前缀变量优先。空字符串视为非法配置。代理只读取进程环境，不自动加载 `.env` 文件。常用示例：

```bash
export DEEPSEEK_API_KEY='...'
export LISTEN='127.0.0.1:9000'
export MAX_IMAGES='8'
codex-file-id-proxy check-config
codex-file-id-proxy run
```

`check-config` 只输出脱敏配置并退出，不要求 API Key。服务只允许绑定回环地址。上游和 Files API 默认分别为 `https://api.deepseek.com` 与 `https://api.deepseek.com/files`。使用源码运行时，把命令分别换成 `cargo run -- check-config` 和 `cargo run -- run`。

## macOS 服务（可选）

需要常驻运行时，可安装为当前用户的 `LaunchAgent`：登录自动启动、异常退出自动重启、日志写入 `~/Library/Logs/codex-file-id-proxy/`。

```bash
scripts/macos-service.sh install            # 构建并安装
scripts/macos-service.sh start              # 首次需先在 env 文件填入 Key
scripts/macos-service.sh status
scripts/macos-service.sh logs --follow
scripts/macos-service.sh uninstall          # --purge 同时删除数据
```

首次安装会生成 `~/Library/Application Support/codex-file-id-proxy/env`（`0600`）并停止，填入 `DEEPSEEK_API_KEY` 后再 `start`。完整路径、启动语义、日志轮转和排障见 `docs/macos-service.md`。

## 接入 Codex

先启动代理，再把 Codex 的 DeepSeek provider 指向本机代理。以下示例保留现有 provider 名称，只替换 `base_url`：

```toml
model_provider = "deepseek"

[model_providers.deepseek]
name = "DeepSeek via codex-file-id-proxy"
base_url = "http://127.0.0.1:8787"
env_key = "DEEPSEEK_API_KEY"
requires_openai_auth = false
```

启动顺序：

```bash
export DEEPSEEK_API_KEY='...'
codex-file-id-proxy run
codex
```

如果使用 `cargo run`，把第二行换成 `cargo run -- run`。Codex 仍会把当前上下文发到本机代理；代理负责把其中可识别的 `input_image` base64 上传为 `file_id`，再以较小请求体转发到 DeepSeek。首轮会先上传图片，后续轮次命中缓存并只重放文件标识；thinking 模式的 `reasoning_text`、工具调用和未知字段保持原样。

## 验证

先确认代理在运行且只监听本机：

```bash
lsof -nP -a -p <proxy-pid> -iTCP -sTCP:LISTEN
```

预期只看到 `127.0.0.1:8787` 或你配置的其他回环端口。

再从 Codex 发送一个纯文本请求，确认代理日志出现 `status=200`。如果请求包含图片，日志应显示图片计数和上传/缓存命中计数；`fallback=true` 表示本次已安全回退为原始内联请求。缓存状态可单独检查：

```bash
codex-file-id-proxy cache stats
```

本机发布冒烟、两轮 `file_id` 重放、thinking/工具调用、资源回归和依赖审计的完整命令与输出见 `docs/verification.md`。

## 回滚

回滚到直连时，停止代理，把 Codex provider 的 `base_url` 改回 `https://api.deepseek.com`，再按需执行：

```bash
codex-file-id-proxy cache clear
```

`cache clear` 只删除本机 `file_id` 元数据，不删除 DeepSeek 上游文件。

## 故障排查

| 现象 | 处理 |
|---|---|
| 启动提示 `未配置 API Key` | 导出 `DEEPSEEK_API_KEY`，或把 `API_KEY_ENV` 指向实际保存凭据的变量名。空值视为未配置。 |
| 启动提示 `address already in use` | 换一个 `LISTEN` 回环端口，并同步修改 Codex `base_url`；确认没有第二个代理实例。 |
| 启动提示缓存目录必须是 `0700` | 先确认目录归属，再手动 `chmod 700` 直接父目录；代理不会自动修改已有权限。 |
| 本机返回 413 或 `request_too_large` | 入站请求体或图片预算已超限。先减少图片、压缩图片或开启新会话；不要只提高 `MAX_REQUEST_BYTES` 把问题推给上游。 |
| 返回 502 | 上游连接、DNS 或 TLS 失败。检查网络、`UPSTREAM_BASE` 和代理日志中的错误类别。 |
| 返回 504 | 上游响应超过 `MODEL_TIMEOUT_SECS`。检查 DeepSeek 状态和网络延迟，必要时谨慎调高超时。 |
| 上游返回 401 | API Key 无效或无 Files API 权限。轮换凭据后重启代理；缓存作用域会随凭据变化。 |
| 日志出现 `fallback=true` | 至少一张图片上传失败，代理已整请求回退为原始内联请求。检查 Files API 状态、预算和日志错误类别。 |
| 图片没有变成 `file_id` | 只支持文档中的 Responses `input_image` data URI 结构。确认图片结构、媒体类型和 data URI 前缀符合 `docs/protocol.md`。 |
| 需要更详细日志 | 用 `RUST_LOG=codex_file_id_proxy=debug codex-file-id-proxy run` 临时提高日志级别；日志仍不输出 Key、base64 或完整请求体。 |

## 缓存与清理

缓存默认位于 `$HOME/.cache/codex-file-id-proxy/cache.sqlite`，目录权限 `0700`，数据库文件权限 `0600`。只保存图片摘要、作用域、媒体类型、字节数、`file_id`、有效期和最近使用时间，不保存图片字节或明文凭据。

```bash
cargo run -- cache stats
cargo run -- cache clear
cargo run -- cache sweep
```

`cache stats` 输出 `entries=… expiring_soon=… bytes=…`；`cache clear` 输出 `entries_removed=…`；`cache sweep` 输出过期删除、容量淘汰和临时文件清理计数。缓存命令不需要 API Key。

缓存命中使用刷新余量，过期宽限期只延迟物理删除，不延长命中。容量淘汰按最近最少使用顺序执行。启动时先清扫后监听，运行期间按 `CACHE_SWEEP_INTERVAL_SECS` 周期清扫。完整字段、权限拒绝行为和回滚方式见 `docs/cache.md`，临时文件、资源预算与故障处理见 `docs/operations.md`。

## 安全边界

- 监听地址必须是通过配置校验的回环地址，默认 `127.0.0.1:8787`，不向局域网或公网暴露。
- 代理没有本机认证和限流；任何能访问回环端口的本机进程都可以使用代理凭据。不要在不可信的多用户主机运行。
- 代理默认拒绝上游重定向（Reqwest `Policy::none()`），不会把 `Authorization` 等请求头带到新的目标地址；上游返回的 `3xx` 会原样交给客户端。
- 转发时移除 `Host`、`Content-Length`、`Connection`、`Keep-Alive`、`Transfer-Encoding` 等逐跳头和 `Connection` 中声明的扩展逐跳字段，其余端到端请求头保持不变。
- 响应使用上游字节流直接转发，不做完整响应缓冲，适合 SSE 和长连接；客户端断开时响应流随 future 一并释放。
- 缓存目录和临时文件的具体权限、TOCTOU 残余风险、临时目录 UID 边界和完整威胁模型见 `SECURITY.md`。

## 当前状态

- 已完成：Git 基线、Rust 工程、配置模型与脱敏摘要。
- 已完成：本机回环监听、方法与路径/查询透传、流式请求和响应、上游连接/超时错误映射、重定向拒绝。
- 已完成：Responses 图片解析、`file_id` 替换、thinking 字段透传、有界请求体与临时文件、Files API 上传、SQLite 元数据缓存、单飞、TTL/刷新余量、LRU 与启动/周期清理。
- 已完成：整请求回退、失效重试、日志与错误脱敏、安全审查、端到端测试、资源回归和 release 冒烟验证。
- 已完成：macOS 用户级 LaunchAgent、登录自启、异常重启、日志轮转与文件权限加固。
- 已完成：用户交付验收与 OpenSpec 归档。

完整验证记录见 `docs/verification.md`。
