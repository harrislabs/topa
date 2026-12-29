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
    // 패닉·네이티브 예외·화면 멈춤을 설정 폴더 `crash.log`(와 미니덤프)에 남긴다.
    topa_platform::crash::install(env!("CARGO_PKG_VERSION"));
    // 지난 실행이 우클릭 도중 죽었으면(표지 파일이 남아 있으면) 새 동작을 끄고 단순한 방식으로 시작한다.
    if let Some(trail) = topa_platform::crash::take_menu_crash() {
        let mut s = topa_platform::Settings::load();
        s.shell_recall = false;
        s.shell_prefetch = false;
        s.menu_outside = false;
        s.shell_safe = true;
        let _ = s.save();
        topa_platform::append_log("crash.log", &format!("지난 실행이 우클릭 도중 멈추거나 죽었습니다. 안전한 방식으로 바꿉니다 | 직전: {trail}"));
        view::note_menu_recovery();
    }
    // 창을 만들기 전에 셸 메뉴 호스트를 먼저 띄워, 확장 DLL 을 올리는 시간을 앱 시작과 겹친다.
    let boot = topa_platform::Settings::load();
    topa_platform::shell_menu::init_safe_mode(boot.shell_safe);
    topa_platform::shell_menu::init_items(boot.shell_items);
    topa_platform::shell_menu::set_speculative(boot.shell_prefetch);
    topa_platform::shell_cache::init_cache();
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
