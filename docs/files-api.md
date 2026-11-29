# DeepSeek Files API 上传

代理只把已解码、已计算 SHA-256 的图片临时文件上传到配置的 Files API。上传结果必须通过完整校验后，调用方才能把它写入缓存或用于改写请求。

## 端点与凭据

- 默认端点：`POST https://api.deepseek.com/files`
- 配置项：`FILES_API_URL`
- 默认凭据环境变量：`DEEPSEEK_API_KEY`
- 凭据变量名配置项：`API_KEY_ENV`
- 鉴权方式：`Authorization: Bearer <key>`

API Key 只在进程内以 `secrecy::SecretString` 持有，不写入日志、SQLite 或临时文件。缓存作用域只需要 `api_key_digest()` 产出的 SHA-256 小写摘要。

## 多部分请求

上传使用 `multipart/form-data`，字段固定为：

| 字段 | 值 |
|---|---|
| `file` | 图片临时文件，文件名 `image.png`，媒体类型来自解码结果 |
| `purpose` | `user_data` |
| `expires_after[anchor]` | `created_at` |
| `expires_after[seconds]` | `FILE_TTL_SECS`，默认 `86400` |

请求体和每个图片临时文件都在本机有预算限制。上传客户端拒绝跟随重定向，避免 Bearer 凭据被带到非配置目标。

## 成功响应校验

成功状态必须同时满足以下条件，否则返回 `InvalidResponse`，且不会产生可缓存结果：

- `id` 是非空字符串，并以 `file-api-` 开头。
- `bytes` 是整数，且等于解码后的图片字节数。
- `created_at` 是非负整数。
- `expires_at` 可省略；存在时必须是整数，且大于 `created_at`。
- 响应体读取上限为 64 KiB，避免异常上游响应占用无界内存。

校验通过后返回：

```rust
UploadedFile {
    file_id,
    byte_len,
    created_at,
    expires_at,
}
```

## 错误分类和重试边界

| 错误 | 含义 | 是否重试 |
|---|---|---|
| `Unauthorized` | HTTP 401，凭据无效 | 否 |
| `Status(code)` | 其他最终非成功状态 | 仅可重试状态在预算内重试 |
| `Timeout` | 重试预算耗尽后的请求超时 | 已在发送阶段重试 |
| `Transport` | 连接或传输失败 | 仅连接失败在预算内重试 |
| `InvalidResponse` | 成功状态但响应字段或字节数不合法 | 否 |
| `Closed` | 全局上传信号量关闭 | 否 |

可重试状态码为 `408`、`425`、`429`、`500`、`502`、`503`、`504`。重试次数由 `UPLOAD_RETRIES` 控制，默认 `1`；固定退避由 `UPLOAD_RETRY_BACKOFF_MS` 控制，默认 `250` 毫秒。401、非法成功响应和普通 4xx 不重试。

## 并发和超时

- 全局同时在途上传数由 `UPLOAD_CONCURRENCY` 限制，默认 `2`；信号量在重试期间保持占用。
- 建连超时由 `CONNECT_TIMEOUT_SECS` 控制。
- 单次上传总超时由 `UPLOAD_TIMEOUT_SECS` 控制。
- 上传失败不会影响代理继续服务；请求编排层必须整请求回退为原始内联请求，且不得写入缓存。

## 验证

```bash
cargo test --test files_api
cargo test --test files_api concurrent_uploads_are_limited_to_configured_concurrency -v
```

测试覆盖请求方法、路径、Bearer 头、多部分字段、成功响应、缺失 ID、字节数不符、非法 JSON、401 不重试、瞬时状态重试和全局并发上限。
