# 专属 Chrome：停在哪里、下周从哪接（2026-12-06）

产品负责人 12-06 定：专属 Chrome 挪到下周，这周先做算法和文件以外的 1.0。

## 已完成
- `8cc5213` 第 1 步：`crates/browser`（CDP 管道客户端、启动器、取帧和确认、输入转换、标签和导航事件、本地过滤代理、Fetch 拦截）。
  85 个测试（含 9 个真 Chromium 实机测试），行覆盖率 99.34%。
- `04da038` WIP：`live_tests.rs` 的测试网站加了 `/echo`，加了只打印的临时测试 `probe_identity`（不要合并）。

## 实测（Chromium 153，Linux 4 核，JPEG 质量 80，空闲机器）
- 1280×800：输入到出帧 p50/p95 28/42 ms；一直变化的文字页约 60 帧/秒、每帧约 132 KB；PNG 无损截图 199 KB、97 ms。
- 2560×1600（像素比 2）：输入到出帧 p50 99 ms；变化页约 22 帧/秒、每帧约 348 KB。
- 页面静止时 1 秒 0 帧。
- 截屏流没有 `maxFramesInFlight`、`sendLastFrame` 参数（传了被静默忽略）：3 帧不确认就停发，确认后不补发。
  现在的做法：只留最新一帧，被顶掉的立刻确认。代价是动画时 Chrome 满速编 JPEG，第 4 步在 Mac 上量 CPU。

## 登录会被挡（产品风险）
- `--headless=new` 加 `--remote-debugging-pipe`，不传 `--enable-automation`，`navigator.webdriver` 仍是 true。
- UA 在页面、Worker、请求头里都是 `HeadlessChrome/153...`；Client Hints 正常。
- 用 `Emulation.setUserAgentOverride` 改 UA 会让 `userAgentData.brands` 变空、`sec-ch-ua` 不发，更像机器人，不能用。
- 待测：`--disable-blink-features=AutomationControlled` 能否让 webdriver 为 false；`--user-agent` 开关是否保留 Client Hints
  （启动前要知道版本号：Mac 读 Info.plist，Linux 跑 `--version`）。
- 第 4 步在 Mac 上实测 Google、GitHub、Microsoft 登录，结果写进文档。只把 UA 设成同版本普通 Chrome，不做别的伪装。

## 第 1 步审查后要做的小修改（都还没做）
1. `S-shared-chrome-mac.md` 第 47–50、264 行改成上面截屏流的实测结果和现在的做法。
2. `live_tests` 改成 `cfg(target_os = "linux")`，Mac 实机在第 4 步单独验证后再开。
3. `test_allow`、`no_sandbox` 改成 `cfg(any(test, feature = "test-support"))`，加检查保证发布构建里没有这个 feature。
4. `addr.rs` 注释写明放行 198.18/15 的理由（Clash、Surge 假 IP 模式）。
5. 加 `--crash-dumps-dir=<专属目录>/crash`，把 HOME 指到临时目录实测，确认专属目录外没有新文件。
6. `[profile.release.package.*]` 给 peerdesk-browser、zune-jpeg、png 设 `opt-level = 3`，先实测 "z" 和 3 的解码耗时写进注释。
7. 不许为了过 CI 在正式代码里关沙箱。

## 第 2 步：设计已查清，代码没写
- 协议：`Purpose::BROWSER = 1 << 3`；`Hello` 带 BROWSER 位时在用途字节后加链接编号（老被控端解码失败，不会退回成看整个桌面）。`Hello` 有 19 处构造要改。
- 密钥：设备之间的连接不核对被控端指纹，所以密钥走 SPAKE2 加通道绑定，不直接发。口令是 `SHA-256(域标签 ‖ 密钥)`，被控端只存哈希
  （能读到哈希的人也能读到旁边专属目录的 cookie，所以不上增强型 PAKE，理由写注释）。
- 链接记录：`编号 → {专属 Chrome, 密钥哈希, 有效期, 作废}`；过期或作废在 SPAKE2 之前拒绝。一个 Chrome 可以有多条链接，各自作废
  （设计文档原写“链接里带专属 Chrome 编号”，改成“链接编号”，待确认）。
- 会话：BROWSER 会话关掉文件、终端、剪贴板、声音、电源；密钥核实通过后才启动 Chrome。
- 采集源：后台取帧、解码，只留最新一帧，`change_seq` 加一并唤醒会话；安静一小段后用 `capture_lossless` 补清晰。
- 输入：`InputTranslator` 转换后按顺序交给异步任务 `dispatch`，不经过系统注入。
- 新文件：`net/src/browser_host.rs`（feature `browser`）、core 里的链接解析和哈希、`client/src/browsers.rs`（管理、JSON 存储、
  命令行 `peerdesk chrome create|delete|list|link|revoke`）；`host.rs`、`remote.rs` 只加接线。
- 端到端：`net/tests/browser.rs`，真 QUIC 回环 → 出帧 → 键盘输入 → `evaluate` 读回页面；量输入到画面和清晰度，进门槛。
