//! 单次观看请求的发送帧率上限。View 流宽为 0、高为 0xf1xx 的记录只表示帧率。

/// 线上编号固定，不能随菜单顺序改变。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ViewFps {
    #[default]
    Adaptive = 0,
    Fps30 = 1,
    Fps60 = 2,
    Fps144 = 3,
    Fps240 = 4,
    Fps360 = 5,
}

impl ViewFps {
    pub const ALL: [Self; 6] = [
        Self::Adaptive,
        Self::Fps30,
        Self::Fps60,
        Self::Fps144,
        Self::Fps240,
        Self::Fps360,
    ];

    /// 自适应不额外限帧，任何选择都不能放宽被控端限制。
    #[must_use]
    pub const fn cap(self) -> Option<u32> {
        match self {
            Self::Adaptive => None,
            Self::Fps30 => Some(30),
            Self::Fps60 => Some(60),
            Self::Fps144 => Some(144),
            Self::Fps240 => Some(240),
            Self::Fps360 => Some(360),
        }
    }

    /// 对应四字节 View 记录的后两个字节，前两字节固定为零。
    #[must_use]
    pub const fn code(self) -> u16 {
        u16::from_be_bytes([0xf1, self as u8])
    }

    /// 包括尚未定义的帧率编号，不能让它们清掉尺寸设置。
    #[must_use]
    pub const fn reserved((w, h): (u16, u16)) -> bool {
        w == 0 && h & 0xff00 == 0xf100
    }

    #[must_use]
    pub fn from_code(code: u16) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.code() == code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_fps_codes_are_fixed_and_separate_from_resolution() {
        for ((code, cap), choice) in (0xf100..=0xf105)
            .zip([None, Some(30), Some(60), Some(144), Some(240), Some(360)])
            .zip(ViewFps::ALL)
        {
            assert_eq!(choice.code(), code);
            assert_eq!(choice.cap(), cap);
            assert_eq!(ViewFps::from_code(code), Some(choice));
            assert!(ViewFps::reserved((0, code)));
            assert!(!ViewFps::reserved((640, code)));
        }
        assert!(!ViewFps::reserved((0, 0xf001)));
        assert!(ViewFps::reserved((0, 0xf1ff)));
        for unknown in [0, 30, 360, 0xf001, 0xf106, 0xf1ff] {
            assert!(ViewFps::from_code(unknown).is_none());
        }
    }
}
