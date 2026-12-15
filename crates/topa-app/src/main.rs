//! topa 실행 파일.

mod preset;
mod theme;
mod view;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_platform::application;

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1100.0), px(700.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| view::TopaView::new(theme::Theme::from_env())),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
