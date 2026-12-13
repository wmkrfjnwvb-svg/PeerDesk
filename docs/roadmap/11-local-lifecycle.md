# 11 本地隔离桌面的应用模板与到期回收

2026-12-12 · 基线 `4006c8e` · 分支 `v1-codex-local-desktop`

本次扩展 `scripts/sandbox_admin.py` 和 `scripts/virtual_desktop_probe.py`。适用范围仍是管理员本地管理的 Linux 无头实验。**没有开放远程访问、交互窗口、共享码、宿主目录、GPU 或对外网络。** 只做了离线验证，尚未运行真实容器。以下给出后续独立测试机上的验收方法。

## 设计依据和取舍

1. 现有 rootless Podman 工具已经会核对宿主能力、创建参数和来宾实际权限，使用固定摘要的本地镜像、私有 Xvfb 及 xterm。本次保留这些检查。应用模板仅描述要选择哪个预装程序，不接受自定义命令、参数、挂载、设备、代理和权限字段。程序参数由代码里的 PROGRAMS 表唯一决定。管理员仍须核验镜像来源、运行时配置和默认注入项。模板本身不是访问控制策略，控制本机账号的人仍能使用旧的直接创建命令。
2. [Linux tmpfs](https://docs.kernel.org/filesystems/tmpfs.html) 可以独立限制字节与 inode。即使字节上限很小，大批空文件也能消耗内核资源。工作区额外设置 nr_inodes=4096，来宾启动应用前要求实际 inode 总量大于零且不超过 4096，容量与模板完全一致。家目录、目录项、X11 临时文件共用 /tmp，所以用户可用量小于总额。/dev/shm 另限 32 MiB。配额只覆盖单个临时工作区，未限制所有实例的合计资源、镜像或运行时元数据。没有持久磁盘与物理擦除保证。
3. [Podman create](https://docs.podman.io/en/latest/markdown/podman-create.1.html) 的 timeout 与 rm 负责运行上限及正常退出后的自动删除。来宾 PID 1 同时按单调时钟检查时限，桌面循环每 250 毫秒检查一次。自检维持固定 30 秒，管理实例允许 60 至 900 秒。创建后还没启动就中断的实例可能根本没有运行计时，因此用引擎记录的创建时间和实例时限筛选未运行的残留。
4. [Podman rm](https://docs.podman.io/en/latest/markdown/podman-rm.1.html) 的强制删除能终止运行中的容器。批量回收故意不用强制模式，先看预览，执行时再查一次。管理员仍可对明确指定的单个完整 ID 执行原有 delete 操作。没有注册后台定时任务或操作系统服务。

## 管理员模板

使用 Python 3.11 或以上版本。从标准输入读入 UTF-8 JSON 对象，最多 64 KiB、64 个模板。模板名以小写英文字母开头，其余可用小写字母、数字、下划线和连字符，最长 32 个字符。以下是仅供离线校验的示例。域名和摘要是占位值，创建前要替换成已审核并预装的真实镜像引用。

```json
{
  "notes": {
    "image": "registry.example/desktop/tools@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "preset": "nano",
    "workspace_mib": 32,
    "ttl_seconds": 120
  }
}
```

四个字段都必须给出，拒绝重复键、额外字段、浮点或布尔配额。preset 仅允许 shell、python、nano，分别需要来宾镜像预装 /bin/sh、/usr/bin/python3 和 /usr/bin/nano。所有镜像还需具备前一阶段的 Python、Xvfb、xterm、xwininfo、字体和普通账号环境。短时自检需要 /usr/bin/sleep。工作区可选 32、64、128 MiB。清单中任意条目不合法会拒绝整个清单。

```sh
# 仅校验并列出模板，不调用容器引擎
python3 -B scripts/sandbox_admin.py templates < templates.json

# 仅在已审核的独立测试机上执行以下管理命令
python3 -B scripts/sandbox_admin.py create --template notes < templates.json
python3 -B scripts/sandbox_admin.py list
python3 -B scripts/sandbox_admin.py reap
python3 -B scripts/sandbox_admin.py reap --apply
```

选择模板后不能用命令行覆盖任何字段。原有 create --image 模式也支持 --ttl-seconds，默认 900 秒。来宾会确认终端子进程已经执行指定程序，再检查窗口树和就绪标记。该检查不能验证应用的所有交互功能。若内核不支持配额、引擎不接受挂载选项或没有权限核对进程，必须拒绝启动或就绪，不得放宽配置。

## 过期和失败处理

- reap 默认只显示 eligible。候选必须属于本机工具管理，且通过容器配置复核。要求有合法时限标签、有时区的创建时间、状态为 configured、created、exited 或 stopped，并且 Running 与 Paused 均为假。缺少时限的旧实例仍可列出和逐个删除，不参加批量回收。
- --apply 使用同一时间快照再核查每个候选。状态改变列入 skipped。非强制删除成功或引擎确认实例已不存在列入 removed。删除或二次查询失败列入 failed，返回 cleanup_failed 和非零状态。首次扫描失败不开始批量删除。并发启动时由运行时拒绝非强制删除。
- 宿主时钟变化可能影响清理候选时间，运行态仍依靠引擎和来宾计时。标签和名称是误操作防护，不能防止同账号程序伪造。管理员仍需核对预览，掉电或清理失败后再次检查。没有常驻回收器。

## 工作记录和验证

- 读两份第 11 项路线图与已有工具，确认原来已经有固定 15 分钟时限和字节限额，选择先解决大量空文件、模板参数越界与中断残留。
- `4dfc6b6` 先复现缺少 inode 选项及来宾接受异常上限，再补挂载参数和实际容量检查。
- `7fcad7c` 先确认缺少模板和可选时限命令，再增加严格校验、固定应用表、时限标签及来宾计时。验证模板覆盖与权限扩展请求在调用引擎前被拒绝。
- `06ee380` 先确认缺少回收命令，再用模拟时间和引擎测试过期边界、旧实例、并发启动和清理错误。
- 离线测试共 22 + 13 项通过。调用引擎的地方使用替身，来宾只执行模拟系统读操作的检查段，完整应用启动程序只做语法检查。未安装、下载或运行容器，未开启网络、操作硬件或服务。实际镜像启动、进程识别、inode 配额拒写及到时清理仍待实机验证。

```sh
python3 -B -m unittest discover -s scripts -p 'test_virtual_desktop*.py'
python3 -B -m unittest discover -s scripts -p test_sandbox_admin.py
```
