# 10 · 客户端 MCP 子进程回归

2026-12-12，基线 `cf6c7ff`，测试脚本 `1976a9d`。

## 复验

在包含相应功能的工作树中，用 Python 3.9 以上版本运行。只依赖标准库。第二行也可直接传入该工作树已构建的客户端路径，Windows 使用 `peerdesk.exe`。

```sh
CARGO_INCREMENTAL=0 cargo build --locked --offline -p peerdesk --bin peerdesk
python3 -B scripts/mcp_process.py target/debug/peerdesk
```

脚本只启动传入的本机程序，请使用可信的构建。成功时三组测试都显示 `ok`，脚本退出码为 0。Linux 共启动八个进程，其他平台跳过仅在 Linux 实现的两个单文件授权。每个进程限时 10 秒，超时会终止并回收该子进程。

## 为什么要经过实际入口

[传输规范](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports)要求标准输出只包含换行分隔的协议消息。[生命周期](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle)规定握手和关闭流程。
`crates/client/src/mcp/tests.rs` 能验证协议状态和任务释放，`remote/tests/tools.rs` 能调用库入口。真正启动时还经过 `main.rs` 的日志初始化和控制台处理、`lib.rs` 的命令分发、`mcp.rs` 的独立读线程与运行时。若只把所有请求一次性写完后关闭 stdin，再检查进程输出，就会漏掉等待 EOF 才回包的故障。

因此脚本保留 stdin，逐条发送并等候响应，最后关闭输入。脚本同时检查响应行和退出后的剩余字节，能发现多余的日志、通知回包及响应错位。

| 场景 | 通过条件 |
| --- | --- |
| 无授权标记、无密码、无指纹、混用授权 | stdin 仍打开时退出 2，stdout 为空，stderr 有 MCP 提示 |
| 握手和发现 | 解析错误返回 -32700 后可继续握手。中文请求编号原样返回，初始化通知前拒绝列工具，通知后只列本次授权工具和允许的参数 |
| 截图授权 | 跨工具请求返回 -32602。额外目标字段返回 `invalid_region`，更正后本地失败返回 `session_failed`，再次调用返回 `authorization_used`。三次均只返回文本 |
| 滚动、上传、下载授权 | 各自在独立进程中发现 `scroll_once`、`upload_file`、`download_file`，拒绝调用截图工具 |
| 结束 | 对已结束请求的取消通知无响应，后续 ping 正常。关闭 stdin 后退出 0。响应和诊断均不含测试地址、指纹、密码或私有标记 |

## 隔离设计和边界

每次启动都新建临时目录，设为工作目录、用户配置目录和 `PEERDESK_DATA_DIR`。子进程只继承必要的程序和库搜索路径、系统目录，用测试值代替凭据。使用回环占位地址，无需启动被控端或信令服务器。

`remote.rs::connect_async` 在绑定网络前调用 `crates/net/src/identity.rs` 的 `Identity::load_or_create`。测试在临时目录预建名为 `identity.key` 的目录，使写入同名私钥文件必定失败。这样可以触发一次受理后的真实错误，验证失败也消耗授权，全程无需拨号或采集屏幕。滚动和文件模式仅测试发现和越权拒绝，不执行对应操作。若身份存储或连接顺序改变，应先复核这个前提。脚本本身没有实施系统级断网。

## 工作记录

1. 对照握手、错误码、各工具启动参数和终止路径，确认实际入口缺少逐条往返的回归检查。新增独立脚本，没有改变产品代码和构建依赖。
2. 在 Linux 上用临时标准流夹具检查脚本自身。正常夹具通过，额外 stdout、敏感字段回显、授权复用、编号错配、过早列工具、错误启动退出码、列出其他工具、通知回包和 EOF 退出码错误共 9 个变体全部被检出。另一个等待 EOF 才返回的进程在 10.1 秒内被终止并判失败。
3. 撰写时本工作树没有已构建的客户端，未运行 Cargo。上述数据只验证脚本，实际客户端结果需在集成构建上另记。正在传输时取消、真实设备成功路径及 Windows 控制台行为仍需单独验证。

## Linux 真实子进程复验

2026-12-12，桌面集成 `cf6c7ff`，先完成项目覆盖率测量，再使用同一树编译出的客户端和 `1976a9d` 的 Python 脚本。运行 `python3 -IB scripts/mcp_process.py target/llvm-cov-target/debug/peerdesk`，三组均通过，耗时 0.130 秒。检查范围包括错误启动、分行握手、工具发现、越权拒绝、实际失败消耗一次授权、输入结束后退出。运行使用临时应用目录和本机回环地址，未接触用户屏幕。未验证真实文件传输中止、Windows 管道、成功截图或任何公网服务。
