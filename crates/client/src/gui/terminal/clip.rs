//! 终端的复制和粘贴走同一个系统剪贴板（决定逻辑；真正读写系统剪贴板的胶水在 `../terminal_window.rs`）。
//!
//! 起因（产品负责人在 Mac 控制端实测，对端 Windows）：在 Mac 上先复制一段字，打开远程终端打几个字，
//! 右键“复制”再右键“粘贴”，贴出来的是 Mac 上原来的那段。按复现步骤看，最可能的原因是没有选中文字：
//! 右键“复制”只复制选中的文字，没选中时按钮是灰的，点了什么也不做，用户却不知道为什么
//! （对方程序要了鼠标事件时，直接拖动选不中，要按住 Shift，界面也没说）。所以：
//! - 没选中时，菜单里写明为什么不能复制、怎么选（[`copy_hint`]），不再让人点一个没反应的按钮；
//! - 复制和粘贴原来走两条互不相干的路（复制是 `ctx.copy_text`，帧画完才由 egui-winit 自己的句柄写，
//!   写失败只进日志；粘贴另开一个 arboard 句柄现读），这也是隐患：改成复制当场写系统剪贴板、写完读回核对，
//!   粘贴当场读同一个系统剪贴板；写不进去、读回来对不上都告诉用户，不静默。
//!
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

/// 右键菜单里“复制”点不了时给用户的说明：没选中文字就说怎么选。
/// `mouse_taken`：对方程序要了鼠标事件，直接拖动会交给它，按住 Shift 拖动才是选文字。
/// 有选中的文字时返回 `None`（可以复制，不用说明）。
#[must_use]
pub const fn copy_hint(
    s: &Strings,
    has_selection: bool,
    mouse_taken: bool,
) -> Option<&'static str> {
    if has_selection {
        None
    } else if mouse_taken {
        Some(s.term_copy_shift_drag)
    } else {
        Some(s.term_copy_select_first)
    }
}
