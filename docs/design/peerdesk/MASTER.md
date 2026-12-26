# PeerDesk 1.0 界面设计规范（MASTER）

日期：2026-12-06。状态：设计稿，未改代码。样稿：`/tmp/claude-0/-home-user-peerdesk/a4149fae-328b-5bde-8281-bf0aeca8fdf1/scratchpad/ui-mockup/index.html`（单文件，可切换页面和深浅色）。
各界面的布局和状态见 `pages/*.md`；页面文件覆盖本文件。

## PC 客户端更新 · 2026-12-26

[窗口、文字和操作区的比例](interaction-review.md#复查窗口文字和操作区的比例)给出紧凑与常规弹框的字号、间距和操作边界。新窗口优先复用 `theme::DialogMetrics`，按内容安排滚动区，保留取消和主要操作。复查时分别检查可达性、字号层次和键盘焦点。

[桌面助手](pages/remote-toolbar.md)采用顶边固定开关。[首页与各窗口](interaction-review.md)在浅色模式统一使用白色背景，凭据区和最近列表用细边框分区。蓝色表示选中或主操作，绿色表示在线，红色用于需确认的断开等操作。选中导航还有下划线。浅深色按钮均用白字。具体颜色以 [theme.rs 的 Palette](../../../crates/client/src/gui/theme.rs) 为准，以下原始设计稿保留作历史参考。

| 对比度 | 浅色 | 深色 |
|---|---:|---:|
| 输入框边线与面板 | 3.71∶1 | 4.36∶1 |
| 次要文字与面板 | 7.69∶1 | 9.38∶1 |
| 选中文字与选中背景 | 6.52∶1 | 6.56∶1 |
| 主按钮文字与底色 | 5.67∶1 | 5.07∶1 |

## 0. 设计基准和取舍

基准：ui-ux-pro-max（MIT），命令参数 `--density 7 --variance 3 --motion 3`，关键词 remote desktop / developer tool / device management。
它给出的结论：模式 = App Shell（侧栏 + 可过滤数据表 + 详情），风格 = Minimalism & Swiss（克制、网格、高对比），字体 = Inter，主色 #6366F1。
egui 不在它的 stack 列表里，桌面规则参考 winui / wpf：焦点环、键盘导航、紧凑行高、系统式菜单。

对推荐值的处理（逐项过了 WCAG 对比度，数值见 §2）：

| 推荐值 | 处理 | 理由 |
|---|---|---|
| 主色 #6366F1，字上用 #000 | **改**：科技蓝，浅色 `#1667E8`、深色 `#4D9BFF`；按钮字浅色用白、深色用 `#111318` | 产品负责人 12-06 定：靛蓝“有点飘”，在稳重蓝、科技蓝、品牌青、靛蓝四套里选了科技蓝。白字配 #1667E8 是 5.07:1 |
| 背景 #F5F3FF、边框 #E0E7FF（带紫） | **不用**，沿用现有冷灰中性色（theme.rs） | 桌面工具长时间看，中性底更不累；紫调底会让状态绿、警告黄偏色；现有灰已过对比度 |
| 强调绿 #059669 | **改**为 `#047857`（浅）/ `#34D399`（深），只用于“在线”和成功 | 绿在白底 #059669 只有 3.8:1，当文字不够 |
| Inter | **保留**，加中文回退 | 客户端已自带 Inter + Noto Sans SC（fonts.rs），终端用 JetBrains Mono，不引入新字体 |
| 滚动淡入动效、页面最大宽 1200 | **不用** | 桌面应用，不是网页；动效只用于状态变化（见 §6） |
| 触屏 44 px 目标 | **改为桌面密度**：控件 36/32 px，行 44 px | 对标 Parsec、ToDesk；密度 7 |

主色已定（产品负责人 12-06）：科技蓝。logo 里的青色点缀不变（它是品牌标志，不是界面主色）。

## 1. 原则（给每个界面用）

1. 先看状态，再看操作：设备行最左是状态，最右是动作。
2. 一行一个主动作：在线 = “远程控制”，离线 = “查看原因”；终端、文件、更多是次要动作。
3. 不靠颜色单独表达：每个状态点旁边都有字（在线 / 离线 / 状态未知）。
4. 诚实：失败说原因和办法；不静默降级；网络差在工具条里说，不弹窗（CLAUDE.md）。
5. 不可逆动作（重启、关机、取消正在传的任务）要确认，并说明后果；可逆动作用撤销。
6. 键盘全可达：Tab 顺序和视觉顺序一致；焦点环 2 px。

## 2. 令牌

### 2.1 颜色（浅色 / 深色）

中性色全部沿用 theme.rs（已验证），新增项标 **新**。对比度是和所在底色的实测值。

| 令牌 | 浅色 | 深色 | 用途和对比度 |
|---|---|---|---|
| bg | #F4F5F7 | #111318 | 窗口底 |
| surface | #FFFFFF | #1A1D23 | 面板、对话框、行 |
| surface-2 **新** | #F7F8FA | #20242B | 表头、侧栏、工具栏（= 现有 row_hover） |
| ink | #15181D | #ECEEF1 | 正文，17.8 / 14.5 |
| muted | #5A6270 | #A9B0BB | 次要文字，6.2 / 7.7 |
| disabled | #6B7380 | #8D95A1 | 禁用，4.8 / 5.6（仍可读） |
| line | #DDE1E6 | #30353E | 分隔线（装饰，不要求 3:1） |
| line-strong | #B9C0C9 | #4B525E | 输入框边框、按钮边框 |
| hover | #EEF0F3 | #272B33 | 悬停 |
| track | #E7EAEE | #2A2F38 | 进度条底、开关底 |
| accent **改值** | #1667E8 | #4D9BFF | 主按钮底、选中、进度。白字 5.07；深色字 #111318 6.59 |
| accent-text **新** | #1257C7 | #8CC0FF | 链接、选中行文字；对白底 6.53，对 accent-soft 5.74；深色对 surface 9.12 |
| accent-soft **新** | #E8F1FF | #13294A | 选中行底、徽标底 |
| on-accent | #FFFFFF | #111318 | 主按钮字 |
| ring **新** | #1667E8 | #8CC0FF | 焦点环，对 surface ≥ 3:1 |
| ok / ok-soft / ok-text | #047857 / #E6F6EE / #065F46 | #34D399 / #12332A / #6EE7B7 | 在线、成功。状态点在白底 5.5:1 |
| warn / warn-soft / warn-text | #B45309 / #FFF6EA / #8A4A06 | #F0A44B / #3A2A14 / #F5BD7A | 网络差、要处理，文字 6.4 / 8.2 |
| danger / danger-soft / danger-text | #C2362F / #FDEEEC / #A3241E | #F0786F / #3D1B19 / #F7A099 | 失败、重启关机确认。danger 底白字 5.44 |
| neutral（离线/未知点） | #8B939F | #7D8591 | 只做点，旁边必须有字（3:1 非文字） |
| term-bg **新** | #FFFFFF | #0E1014 | 终端底，两个主题各配一套 16 色，见 pages/terminal.md |

注：浅色 `ok-soft` 底配 `ok` 文字 4.9:1，够；徽标一律用 `*-text` 作字色。

### 2.2 字体

- 正文 / 界面：Inter（Regular 400、Medium 500、SemiBold 600），中文回退 Noto Sans SC（已打包），再回退系统 CJK（msyh / PingFang，fonts.rs 已有候选）。
- 终端、设备码、路径、速度数字：JetBrains Mono（已打包）。数字列用等宽或 tabular。
- 字号（沿用）：caption 12、small 13、body 14、subtitle 16、title 20；设备码 30/40。**不新增字号。**
- 行高 1.45（egui 默认），中文页面不低于 1.4。字重 600 只给标题和主按钮。

### 2.3 间距、圆角、尺寸

- 间距 4 的倍数，沿用 `S2 S4 S6 S8 S10 S12 S14 S16 S20 S24 S28 S36 S44 S48`。窗口内边距 16，面板内边距 12，行内元素间隔 8。
- 圆角：控件 6、面板和对话框 10、胶囊 255（沿用）。
- 控件高：大 44（只有首屏主按钮）、标准 36、小 32（工具栏、表格内）。行高：设备行 52（新，两行文字）、文件行 32（新，Explorer 密度）、传输行 56。
- 图标 18（沿用，Phosphor 子集）。**新增图标要加进 phosphor-subset**：power、arrow-clockwise（重启）、terminal-window、folder、wifi-high/low、x、caret、circle-notch。不用 emoji 当图标。
- 阴影：只有菜单、对话框用（沿用 shadow 令牌）。浮层不透明，画面上的工具条背景 92% 不透明加 1 px 描边。

## 3. 组件

| 组件 | 规格 |
|---|---|
| 主按钮 | 36 高，accent 底，on-accent 字，Medium 14，圆角 6。悬停加亮 6%，按下加深 6%，禁用 = track 底 + disabled 字。一个界面最多一个 |
| 次按钮 | surface 底，line-strong 边框，ink 字；悬停 hover 底 |
| 文字按钮 / 图标按钮 | 无边框，32×32，悬停 hover 底；图标按钮必须有 tooltip 和无障碍名称（“更多：Mac mini”） |
| 危险按钮 | danger 底，白字。只出现在确认对话框里，不出现在行内 |
| 输入框 | 36 高，surface 底，line-strong 边框，焦点 = ring 2 px + 边框变 accent；错误 = danger 边框 + 下方一行 danger-text 说明和办法；占位符不当标签用 |
| 搜索框 | 输入框 + 左放大镜 + 右清除；快捷键 Ctrl/Cmd+F 聚焦（已有）；无结果显示“没有找到 xxx”和“清除搜索” |
| 开关 | 36×20（沿用）；开 = accent，关 = track；旁边有文字，不单独出现 |
| 分段控件 | 高 30（沿用），用于 在线/全部、列表/网格 |
| 设备行 | 高 52。左：状态点 8 px + 设备图标 22；中：设备名（Medium 14）、第二行（small 13，muted）“macOS 15 · 在线 · 延迟 24 ms” 或 “离线 · 2 小时前在线” 或 “状态未知 · 原因”；右：主动作 + 终端 + 文件 + 更多（…）。悬停整行 row_hover，选中 accent-soft。动作按钮在行内常显示（桌面不依赖悬停）；窗口窄于 720 时终端、文件收进“更多” |
| 状态标记 | 点 8 px + 文字，永远成对。在线 = ok 点 + “在线”；离线 = neutral 空心点 + “离线 · 2 小时前”；未知 = neutral 点内带“?” + “状态未知”，点开说原因（presence_why_*）；要处理（权限没开、被控端要重启）= warn 三角 + 文字。上线瞬间点有 1 次 600 ms 的光环，之后静止 |
| 徽标 | 高 20，圆角 255，soft 底 + text 字，12 号。例：“直连”“中继”“只读” |
| 工具条（远程画面） | 见 pages/remote-toolbar.md。收起 = 40×24 的小把手；展开 = 高 44，圆角 10，顶部居中可拖 |
| 菜单 / 右键菜单 | surface，圆角 8，1 px line，阴影；项高 30，左图标 16，右快捷键（muted 12）；危险项在最下，分隔线隔开，字 danger-text；悬停 hover，键盘上下键 |
| 对话框 | 宽 420（确认）/ 560（传输）；圆角 10；标题 16 SemiBold；正文 14；按钮右对齐，主按钮在最右；Esc = 取消；初始焦点在**安全**的那个按钮（取消、继续传输），不在危险按钮。后面压暗 45% |
| 进度条 | 高 6，圆角 255，track 底，accent 填；不确定进度用 1.2 s 往返条；暂停 = warn 色；失败 = danger 色并留在列表里；右侧数字用等宽：“64% · 38.2 MB/s · 剩 00:42” |
| 横幅（行内提示） | 高 36，soft 底 + 左图标 + text 字 + 一个文字按钮；warn 用于网络差，danger 用于断线，ok 用于恢复（1.5 s 后消失）。不抢焦点，不遮挡画面中央 |
| 空状态 | 图标 36 + 一句标题 + 一句办法 + 至多一个按钮 |
| 骨架 / 加载 | 列表加载 > 300 ms 才显示 3 行骨架（沿用“0–300 ms 什么都不显示”）；按钮加载时禁用并显示转圈 + 动词进行时 |
| 提示（tooltip） | 悬停 500 ms，12 号，所有图标按钮必有 |

## 4. 状态规则（全界面通用）

- 加载：> 300 ms 才出现；带说明（“正在连接 Mac mini…第 2 步/3”）；取消一开始就在。
- 空：说明为什么空、下一步做什么；不留空白。
- 错误：一句原因 + 一句办法 + 至多 2 个按钮；技术细节折叠在“详情”，可复制错误码。
- 警告：不打断，用横幅或徽标；需要用户决定时才用对话框。
- 权限：缺权限不静默降级；写明缺什么、去哪里开（CLAUDE.md “诚实”）。

## 5. 新行为在界面里的落点（1.0）

| 新行为 | 设计 |
|---|---|
| 终端、文件各走自己的连接 | 设备行的“终端”“文件”直接开独立窗口，不要求先开远程画面；窗口标题栏右侧有连接徽标（“直连 · 12 ms”/“中继”），连接状态点同设备行；单独断线只影响自己，并在窗口内显示横幅“终端连接中断，正在重连（第 2/5 次）。会话仍在对方电脑上运行” |
| 设备在线状态 | 四种：在线、离线 + 最后在线时间、状态未知 + 原因、检查中（骨架点）。排序在线优先；过滤“全部 / 在线”；离线设备的主动作变“查看原因”（沿用 offline_cause） |
| 远程重启、关机 | 入口 1：设备行“更多”；入口 2：远程工具条“电源”菜单。都要确认对话框：说明后果（“Mac mini 将在 5 秒后重启，远程连接会断开。重启后能自动恢复无人值守访问：是”）；关机多一句“关机后无法远程开机，除非对方支持网络唤醒”。有未保存内容无法判断，所以文案不承诺。确认按钮写动词（“重启 Mac mini”），不写“确定”。执行后显示进度条“等待设备重新上线…”，在线后提示并提供“重新连接” |
| 粘贴文件弹传输窗口 | 在远程画面按 Ctrl/Cmd+V 且剪贴板里是文件时，弹出传输窗口（不抢画面焦点；画面区域输入不被打断），顶部一行“正在把 3 个文件粘贴到 Mac mini”。和文件管理共用同一个传输列表（同一份数据，两处显示一致，见 pages/transfers.md） |
| 关窗口提示文件在传 | 关闭远程画面 / 文件窗口 / 主窗口退出时，若有未完成任务：对话框“还有 2 个文件正在传输。继续在后台传吗？”按钮：**继续在后台传**（默认焦点）、结束传输并关闭（危险文字按钮）、取消。选“后台”后任务进托盘 / 主窗口“传输”入口，完成时系统通知一次 |

## 6. 动效

密度 7、动效 3：只做状态变化，时长 120–200 ms（沿用 FAST 0.12 s）。进度条平滑插值；横幅淡入 150 ms；菜单无动画；工具条展开 / 收起 160 ms 位移。尊重系统“减少动态效果”：全部改为瞬时。画面里不做装饰动效。

## 7. 可访问性清单

- 正文对比度 ≥ 4.5:1（§2.1 已逐项算）；大字、图标 ≥ 3:1。
- 焦点环 2 px ring，不被工具条遮挡；Tab 顺序和视觉顺序一致；对话框内循环，Esc 取消。
- 状态不只靠颜色；图标按钮有名称和 tooltip；拖拽（工具条移动、文件拖放）有键盘替代（菜单“移到顶部/左侧”、“复制/粘贴”）。
- 中文：字体回退保证无豆腐块；中英文之间不加额外空格规则，但英文单词不换行截断；按钮宽度随文案伸缩（德法长文案不在范围）。
- 系统文字缩放：布局用相对间距，行高不固定为像素。

## 8. 与现有 theme.rs 的对照

| theme.rs 现有 | 设计稿 | 变化 |
|---|---|---|
| bg / surface / ink / on_ink / muted / disabled / line / line_strong / line_soft / hover / row_hover / track | 同值 | 不变 |
| accent.solid #0B7A75 / #3CC5B8（青绿） | #1667E8 / #4D9BFF | **改值**（科技蓝，已定） |
| accent.soft #E3F2F1 / #123331 | #E8F1FF / #13294A | **改值** |
| accent.text #075955 / #6FD9CF | #1257C7 / #8CC0FF | **改值** |
| 状态色：success（绿）、warning、danger、neutral 四组 solid/soft/text | ok、warn、danger、neutral 同结构 | **改值**：ok solid 浅色 → #047857 / 深 #34D399（对比度）；warn、danger、neutral 不变 |
| danger_fill、ON_DANGER | 同 | 不变 |
| shadow | 同 | 不变 |
| 间距 S2…S48、圆角 6/10/255、字号 12–20、控件高 44/36/32、SEGMENT 30、NAV_ITEM 38、SIDEBAR 220、DOT 8、TOGGLE 36×20 | 同 | 不变 |
| — | surface_2 | **新增**（值等于现有 row_hover，可直接复用，不必新字段） |
| — | ring（焦点环） | **新增**（egui 默认焦点描边换成 2 px ring） |
| — | term_bg 及终端 16 色两套 | **新增**（现有终端若已有，对照 pages/terminal.md） |
| — | 尺寸：DEVICE_ROW 52、FILE_ROW 32、TRANSFER_ROW 56、TOOLBAR_H 44、DIALOG_W 420/560、HANDLE 40×24 | **新增** |
| — | 图标：power、arrow-clockwise、terminal-window、folder、wifi、x 等 | **新增**（phosphor-subset 补字） |
| — | 状态点“未知”（带问号）、“离线”空心点 | **新增**组件 |

## 9. 新文案（中英）

已有键直接用：设备、设置、连接、取消、文件（row_files）、终端（row_terminal）、在线、离线、离线 · {ago}、状态未知（presence_*）、更多操作（more_actions）、同一网络（tab_network）、重命名、移到分组…、复制设备码、删除此设备等。
下面是**新文案**（样稿里也标了“新”）；英文是建议，中文是正式文案。

| 键（建议） | 中文 | English |
|---|---|---|
| remote_control | 远程控制 | Remote control |
| power_menu | 电源 | Power |
| restart_remote | 重启… | Restart… |
| shutdown_remote | 关机… | Shut down… |
| restart_title | 重启 {name}？ | Restart {name}? |
| restart_body | 对方电脑会重启，远程连接会断开。重启后{auto}。 | The computer will restart and the remote connection will drop. After the restart, {auto}. |
| restart_confirm | 重启 {name} | Restart {name} |
| shutdown_title | 关闭 {name}？ | Shut down {name}? |
| shutdown_body | 关机后无法远程开机，需要有人在现场按电源键，或对方支持网络唤醒。 | You cannot turn it back on remotely. Someone has to press the power button, unless the device supports Wake-on-LAN. |
| shutdown_confirm | 关闭 {name} | Shut down {name} |
| waiting_back_online | 正在等待 {name} 重新上线… | Waiting for {name} to come back online… |
| xfer_title | 传输 | Transfers |
| xfer_paste_head | 正在把 {n} 个文件粘贴到 {name} | Pasting {n} files to {name} |
| xfer_speed_eta | {speed} · 剩余 {eta} | {speed} · {eta} left |
| xfer_cancel | 取消传输 | Cancel transfer |
| xfer_cancel_all | 全部取消 | Cancel all |
| xfer_clear_done | 清除已完成 | Clear completed |
| xfer_paused | 已暂停 | Paused |
| xfer_waiting_link | 等待连接恢复，将自动续传 | Waiting for the connection, will resume automatically |
| xfer_failed_why | 失败：{why} | Failed: {why} |
| close_xfer_title | 还有 {n} 个文件正在传输 | {n} files are still transferring |
| close_xfer_body | 继续在后台传吗？关闭窗口后传输会在后台继续，完成时通知你。 | Keep transferring in the background? Transfers continue after the window closes, and you get a notification when they finish. |
| close_xfer_keep | 继续在后台传 | Keep transferring in background |
| close_xfer_stop | 结束传输并关闭 | Stop transfers and close |
| conn_direct | 直连 · {ms} ms | Direct · {ms} ms |
| conn_relay | 中继 · {ms} ms | Relayed · {ms} ms |
| net_poor | 网络较差：丢包 {pct}%，原因：{cause} | Poor network: {pct}% packet loss, cause: {cause} |
| net_cause_wifi | 本机到路由器（Wi-Fi） | this computer to your router (Wi-Fi) |
| net_cause_wan | 公网 | the internet path |
| net_advice | 查看建议 | See suggestions |
| net_lost | 连接中断，正在重连（第 {n}/{m} 次） | Connection lost. Reconnecting ({n}/{m}) |
| net_back | 已恢复 | Back online |
| toolbar_collapse | 收起工具条 | Collapse toolbar |
| toolbar_expand | 展开工具条 | Expand toolbar |
| term_new_tab | 新建标签 | New tab |
| term_conn_lost_banner | 终端连接中断，正在重连。会话仍在对方电脑上运行 | Terminal connection lost, reconnecting. The session keeps running on the other computer |
| fm_new_folder | 新建文件夹 | New folder |
| fm_upload / fm_download | 上传 / 下载 | Upload / Download |
| fm_copy_here_other | 复制到另一侧 | Copy to other side |
| presence_last_seen | 最后在线 {ago} | Last online {ago} |
| device_search_hint | 搜索设备名、分组、系统 | Search name, group or OS |
| view_all / view_online | 全部 / 在线 | All / Online |
| empty_devices_title | 还没有设备 | No devices yet |
| empty_devices_body | 在要远程控制的电脑上安装 PeerDesk，输入它的设备码即可连接。 | Install PeerDesk on the computer you want to control, then enter its device code. |
