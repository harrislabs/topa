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
    /// 포커스가 없는 패널의 본문·줄무늬·탭 줄 색. 포커스 패널(`bg`)보다 한 단계 회색이다.
    pub bg_dim: Rgba,
    pub bg_alt_dim: Rgba,
    pub toolbar_dim: Rgba,
    /// 포커스가 없는 패널의 선택 행. 줄무늬와 구분되도록 푸른 기가 도는 회색.
    pub sel_dim: Rgba,
    /// 사이드바 구역 사이 구분선.
    pub divider: Rgba,
}

impl Theme {
    pub fn light() -> Self {
        Self {
            bg: rgb(0xffffff),
            bg_alt: rgb(0xf7f7f8),
            toolbar: rgb(0xf4f4f5),
            sidebar: rgb(0xececee),
            gap: rgb(0xe2e2e6),
            text: rgb(0x1d1d1f),
            text2: rgb(0x6e6e73),
            line: rgb(0xe3e3e6),
            accent: rgb(0x0a64f0),
            accent_soft: rgb(0xdbe8fd),
            sel_inactive: rgb(0xe1e1e4),
            press: rgb(0xcfcfd4),
            folder: rgb(0x5ba8f5),
            file: rgb(0xc7c7cc),
            bg_dim: rgb(0xf3f3f5),
            bg_alt_dim: rgb(0xeaeaed),
            toolbar_dim: rgb(0xe9e9ec),
            sel_dim: rgb(0xc9d3e6),
            divider: rgb(0xcdcdd3),
        }
    }

    pub fn dark() -> Self {
        Self {
            bg: rgb(0x2a2a2e),
            bg_alt: rgb(0x303034),
            toolbar: rgb(0x323236),
            sidebar: rgb(0x262628),
            gap: rgb(0x161618),
            text: rgb(0xf2f2f4),
            text2: rgb(0x9a9aa1),
            line: rgb(0x38383c),
            accent: rgb(0x3d8bff),
            accent_soft: rgb(0x1f3c66),
            sel_inactive: rgb(0x3a3a3e),
            press: rgb(0x4c4c52),
            folder: rgb(0x4d97e6),
            file: rgb(0x5a5a60),
            bg_dim: rgb(0x1e1e21),
            bg_alt_dim: rgb(0x242427),
            toolbar_dim: rgb(0x28282b),
            sel_dim: rgb(0x38465e),
            divider: rgb(0x45454b),
        }
    }

    /// 패널 하나를 그릴 색. 포커스가 있으면 그대로, 없으면 본문을 회색 톤으로 눌러 어느 패널이 활성인지 한눈에 보이게 한다.
    pub fn for_pane(self, focused: bool) -> Self {
        if focused {
            self
        } else {
            Self { bg: self.bg_dim, bg_alt: self.bg_alt_dim, toolbar: self.toolbar_dim, ..self }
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
