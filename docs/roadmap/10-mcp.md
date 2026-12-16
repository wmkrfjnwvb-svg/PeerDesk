# 10 本地 MCP · 一次授权，一张远端截图

2026-12-12 · 分支 `v1-codex-agent-tools` · 功能提交 `3e1a9b2146698afacf239370e94e5e0f7ddb17bb`

本次在[授权截图 CLI](10-agent-tools.md)之后增加本地 MCP stdio 入口。支持 MCP `2025-11-25` 的初始化握手和一个只读工具 `screenshot`。未增加 HTTP 服务、常驻监听、剪贴板、文件传输、键鼠或命令执行能力。

## 谁能启动，如何停用

默认关闭。只有明确获准查看目标画面时，才由可信的本机 MCP 客户端以子进程启动一次。进程启动参数固定目标，密码沿用 `PEERDESK_PASSWORD` 环境变量。通过本机受信任的凭据配置注入，不要把密码放进命令行、工具参数、聊天或可提交的配置文件。

下列是两种启动形式。尖括号表示调用者须替换的参数，不是实际设备信息。

```text
peerdesk mcp --allow-screenshot <地址:端口> --pin <设备指纹>
peerdesk mcp --allow-screenshot --server <信令地址:端口> --server-pin <服务器指纹> --device <设备指纹>
```

- 直接连接校验设备指纹。经过信令服务器时要求服务器指纹和设备指纹，不接受仅提供设备码。启动不会拨号。第一次有效的截图调用才发起原有连接，仍由被控端的信任、认证和屏幕采集策略决定是否允许查看。
- 只授权这个进程对绑定的设备发起一次截图。参数无效时可更正；一旦受理，失败、取消、超时也消耗授权。并发和重复调用不会开始第二条连接。要再截图须重新启动并授权。
- 取消当前请求可发送 `notifications/cancelled`。关闭标准输入或结束进程即可停用。若本地客户端会自动重启子进程，还应禁用或删除相应启动配置并撤回其凭据访问权。单次限制不能约束有权再次启动程序的本机进程。
- 画面经标准输出交给调用者。截图可能含敏感内容，启用前请确认 MCP 客户端是否会存储或转发工具结果。工具不写截图文件，不改变应用已有的诊断记录策略。

## 协议与结果

客户端发送 `initialize`，收到响应后发送 `notifications/initialized`，再调用 `tools/list` 和 `tools/call`。支持 `ping`。每行一条 UTF-8 JSON-RPC 2.0 消息，通知没有响应。示例中每个请求使用不同的编号。

```jsonl
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"local-client","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"screenshot","arguments":{"region":{"x":16,"y":20,"width":320,"height":200}}}}
```

整屏时将上例的 `arguments` 换成 `{}`。坐标从最后解码帧的左上角起算，单位为像素。区域必须完整落在该帧内。裁切在本机完成，连接仍接收对方共享的画面流。工具参数中不能指定地址、设备、密码、路径、命令或其他操作。

成功返回 `isError=false`，`content` 包含一段元数据文本和一张 Base64 编码的 `image/png` 图片。`structuredContent` 提供原帧尺寸、实际保存的区域、PNG 字节数和全黑标记。全黑标记只说明像素状态，无法证明桌面时效。

无效请求、方法或工具名返回 JSON-RPC 错误。区域无效、超限、无画面、身份不符、会话失败和授权已用等返回 `isError=true` 与 `structuredContent.error`，不带图片。诊断不回显连接参数、原始异常和凭据。请求 ID 按协议原样返回，调用方也不应在其中放入敏感信息。

## 限制和收尾

| 项目 | 行为 |
| --- | --- |
| 单行输入 | 最大 64 KiB，含换行。读取前限制大小，超限结束服务 |
| 每个进程 | 最多 256 条输入消息，等待队列 4 条，字符串请求 ID 最多 128 字节 |
| 时间 | 进程协议循环最多 5 分钟。单次远端采集等待上限 90 秒，连接的 `--seconds` 为 1 至 60 秒，默认 5 秒 |
| 图片 | 裁切后最多 8,294,400 像素，PNG 最多 6 MiB。区域参数超限时不拨号，实际画面越界或压缩后超限则不返回图片 |
| 取消 | 请求编号匹配时丢弃任务，不补发图片。错误编号和已结束的请求不触发新操作 |

`crates/client/src/remote.rs` 中的关闭守卫负责在连接任务被丢弃时关闭端点。正常结束先关闭连接再编码 PNG。协议循环持有截图任务，取消、断管、超时或输入超限时释放任务及未发送的结果。同步 PNG 编码不能中途抢占，发送前再给取消和 EOF 一次处理机会。已经交给管道的数据无法撤回。调用方应持续读取输出，阻塞中的系统写入不受异步计时器抢占。

## 依据与工作记录

2026-12-12 核对了以下官方规范和仓库实现。

- [MCP 传输](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports)与[基本消息](https://modelcontextprotocol.io/specification/2025-11-25/basic)规定标准输出只传协议消息、按换行分帧、请求编号和通知规则。
- [生命周期](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle)与[工具](https://modelcontextprotocol.io/specification/2025-11-25/server/tools)规定初始化、工具发现、图片内容及协议错误和执行错误的区分。
- [取消](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/cancellation)规定按请求编号取消，忽略无法匹配的通知。
- 对照 [`docs/research/O-phase1-plan.md`](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/077383f8523df4b4d7b6520c90d96a3bf783c1b3/docs/research/O-phase1-plan.md) 的标准输出要求，复用 `remote.rs` 受限目标校验、`snapshot.rs` 区域校验及平台层纯内存 PNG 编码。协议模块只持有一个尚未执行的截图任务，无法改写连接目标。
- 先写握手、授权与区域测试，确认缺少实现时失败，再实现协议、内存 PNG、取消和端点关闭。离线依赖解析只新增 `serde_json` 和 `zmij`，复用已锁定的 `base64`，相应许可列在 `THIRD_PARTY_NOTICES.md`。

## 验证

独立离线测试使用仓库中的画面、矩形和图片编码实现，以合成像素及故意挂起的任务代替设备。8 项 MCP 协议测试、5 项截图模块测试通过。覆盖握手、发现、整屏单次调用、指定区域像素解码、无关字段拒绝、错误格式、取消、EOF、超时、输入限长及标准输出按行解析。定向 Clippy、rustfmt、锁文件离线解析和差异检查通过。

本次没有连接真实设备或使用实际屏幕，未运行完整客户端构建。集成时在包含功能提交的分支上执行以下测试。

```sh
CARGO_INCREMENTAL=0 cargo test -p peerdesk --no-fail-fast -- mcp_
CARGO_INCREMENTAL=0 cargo test -p peerdesk --no-fail-fast -- snapshot_json
```

仍待验证实际 MCP 客户端进程管理、Windows 管道重定向、远端握手失败、真实网络取消时的对端释放，以及大图编码资源占用。测试中观察到的是任务释放和合成像素结果，不代表真实传输和设备行为已通过。
