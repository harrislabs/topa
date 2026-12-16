//! 색 팔레트. 밝은 회색 사이드바, 흰 본문, 선명한 파란 강조색의 라이트/다크 두 벌.

use gpui::{Rgba, rgb};

#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Rgba,
    pub bg_alt: Rgba,
    pub toolbar: Rgba,
    pub sidebar: Rgba,
    pub gap: Rgba,
    pub text: Rgba,
    pub text2: Rgba,
    pub line: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub sel_inactive: Rgba,
    /// 버튼을 누르고 있는 동안의 배경. hover(`sel_inactive`)보다 한 단계 진하다.
    pub press: Rgba,
    pub folder: Rgba,
    pub file: Rgba,
}

impl Theme {
    pub fn light() -> Self {
        Self {
            bg: rgb(0xffffff),
            bg_alt: rgb(0xf7f7f8),
            toolbar: rgb(0xf4f4f5),
            sidebar: rgb(0xececee),
            gap: rgb(0xd9d9dc),
            text: rgb(0x1d1d1f),
            text2: rgb(0x6e6e73),
            line: rgb(0xe3e3e6),
            accent: rgb(0x0a64f0),
            accent_soft: rgb(0xdbe8fd),
            sel_inactive: rgb(0xe1e1e4),
            press: rgb(0xcfcfd4),
            folder: rgb(0x5ba8f5),
            file: rgb(0xc7c7cc),
        }
    }

    pub fn dark() -> Self {
        Self {
            bg: rgb(0x1e1e20),
            bg_alt: rgb(0x252528),
            toolbar: rgb(0x2b2b2e),
            sidebar: rgb(0x262628),
            gap: rgb(0x121213),
            text: rgb(0xf2f2f4),
            text2: rgb(0x9a9aa1),
            line: rgb(0x38383c),
            accent: rgb(0x3d8bff),
            accent_soft: rgb(0x1f3c66),
            sel_inactive: rgb(0x3a3a3e),
            press: rgb(0x4c4c52),
            folder: rgb(0x4d97e6),
            file: rgb(0x5a5a60),
        }
    }

    /// `TOPA_THEME=dark` 이면 다크, 아니면 라이트.
    pub fn from_env() -> Self {
        match std::env::var("TOPA_THEME").as_deref() {
            Ok("dark") => Self::dark(),
            _ => Self::light(),
        }
    }
}
