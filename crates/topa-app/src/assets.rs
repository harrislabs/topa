//! 실행 파일에 담긴 아이콘(SVG). 모두 이 저장소에서 직접 그린 것이다.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

macro_rules! icons {
    ($($variant:ident => $file:literal),* $(,)?) => {
        /// 화면에서 쓰는 아이콘.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        // 창 캡션 아이콘은 macOS 에서는 쓰이지 않는다.
        #[allow(dead_code)]
        pub enum Icon { $($variant),* }

        impl Icon {
            pub fn path(self) -> &'static str {
                match self { $(Icon::$variant => concat!("icons/", $file, ".svg")),* }
            }
        }

        const FILES: &[(&str, &[u8])] = &[
            $((concat!("icons/", $file, ".svg"), include_bytes!(concat!("../assets/icons/", $file, ".svg")))),*
        ];
    };
}

icons! {
    Star => "star",
    Network => "network",
    Folder => "folder",
    ArrowLeft => "arrow-left",
    ArrowRight => "arrow-right",
    ArrowUp => "arrow-up",
    Refresh => "refresh",
    Plus => "plus",
    Close => "close",
    ChevronRight => "chevron-right",
    ChevronUp => "chevron-up",
    ChevronDown => "chevron-down",
    Check => "check",
    Trash => "trash",
    Gear => "gear",
    SetGeneral => "set-general",
    SetAppearance => "set-appearance",
    SetFiles => "set-files",
    SetConnections => "set-connections",
    SetKeys => "set-keys",
    SetAbout => "set-about",
    Search => "search",
    Sidebar => "sidebar",
    WinMin => "win-min",
    WinMax => "win-max",
    WinRestore => "win-restore",
    WinClose => "win-close",
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES.iter().find(|(name, _)| *name == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}
