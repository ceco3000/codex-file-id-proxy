# Proposal

## Why

Codex 每轮都会重发完整对话历史，图片以 base64 内联在请求体中。图片数量增加后，请求体迅速膨胀，容易触发 DeepSeek 网关的 50 MiB 上限并导致会话卡死。DeepSeek Files API 允许先上传图片、后续请求只携带 `file_id`，因此需要一个本机代理在不改动 Codex 的前提下完成图片卸载。

## What Changes

- 新增一个仅监听本机的 HTTP 代理，位于 Codex 与 DeepSeek 兼容上游之间。
- 识别 Codex 请求中的内联图片，将图片上传到 DeepSeek Files API，并把对应内容替换为 `file_id` 引用。
- 对上传结果做内容寻址缓存，复用未过期的 `file_id`，并在文件失效时重新上传。
- 启动时及运行期间定时清理过期缓存元数据和临时目录残留，并限制缓存条目总数，避免本地数据无限增长。
- 完整透传工具调用、`reasoning_text`、未知字段和流式 SSE 响应，不裁剪 thinking 相关内容。
- 上传失败或超时时采用整请求内联回退，避免同一请求混用 `file_id` 与 base64。
- 通过配置提供上游地址、凭据引用、图片预算、上传并发和缓存路径；日志不得输出明文密钥或图片内容。
- 首版实现为一个可独立启动的单二进制本机服务，具体语言选型在 `design.md` 中记录。

## Capabilities

### New Capabilities

- `codex-request-rewrite`: 接收并改写 Codex 请求，将内联图片转换成上游可接受的 `file_id` 引用，同时保持请求语义和流式响应不变。
- `deepseek-file-lifecycle`: 管理图片上传、内容寻址缓存、有效期、失效重试、并发限制、自动清理和失败回退。

### Modified Capabilities

无。当前项目没有既有能力规格。

## Impact

- 新增项目代码、测试、配置样例和运行文档；不修改 Codex 本身。
- 依赖 DeepSeek Files API 的文件上传与 `file_id` 引用能力，以及目标上游的请求协议。
- 受影响的运行关注点包括：大请求体的流式处理、base64 解码内存峰值、上传并发、凭据保护、缓存一致性和 SSE 透传。
