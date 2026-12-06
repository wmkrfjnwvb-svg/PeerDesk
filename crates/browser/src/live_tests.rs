//! 实机测试：真的启动 Chrome（环境变量 `PEERDESK_CHROME` 指定，或者装在系统的标准位置），
//! 网页由测试里起的本机 HTTP 服务提供（代理只对测试放行这个服务的地址，见 `LaunchOptions::test_allow`）。
//!
//! - 找不到 Chrome 时测试失败并说明原因，不跳过；
//! - 不注入系统键鼠：输入全部经 CDP 发给后台 Chrome 的网页；
//! - 测量值（输入到出帧的延迟、帧率、每帧字节）只打印，不设门槛（`--nocapture` 可以看到）。
//!
//! 测量的测试独占机器（其他实机测试拿读锁、它拿写锁），数字不受同时跑的其他 Chrome 干扰。

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::RwLock;

use crate::{
    find_chrome, Browser, BrowserEvent, BrowserEvents, BrowserInput, DialogKind, DownloadState,
    Error, Frame, FrameAck, Frames, InputTranslator, LaunchOptions, ScreencastOptions, ShortcutKey,
    TabId, Viewport,
};

/// 测量的测试拿写锁独占，其他实机测试拿读锁并行。
static MACHINE: RwLock<()> = RwLock::const_new(());

/// 一个测试的总期限：出问题时失败，不挂住。
const TEST_LIMIT: Duration = Duration::from_secs(120);
/// 等一件事的期限。
const WAIT: Duration = Duration::from_secs(15);

// HID 用途码（和 `peerdesk_core::input::InputEvent::Key` 一样）。
const KEY_A: u16 = 0x04;
const KEY_C: u16 = 0x06;
const KEY_H: u16 = 0x0B;
const KEY_I: u16 = 0x0C;
const KEY_V: u16 = 0x19;
const KEY_X: u16 = 0x1B;
const KEY_Z: u16 = 0x1D;
const KEY_1: u16 = 0x1E;
const BACKSPACE: u16 = 0x2A;
const SPACE: u16 = 0x2C;
const ARROW_RIGHT: u16 = 0x4F;
const CTRL: u16 = 0xE0;
const SHIFT: u16 = 0xE1;
const META: u16 = 0xE3;

/// 测试的专属目录，测试结束删掉。
struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "peerdesk-browser-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn profile_marker(&self) -> String {
        self.0.join("profile").display().to_string()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 测试用的 HTTP 服务。
struct Site {
    addr: SocketAddr,
    /// 收到的连接数（用来证明被拦的地址一个连接都没收到）。
    hits: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Site {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Site {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let task = tokio::spawn(serve(listener, Arc::clone(&hits)));
        Self { addr, hits, task }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

async fn serve(listener: TcpListener, hits: Arc<AtomicUsize>) {
    while let Ok((mut stream, _)) = listener.accept().await {
        hits.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(async move {
            let mut head = Vec::new();
            let mut buf = [0_u8; 4096];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => head.extend_from_slice(&buf[..n]),
                }
            }
            let text = String::from_utf8_lossy(&head).into_owned();
            let path = text.split_whitespace().nth(1).unwrap_or("/");
            let _ = stream.write_all(&respond(path, &text)).await;
            let _ = stream.shutdown().await;
        });
    }
}

const MAIN_PAGE: &str = r#"<!doctype html><meta charset="utf-8"><title>测试页</title>
<style>
body{margin:0;font:16px sans-serif}
#t{position:absolute;left:100px;top:100px;width:300px;height:30px}
#b{position:absolute;left:100px;top:200px;width:200px;height:50px}
#open{position:absolute;left:100px;top:300px}
#f{position:absolute;left:100px;top:400px;width:200px;height:30px}
#dl{position:absolute;left:100px;top:500px}
#tall{height:3000px}
</style>
<input id="t">
<button id="b">点我</button>
<a id="open" href="/page2" target="_blank">在新标签打开</a>
<input id="f" type="file">
<a id="dl" href="/download" download>下载</a>
<div id="tall"></div>
<script>
window.clicks = 0; window.dblclicks = 0; window.menus = 0;
b.addEventListener('click', () => clicks++);
b.addEventListener('dblclick', () => dblclicks++);
b.addEventListener('contextmenu', e => { e.preventDefault(); menus++; });
</script>"#;

const PAGE2: &str =
    r#"<!doctype html><meta charset="utf-8"><title>第二页</title><p>第二页的内容</p>"#;

/// 接近真实的文字页面：Agent 的会话日志（中英文混排、代码），左上角一块色块，按键时换颜色
/// （量输入到出帧的延迟）。`animate` 时左边的计数器每一帧都变（量最高帧率和每帧字节）。
fn log_page(animate: bool) -> String {
    let mut article = String::new();
    for i in 1..=60 {
        let _ = write!(
            article,
            "<h3>第 {i} 步：运行测试</h3><p>Agent 读取 <code>crates/transport/src/rate.rs</code>，\
             执行 <code>cargo test --workspace --no-fail-fast</code>：共 {} 个测试，失败 {} 个。\
             The quick brown fox jumps over the lazy dog. 远程桌面看的是文字，字一糊这次远程就没用了，\
             所以清晰度最后让步，静止后马上补清晰。</p>",
            i * 7,
            i % 3
        );
    }
    let animation = if animate {
        "let n = 0; (function tick() { c.textContent = String(++n); requestAnimationFrame(tick); })();"
    } else {
        ""
    };
    format!(
        r#"<!doctype html><meta charset="utf-8"><title>日志</title>
<style>
body{{margin:0;padding:16px 16px 16px 240px;font:15px/1.5 sans-serif;color:#222;background:#fff}}
#flag{{position:fixed;left:0;top:0;width:200px;height:200px;background:rgb(255,0,0)}}
#c{{position:fixed;left:0;top:220px;width:200px;font:24px monospace}}
</style>
<div id="flag"></div><div id="c">0</div><article>{article}</article>
<script>
let red = true;
document.addEventListener('keydown', () => {{
  red = !red;
  flag.style.background = red ? 'rgb(255,0,0)' : 'rgb(0,0,255)';
}});
{animation}
</script>"#
    )
}

fn respond(path: &str, request: &str) -> Vec<u8> {
    let html = "text/html; charset=utf-8";
    let (content_type, extra, body) = match path.split('?').next().unwrap_or("/") {
        "/" => (html, "", MAIN_PAGE.to_owned()),
        "/page2" => (html, "", PAGE2.to_owned()),
        "/text" => (html, "", log_page(false)),
        "/anim" => (html, "", log_page(true)),
        // 原样返回请求头（核对 User-Agent 和 Client Hints）。
        "/echo" => ("text/plain; charset=utf-8", "", request.to_owned()),
        "/download" => (
            "application/octet-stream",
            "Content-Disposition: attachment; filename=\"report.txt\"\r\n",
            "下载的内容".to_owned(),
        ),
        _ => (html, "", String::new()),
    };
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n{extra}Content-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// 实机测试要用的 Chrome。找不到时失败并说明原因。
fn chrome() -> PathBuf {
    match find_chrome() {
        Ok(path) => path,
        Err(e) => panic!("实机测试要用 Chrome，没有找到：{e}"),
    }
}

/// 以 root 运行（容器里）时 Chrome 拒绝带沙箱启动。
fn running_as_root() -> bool {
    std::fs::read_to_string("/proc/self/status").is_ok_and(|status| {
        status
            .lines()
            .any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(1) == Some("0"))
    })
}

fn options(dir: &TestDir, site: &Site) -> LaunchOptions {
    // 先自己找一遍，找不到时测试带着原因失败；启动时 Chrome 由启动器按同样的规则找（`chrome` 不填）。
    chrome();
    let mut options = LaunchOptions::new(&dir.0);
    options.test_allow = vec![site.addr];
    options.no_sandbox = running_as_root();
    options
}

async fn launch(dir: &TestDir, site: &Site) -> (Browser, BrowserEvents, Frames) {
    launch_with(dir, site, Viewport::default()).await
}

async fn launch_with(
    dir: &TestDir,
    site: &Site,
    viewport: Viewport,
) -> (Browser, BrowserEvents, Frames) {
    let mut options = options(dir, site);
    options.viewport = viewport;
    match Browser::launch(options).await {
        Ok(launched) => launched,
        Err(e) => panic!("启动 Chrome 失败：{e}"),
    }
}

/// 反复执行脚本，直到结果等于 `want`。
async fn eventually(browser: &Browser, expression: &str, want: Value) {
    let deadline = Instant::now() + WAIT;
    let mut last = Value::Null;
    while Instant::now() < deadline {
        // 导航中执行会失败（页面换了），再试。
        match browser.evaluate(expression).await {
            Ok(value) if value == want => return,
            Ok(value) => last = value,
            Err(e) => last = json!(e.to_string()),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{expression} 应该是 {want}，实际是 {last}");
}

async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !check() {
        assert!(Instant::now() < deadline, "等{what}超时");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 等一个满足条件的事件，其他事件跳过。
async fn wait_event(
    events: &mut BrowserEvents,
    what: &str,
    mut wanted: impl FnMut(&BrowserEvent) -> bool,
) -> BrowserEvent {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        match tokio::time::timeout_at(deadline, events.next()).await {
            Ok(Some(event)) if wanted(&event) => return event,
            Ok(Some(_)) => {}
            Ok(None) => panic!("等{what}时事件流结束了"),
            Err(_) => panic!("等{what}超时"),
        }
    }
}

async fn next_frame(frames: &mut Frames) -> (Frame, FrameAck) {
    match tokio::time::timeout(WAIT, frames.next()).await {
        Ok(Some(Ok(frame))) => frame,
        Ok(Some(Err(e))) => panic!("帧解码失败：{e}"),
        Ok(None) => panic!("帧流结束了"),
        Err(_) => panic!("{} 秒没有收到帧", WAIT.as_secs()),
    }
}

/// 取帧直到满足条件（中间的帧都确认掉）。
async fn frame_where(frames: &mut Frames, what: &str, wanted: impl Fn(&Frame) -> bool) -> Frame {
    let deadline = Instant::now() + WAIT;
    loop {
        let (frame, ack) = next_frame(frames).await;
        ack.ack().unwrap();
        if wanted(&frame) {
            return frame;
        }
        assert!(Instant::now() < deadline, "等{what}的帧超时");
    }
}

/// 静止的页面：把已经在路上的帧取完（都确认掉），一段时间没有新帧为止。
async fn drain(frames: &mut Frames, quiet: Duration) {
    let deadline = Instant::now() + WAIT;
    while let Ok(Some(next)) = tokio::time::timeout(quiet, frames.next()).await {
        let (_, ack) = next.unwrap();
        ack.ack().unwrap();
        assert!(Instant::now() < deadline, "画面一直没有静止下来");
    }
}

/// 在一段时间里取帧（都确认掉），返回取到几帧。
async fn frames_during(frames: &mut Frames, period: Duration) -> usize {
    let deadline = tokio::time::Instant::now() + period;
    let mut count = 0;
    while let Ok(Some(next)) = tokio::time::timeout_at(deadline, frames.next()).await {
        let (_, ack) = next.unwrap();
        ack.ack().unwrap();
        count += 1;
    }
    count
}

/// BGRA 帧里一个像素的 (R, G, B)。
fn rgb_at(frame: &Frame, x: u32, y: u32) -> (u8, u8, u8) {
    let i = usize::try_from((y * frame.width + x) * 4).unwrap();
    (frame.bgra[i + 2], frame.bgra[i + 1], frame.bgra[i])
}

fn is_red((r, g, b): (u8, u8, u8)) -> bool {
    r > 200 && g < 80 && b < 80
}

fn is_blue((r, g, b): (u8, u8, u8)) -> bool {
    b > 200 && r < 80 && g < 80
}

async fn send(browser: &Browser, inputs: Vec<BrowserInput>) {
    for input in inputs {
        browser.dispatch(&input).await.unwrap();
    }
}

async fn tap(browser: &Browser, tr: &mut InputTranslator, hid: u16) {
    send(browser, tr.key(hid, true)).await;
    send(browser, tr.key(hid, false)).await;
}

async fn chord(browser: &Browser, tr: &mut InputTranslator, modifier: u16, hid: u16) {
    send(browser, tr.key(modifier, true)).await;
    tap(browser, tr, hid).await;
    send(browser, tr.key(modifier, false)).await;
}

/// 网页 CSS 像素 → 远程输入的归一化坐标（0..=65535）。
fn norm(css: u32, size: u32) -> u16 {
    u16::try_from(css * 65535 / (size - 1)).unwrap()
}

async fn move_to(browser: &Browser, tr: &mut InputTranslator, viewport: Viewport, x: u32, y: u32) {
    let inputs = tr.mouse_move(norm(x, viewport.width), norm(y, viewport.height));
    send(browser, inputs).await;
}

async fn click(browser: &Browser, tr: &mut InputTranslator, button: u8) {
    send(browser, tr.mouse_button(button, true, Instant::now())).await;
    send(browser, tr.mouse_button(button, false, Instant::now())).await;
}

/// 命令行里带着这个专属目录的进程数（Chrome 的子进程也带 `--user-data-dir`）。
fn chrome_processes(marker: &str) -> usize {
    let out = std::process::Command::new("ps")
        .args(["-A", "-o", "command="])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.contains(marker))
        .count()
}

fn percentile(sorted: &[Duration], p: usize) -> Duration {
    let index = (sorted.len() * p / 100).min(sorted.len() - 1);
    sorted[index]
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_frames_and_input() {
    let _machine = MACHINE.read().await;
    tokio::time::timeout(TEST_LIMIT, async {
        let dir = TestDir::new("input");
        let site = Site::start().await;
        let (browser, _events, mut frames) = launch(&dir, &site).await;
        let viewport = browser.viewport();
        assert_eq!((viewport.width, viewport.height), (1280, 800));

        browser.navigate(&site.url("/")).await.unwrap();
        eventually(&browser, "document.title", json!("测试页")).await;

        // 帧：尺寸是视口的设备像素，解码成 BGRA。
        browser
            .start_screencast(ScreencastOptions::default())
            .await
            .unwrap();
        let (frame, ack) = next_frame(&mut frames).await;
        assert_eq!((frame.width, frame.height), (1280, 800));
        assert_eq!(frame.bgra.len(), 1280 * 800 * 4);
        assert!(!frame.lossless);
        assert!(frame.encoded_bytes > 0);
        assert!(frame.captured_at.is_some());
        assert_eq!(Some(&frame.tab), browser.active_tab().as_ref());
        ack.ack().unwrap();

        // 键盘：点输入框，打字（Shift 出大写），输入法上屏的文字。
        let mut tr = InputTranslator::new(viewport.width, viewport.height, ShortcutKey::Ctrl);
        move_to(&browser, &mut tr, viewport, 200, 115).await;
        click(&browser, &mut tr, 0).await;
        eventually(&browser, "document.activeElement.id", json!("t")).await;
        send(&browser, tr.key(SHIFT, true)).await;
        tap(&browser, &mut tr, KEY_H).await;
        send(&browser, tr.key(SHIFT, false)).await;
        for hid in [KEY_I, SPACE, KEY_1] {
            tap(&browser, &mut tr, hid).await;
        }
        send(&browser, tr.text("你好")).await;
        eventually(&browser, "t.value", json!("Hi 1你好")).await;

        // 编辑快捷键：Ctrl+A 全选后打字替换。
        chord(&browser, &mut tr, CTRL, KEY_A).await;
        tap(&browser, &mut tr, KEY_X).await;
        eventually(&browser, "t.value", json!("x")).await;
        // macOS 上是 Command+A：Linux 的 Chrome 自己不认 Meta+A，能全选说明 `commands` 生效了。
        let mut mac = InputTranslator::new(viewport.width, viewport.height, ShortcutKey::Meta);
        chord(&browser, &mut mac, META, KEY_A).await;
        tap(&browser, &mut mac, BACKSPACE).await;
        eventually(&browser, "t.value", json!("")).await;
        chord(&browser, &mut tr, CTRL, KEY_Z).await;
        eventually(&browser, "t.value", json!("x")).await;
        // 复制、粘贴（headless Chrome 用自己进程里的剪贴板）。
        chord(&browser, &mut tr, CTRL, KEY_A).await;
        chord(&browser, &mut tr, CTRL, KEY_C).await;
        tap(&browser, &mut tr, ARROW_RIGHT).await;
        chord(&browser, &mut tr, CTRL, KEY_V).await;
        eventually(&browser, "t.value", json!("xx")).await;

        // 鼠标：单击、双击、右键、滚轮。
        move_to(&browser, &mut tr, viewport, 200, 225).await;
        click(&browser, &mut tr, 0).await;
        eventually(&browser, "clicks", json!(1)).await;
        click(&browser, &mut tr, 0).await;
        click(&browser, &mut tr, 0).await;
        eventually(&browser, "[clicks, dblclicks]", json!([3, 1])).await;
        click(&browser, &mut tr, 1).await;
        eventually(&browser, "menus", json!(1)).await;
        send(&browser, tr.wheel(0, -120)).await;
        eventually(&browser, "scrollY", json!(100)).await;
        send(&browser, tr.wheel(0, 120)).await;
        eventually(&browser, "scrollY", json!(0)).await;
        send(&browser, tr.release_all()).await;

        // 改视口大小：网页和画面都跟着变；像素比运行中不能改。
        let smaller = Viewport {
            width: 1000,
            height: 700,
            device_scale_factor: 1.0,
        };
        browser.set_viewport(smaller).await.unwrap();
        assert_eq!(browser.viewport(), smaller);
        eventually(&browser, "[innerWidth, innerHeight]", json!([1000, 700])).await;
        frame_where(&mut frames, "1000×700", |f| {
            (f.width, f.height) == (1000, 700)
        })
        .await;
        let lossless = browser.capture_lossless().await.unwrap();
        assert_eq!((lossless.width, lossless.height), (1000, 700));
        assert!(lossless.lossless);
        let changed = browser
            .set_viewport(Viewport {
                device_scale_factor: 2.0,
                ..smaller
            })
            .await;
        assert!(
            matches!(&changed, Err(Error::Invalid(why)) if why.contains("重新启动")),
            "{changed:?}"
        );
        assert!(browser
            .set_viewport(Viewport {
                width: 0,
                ..smaller
            })
            .await
            .is_err());

        browser.stop_screencast().await.unwrap();
        browser.stop_screencast().await.unwrap();
        browser.close().await;
    })
    .await
    .unwrap();
}

/// 高分屏：设备像素比 2，画面是两倍的像素，网页看到的 CSS 尺寸不变。
#[tokio::test(flavor = "multi_thread")]
async fn hidpi_frames_have_device_pixels() {
    let _machine = MACHINE.read().await;
    tokio::time::timeout(TEST_LIMIT, async {
        let dir = TestDir::new("hidpi");
        let site = Site::start().await;
        let hidpi = Viewport {
            width: 800,
            height: 600,
            device_scale_factor: 2.0,
        };
        let (browser, _events, mut frames) = launch_with(&dir, &site, hidpi).await;
        browser.navigate(&site.url("/")).await.unwrap();
        eventually(
            &browser,
            "[document.title, innerWidth, innerHeight, devicePixelRatio]",
            json!(["测试页", 800, 600, 2]),
        )
        .await;
        browser
            .start_screencast(ScreencastOptions::default())
            .await
            .unwrap();
        let frame = frame_where(&mut frames, "1600×1200", |f| {
            (f.width, f.height) == (1600, 1200)
        })
        .await;
        assert_eq!(frame.bgra.len(), 1600 * 1200 * 4);
        let lossless = browser.capture_lossless().await.unwrap();
        assert_eq!((lossless.width, lossless.height), (1600, 1200));

        // 像素比不变时可以改大小。
        browser
            .set_viewport(Viewport {
                width: 1000,
                height: 700,
                ..hidpi
            })
            .await
            .unwrap();
        frame_where(&mut frames, "2000×1400", |f| {
            (f.width, f.height) == (2000, 1400)
        })
        .await;

        // 限制最大尺寸：Chrome 把画面缩小。
        browser
            .start_screencast(ScreencastOptions {
                max_width: Some(1000),
                max_height: Some(700),
                ..ScreencastOptions::default()
            })
            .await
            .unwrap();
        browser
            .evaluate("document.body.style.background = 'yellow'")
            .await
            .unwrap();
        frame_where(&mut frames, "缩小到 1000×700", |f| {
            (f.width, f.height) == (1000, 700)
        })
        .await;
        browser.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn tabs_follow_the_user() {
    let _machine = MACHINE.read().await;
    tokio::time::timeout(TEST_LIMIT, async {
        let dir = TestDir::new("tabs");
        let site = Site::start().await;
        let (browser, mut events, mut frames) = launch(&dir, &site).await;
        let viewport = browser.viewport();
        let first = browser.active_tab().unwrap();
        assert_eq!(browser.tabs().len(), 1);

        browser.navigate(&site.url("/")).await.unwrap();
        eventually(&browser, "document.title", json!("测试页")).await;
        browser
            .start_screencast(ScreencastOptions::default())
            .await
            .unwrap();
        frame_where(&mut frames, "第一个标签", |f| f.tab == first).await;

        // 新标签：自动切过去，画面跟过去。
        let second = browser.new_tab(&site.url("/page2")).await.unwrap();
        assert_eq!(browser.active_tab(), Some(second.clone()));
        wait_event(&mut events, "新标签", |e| {
            matches!(e, BrowserEvent::TabOpened(info) if info.id == second)
        })
        .await;
        eventually(&browser, "location.pathname", json!("/page2")).await;
        wait_event(&mut events, "新标签的标题", |e| {
            matches!(e, BrowserEvent::TabChanged(info) if info.id == second && info.title == "第二页")
        })
        .await;
        let frame = frame_where(&mut frames, "第二个标签", |f| f.tab == second).await;

        // 新标签的第一帧就是设好的视口大小（设置在网页放行之前生效）。
        assert_eq!((frame.width, frame.height), (1280, 800));
        // 网页自己改标题（例如未读数）也报告出来。
        browser.evaluate("document.title = '(3) 收件箱'").await.unwrap();
        wait_event(&mut events, "改过的标题", |e| {
            matches!(e, BrowserEvent::TabChanged(info) if info.id == second && info.title == "(3) 收件箱")
        })
        .await;
        assert!(browser.tabs().iter().any(|t| t.id == second && t.title == "(3) 收件箱"));

        // 切回第一个。
        browser.activate(&first).await.unwrap();
        assert_eq!(browser.active_tab(), Some(first.clone()));
        eventually(&browser, "location.pathname", json!("/")).await;
        frame_where(&mut frames, "切回的第一个标签", |f| f.tab == first).await;

        // 网页里的 target=_blank 链接（真的用鼠标点）：新标签记着是谁打开的。
        let mut tr = InputTranslator::new(viewport.width, viewport.height, ShortcutKey::Ctrl);
        move_to(&browser, &mut tr, viewport, 110, 308).await;
        click(&browser, &mut tr, 0).await;
        let BrowserEvent::TabOpened(third) = wait_event(&mut events, "链接打开的标签", |e| {
            matches!(e, BrowserEvent::TabOpened(info) if info.opener.as_ref() == Some(&first))
        })
        .await
        else {
            panic!("不是新标签事件");
        };
        let third = third.id;
        wait_event(&mut events, "切到链接打开的标签", |e| {
            *e == BrowserEvent::TabActivated(third.clone())
        })
        .await;
        eventually(&browser, "location.pathname", json!("/page2")).await;
        assert_eq!(browser.tabs().len(), 3);

        // 关掉当前标签：回到打开它的标签。
        browser.close_tab(&third).await.unwrap();
        wait_event(&mut events, "标签关了", |e| *e == BrowserEvent::TabClosed(third.clone())).await;
        wait_event(&mut events, "回到打开它的标签", |e| {
            *e == BrowserEvent::TabActivated(first.clone())
        })
        .await;

        // 后退、前进、刷新。
        browser.navigate(&site.url("/page2")).await.unwrap();
        eventually(&browser, "location.pathname", json!("/page2")).await;
        assert!(browser.go_back().await.unwrap());
        eventually(&browser, "location.pathname", json!("/")).await;
        assert!(browser.go_forward().await.unwrap());
        eventually(&browser, "location.pathname", json!("/page2")).await;
        assert!(!browser.go_forward().await.unwrap());
        browser.evaluate("window.marker = 1").await.unwrap();
        browser.reload().await.unwrap();
        eventually(&browser, "typeof window.marker", json!("undefined")).await;

        // 地址检查在发给 Chrome 之前。
        assert!(matches!(
            browser.new_tab("file:///etc/hosts").await,
            Err(Error::UrlRejected { .. })
        ));
        assert!(matches!(
            browser.activate(&TabId("没有这个标签".into())).await,
            Err(Error::NoTab)
        ));

        // 全关掉：补开一个空白页，画面不会没有内容。
        browser.close_tab(&first).await.unwrap();
        browser.close_tab(&second).await.unwrap();
        let BrowserEvent::TabActivated(blank) = wait_event(&mut events, "补开的空白页", |e| {
            matches!(e, BrowserEvent::TabActivated(id) if *id != first && *id != second && *id != third)
        })
        .await
        else {
            panic!("不是切换标签事件");
        };
        assert_eq!(browser.tabs().len(), 1);
        assert_eq!(browser.active_tab(), Some(blank));
        eventually(&browser, "location.href", json!("about:blank")).await;
        browser.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn security_rules_hold() {
    let _machine = MACHINE.read().await;
    tokio::time::timeout(TEST_LIMIT, async {
        let dir = TestDir::new("security");
        let site = Site::start().await;
        // 另一个本机服务，没有放行：代表主人电脑上的本地服务。
        let secret = Site::start().await;
        let (browser, mut events, _frames) = launch(&dir, &site).await;
        let secret_port = secret.addr.port();

        // 对照：放行的测试服务能打开。
        browser.navigate(&site.url("/")).await.unwrap();
        eventually(&browser, "document.title", json!("测试页")).await;

        // 本机、私网、链路本地（云主机的元数据地址）、IPv6 本机：代理拦下，网页显示拦截页。
        for (url, target) in [
            (secret.url("/"), format!("127.0.0.1:{secret_port}")),
            (format!("http://localhost:{secret_port}/"), format!("localhost:{secret_port}")),
            (format!("http://[::1]:{secret_port}/"), format!("[::1]:{secret_port}")),
            ("http://10.0.0.1/".to_owned(), "10.0.0.1:80".to_owned()),
            ("http://192.168.1.1/".to_owned(), "192.168.1.1:80".to_owned()),
            (
                "http://169.254.169.254/latest/meta-data/".to_owned(),
                "169.254.169.254:80".to_owned(),
            ),
        ] {
            browser.navigate(&url).await.unwrap();
            eventually(
                &browser,
                "document.body.innerText.includes('已拦截')",
                json!(true),
            )
            .await;
            wait_event(&mut events, &format!("拦截 {url}"), |e| {
                matches!(e, BrowserEvent::Blocked { target: t, .. } if *t == target)
            })
            .await;
        }
        // https 走 CONNECT：代理拒绝，Chrome 显示连不上。
        let tunnel = browser.navigate("https://10.0.0.1/").await;
        assert!(
            matches!(&tunnel, Err(Error::Navigation { error, .. }) if error.contains("TUNNEL")),
            "{tunnel:?}"
        );
        assert_eq!(secret.hits.load(Ordering::SeqCst), 0, "被拦的服务不应收到连接");

        // file://：地址栏一层拦下；绕过地址检查直接让 Chrome 打开，Fetch 一层拦下。
        assert!(matches!(
            browser.navigate("file:///etc/hosts").await,
            Err(Error::UrlRejected { .. })
        ));
        let session = browser.active_session_for_tests().unwrap();
        let raw = browser
            .cdp()
            .call("Page.navigate", json!({"url": "file:///etc/hosts"}), Some(&session))
            .await
            .unwrap();
        assert_eq!(raw["errorText"], "net::ERR_BLOCKED_BY_CLIENT");
        wait_event(&mut events, "拦截 file://", |e| {
            matches!(e, BrowserEvent::Blocked { target, .. } if target == "file:///etc/hosts")
        })
        .await;

        // chrome:// 不经过 Fetch：标签地址守卫把它换成空白页。
        let _ = browser
            .cdp()
            .call("Page.navigate", json!({"url": "chrome://version"}), Some(&session))
            .await;
        wait_event(&mut events, "拦截 chrome://", |e| {
            matches!(e, BrowserEvent::Blocked { target, .. } if target.starts_with("chrome://version"))
        })
        .await;
        eventually(&browser, "location.href", json!("about:blank")).await;

        // 权限：摄像头、麦克风、定位、通知一律拒绝（127.0.0.1 是安全上下文，权限接口都可用）。
        browser.navigate(&site.url("/")).await.unwrap();
        eventually(&browser, "isSecureContext", json!(true)).await;
        let states = browser
            .evaluate(
                "Promise.all(['camera', 'microphone', 'geolocation', 'notifications']\
                 .map(name => navigator.permissions.query({name}).then(r => r.state)))",
            )
            .await
            .unwrap();
        assert_eq!(states, json!(["denied", "denied", "denied", "denied"]));
        let geo = browser
            .evaluate(
                "new Promise(r => navigator.geolocation.getCurrentPosition(\
                 () => r('拿到了位置'), e => r('出错 ' + e.code)))",
            )
            .await
            .unwrap();
        assert_eq!(geo, json!("出错 1"), "1 是 PERMISSION_DENIED");
        assert_eq!(
            browser.evaluate("Notification.permission").await.unwrap(),
            json!("denied")
        );

        // 下载只落到专属目录。
        browser.evaluate("dl.click()").await.unwrap();
        let BrowserEvent::DownloadStarted { id, file_name, url } =
            wait_event(&mut events, "开始下载", |e| {
                matches!(e, BrowserEvent::DownloadStarted { .. })
            })
            .await
        else {
            panic!("不是下载事件");
        };
        assert_eq!(file_name, "report.txt");
        assert_eq!(url, site.url("/download"));
        wait_event(&mut events, "下载完成", |e| {
            matches!(e, BrowserEvent::DownloadProgress { id: i, state: DownloadState::Completed, .. } if *i == id)
        })
        .await;
        let saved = browser.downloads_dir().join("report.txt");
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "下载的内容");
        assert!(saved.starts_with(&dir.0));
        browser.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn dialogs_file_chooser_and_crash() {
    let _machine = MACHINE.read().await;
    tokio::time::timeout(TEST_LIMIT, async {
        let dir = TestDir::new("dialogs");
        let site = Site::start().await;
        let (browser, mut events, _frames) = launch(&dir, &site).await;
        let viewport = browser.viewport();
        let tab = browser.active_tab().unwrap();
        browser.navigate(&site.url("/")).await.unwrap();
        eventually(&browser, "document.title", json!("测试页")).await;

        // confirm：网页一直等着，回答之后拿到结果。
        browser
            .evaluate("setTimeout(() => { window.answer = confirm('继续吗？'); }); 0")
            .await
            .unwrap();
        let dialog = wait_event(&mut events, "confirm", |e| matches!(e, BrowserEvent::Dialog { .. })).await;
        assert_eq!(
            dialog,
            BrowserEvent::Dialog {
                tab: tab.clone(),
                kind: DialogKind::Confirm,
                message: "继续吗？".into(),
                default_prompt: String::new(),
            }
        );
        browser.handle_dialog(&tab, true, None).await.unwrap();
        wait_event(&mut events, "弹框关了", |e| *e == BrowserEvent::DialogClosed(tab.clone())).await;
        eventually(&browser, "window.answer", json!(true)).await;

        // prompt：填文字。
        browser
            .evaluate("setTimeout(() => { window.answer = prompt('你的名字？', '默认'); }); 0")
            .await
            .unwrap();
        let dialog = wait_event(&mut events, "prompt", |e| matches!(e, BrowserEvent::Dialog { .. })).await;
        assert!(matches!(
            dialog,
            BrowserEvent::Dialog { kind: DialogKind::Prompt, ref default_prompt, .. } if default_prompt == "默认"
        ));
        browser.handle_dialog(&tab, true, Some("小明")).await.unwrap();
        eventually(&browser, "window.answer", json!("小明")).await;

        // alert：取消也能关掉。
        browser.evaluate("setTimeout(() => alert('完成')); 0").await.unwrap();
        wait_event(&mut events, "alert", |e| {
            matches!(e, BrowserEvent::Dialog { kind: DialogKind::Alert, .. })
        })
        .await;
        browser.handle_dialog(&tab, false, None).await.unwrap();
        assert!(matches!(
            browser.handle_dialog(&TabId("没有".into()), true, None).await,
            Err(Error::NoTab)
        ));

        // 选文件框（真的用鼠标点 <input type=file>）：被拦下，不弹出来。
        let mut tr = InputTranslator::new(viewport.width, viewport.height, ShortcutKey::Ctrl);
        move_to(&browser, &mut tr, viewport, 150, 415).await;
        click(&browser, &mut tr, 0).await;
        wait_event(&mut events, "选文件框被拦", |e| {
            *e == BrowserEvent::FileChooserBlocked(tab.clone())
        })
        .await;

        // 网页崩溃：报告出来。
        let session = browser.active_session_for_tests().unwrap();
        browser
            .cdp()
            .send_detached("Page.crash", &json!({}), Some(&session))
            .unwrap();
        wait_event(&mut events, "网页崩溃", |e| *e == BrowserEvent::TabCrashed(tab.clone())).await;
        browser.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn killed_chrome_fails_pending_requests() {
    let _machine = MACHINE.read().await;
    tokio::time::timeout(TEST_LIMIT, async {
        let dir = TestDir::new("killed");
        let site = Site::start().await;
        let (browser, mut events, mut frames) = launch(&dir, &site).await;
        browser.navigate(&site.url("/")).await.unwrap();
        eventually(&browser, "document.title", json!("测试页")).await;

        // 每个请求都有期限：网页不回话时按期限失败，之后照常可用。
        let session = browser.active_session_for_tests().unwrap();
        let hang = json!({"expression": "new Promise(() => {})", "awaitPromise": true});
        let timed_out = browser
            .cdp()
            .call_with_timeout(
                "Runtime.evaluate",
                hang,
                Some(&session),
                Duration::from_millis(300),
            )
            .await;
        assert!(
            matches!(timed_out, Err(Error::Timeout { after_ms: 300, .. })),
            "{timed_out:?}"
        );
        assert_eq!(browser.evaluate("1 + 1").await.unwrap(), json!(2));

        // 一个永远等不到结果的请求，等着的时候 Chrome 被杀。
        let browser = Arc::new(browser);
        let pending = {
            let browser = Arc::clone(&browser);
            tokio::spawn(async move { browser.evaluate("new Promise(() => {})").await })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        let killed_at = Instant::now();
        let status = std::process::Command::new("kill")
            .args(["-9", &browser.pid().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        let result = tokio::time::timeout(Duration::from_secs(5), pending)
            .await
            .expect("Chrome 被杀之后，等待中的请求挂住了")
            .unwrap();
        let waited = killed_at.elapsed();
        let Err(Error::Disconnected(reason)) = &result else {
            panic!("应该是连接断开：{result:?}");
        };
        assert!(reason.contains("信号 9"), "{reason}");
        println!(
            "Chrome 被杀到等待中的请求出错：{:.0} ms（{reason}）",
            ms(waited)
        );

        // 事件流报告关闭然后结束，帧流结束，之后的请求立刻出错。
        let BrowserEvent::Closed(closed) = wait_event(&mut events, "关闭事件", |e| {
            matches!(e, BrowserEvent::Closed(_))
        })
        .await
        else {
            panic!("不是关闭事件");
        };
        assert!(closed.contains("信号 9"), "{closed}");
        assert_eq!(
            tokio::time::timeout(WAIT, events.next()).await.unwrap(),
            None
        );
        assert!(tokio::time::timeout(WAIT, frames.next())
            .await
            .unwrap()
            .is_none());
        assert!(matches!(
            browser.navigate(&site.url("/")).await,
            Err(Error::Disconnected(_))
        ));
        assert!(matches!(
            browser.start_screencast(ScreencastOptions::default()).await,
            Err(Error::Disconnected(_))
        ));
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn one_profile_one_chrome_and_no_orphans() {
    let _machine = MACHINE.read().await;
    tokio::time::timeout(TEST_LIMIT, async {
        let dir = TestDir::new("profile");
        let site = Site::start().await;
        let marker = dir.profile_marker();
        let (first, _events, _frames) = launch(&dir, &site).await;
        // 主进程加子进程（渲染、GPU、网络……）都带着这个目录，检查才有意义。
        let running = chrome_processes(&marker);
        assert!(running >= 3, "运行中只看到 {running} 个 Chrome 进程");
        first.navigate(&site.url("/")).await.unwrap();
        eventually(&first, "document.title", json!("测试页")).await;
        first
            .evaluate("document.cookie = 'login=yes; max-age=3600'")
            .await
            .unwrap();

        // 同一个专属目录不能同时开两个：明确报错，不挂住。
        let started = Instant::now();
        let second = Browser::launch(options(&dir, &site)).await;
        let Err(Error::Launch { reason, .. }) = &second else {
            panic!("同一个目录开第二个 Chrome 应该失败：{second:?}");
        };
        assert!(reason.contains("已经有一个 Chrome 在用"), "{reason}");
        assert!(started.elapsed() < Duration::from_secs(10));

        // 正常关闭：所有进程都退出，登录状态（Cookie）存进专属目录。
        first.close().await;
        wait_until("Chrome 进程全部退出", || {
            chrome_processes(&marker) == 0
        })
        .await;

        let (again, _events, _frames) = launch(&dir, &site).await;
        again.navigate(&site.url("/")).await.unwrap();
        eventually(&again, "document.cookie", json!("login=yes")).await;

        // 直接释放：杀掉，也不留孤儿进程。
        drop(again);
        wait_until("释放后 Chrome 进程全部退出", || {
            chrome_processes(&marker) == 0
        })
        .await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn launch_failures_are_explained() {
    let dir = TestDir::new("failures");
    let mut missing = LaunchOptions::new(&dir.0);
    missing.chrome = Some(dir.0.join("没有这个文件"));
    let err = Browser::launch(missing).await.unwrap_err();
    assert!(
        matches!(&err, Error::Launch { reason, .. } if reason.contains("不存在")),
        "{err}"
    );

    // 不是 Chrome 的程序：马上退出，报退出码，不等到期限。
    let mut wrong = LaunchOptions::new(&dir.0);
    wrong.chrome = Some(PathBuf::from("/bin/sh"));
    let started = Instant::now();
    let err = Browser::launch(wrong).await.unwrap_err();
    assert!(
        matches!(&err, Error::Launch { reason, .. } if reason.contains("退出码")),
        "{err}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));

    let mut bad = LaunchOptions::new(&dir.0);
    bad.viewport.width = 0;
    assert!(matches!(Browser::launch(bad).await, Err(Error::Invalid(_))));
}

/// 测量（不设门槛）：输入到出帧的延迟、帧率、每帧字节、无损截图，像素比 1 和 2 各一遍。独占机器跑。
#[tokio::test(flavor = "multi_thread")]
async fn measurements() {
    let _machine = MACHINE.write().await;
    tokio::time::timeout(TEST_LIMIT, async {
        let site = Site::start().await;
        for scale in [1.0, 2.0] {
            let dir = TestDir::new("measure");
            let viewport = Viewport {
                device_scale_factor: scale,
                ..Viewport::default()
            };
            let (browser, _events, mut frames) = launch_with(&dir, &site, viewport).await;
            measure(&browser, &mut frames, &site).await;
            browser.close().await;
        }
    })
    .await
    .unwrap();
}

async fn measure(browser: &Browser, frames: &mut Frames, site: &Site) {
    let viewport = browser.viewport();
    let scale = viewport.device_scale_factor;
    let mut tr = InputTranslator::new(viewport.width, viewport.height, ShortcutKey::Ctrl);
    println!(
        "—— 测量：视口 {}×{}，像素比 {scale}，JPEG 质量 80，每帧取完立刻确认 ——",
        viewport.width, viewport.height
    );

    // 静止的文字页：按键 → 左上角色块换颜色 → 第一张看到新颜色的帧到达。
    browser.navigate(&site.url("/text")).await.unwrap();
    eventually(browser, "document.title", json!("日志")).await;
    browser
        .start_screencast(ScreencastOptions::default())
        .await
        .unwrap();
    // 色块中心（CSS 100,100）在帧里的颜色。
    let flag = |f: &Frame| {
        rgb_at(
            f,
            100 * f.width / viewport.width,
            100 * f.height / viewport.height,
        )
    };
    frame_where(frames, "红色块", |f| is_red(flag(f))).await;
    drain(frames, Duration::from_millis(500)).await;
    let idle = frames_during(frames, Duration::from_secs(1)).await;
    let mut latencies = Vec::new();
    let mut red = true;
    for _ in 0..30 {
        let started = Instant::now();
        tap(browser, &mut tr, KEY_A).await;
        red = !red;
        let want = if red { is_red } else { is_blue };
        let frame = frame_where(frames, "新颜色", |f| want(flag(f))).await;
        latencies.push(frame.received_at.saturating_duration_since(started));
        drain(frames, Duration::from_millis(150)).await;
    }
    latencies.sort();
    println!(
        "输入到出帧（静止文字页，30 次）：p50 {:.1} ms，p95 {:.1} ms，最大 {:.1} ms",
        ms(percentile(&latencies, 50)),
        ms(percentile(&latencies, 95)),
        ms(percentile(&latencies, 100)),
    );
    println!("画面静止 1 秒收到的帧：{idle}");

    // 每一帧都在变的页面：帧率和每帧字节。
    browser.navigate(&site.url("/anim")).await.unwrap();
    eventually(browser, "document.title", json!("日志")).await;
    frames_during(frames, Duration::from_millis(300)).await;
    let window = Duration::from_secs(3);
    let started = Instant::now();
    let mut count = 0_u32;
    let mut bytes = 0_usize;
    let mut decode = Duration::ZERO;
    let mut size = (0, 0);
    while started.elapsed() < window {
        let (frame, ack) = next_frame(frames).await;
        decode += frame.received_at.elapsed();
        ack.ack().unwrap();
        count += 1;
        bytes += frame.encoded_bytes;
        size = (frame.width, frame.height);
    }
    let seconds = started.elapsed().as_secs_f64();
    println!(
        "一直在变的文字页（帧 {}×{}）：{:.1} fps，平均每帧 {:.0} KB（JPEG），收到到解码完平均 {:.1} ms",
        size.0,
        size.1,
        f64::from(count) / seconds,
        bytes as f64 / f64::from(count) / 1024.0,
        ms(decode) / f64::from(count),
    );
    browser.stop_screencast().await.unwrap();

    // 无损截图（静止后补清晰用）。
    browser.navigate(&site.url("/text")).await.unwrap();
    eventually(browser, "document.title", json!("日志")).await;
    let started = Instant::now();
    let shot = browser.capture_lossless().await.unwrap();
    println!(
        "无损截图（PNG，{}×{}）：{:.0} KB，截图加解码 {:.0} ms",
        shot.width,
        shot.height,
        shot.encoded_bytes as f64 / 1024.0,
        ms(started.elapsed()),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn probe_identity() {
    let _machine = MACHINE.read().await;
    let site = Site::start().await;
    let dir = TestDir::new("probe");
    let (browser, _events, _frames) = launch(&dir, &site).await;
    let version = browser
        .cdp()
        .call("Browser.getVersion", serde_json::json!({}), None)
        .await
        .unwrap();
    let ua = version["userAgent"]
        .as_str()
        .unwrap()
        .replace("HeadlessChrome/", "Chrome/");
    let session = browser.active_session_for_tests().unwrap();
    let r = browser
        .cdp()
        .call(
            "Emulation.setUserAgentOverride",
            serde_json::json!({"userAgent": ua}),
            Some(&session),
        )
        .await;
    println!("override: {r:?}");
    browser.navigate(&site.url("/echo")).await.unwrap();
    let page = browser
        .evaluate(
            "(async () => JSON.stringify({ webdriver: navigator.webdriver, ua: navigator.userAgent, \
             brands: navigator.userAgentData && navigator.userAgentData.brands, \
             full: navigator.userAgentData && await navigator.userAgentData.getHighEntropyValues(['fullVersionList','platform','platformVersion']), \
             head: document.body.innerText, \
             worker: await new Promise(r => { const w = new Worker(URL.createObjectURL(new Blob(['postMessage([navigator.userAgent, JSON.stringify(navigator.userAgentData && navigator.userAgentData.brands), navigator.webdriver])']))); w.onmessage = e => r(e.data); }) }))()",
        )
        .await
        .unwrap();
    println!("{}", page.as_str().unwrap());
    let version = browser
        .cdp()
        .call("Browser.getVersion", serde_json::json!({}), None)
        .await
        .unwrap();
    println!("{version}");
}
