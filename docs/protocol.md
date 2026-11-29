# Responses 图片改写协议

## 首版范围

代理只识别 OpenAI Responses 风格的 `input_image` 内容块。每个图片块必须同时满足：

- `type` 等于 `input_image`；
- 没有现成的 `file_id`；
- `image_url` 是 `data:image/*;base64,...` 字符串，或形如 `{ "url": "data:image/*;base64,..." }` 的对象。

普通 HTTP(S) 图片 URL、已有 `file_id` 的块和其他内容类型不会被改写。

## 改写示例

改写前：

```json
{
  "type": "input_image",
  "image_url": "data:image/png;base64,iVBORw0KGgo..."
}
```

改写后：

```json
{
  "type": "input_image",
  "file_id": "file-api-..."
}
```

对象形式的 `image_url.url` 使用相同规则。图片块上的 `detail`、扩展字段和相邻文本块保持不变。

## 无损保留规则

- 只删除每个图片块的 `image_url`，其他 JSON 节点不重建、不白名单过滤。
- `function_call`、`function_call_output`、`reasoning_text`、未知顶层字段和未知嵌套字段原样保留。
- 多张图片按原顺序处理，JSON Pointer 使用 `~0` 和 `~1` 转义；每个图片块保持原消息和内容块位置。
- thinking 模式回放的 `reasoning_text` 不得裁剪、改名或重新排序。

## 预算与回退

扫描阶段只读取请求树，先验证图片数量、单图估算字节和总图片估算字节；任一预算超限时直接返回错误，不修改请求。预算通过后才移除 base64 并交给上传阶段。

上传阶段只要有一张图片失败，调用方必须使用扫描前的原始请求整份回退，不能在同一请求中混用 `file_id` 和 base64。

## 当前测试夹具

- `tests/fixtures/responses_with_image.json`：对象形式的 `image_url` 和同级扩展字段。
- `tests/fixtures/responses_thinking_tools.json`：工具调用、工具结果、图片和 `reasoning_text` 并存。
- `tests/fixtures/responses_multi_image.json`：同一消息中的多图顺序。
