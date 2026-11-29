# 验证记录

本记录汇总 2026-11-30 在 macOS arm64 上实际执行的验证。环境为 `rustc 1.96.0`、`cargo 1.96.0`、`macOS 26.6.2`。所有命令均在仓库根目录执行，退出码均为 `0`，除非另有说明。

## 构建环境

本机 Xcode 许可证未接受，因此使用 Command Line Tools 显式构建。以下变量用于复现：

```bash
export DEVELOPER_DIR=/Library/Developer/CommandLineTools
export SDKROOT=/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk
export CC=/Library/Developer/CommandLineTools/usr/bin/clang
export CXX=/Library/Developer/CommandLineTools/usr/bin/clang++
export RUSTFLAGS='-C linker=/Library/Developer/CommandLineTools/usr/bin/clang -C link-arg=-isysroot -C link-arg=/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk'
```

## 格式、静态分析与测试

| 时间（Asia/Shanghai） | 命令 | 退出码 | 结果与证据 |
|---|---|---:|---|
| 2026-11-30 01:16 | `cargo fmt --all --check` | 0 | 无格式差异 |
| 2026-11-30 01:16 | `cargo check --all-targets --all-features` | 0 | `Finished dev profile`，所有目标和特性均可编译 |
| 2026-11-30 01:17 | `cargo clippy --all-targets --all-features -- -D warnings` | 0 | `Finished dev profile`，无警告被忽略 |
| 2026-11-30 01:17 | `cargo test --test cache --test retention` | 0 | 缓存 19 项、保留策略 2 项全部通过 |
| 2026-11-30 01:17 | `cargo test --all-features` | 0 | 全量 77 项通过、0 失败、1 项忽略；被忽略项为由脚本驱动的资源回归测试 |
| 2026-11-30 00:54 | `cargo test --test end_to_end two_rounds_replay_file_ids_and_preserve_thinking_tools_sse -- --exact` | 0 | `1 passed`；两轮重放均返回 SSE，上传只发生一次 |

全量测试覆盖配置、HTTP 透传、SSE、客户端断开、协议改写、预算、临时文件、Files API、SQLite 权限/作用域/单飞/过期/LRU、安全日志、回退和失效重试。关键端到端断言：

- 两轮发往上游的请求都只包含 `file_id`，不含 `data:image`。
- 第二轮不再调用 Files API，两轮均复用同一个 `file_id`。
- 发往上游的改写请求体小于原始内联请求的 10%。
- `function_call`、`function_call_output`、`reasoning_text` 和未知顶层字段保持等价，SSE 原样返回。

说明：Codex 自己发送到本机代理的历史仍可能包含 base64；代理保证的是发往 DeepSeek 的请求已改为 `file_id`，不会改写 Codex 本机保存的会话历史。

## 依赖安全

| 时间 | 命令 | 退出码 | 结果 |
|---|---|---:|---|
| 2026-11-30 01:18 | `cargo audit` | 0 | 更新 RustSec 数据库，加载 1589 条通告，扫描 228 个 crate 依赖，未发现漏洞 |

依赖升级已使用 `rusqlite 0.43`、`tokio-rusqlite 0.10`、`libsqlite3-sys 0.40.0`，消除了此前的 `RUSTSEC-2026-0459`。

## 资源回归

执行：

```bash
bash scripts/resource-regression.sh
```

实际输出：

```text
request_bytes=44739894
images=8
image_bytes_per_image=4194304
elapsed_ms=3378
upstream_base64=0
upstream_file_ids=8
status=200 OK
peak_rss_mib=62.6
peak_rss_budget_mib=256
```

另外执行 `cargo test --test resource_regression -- --ignored --nocapture`，结果 `1 passed`，退出码 `0`。峰值 RSS 为 `62.6 MiB`，低于 `256 MiB` 预算；8 张图片全部由 `file_id` 到达 mock 上游。

## Release 构建与发布冒烟

| 项目 | 结果 |
|---|---|
| 构建命令 | `cargo build --release --locked` |
| 构建结果 | `Finished release profile in 43.10s`，退出码 `0` |
| 二进制 | `target/release/codex-file-id-proxy` |
| 架构 | Mach-O 64-bit executable arm64 |
| 大小 | `6,556,896 bytes`（6.3 MB） |
| SHA-256 | `86582fd7599e3e248d7a5552e14a4cfb226ba1f4b2443b1f954f82bd8a3087d2` |

在干净临时目录复制 release 二进制后执行以下发布冒烟：

1. 在 `mktemp -d` 创建的干净目录中只复制 release 二进制和预构建 mock，把运行时目录设为 `0700`，不依赖项目目录、Cargo 或 Rust 工具链。`./codex-file-id-proxy check-config` 成功，输出只包含脱敏配置。
2. 启动代理并绑定 `127.0.0.1:18788`；`lsof -nP -a -p "$proxy_pid" -iTCP -sTCP:LISTEN` 只显示 `TCP 127.0.0.1:18788 (LISTEN)`，没有 `0.0.0.0` 或外部地址。
3. 通过 mock 上游发送纯文本 `/v1/responses` 请求，返回 `200` 和 `{"ok":true,"base64":0,"file_ids":0}`。
4. 代理日志只包含启动清扫计数、请求 ID、状态码、图片计数、上传/缓存计数和耗时；没有 API Key、base64 或完整请求体。
5. 停止代理后执行 `cache stats`、`cache clear`、`cache sweep`，分别输出 `entries=0 expiring_soon=0 bytes=0`、`entries_removed=0` 和全零清扫计数。
6. 停止后检查固定前缀临时文件，数量为 `0`；复制后的二进制 SHA-256 与构建产物一致。

冒烟输出的关键结果：

```text
bind=127.0.0.1:18788
smoke_status=200
smoke_body={"ok":true,"base64":0,"file_ids":0}
cache_stats=entries=0 expiring_soon=0 bytes=0
cache_clear=entries_removed=0
cache_sweep=expired_removed=0 capacity_removed=0 temp_removed=0 temp_failed=0 cache_failed=false
temp_files=0
sha_match=yes
```

## OpenSpec

| 命令 | 退出码 | 结果 |
|---|---:|---|
| `openspec validate add-codex-file-id-proxy --strict` | 0 | `Change 'add-codex-file-id-proxy' is valid` |

## 结论

格式、静态分析、全量测试、依赖审计、资源回归、release 构建和干净目录冒烟均有实际执行证据。未发现未处置的构建或测试失败。已知残余风险见 `SECURITY.md` 和 `docs/superpowers/reviews/2026-11-30-security-review.md`。
