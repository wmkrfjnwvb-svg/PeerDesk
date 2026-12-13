# 11 本机只读查看来宾桌面的一帧

2026-12-12，分支 `v1-codex-sandbox-view`，基线 `8d0a725`。管理员创建实例时可选择保留私有帧，随后凭完整实例 ID 在本机查看一次。**已验证两个独立 Xvfb 之间的像素转换与窗口显示。尚未验证真实 Podman 创建、跨进程读取和回收的整条链路。** 仍属独立 Linux 测试机上的实验。

## 使用范围

沿用第 11 项本地管理实验的条件。只接受审核过的本机 rootless Podman、运行时配置与固定摘要镜像。来宾已有的 Python 3、Xvfb、xwininfo、xterm 等依赖不变。Xvfb 需支持 `-fbdir` 和下述文件格式。宿主需要 Python 3.11 以上及带 Tk 的 `/usr/bin/python3`，在可信本地 X11 会话中运行。程序不安装依赖、不开放端口、不创建远程授权。预览窗口不转发键鼠、剪贴板或文件。

```sh
# 仅在独立测试机上。PEERDESK_TEST_IMAGE 是已审核、预装的完整镜像摘要引用。
python3 -B scripts/sandbox_admin.py create --image "$PEERDESK_TEST_IMAGE" --local-preview
python3 -B scripts/sandbox_admin.py list
# 管理员从刚才成功创建的记录中核对 local_preview=true 和完整 64 位 ID，再设置 SANDBOX_ID。
python3 -B scripts/sandbox_admin.py preview "$SANDBOX_ID"
python3 -B scripts/sandbox_admin.py delete "$SANDBOX_ID"
```

创建时默认关闭预览。旧实例、普通实例和模板不能追加开启。每次 preview 只取一帧，窗口可手动关闭，15 秒后自动关闭。需要刷新时重新执行并重新核对。成功返回 `frames=1` 和 `remote_allowed=false`，不输出像素、凭证或运行时错误详情。已显示的快照不会随实例删除立即消失，当前不提供连续观看、远程连接、分享码或防止本机其他程序截屏的保证。

## 设计与边界

1. [Xvfb 手册](https://www.x.org/releases/current/doc/man/man1/Xvfb.1.xhtml) 说明 `-fbdir` 将屏幕映射为 XWD 文件。只在启用时使用来宾已有的私有 tmpfs，约占 3.52 MiB，原字节、inode 和 cgroup 上限不变。宿主无目录挂载和截图文件。来宾不访问宿主显示，取图程序本身不连接图形服务器。
2. 启动应用前，PID 1 在自身新建的目录中以只读、非阻塞、禁止跟随链接的方式打开固定文件，验证归属、类型、链接数与大小。移除目录项并保留只读描述符 42，设置执行时关闭。后续只认 [proc 的描述符入口](https://man7.org/linux/man-pages/man5/proc_pid_fd.5.html) 和对应已删除路径，不再按可被应用替换的文件名打开。若系统禁止访问该入口，直接失败。Xvfb 正常退出时可能再次尝试删除目录项并报告文件不存在。
3. 只按完整 ID 查询本地引擎。取图前后均检查标签、名称、容器配置、完整创建命令、运行状态、启动时间与剩余时限。创建命令必须是本版本用同一镜像、参数、宿主命名空间重建出的完整参数数组。旧版本或引擎改写参数时拒绝预览。标签和记录只能降低误选风险，无法防止同一宿主账号伪造实例。始终要求管理员验证镜像来源、宿主账号、自动挂载、hooks、引擎和图形会话可信。
4. [Podman exec](https://docs.podman.io/en/latest/markdown/podman-exec.1.html) 仅以 1000:1000 运行固定隔离解释器和只读程序。复用七类命名空间、身份、挂载、网络、权限和资源检查，再核对就绪标记和文件。读帧阶段限 3 秒、2 秒 CPU、96 MiB 地址空间，禁止核心转储和写入普通文件。两次定长读取不一致就丢弃，无法保证任意并发绘制下的原子快照。预览命令中每次引擎调用单独限 5 秒，元数据各限 1 MiB，像素管道只收一帧，超限或超时终止本次调用，禁止回退至其他显示或实例。
5. 宿主按不可信字节检查固定 XWD 7 头、总长 3,689,632 字节、1280×720、24 位 TrueColor、32 位小端像素、每行 5120 字节和 RGB 掩码。丢弃名称、调色板及填充字节，重建固定头的二进制 RGB PPM。窗口只接收该 PPM。窄屏减半显示。Tk 使用独立隔离解释器，禁止加载用户 Python/Tk 配置脚本，限 20 秒、5 秒 CPU、256 MiB 地址空间。
6. 只允许 `:数字` 形式的本地显示。核验文件系统套接字所有者以及 [Unix 套接字的 SO_PEERCRED](https://man7.org/linux/man-pages/man7/unix.7.html)，要求抽象地址与路径对应同一 root 或本用户进程，显示前复核。仅本机窗口沿用标准家目录或用户运行目录中属于自己的私有 X11 认证文件，由 Xlib 正常认证。认证路径或内容均不传给来宾。该检查依赖可信宿主和会话，不能证明同账号程序绝对可信。

| 失败码 | 本机检查 |
| --- | --- |
| invalid_id、preview_denied | 核对完整 ID、启用预览的创建记录及镜像、版本、命名空间和容器策略。 |
| desktop_not_ready、desktop_changed | 检查实例是否暂停、过期、重启或删除。重新核对身份。 |
| frame_unavailable | 核对来宾隔离、就绪、权限、帧格式和系统资源。画面静止后可重试。 |
| local_display_required、preview_window_failed | 检查本地 X11 套接字、认证文件权限和系统 Python 的 Tk 支持。禁止关闭访问控制。 |
| podman_missing、runtime_policy、runtime_failed | 按原本机实验检查运行时安装、权限、返回数据与超时。禁止改为特权执行。 |

## 验证和工作记录

```sh
python3 -B -m unittest discover -s scripts -p 'test_virtual_desktop*.py'
python3 -B -m unittest discover -s scripts -p 'test_sandbox*.py'
# 仅在预装 Xvfb、xsetroot 和 Tk 的 Linux 测试环境显式执行
python3 -B scripts/check_sandbox_xvfb.py
```

- 对照现有隔离预检、管理、回收和单窗口授权寿命，确认缺少本地预览入口。在独立新建的 Xvfb 上观测帧头、色序和文件长度，选择仅新实例可选的私有文件方案。
- `0c484f6` 先确认预览模块缺失，再实现文件固定、重复读取和严格转换。覆盖截断、额外字节、头字段变动、软硬链接、FIFO 和并发更新。
- `bc834af` 先确认创建选项缺失和模板覆盖可被接受，再加入显式开关、固定描述符和模板拒绝检查。
- `5cdc682` 复现预览子命令缺失和过期记录可被接受。实现运行态复核、管道限额、隔离窗口和显式实测。实测用 `-displayfd` 新建两台禁止 TCP 的 Xvfb，确认两种测试色的每个 RGB 字节，第二台显示的帧内出现至少 640×360 个目标色像素，15.46 秒自动关闭。仅用本次新建的测试文件和显示，不访问用户桌面。
- `cdb40cf` 补充来宾固定描述符被替换、超时退出竞态和 Tk 显示号断言。22 + 30 项离线测试通过。覆盖率工具报告 sandbox_preview.py 宿主语句 100%，不计内嵌程序字符串。crapper 报该模块最高 7，既有管理与创建函数仍有高于 10 的结果。dryer 在三个生产脚本上以 0.8 阈值未发现重复。mutator 在临时副本中选定像素转换、认证文件及窗口参数的 23 个变异，首轮漏报 1 个显示号变异，补测试后全部检出。未穷举其他变异。
- 本环境缺 Podman，实际命令对完整 ID 返回 podman_missing，对短 ID 返回 invalid_id。未安装或运行容器。仍需在受控机器核对真实 inspect 字段、命令记录、PID 1 描述符权限、应用可见性、两个实例互不串画、刻意超额、重启、到期和清理。失败时保持关闭，不降低原有隔离要求。
