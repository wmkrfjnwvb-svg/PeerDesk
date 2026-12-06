//! PeerDesk 专属 Chrome：在被控端为某个人开一个后台 Chrome（`--headless=new`、专属的用户数据目录），
//! 用 Chrome 调试协议（CDP）的管道连接取画面、发输入、管标签，并且套上安全规则。
//!
//! 设计见 `docs/research/S-shared-chrome.md`，调研和实测见 `docs/research/S-shared-chrome-mac.md`。
//! 这个 crate 不依赖界面和网络层，可以单独测试（`cargo test -p peerdesk-browser`，要有 Chrome，
//! 用环境变量 `PEERDESK_CHROME` 指定，或者装在系统的标准位置）。
//!
//! 用法：
//! ```no_run
//! # async fn demo() -> Result<(), peerdesk_browser::Error> {
//! use peerdesk_browser::{Browser, LaunchOptions, ScreencastOptions};
//! let (browser, mut events, mut frames) = Browser::launch(LaunchOptions::new("/path/to/dir")).await?;
//! browser.navigate("https://example.com").await?;
//! browser.start_screencast(ScreencastOptions::default()).await?;
//! if let Some(Ok((frame, ack))) = frames.next().await {
//!     // 交给编码器，编完再确认，Chrome 才发下一帧。
//!     ack.ack()?;
//! }
//! # let _ = events.try_next();
//! browser.close().await;
//! # Ok(())
//! # }
//! ```

pub mod addr;
mod browser;
pub mod cdp;
mod error;
mod frame;
pub mod input;
mod launcher;
mod proxy;
mod spawn;
pub mod url;

#[cfg(test)]
#[cfg(unix)]
mod live_tests;

pub use browser::{
    Browser, BrowserEvent, BrowserEvents, DialogKind, DownloadState, FrameAck, Frames,
    ScreencastOptions, TabId, TabInfo,
};
pub use error::Error;
pub use frame::Frame;
pub use input::{BrowserInput, InputTranslator, KeyInput, Modifiers, MouseButton, ShortcutKey};
pub use launcher::{find_chrome, LaunchOptions, Viewport, CHROME_ENV};
