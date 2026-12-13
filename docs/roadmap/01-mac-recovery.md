# 01 macOS 登录启动与异常退出恢复

**已合并到 `v1-codex`。** 见[当前行为、回归和真机验收清单](01-acceptance.md)。下文保留各阶段的设计与验证记录。

## 基线与依据

从 `524b115` 核对 `crates/client/src/autostart.rs`、`gui/background.rs`、`gui/app.rs`、`main.rs`。另对照桌面崩溃恢复和会话切换调研。旧版已经有用户级 LaunchAgent、图形会话限制和启动限频。发布版在没有关闭标记时自动写入，因此无法从旧登录项推断当时是否由用户亲自开启。旧配置只有可执行文件路径，已加载的任务和访达双击没有可区分的参数。只删磁盘文件无法保证当前会话不再启动界面。

查阅 Apple [launchd.plist(5)](https://github.com/apple-oss-distributions/launchd/blob/main/man/launchd.plist.5) 第 141、150、175–193、234–237 行。沿用原有配置和系统的授权决定。

| 配置 | 行为 |
| --- | --- |
| `LimitLoadToSessionType=Aqua` | 用户的图形登录会话 |
| `RunAtLoad=true` | 系统允许并加载登录项时启动 |
| `KeepAlive={SuccessfulExit:false}` | 异常退出时由系统判定是否恢复。菜单栏退出和已有实例返回 0，停止本轮重试 |
| `ThrottleInterval=10` | 由系统限制启动频率。两次启动之间的间隔不等于从每次崩溃起固定等待 10 秒。没有指数退避或连续失败次数上限 |

## 改动和操作

1. macOS 新用户的设置开关默认关闭。没有登录项时启动界面不写文件，测试强制注册变量也不会开启。手动双击仍可直接启动。其他平台保持原行为。
2. 用户主动打开设置里的“登录时启动 PeerDesk”或使用已有的 `autostart on` 后，写入同一用户的登录项。请在系统设置中确认许可。下次图形登录时由系统加载。开启不会接管手动启动的进程，不会再启动一个实例。
3. 新版登录项在程序路径后传入独立参数 `--mac-login`。登录和重试进入相同的普通图形界面前，核对当前用户的 plist 与本版按当前路径生成的内容完全一致，并确认没有关闭标记。缺失、损坏、路径不同、标记仍在或无法核实都以 0 退出，不打开界面。开关只展示应用保存的配置，无法代表系统的授权状态。
4. 设置关闭或 `autostart off` 删除磁盘登录项，保留当前窗口。已加载的新版任务仍可能被系统调用一次，检查时发现文件已删除就正常退出。用户可从菜单栏退出当前客户端。关闭和启动检查同时发生时，已经通过检查的启动不会被追溯取消。
5. 不自动删除或重写历史项。旧版、路径迁移、手工修改过的 plist 或关闭标记冲突时，设置页会提示已有项不同。用户要更新可关闭再开启，然后注销并重新登录。旧版已加载的无参数任务可能持续到注销。回退到不认识新参数的旧程序前，应先关闭登录项并注销。升级后程序路径和生成的内容均未变时无需重设。

## 离线验收记录

- 改动前用 Python 的 `plistlib` 解析原模板，确认 `ProgramArguments` 仅一个元素，要求区分启动来源的两参数断言失败。
- 改动后用 `rustc --edition=2021 --test` 独立编译源码模块，沿用库的退出码，外部命令和真实数据目录替身在误调用时直接失败，日志替身只写标准错误。临时目录中运行下表 7 项，全部通过。正常工作区也可以在客户端库的单测中逐项按名称过滤复核。
- 用同一模块实际生成含空格、`&` 和尖括号路径的 plist，交给 `plistlib.loads`，精确核对完整字典，含还原的路径、独立参数、标签、启动条件、限频、会话和进程类型。通过 `rustfmt --check` 和 `git diff --check`。运行 crapper 静态复杂度、dryer 重复扫描和 mutator 候选扫描，拆开命令行解析与执行后复跑 7 项。未执行完整变异测试。

| 单测 | 验收点 |
| --- | --- |
| `launch_agent_restarts_only_on_unsuccessful_exit` | 退出条件、参数、转义、会话和限频 |
| `macos_writes_the_plist_without_running_anything` | 仅写临时配置，重复关闭 |
| `mac_login_is_opt_in_and_checks_the_live_item_even_after_launchd_loaded_it` | 未开启时不写入、反复开关、删除与写标记间隙、成功和失败退出码 |
| `mac_upgrade_preserves_the_previous_item_until_the_user_updates_it` | 保留旧配置、移动路径、用户主动更新 |
| `mac_login_reports_an_unwritable_choice_and_does_not_open_the_gui` | 关闭标记无法清除时报错并阻止自动启动 |
| `failed_writes_leave_the_existing_choice_and_blocking_files_untouched` | 写入失败时保留旧选择和阻挡文件 |
| `command_line_turns_it_on_and_off_and_reports_failures` | 已有命令行路径及失败反馈 |

本工作树没有运行 Cargo，未编译完整界面或执行真实登录、崩溃、系统服务、安装和授权操作。仍需经同意在隔离的 macOS 图形会话验证系统许可、实际启动间隔、菜单栏退出、已加载项关闭及升级提示。此次不涉及登录前访问、解锁、权限提升或无响应检测。
