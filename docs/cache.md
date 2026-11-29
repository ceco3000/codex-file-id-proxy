# file_id 元数据缓存

缓存把图片内容和 DeepSeek 返回的 `file_id` 绑定起来。后续请求遇到相同图片、协议、上游端点和凭据作用域时，只重放 `file_id`，不再重复上传图片字节。

## 存储位置与权限

- 默认数据库：`$HOME/.cache/codex-file-id-proxy/cache.sqlite`
- 配置项：`CACHE_PATH`
- 直接父目录权限：严格 `0700`
- 数据库文件权限：`0600`
- 当前迁移版本：`PRAGMA user_version = 1`

缓存只保存摘要和文件元数据，不保存图片字节、base64、完整请求体或明文 API Key。凭据作用域是 API Key 的 SHA-256 摘要，不是原始凭据。

启动时如果缓存直接父目录不存在，会以 `0700` 创建；如果已经存在但不是目录或权限不是 `0700`，代理会拒绝启动，不会自动修改现有目录权限。需要继续使用时，由用户确认目录归属后手动改为 `0700`。

缓存路径和直接父目录都拒绝符号链接。检查使用 `symlink_metadata`，但检查和后续打开不是单个原子操作，因此仍存在本地 TOCTOU 残余窗口；直接父目录的 `0700` 要求把可利用面限制到目录所有者或高权限本地攻击者。

当前未启用 WAL。SQLite 默认回滚日志是数据库旁的临时文件，位于同一个 `0700` 目录；数据库和日志文件权限由该目录及 `0600` 数据库文件共同保护。不要把缓存目录放到共享目录、网络文件系统或多个代理实例共用的位置。

## `files` 表

| 字段 | 含义 |
|---|---|
| `content_sha256` | 原始图片解码后字节的 SHA-256 |
| `protocol` | 协议版本，当前为 `openai-responses-v1` |
| `endpoint` | 上游 Responses 端点作用域 |
| `credential_scope` | API Key 的 SHA-256 作用域 |
| `media_type` | 图片媒体类型 |
| `byte_len` | 图片字节数 |
| `file_id` | DeepSeek Files API 返回的文件标识 |
| `created_at` | 上传创建时间，Unix 秒 |
| `expires_at` | 文件失效时间，Unix 秒；可为空 |
| `last_used_at` | 最近一次有效命中的时间，仅用于本机 LRU |

主键是 `(content_sha256, protocol, endpoint, credential_scope)`。图片相同但凭据、端点或协议不同，不会错误命中。

## 命中、刷新与过期

缓存命中的严格条件是：

```sql
expires_at IS NULL OR expires_at - now > refresh_margin
```

其中 `refresh_margin` 来自 `CACHE_REFRESH_MARGIN_SECS`，默认 `300` 秒。条目进入刷新余量后不再作为有效命中返回，代理应重新上传。`CACHE_RETENTION_GRACE_SECS` 只延迟物理删除，绝不延长缓存命中有效期，也不会让临近过期的 `file_id` 被重新使用。

有效命中会在同一事务中更新 `last_used_at`；未命中或过期记录不会被触碰。

## 并发与容量

- 同一缓存键的并发请求会合并为一次上传：一个请求执行上传，其余请求等待并复用结果。
- 上传失败时，等待方会被唤醒并可以重新尝试。
- 上传返回的字节数与本地解码字节数不一致时，不写入缓存。
- 容量超过 `CACHE_MAX_ENTRIES` 时，按 `last_used_at ASC, created_at ASC, content_sha256 ASC` 淘汰最近最少使用的条目。

## 保留策略配置

| 配置 | 默认值 | 作用 |
|---|---:|---|
| `CACHE_REFRESH_MARGIN_SECS` | `300` | 失效前多久停止命中并准备重新上传 |
| `CACHE_SWEEP_INTERVAL_SECS` | `3600` | 后台周期清扫间隔，允许 `60..=86400` |
| `CACHE_RETENTION_GRACE_SECS` | `3600` | 过期后延迟物理删除的安全宽限，不延长命中 |
| `CACHE_MAX_ENTRIES` | `10000` | 最大元数据条目数 |
| `TEMP_ORPHAN_MAX_AGE_SECS` | `86400` | 超过该时间的代理临时文件才允许清理 |

## 命令

缓存命令不需要 `DEEPSEEK_API_KEY`，只需要能读取配置并打开数据库。

```bash
cargo run -- cache stats
cargo run -- cache clear
cargo run -- cache sweep
```

输出固定为聚合字段，不包含路径、文件名、`file_id` 或图片摘要：

```text
entries=0 expiring_soon=0 bytes=0
entries_removed=0
expired_removed=0 capacity_removed=0 temp_removed=0 temp_failed=0 cache_failed=false
```

- `stats`：条目数、已进入刷新余量的条目数、总图片字节数。
- `clear`：删除全部缓存元数据，返回删除行数。
- `sweep`：立即执行过期删除、容量淘汰和临时文件清理，返回各类计数。

## 回滚与重新上传

要回滚缓存绑定，先停止代理，再执行：

```bash
cargo run -- cache clear
```

这会删除本机 `file_id` 元数据。下一次成功路径会重新上传仍在对话历史中的图片并建立新绑定；已经在上游过期的 `file_id` 不能通过本地缓存恢复，必须重新上传。

如果怀疑数据库损坏，可在代理停止后移走数据库文件再启动，代理会创建空缓存。不要把数据库路径指向共享目录，也不要把缓存文件纳入 Git。

权限错误通常表现为启动失败并返回 `cache directory must be an owner-only directory with mode 0700` 或 `cache path must not traverse symbolic links`。代理没有内置 `chmod` 或迁移命令，避免在未确认目录归属时静默放宽或收紧权限。

## 验证

```bash
cargo test --test cache
cargo test --test retention
cargo test --test cli
```

测试覆盖权限、字段脱敏、作用域隔离、刷新余量、LRU、批删、单飞、失败重试、清理后重新上传，以及临时文件前缀和符号链接跳过。
