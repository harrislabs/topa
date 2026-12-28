//! topa 실행 파일.

// 릴리즈 빌드는 Windows 에서 콘솔 창을 띄우지 않는다.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod edit;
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
    // 앱이 패닉으로 끝나면 이유를 설정 폴더 `crash.log` 에 남긴다(그 뒤 기본 처리는 그대로).
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let trace = std::backtrace::Backtrace::force_capture();
        topa_platform::append_log("crash.log", &format!("앱 패닉 v{}: {info}\n{trace}", env!("CARGO_PKG_VERSION")));
        default_hook(info);
    }));
    // 창을 만들기 전에 셸 메뉴 호스트를 먼저 띄워, 확장 DLL 을 올리는 시간을 앱 시작과 겹친다.
    topa_platform::shell_menu::init_safe_mode(topa_platform::Settings::load().shell_safe);
    topa_platform::shell_menu::prewarm();
    #[cfg(windows)]
    topa_platform::windows::set_app_id();
    application().with_assets(assets::Assets).run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1100.0), px(700.0)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // 시스템 타이틀바를 숨기고 직접 그린다.
                titlebar: Some(TitlebarOptions {
                    title: Some("topa".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.0), px(14.0))),
                }),
                ..Default::default()
            },
            |window, cx| {
                #[cfg(windows)]
                set_window_icons(window);
                cx.new(|cx| {
                    let view = view::TopaView::new(theme::Theme::from_env(), cx);
                    // 창이 활성·비활성이 될 때 다시 그려 포커스 강조를 켜고 끈다.
                    cx.observe_window_activation(window, |this, window, cx| {
                        if window.is_window_active() {
                            this.reload_local_panes(cx);
                        }
                        cx.notify();
                    })
                    .detach();
                    view
                })
            },
        );
        #[cfg(feature = "snapshot")]
        snapshot::schedule(window, cx);
        #[cfg(not(feature = "snapshot"))]
        window.detach_and_log_err(cx);
        cx.activate(true);
    });
}

/// 창이 만들어지면 큰/작은 아이콘을 직접 지정한다(작업 표시줄 아이콘이 옛 그림으로 남는 문제 대비).
#[cfg(windows)]
fn set_window_icons(window: &gpui::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(h) = handle.as_raw()
    {
        topa_platform::windows::set_window_icons(h.hwnd.get());
    }
}
