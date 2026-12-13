# 11 临时隔离桌面

2026-12-12，分支 `v1-codex-virtual-desktop`。已提供 Linux 只读预检和本机短时图形自检工具。**当前没有可分享的临时桌面**，客户端、普通远控、服务端和安装包均未改动。禁止用普通远控代替隔离会话。

## 为什么先做 Linux

现有 `scripts/e2e-live.sh` 用 Xvfb 提供测试画面。`crates/platform/src/session.rs` 根据环境选择当前图形会话，`crates/term/src/pty.rs` 在调用者的环境创建 PTY 和命令。单独更换 DISPLAY 仍可能让远端终端读到本机文件。同一用户下的虚拟显示器、Windows 扩展屏、macOS 空间都不能提供文件或进程边界。先限定 Linux 独立用户空间方案，暂不提供其他平台入口。

- [OCI Linux 配置](https://github.com/opencontainers/runtime-spec/blob/main/config-linux.md#namespaces)规定，省略的命名空间继承运行时状态，带 path 时加入指定空间。必须逐项要求新建，不能只检查 user 一项。
- [内核 cgroup v2 文档](https://docs.kernel.org/admin-guide/cgroup-v2.html)区分可用控制器和对子树实际开启的控制器。看到 cpu、memory、pids 仅代表有条件继续核验。还要检查委派权限、叶节点、实际限额和耗尽时宿主的响应。
- [内核 DRM render nodes](https://docs.kernel.org/gpu/drm-uapi.html#render-nodes)限制了显示模式设置，但仍允许渲染请求到驱动，无法单凭设备名保证显存、算力和驱动安全。拒绝 GPU 直通。
- 非虚拟机方案共享宿主内核。即便所有检查通过，也无法保证恶意访客永远不会利用内核或驱动漏洞。若威胁模型要求抵御宿主内核失陷，保持禁用。现阶段没有完成对恶意访客的安全验证。

## 已交付的诊断

在待评估的 Linux 环境以普通用户执行，Python 3 标准库即可。只读预检脚本只读取固定内核接口和可选标准输入，不启动运行时、不打开设备、不尝试提权、不输出输入内容。输出仅供本地排查。可选输入为运维人员手中的候选 OCI 配置，最长 1 MiB，UTF-8，不允许重复键。

```sh
python3 -B scripts/virtual_desktop.py
printf '%s' '{}' | python3 -B scripts/virtual_desktop.py --oci-stdin
python3 -B -m unittest discover -s scripts -p test_virtual_desktop.py
```

前两条命令均应非零退出，验证时分别运行。退出 1 表示所查项未发现阻碍，退出 2 表示有发现或输入异常。两者都必须有 `launch_allowed=false` 和 `blocked_by=no_verified_runtime`。无输入时 `config_supplied=false`，没有检查配置。脚本不能用作授权凭据或 OCI 通用校验器。

| issues 值 | 检查及处理 |
| --- | --- |
| unsupported_os、host_namespaces、host_userns | 检查系统、七类命名空间链接和用户命名空间计数上限。缺少接口时换受支持的部署环境，不自动修改内核策略。 |
| host_cgroup、host_seccomp | 核对 cgroup v2 根控制器及 seccomp errno 动作是否可见。不可读按缺失处理。 |
| invalid_config | 检查大小、编码、重复字段和对象结构。 |
| namespaces、identity、id_mapping | 使用新建的 user、pid、mount、network、ipc、uts、cgroup，非零 UID/GID，无附加组。各用一段从容器 0 开始、宿主起点至少 65536 且覆盖访客的映射。高位范围是候选策略，仍需核对独占分配和宿主账号冲突。 |
| root、mounts、hooks | 只接受只读 rootfs、私有传播、无额外挂载和钩子的基础模板。连合法的 proc、tmpfs 也暂不放行。 |
| privileges、seccomp、devices | 要求禁止新增权限、无声明能力、默认返回 errno、无附加设备且设备规则仅一条拒绝所有 rwm。 |
| cpu、memory、pids、unified | 要求正整数 CPU 周期和配额、内存字节数及进程数，拒绝另设 unified 覆盖。正值不能证明实际资源足够或配额合理。 |

脚本只检查列出的字段。没有检查镜像内容和路径解析、系统调用例外、所有 OCI 扩展、内核策略对创建空间的限制或实际生效的设备过滤器。测试中的字段样例不可运行，不能作为部署模板。

## 后续设计和发布门槛（均未实现）

1. 宿主本地选择受签名约束的环境清单。可信管理器为每个实例分配独占身份、私有网络和挂载、独立 cgroup 和只读镜像。拒绝继承宿主套接字、文件描述符、密钥、代理、剪贴板和设备。必须核对实际命名空间、凭据、能力、seccomp 允许列表、设备过滤和资源上限后才允许运行业务进程。
2. 环境内单独运行无头合成器、采集、输入和 PTY，宿主保持本地工作。外侧仅有按实例绑定的媒体和控制代理，访客不能调用宿主文件、命令、电源、输入或普通远控接口。默认无外网。代理崩溃立即撤销访问。
3. 可写层和家目录使用实例专属加密临时卷，设置字节和 inode 硬限额。可选工作目录采用复制导入，拒绝链接、特殊文件和越界路径，单设配额，禁止直接挂载宿主目录。只由所有者主动导出。结束后先撤销授权，清空进程、卸载、销毁卷密钥并回收，失败则隔离待清理，重启重试，确认前不报告已删除。
4. 分享码采用高熵随机数，服务端只保存验证值，短时一次性兑换，绑定实例、所有者、受邀设备和权限，限速且原子消费。到期、主动撤销、断开超时和删除都应使现有流和重连凭据失效。日志禁止记录分享码。
5. GPU 优先评估可信侧独立编码服务，仅接收严格限长和验证过的帧。访客侧图形加速另行评估硬件分区、驱动隔离、清零和资源上限。明确请求 GPU 时缺一项即拒绝，不静默改用软件。

发布前在专用测试机用两个并发实例和宿主各放不同标识文件与窗口。验证画面、键鼠、终端、目录和网络互不可达，宿主仍能工作；测量资源饱和时的宿主响应及配额拒写；验证过期、并发兑换、撤销中断、重启清理、重新创建后无旧数据。任一边界不可证实就拒发分享码。上述实机测试尚未执行。

## 工作记录

- 阅读工程约定、交接、现有 X11 和终端入口，对照 OCI、cgroup v2、DRM 原文，确定先交付独立部署检查。
- 先添加测试，确认缺模块失败。实现脚本后补测不安全映射和 unified 覆盖，观察三例失败并补齐检查。五组测试通过，代码提交 `2aa8b29`。
- 当前 Linux 容器无输入检查未发现接口缺失，空对象列出 11 项问题，均拒绝启动。未跑大型构建或远端工作流。当前 PATH 无 crapper、dryer、mutator，未做这些专项检查。

## 第二阶段：临时图形环境本机自检

代码 `7013c59`。新增 `scripts/virtual_desktop_probe.py`。这是运维人员显式运行的**短时本机检查**，会创建容器、运行固定程序并清理。与上面的只读脚本共用宿主内核检查。它不接收外部 OCI 清单，固定策略仅为私有终端增加一个临时工作目录。没有上线远控，也不能用自检结果授权访客。

### 运行条件和验收

在独立 Linux 测试机上以普通用户进行。要求受信的本地 Podman 5.x（/usr/bin/podman）、rootless 子 UID/GID 池、可委派的 cgroup v2、seccomp 和预先审核的本地镜像。先检查运行时默认设置、hooks、mounts.conf，排除自动注入宿主文件、设备、代理或凭证的配置。镜像需包含 /usr/bin 下的 python3、Xvfb、xterm、xwininfo，/bin/sh、sleep、可用字体以及 UID/GID 1000 的普通账号。使用已核验来源的镜像，摘要固定内容，不能证明来源可信。工具不会安装依赖或拉取镜像。

```sh
# PEERDESK_TEST_IMAGE 由本机管理员设置为完整域名/仓库@sha256:64位小写十六进制摘要
python3 -B scripts/virtual_desktop_probe.py --image "$PEERDESK_TEST_IMAGE"
python3 -B -m unittest discover -s scripts -p 'test_virtual_desktop*.py'
```

1. 先核对普通用户、Podman 本地模式和内核能力。禁止标签、路径、协议前缀和远程引擎。只向运行时传入最少的本地环境变量，容器不继承代理或宿主 DISPLAY。命令行没有额外挂载、设备、网络、访客输入或自选命令参数。
2. 创建但不启动。使用 [auto 用户命名空间](https://docs.podman.io/en/latest/markdown/podman-create.1.html#userns-mode)、独立 PID、IPC、UTS、cgroup 和无网络模式。清空 capabilities、禁止新增权限、忽略镜像卷、只读根。检查创建返回的完整容器 ID 和 inspect 记录，拒绝额外设备、卷、凭证和特权配置。Podman [inspect 实现](https://github.com/containers/podman/blob/main/libpod/container_inspect.go)只报告用户挂载的一部分，不能替代对管理员配置的检查。
3. 在容器里复核进程身份、权限、seccomp 模式、挂载点、设备、网络接口及资源上限。要求不超过一核、512 MiB、64 个进程。家目录在限制为 64 MiB 的私有 tmpfs，禁止执行文件和设备访问。任何检查失败即终止。然后才在容器内开 Xvfb :77，关闭 TCP 监听。xterm 内的固定 shell 检查 PTY、写入家目录，外层再读回并查找实际 X 窗口。未采集画面，未验证像素内容。
4. 完成后 PID 1 退出，私有进程空间随之终止。Podman 配置 30 秒运行上限和自动删除，外层有独立超时，正常返回或发生异常时均尝试按完整 ID 清理。自检通过应返回 0、probe_passed 为真、remote_allowed 为假。普通失败返回 2，远程仍关闭。重复执行两次并用本地容器列表核实无残留、宿主工作不受影响。未验证掉电、强杀或 tmpfs 交换数据的彻底删除。

| 失败码 | 处理 |
| --- | --- |
| image_reference、podman_missing、root_forbidden、runtime_policy | 核对镜像引用、本地工具和 rootless 配置。禁止改用 root 或取消隔离。 |
| container_policy、desktop_not_ready | 核对 inspect、来宾依赖和窗口就绪条件。 |
| info / create / inspect / start 加 _failed 或 _timeout | 对应的运行时阶段失败或超时。为避免泄露环境信息，不回显运行时输出。检查本地版本、镜像、资源委派和来宾依赖。 |
| unknown_container_id、cleanup_failed | 暂停后续测试并核对本机资源。创建超时、未收到有效 ID 或进程被强杀时也可能有残留。绝不按模糊名称批量删除。 |

**验证记录**：先写生命周期测试并确认缺模块失败。实现后追加对设备、凭证、非法返回 ID 和 DNS 的测试，确认缺少禁用宿主 DNS 的参数后修正。两套共 16 个测试通过。生命周期测试使用 Podman 调用替身，来宾代码仅做语法编译。当前云环境未安装 Podman 和 Xvfb，实测返回 podman_missing，未下载镜像或创建容器。真实图形路径、不同发行版的挂载和权限配置、运行时兼容性仍需按上面步骤验证。工具只用于受信环境，不能证明隔离足以运行恶意代码。
