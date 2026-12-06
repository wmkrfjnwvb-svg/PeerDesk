//! 终端的复制和粘贴走同一个系统剪贴板（决定逻辑；真正读写系统剪贴板的胶水在 `../terminal_window.rs`）。
//!
//! 根因（产品负责人在 Mac 控制端实测：终端里刚复制，右键“粘贴”贴出来的是更早复制的）：
//! 复制和粘贴原来走两条互不相干的路——
//! - 复制：`ctx.copy_text`，只是登记在这一帧的输出里，帧画完才由 egui-winit 自己持有的剪贴板句柄去写
//!   （Linux 的 Wayland 上是 smithay，别处是 arboard）；
//! - 粘贴：右键菜单另开一个 arboard 句柄现读，键盘粘贴用 egui-winit 在按下那一刻读到的文字。
//!
//! 写和读不是同一个句柄、也不在同一个时刻；写失败只进 egui-winit 的日志，界面照常显示“已复制”，
//! 用户看不到失败，粘贴时就贴出旧内容。这里改成：复制当场写系统剪贴板、写完立刻读回核对，
//! 粘贴当场读同一个系统剪贴板；写不进去、读回来对不上都要告诉用户，不静默。
//! 本模块只有判断逻辑，用 [`TermClipboard`] 隔开真实剪贴板，测试里换成内存版（测试不碰开发者电脑的剪贴板）。

use super::render::{paste_from_menu, PasteFailure};
use super::view::TermView;
use crate::gui::i18n::Strings;

/// 终端用的剪贴板：读和写必须是同一个系统剪贴板。
pub trait TermClipboard {
    /// 读剪贴板里的文字；没有文字是 `Ok(None)`。
    ///
    /// # Errors
    /// 打不开或读不出（原因给用户看）。
    fn read_text(&mut self) -> Result<Option<String>, String>;
    /// 把文字放进剪贴板。
    ///
    /// # Errors
    /// 打不开或写不进（原因给用户看）。
    fn write_text(&mut self, text: &str) -> Result<(), String>;
}

/// 复制为什么没成。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyFailure {
    /// 系统不让写（原因）。
    Write(String),
    /// 写成功了，读回来却不是刚写的：别的程序占着或抢着改了剪贴板。
    ReadBack,
}

/// 把 `text` 写进系统剪贴板，并读回核对（换行符的 `\r\n` 和 `\n` 视为相同，Windows 会转换）。
///
/// # Errors
/// 写不进，或读回来对不上。
pub fn copy(clip: &mut dyn TermClipboard, text: &str) -> Result<(), CopyFailure> {
    clip.write_text(text).map_err(CopyFailure::Write)?;
    let same = |a: &str| a.replace("\r\n", "\n") == text.replace("\r\n", "\n");
    match clip.read_text() {
        Ok(Some(back)) if same(&back) => Ok(()),
        Ok(_) | Err(_) => Err(CopyFailure::ReadBack),
    }
}

/// 复制选中的文字（右键菜单“复制”）。没有选中返回 `None`（什么都不做，也不碰剪贴板）。
pub fn copy_selection(
    view: &TermView,
    clip: &mut dyn TermClipboard,
) -> Option<Result<(), CopyFailure>> {
    view.selection_text().map(|text| copy(clip, &text))
}

/// 粘贴：现读系统剪贴板、贴进终端（程序要求时加括号粘贴的标记）。读不到文字时，
/// 用 `fallback`（键盘粘贴那一刻 egui 读到的）兜底；两边都没有才算失败。
///
/// # Errors
/// 剪贴板里没有文字，或者读不出来。
pub fn paste(
    view: &mut TermView,
    clip: &mut dyn TermClipboard,
    fallback: Option<&str>,
) -> Result<(), PasteFailure> {
    match paste_from_menu(view, || clip.read_text()) {
        Err(_) if fallback.is_some_and(|t| !t.is_empty()) => {
            view.paste(fallback.unwrap_or_default());
            Ok(())
        }
        other => other,
    }
}

/// 一帧里复制、粘贴的结果，窗口据此给用户提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 复制成功。
    Copied,
    /// 复制没成。
    CopyFailed(CopyFailure),
    /// 粘贴没成。
    PasteFailed(PasteFailure),
}

/// 处理这一帧终端区域提出的复制、粘贴请求（先复制后粘贴）。粘贴成功不用提示，字已经出现在终端里。
pub fn handle_requests(
    view: &mut TermView,
    clip: &mut dyn TermClipboard,
    copy_text: Option<&str>,
    paste_event: Option<&str>,
) -> Vec<Outcome> {
    let mut out = Vec::new();
    if let Some(text) = copy_text {
        out.push(match copy(clip, text) {
            Ok(()) => Outcome::Copied,
            Err(e) => Outcome::CopyFailed(e),
        });
    }
    if let Some(text) = paste_event {
        if let Err(e) = paste(view, clip, Some(text)) {
            out.push(Outcome::PasteFailed(e));
        }
    }
    out
}

impl Outcome {
    /// 给用户看的提示文字。
    #[must_use]
    pub fn note(&self, s: &Strings) -> String {
        match self {
            Self::Copied => s.term_copied.to_owned(),
            Self::CopyFailed(CopyFailure::Write(why)) => s.term_copy_failed.replace("{why}", why),
            Self::CopyFailed(CopyFailure::ReadBack) => s.term_copy_readback.to_owned(),
            Self::PasteFailed(PasteFailure::Empty) => s.term_paste_empty.to_owned(),
            Self::PasteFailed(PasteFailure::Unreadable(why)) => {
                s.term_paste_unreadable.replace("{why}", why)
            }
        }
    }
}

#[cfg(test)]
mod tests;
