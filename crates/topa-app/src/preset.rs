//! 툴바의 레이아웃 아이콘 하나에 대응하는 프리셋.

use topa_core::{Layout, Location};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Preset {
    One,
    Cols2,
    Cols3,
    Rows2,
    Grid,
    MainLeft,
    MainTop,
}

impl Preset {
    pub const ALL: [Preset; 7] = [
        Preset::One,
        Preset::Cols2,
        Preset::Cols3,
        Preset::Rows2,
        Preset::Grid,
        Preset::MainLeft,
        Preset::MainTop,
    ];

    /// 설정 파일에 적는 이름.
    pub fn key(self) -> &'static str {
        match self {
            Preset::One => "one",
            Preset::Cols2 => "cols2",
            Preset::Cols3 => "cols3",
            Preset::Rows2 => "rows2",
            Preset::Grid => "grid",
            Preset::MainLeft => "main_left",
            Preset::MainTop => "main_top",
        }
    }

    pub fn from_key(key: &str) -> Option<Preset> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    pub fn build(self, location: Location) -> Layout {
        match self {
            Preset::One => Layout::single(location),
            Preset::Cols2 => Layout::columns(2, location),
            Preset::Cols3 => Layout::columns(3, location),
            Preset::Rows2 => Layout::rows(2, location),
            Preset::Grid => Layout::grid_2x2(location),
            Preset::MainLeft => Layout::main_left(location),
            Preset::MainTop => Layout::main_top(location),
        }
    }

    /// 아이콘에 그릴 패널 사각형. (x, y, w, h), 0..1 비율.
    pub fn rects(self) -> &'static [(f32, f32, f32, f32)] {
        const T: f32 = 1.0 / 3.0;
        match self {
            Preset::One => &[(0.0, 0.0, 1.0, 1.0)],
            Preset::Cols2 => &[(0.0, 0.0, 0.5, 1.0), (0.5, 0.0, 0.5, 1.0)],
            Preset::Cols3 => &[(0.0, 0.0, T, 1.0), (T, 0.0, T, 1.0), (2.0 * T, 0.0, T, 1.0)],
            Preset::Rows2 => &[(0.0, 0.0, 1.0, 0.5), (0.0, 0.5, 1.0, 0.5)],
            Preset::Grid => &[
                (0.0, 0.0, 0.5, 0.5),
                (0.5, 0.0, 0.5, 0.5),
                (0.0, 0.5, 0.5, 0.5),
                (0.5, 0.5, 0.5, 0.5),
            ],
            Preset::MainLeft => &[(0.0, 0.0, 0.5, 1.0), (0.5, 0.0, 0.5, 0.5), (0.5, 0.5, 0.5, 0.5)],
            Preset::MainTop => &[(0.0, 0.0, 1.0, 0.5), (0.0, 0.5, 0.5, 0.5), (0.5, 0.5, 0.5, 0.5)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip() {
        for p in Preset::ALL {
            assert_eq!(Preset::from_key(p.key()), Some(p));
        }
        assert_eq!(Preset::from_key("???"), None);
    }
}
