//! topa 실행 파일.

// 릴리즈 빌드는 Windows 에서 콘솔 창을 띄우지 않는다.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod i18n;
mod listing;
mod preset;
#[cfg(feature = "snapshot")]
mod snapshot;
mod theme;
mod view;
mod widgets;

use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*, px, size};
use gpui_platform::application;

fn main() {
    // 셸 확장 DLL 을 앱과 떼어 놓으려고, 같은 실행 파일을 메뉴 호스트로 한 번 더 띄운다.
    if std::env::args().nth(1).as_deref() == Some("--shell-host") {
        std::process::exit(topa_platform::shell_menu::run_host());
    }
    application().with_assets(assets::Assets).run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1100.0), px(700.0)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // 시스템 타이틀바를 숨기고 직접 그린다.
                titlebar: Some(TitlebarOptions {
                    title: Some("topa".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.0), px(12.0))),
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|cx| view::TopaView::new(theme::Theme::from_env(), cx)),
        );
        #[cfg(feature = "snapshot")]
        snapshot::schedule(window, cx);
        #[cfg(not(feature = "snapshot"))]
        window.detach_and_log_err(cx);
        cx.activate(true);
    });
}
