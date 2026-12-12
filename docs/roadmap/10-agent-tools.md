# 10 本地协作工具 · 第一步：指定屏幕和区域截图

2026-12-12 · 功能分支 `v1-codex-agent-tools` · 基线 `171f6aa`

本次给本机和已授权远端的截图命令增加 `--region`，再用 `--json` 提供单次调用、只允许截图的入口。未新增监听、常驻后台服务、远程输入、文件上传或任意命令执行。MCP stdio 和客户端公开 API 尚未实现。

## 使用

须有权查看目标画面，并选择可安全存放截图的本地目录。以下命令中的地址和指纹由调用者显式提供。远端命令要求先在进程环境中提供 `PEERDESK_PASSWORD`，不要把口令写进参数或文档。

```sh
peerdesk screen-check --display 0 --out local.bmp --region 100,80,640,480 --json
peerdesk connect "$ADDRESS" --pin "$DEVICE_FP" --snapshot remote.bmp --region 0,0,640,360 --json
peerdesk connect --server "$SERVER" --server-pin "$SERVER_FP" --device "$DEVICE_FP" --snapshot frame.bmp --json
```

- 本机 `--display` 从 0 开始，沿用系统屏幕采集权限。远端由被控端决定共享哪一屏，命令行被控端可用 `host --display` 选择。控制端无法切换对方屏幕。
- `--region x,y,w,h` 按实际拿到的帧计算，原点为左上角，单位是像素。坐标非负，宽高为正。区域必须完整落在帧内。省略该选项才会保存整帧。
- 远端取会话结束时的最后一幅解码画面。初始缩放、链路状况和画面更新都会影响尺寸及新鲜度。裁切发生在本机，远端仍发送正常画面流。缺帧或越界不会退回整帧。
- JSON 模式仅允许新建 `.bmp` 文件。已有同名文件或符号链接会失败，Unix 新文件权限最多为 `0600`。普通文本模式沿用原有写文件行为。调用者负责选择可信目录、控制访问和清理。写入过程中发生磁盘错误可能留下不完整文件，只有成功返回才可使用。

## 机器可读结果

标准输出为一行版本化 JSON，不回显路径、地址、指纹、凭据、画面像素或底层错误。以下示例对应单元测试中的合成画面。

```json
{"version":1,"ok":true,"source":"local","display":2,"frame_width":3,"frame_height":2,"x":1,"y":1,"width":2,"height":1,"format":"bmp","bytes":62,"all_black":false}
```

`frame_width`、`frame_height` 是原始帧尺寸，`x`、`y`、`width`、`height` 是实际保存范围。`bytes` 包括 BMP 文件头和行填充。远端返回 `"source":"remote","display":null`。全黑帧标记为 `all_black=true`，仅说明像素值，无法据此证明权限、画面时效或桌面状态。

| 退出码 | 结果或错误码 | 处理 |
| --- | --- | --- |
| 0 | `ok=true` | 已写入文件 |
| 2 | `invalid_arguments` | 检查参数、目标文件扩展名和会话时长 |
| 1 | `pin_required`、`password_required`、`pin_mismatch` | 核对授权和预期身份，不要自动改连其他设备 |
| 1 | `capture_failed`、`session_failed`、`no_frame` | 检查本机采集权限、远端授权及连接状态 |
| 1 | `region_out_of_bounds`、`output_exists`、`write_failed` | 检查区域或换用新的可写文件名 |

错误示例为 `{"version":1,"ok":false,"error":"pin_mismatch"}`。标准输出本身无法写入时进程也返回 1，此时不能依赖收到完整 JSON。

## 研究依据和设计边界

以下源码位置对应第二次功能提交。

| 原有路径 | 观察和取舍 |
| --- | --- |
| `crates/client/src/screen_check.rs` 第 112 行，`crates/net/src/demo.rs` 第 124 行 | 现有平台接口能选择显示器，并有 24 位 BMP 编码器。沿用这些实现。 |
| `crates/core/src/changes.rs` 第 92 行，`crates/core/src/screen.rs` 第 144 行 | 行读取会截断越界部分。先用矩形包含关系校验，再按原像素逐行复制，避免尺寸错误悄悄改变截图范围。 |
| `crates/client/src/remote.rs` 第 605、755、958 行，`crates/net/src/rendezvous.rs` 第 900 行 | 复用原连接与握手。JSON 模式直连须提供设备指纹，通过服务器须同时提供服务器指纹和设备指纹，拒绝仅有设备码的请求。禁用缓存信令节点回退。仅从环境读取非空口令，具体认证方式仍由现有被控端的信任和密码策略决定。 |
| `crates/client/src/remote.rs` 第 979 行 | JSON 模式只接受列出的截图和连接参数，会话时长为 1 至 60 秒，默认 5 秒。时长不包括拨号和握手。禁用输入、上传、剪贴板、命令行口令、会员令牌和切换身份目录。普通连接的地址、指纹及诊断输出不进入 JSON。原有本地诊断记录策略不变。 |
| `crates/client/src/remote.rs` 第 705 行，`crates/net/src/files.rs` 第 30、521 行 | 普通 CLI 已支持扫描、上传、实际字节数和逐文件结果。旧接收端可能覆盖同名文件。本次不把这些操作开放给工具。后续上传下载 API 应一起设计授权目录、预检、冲突处理和不完整结果。 |

`crates/client/src/snapshot.rs` 集中参数限制、区域校验、文件创建和结果格式。后续客户端 API 与 MCP 应复用这些检查以及远端身份校验，不能把任意 CLI 参数直接交给工具调用者。现有 CLI 的受限模式只约束这次调用，不构成对本地进程的沙箱。

## 工作记录与验证

1. `c3e12a01a3020fb4a29e1da4bd4bf4e38ea9c186` 新增区域截图。先验证缺少实现时测试失败，再用不同颜色的像素检查右下边界、非零偏移、空区域、溢出、缺帧和整帧路径。
2. `3d3b323b9fa19e7a511a17b387a1f95943c017d0` 增加受限 JSON 模式。测试参数白名单、已存在文件保护、BMP 像素、元数据和错误格式。另写 CLI 入口测试，覆盖本机选择屏幕、拒绝副作用参数、远端密码及指纹校验。
3. 独立编译截图模块，使用仓库中的矩形、画面和 BMP 编码实现，5 项离线测试通过。定向 Clippy、rustfmt 和 `git diff --check` 通过。未连接真实设备，未访问系统键鼠或屏幕。

本次未做完整 Cargo 构建或实际会话验证。集成时可先执行以下测试。真实采集授权、多显示器缩放、旧版本兼容性和各平台命令行重定向仍需在获准的环境验证。

```sh
CARGO_INCREMENTAL=0 cargo test -p peerdesk --no-fail-fast -- snapshot::
CARGO_INCREMENTAL=0 cargo test -p peerdesk --no-fail-fast -- snapshot_json
```
