# 11 本地临时桌面管理实验

2026-12-12 · 基线 `eecef1a` · 分支 `v1-codex-sandbox-admin`

`scripts/sandbox_admin.py` 增加本地创建、列出和删除。每个实验实例运行独立的 Xvfb 和图形终端，最长保留 15 分钟。**当前只管理无头环境，没有画面查看、输入转发、共享码或访客连接入口。真实 Podman 图形路径尚未实机验证。** 不会回退到操作宿主桌面。

## 研究和设计选择

- [Podman create](https://docs.podman.io/en/latest/markdown/podman-create.1.html) 支持创建和启动分离、自动分配用户命名空间、运行时限和 tmpfs 挂载。先检查尚未启动的配置，再由受信镜像中的固定程序核对运行态，全部通过才启动图形程序。沿用既有探针，避免两个入口的隔离设置漂移。
- [Podman ps](https://docs.podman.io/en/latest/markdown/podman-ps.1.html) 支持按标签筛选和返回完整 ID。直接查询本地引擎，避免在另一个文件里保存可能过期的容器状态。管理命令复核 ID、随机名称格式、管理标签和预设字段。名称或标签只能减少误操作，同一宿主账号下的其他程序仍可伪造，不能当作权限边界。
- [Linux tmpfs](https://docs.kernel.org/filesystems/tmpfs.html) 支持 size 上限，数据随卸载丢弃。[cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html) 可分别限制内存和交换。首版只做私有临时工作区，避免绑定宿主目录、留下持久卷或把磁盘清理交给访客。家目录和 X 临时文件共用 /tmp 的 32、64 或 128 MiB，默认 64 MiB。/dev/shm 另限 32 MiB。镜像、运行时元数据和宿主磁盘总量不计入工作区配额。没有持久化磁盘、导入导出或物理擦除承诺。
- 只选择固定的预装程序。shell 运行交互式 /bin/sh，python 运行隔离模式的 Python 3 解释器，二者都在容器内的 xterm 中。没有安装器、自定义命令、密钥注入、主机显示套接字、网络和 GPU 授权。

## 使用和实机验收

仅在受控的独立 Linux 测试机使用普通用户运行。要求本地 /usr/bin/podman 支持无特权模式、独立子 UID/GID 范围、seccomp、cgroup v2 委派和交换限制。管理员必须先审核引擎默认配置、自动挂载、hooks 和镜像来源。镜像需预先保存在本机，有 UID/GID 1000、/usr/bin/python3、Xvfb、xterm、xwininfo、字体、/bin/sh 和 sleep。指定完整域名/仓库@sha256:64位小写十六进制摘要。固定摘要只能核对内容，无法证明可信。工具不拉取镜像。

```sh
# 管理员预先设置已审核的 PEERDESK_TEST_IMAGE
python3 -B scripts/virtual_desktop_probe.py --image "$PEERDESK_TEST_IMAGE"
python3 -B scripts/sandbox_admin.py create --image "$PEERDESK_TEST_IMAGE" --preset shell --workspace-mib 32
python3 -B scripts/sandbox_admin.py create --image "$PEERDESK_TEST_IMAGE" --preset python --workspace-mib 128
python3 -B scripts/sandbox_admin.py list
# 从列表核对待删除实例，把它的完整 64 位 ID 填入 SANDBOX_ID
python3 -B scripts/sandbox_admin.py delete "$SANDBOX_ID"
python3 -B scripts/sandbox_admin.py list
```

1. 创建两次应返回不同 ID，输出均含 `remote_allowed=false`。检查宿主窗口和输入保持原状。列表里的 state 是引擎状态，running 不能证明图形已就绪。以创建命令实际返回成功为准。
2. 创建阶段只允许 rootless 本地引擎、固定镜像、禁用镜像卷和代理继承、无网络、只读根、禁止新增权限和清空能力。检查 inspect 中的用户、挂载、设备、凭证、网络、名称和标签。失败应删除新容器，不启动图形程序。
3. 受信来宾程序逐项比较七类命名空间与宿主的链接标识，检查身份、能力、seccomp 模式、挂载点、工作区实际容量、共享内存、交换上限为零、内存至多 512 MiB、CPU 至多一核、进程数至多 64。缺项或读取失败中止。通过后仅打开私有 Xvfb 和终端，检查 PTY、文件读写及窗口树，再写入就绪标记。管理端用固定只读程序等待标记。检查没有证明隔离策略能抵御不可信镜像、恶意内核调用或被篡改的宿主运行时。
4. 删除只接受完整 ID，复核归属后强制移除该容器，确认另一个实例仍在。让剩余实例自然到期并检查清理。列表遇到并发删除可能报 runtime_failed，可重新查询。若创建超时、进程被强杀或出现 cleanup_failed，检查本地容器列表并逐项核对，避免按模糊名称清理。即使缺少新建所需的控制器，仍允许普通用户在本地无特权引擎核对和删除旧实例。
5. 未固定摘要应报 image_reference，短 ID 应报 invalid_id，外部容器应报 not_managed。能力缺失、校验不通过、就绪超时和清理失败均以非零状态结束，禁止放松隔离后重试。

## 工作记录

- 读取项目约定、交接和已有探针，核对 Podman 引擎接口。先添加管理命令和来宾策略测试，分别确认缺模块、缺前置检查函数导致失败，再分开实现。
- `a5ae707` 增加命名空间实际比较、临时卷和交换限制检查、预设与生命周期。来宾测试仅运行只读检查段，并替代系统读操作，未运行图形程序。
- `41219e6` 增加管理命令及调用替身测试。覆盖创建、列出、删除、外部容器、身份不一致、挂载、超时清理及拒绝特权运行时。
- 下列 20 + 7 项离线测试通过。当前云环境实际执行创建和列表均报 podman_missing，短 ID 和浮动标签被拒绝。未安装引擎、下载镜像、部署、运行容器或执行大型构建。实机上仍须验证发行版默认挂载、资源委派、终端及清理。

```sh
python3 -B -m unittest discover -s scripts -p 'test_virtual_desktop*.py'
python3 -B -m unittest discover -s scripts -p test_sandbox_admin.py
```
