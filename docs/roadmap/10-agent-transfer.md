# 10 本地协作工具 · 单次授权上传与下载

2026-12-12 · `v1-codex-agent-transfer` · 基线 `cf4e6ec`

在[本地 MCP 截图](10-mcp.md)之后，客户端新增 `transfer` 命令。MCP 可在进程启动时改为只允许一次上传或一次下载。首版要求两端都是支持单文件用途的 Linux 客户端，接收目录已存在，文件系统支持匿名临时文件和硬链接，进程能访问自己的 `/proc/self/fd`。不支持时拒绝，普通文件管理仍按原协议工作。

## 如何授权

由可信本机程序设置 `PEERDESK_PASSWORD`，不要把密码放进命令、对话或版本库。先核对设备指纹、源文件和新落点。路径使用明确的 UTF-8 绝对文件名，保持引号以防 shell 展开。下例中的变量由本机用户指定。

```sh
peerdesk transfer --allow-upload "$ADDRESS" --pin "$DEVICE_FP" --source "$LOCAL_SOURCE" --destination "$REMOTE_NEW_FILE" --max-bytes 1048576
peerdesk transfer --allow-download --server "$SERVER" --server-pin "$SERVER_FP" --device "$DEVICE_FP" --source "$REMOTE_SOURCE" --destination "$LOCAL_NEW_FILE" --max-bytes 1048576
```

两个方向都支持上面的两种连接形式。经过信令时要求服务器和设备双指纹，不接受只有设备码的授权。最大字节数必须显式给出，范围 1 到 16777216，允许传空文件。上传的源在本地，下载的源在对端。目标已存在即失败，不建目录、不续传、不递归、不比较覆盖策略，也不会打开或执行收到的文件。

成功退出码为 0，例如 `{"version":1,"ok":true,"tool":"upload_file","bytes":4096}`。错误返回非零和固定错误码，例如 `pin_required`、`password_required`、`invalid_arguments`、`session_failed`。后者可能是认证、权限、版本、大小、目标冲突、磁盘或网络问题。应先检查目标是否已生成，再决定是否重新授权。

将命令中的 `transfer` 换成 `mcp` 即为本地 stdio 入口。按[原有初始化流程](10-mcp.md)握手后，工具列表只含启动时选定的 `upload_file` 或 `download_file`。调用示例如下。

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"download_file","arguments":{}}}
```

只接受空参数对象或省略参数。传入路径、目标、密码、区域或覆盖选项均被拒绝。首次合法调用才拨号，受理即消耗授权。成功的 `structuredContent` 只有 `tool` 和 `bytes`，不返回文件内容或路径。失败返回 `isError` 和结构化错误。截图和文件传输不能共用一份授权。

## 研究与设计

- `crates/net/src/browse.rs` 中普通 `Get` 通过 `manifest` 展开文件夹，普通 `Put` 接收文件清单。`crates/net/src/fs_store.rs` 第 275–281 行在检查冲突后才改名，两步之间可能有人创建同名文件。因此单文件工具使用独立用途，普通收发路径不变。
- `crates/core/src/proto.rs` 的 32 位能力表含系统字段和其他分支保留位。复用现有 Hello / Accept 用途回显。仅精确的 `0x0c` 表示单文件。老端会忽略新位并回显普通文件用途或默认用途，新控制端在发送路径前拒绝。必须同时协商 `FILE_BROWSE`。单文件用途不能复用普通画面、终端、文件会话。
- `crates/net/src/host.rs` 沿用连接认证、密码限流、被控端的可信设备和文件权限。未受信的开放会话不能启用新用途。被控端只允许一条 Browse 可靠流，不开启视频、键鼠、剪贴板或命令通道。现有 GUI 以用途区分无画面连接，新用途占独立位置，同一设备可与普通文件会话并存。
- `crates/net/src/single/wire.rs` 使用大端序。请求为版本字节 `f1`、方向字节（1 上传、2 下载）、上限 u32、路径长度 u16、对端路径。首字节与普通浏览消息的合法长度互斥。准备就绪回 `a1`。数据流含 u32 字节数、正文和 SHA-256，接收方校验大小、摘要与流结束，上传端还要等对端成功发布后的 `a2`。双方都限制内存中单文件大小。单文件请求不进入普通浏览的请求详情日志。
- `crates/net/src/single/disk.rs` 用 rustix 的 `openat` 逐级打开目录，禁止跟随符号链接，拒绝上跳、通配和不明确路径。用 `O_PATH` 检查源是只有一个硬链接的普通文件，再从固定句柄读取。接收端用 `O_TMPFILE` 写入同一目录的匿名文件，权限至多 0600。写完同步后，以 `linkat` 发布到新文件名。目标已存在时原子失败。后台磁盘任务拿不到发布操作的执行权。
- `crates/client/src/remote/transfer.rs` 和 `mcp/protocol.rs` 共用同一份受限启动参数与 `Transfer`。工具无权指定主机、附加操作或任意路径。仍使用原有进程身份目录和诊断机制。启动参数在本机可能被有权限的进程查看，路径只通过已认证连接发给需要它的一端。

## 取消与边界

用 `notifications/cancelled` 指定请求编号，或关闭标准输入、终止进程。单次操作计时 90 秒，MCP 进程总时限 300 秒。断开或取消会释放连接。已经交给内核的磁盘操作可能仍须结束，未发布的匿名文件随句柄关闭回收。最终发布后无法撤销，若上传确认丢失或取消在途，对端可能已经保存。不会通过远程删除补偿。

授权固定路径，内容按调用时读取。未冻结启动时的文件版本，不能防止合法写入者在读取期间修改内容。请选用可信文件目录，避开自动加载或自动执行目录。不会改变系统对文件内容的处理策略。一次授权限制适用于一个进程，能重启程序的本机调用者应关闭自动重启并在停用时撤回凭据访问。

## 工作记录与验证

| 提交 | 工作 |
|---|---|
| `511a1f8cba2b8fd25e5dca69ea9ef7e72d4c72f3` | 增加用途协商、原文件权限检查、限额协议、Linux 原子发布和兼容性测试 |
| `6419be6584eaecd17fcdb4934d520c26c0f7d53f` | 客户端与 MCP 共用授权、拨号和结果，加入空参数、重放与取消测试 |
| `1d482aac5b284873ba19f8fac26e3ce08a62e102` | 将慢盘读写移出会话循环，分离匿名暂存和发布，优先处理断开 |

本工作树用隔离的小型离线测试工程运行 36 项测试，含磁盘、协议、CLI 参数拆分、MCP 和复用模块的既有测试。通过并发同名竞争、取消暂存、链接逃逸、长度与摘要异常、MCP 取消和授权复用检查。隔离工程 Clippy、rustfmt、依赖树锁定检查和 `git diff --check` 通过。只用合成数据，未接触真实设备或用户文件。

本工作树没有运行完整客户端构建、真实网络、中继、跨平台、断电或特殊挂载点验证。已添加但需在集成树跑的测试包括 `peerdesk-core --test compat`、`peerdesk-net --test quiet`、`peerdesk-net --lib single_file`，以及 `peerdesk` 的 `mcp_`、`transfer_requires`、`snapshot_json_remote`。回环测试使用临时生成的身份和合成文件，覆盖双向传输、错误密码、禁用文件权限、超限、普通浏览和单文件流隔离。
