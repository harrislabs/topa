//! 개발용: 창이 그린 화면을 PNG 로 저장하고 끝낸다. 화면이 잠겨 있어도 동작한다.
//!
//!   cargo run -p topa-app --features snapshot   (TOPA_SNAPSHOT=/경로/화면.png)
//!
//! `TOPA_SNAPSHOT_KEYS` 에 쉼표로 키 이름을 적으면 찍기 전에(클릭을 마친 뒤) 그 키들을 차례로 누른다
//! (`cmd-l` 처럼 `-` 로 수식키를 붙인다). `TOPA_SNAPSHOT_CLICKS="r:x:y,l:x:y,d:x1:y1:x2:y2"` 는 그 자리를 우클릭(r)·클릭(l)·끌어 놓기(d)한다.

use std::time::Duration;

use gpui::{
    App, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Task, WindowHandle, point, prelude::*, px,
};

use crate::view::TopaView;

mod anyhow_result {
    pub use gpui::private::anyhow::Result;
}

pub fn schedule(window: Task<anyhow_result::Result<WindowHandle<TopaView>>>, cx: &mut App) {
    let Some(path) = std::env::var_os("TOPA_SNAPSHOT") else {
        window.detach_and_log_err(cx);
        return;
    };
    cx.spawn(async move |cx| {
        let Ok(handle) = window.await else { return };
        cx.background_executor().timer(Duration::from_millis(std::env::var("TOPA_SNAPSHOT_DELAY").ok().and_then(|v| v.parse().ok()).unwrap_or(2500))).await;
        let clicks: Vec<String> = std::env::var("TOPA_SNAPSHOT_CLICKS")
            .map(|k| k.split(',').filter(|k| !k.is_empty()).map(String::from).collect())
            .unwrap_or_default();
        for click in clicks {
            let mut it = click.split(':');
            let kind = it.next();
            if kind == Some("k") {
                // k:키 — 클릭 사이에 키 하나를 누른다(`k:f2`, `k:shift-end`).
                if let Some(Ok(stroke)) = click.strip_prefix("k:").map(|k| Keystroke::parse_with_os(k, gpui::OperatingSystem::Mac)) {
                    cx.update_window(handle.into(), |_, window, cx| window.dispatch_keystroke(stroke, cx)).ok();
                }
                cx.background_executor().timer(Duration::from_millis(300)).await;
                continue;
            }
            if kind == Some("m") {
                // m:x:y[:대기ms] — 누르지 않고 마우스만 (x,y) 로 옮기고, 그 뒤 대기ms(기본 80) 동안 기다린다.
                let n: Vec<f32> = it.filter_map(|v| v.parse().ok()).collect();
                if let [x, y, ..] = n[..] {
                    let position = point(px(x), px(y));
                    cx.update_window(handle.into(), |_, window, cx| {
                        window.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }),
                            cx,
                        );
                        window.draw(cx).clear(cx);
                    })
                    .ok();
                }
                let wait = n.get(2).copied().unwrap_or(80.0) as u64;
                cx.background_executor().timer(Duration::from_millis(wait)).await;
                continue;
            }
            if kind == Some("c") {
                // c:x:y:n — (x,y) 를 n 번 이어서 누른다(더블클릭은 n=2).
                let n: Vec<f32> = it.filter_map(|v| v.parse().ok()).collect();
                if let [x, y, count] = n[..] {
                    let position = point(px(x), px(y));
                    for i in 1..=count as usize {
                        cx.update_window(handle.into(), |_, window, cx| {
                            let mods = Modifiers::default();
                            window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: mods }), cx);
                            window.draw(cx).clear(cx);
                            window.dispatch_event(
                                PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position, modifiers: mods, click_count: i, first_mouse: false }),
                                cx,
                            );
                            window.dispatch_event(
                                PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers: mods, click_count: i }),
                                cx,
                            );
                        })
                        .ok();
                        cx.background_executor().timer(Duration::from_millis(60)).await;
                    }
                }
                cx.background_executor().timer(Duration::from_millis(300)).await;
                continue;
            }
            if kind == Some("d") {
                // d:x1:y1:x2:y2 — (x1,y1) 에서 눌러 (x2,y2) 까지 끌어 놓는다.
                let n: Vec<f32> = it.filter_map(|v| v.parse().ok()).collect();
                if let [x1, y1, x2, y2] = n[..] {
                    let (a, b) = (point(px(x1), px(y1)), point(px(x2), px(y2)));
                    let mods = Modifiers::default();
                    let steps: Vec<PlatformInput> = vec![
                        PlatformInput::MouseMove(MouseMoveEvent { position: a, pressed_button: None, modifiers: mods }),
                        PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Left,
                            position: a,
                            modifiers: mods,
                            click_count: 1,
                            first_mouse: false,
                        }),
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: point(px(x1 + 4.0), px(y1 + 4.0)),
                            pressed_button: Some(MouseButton::Left),
                            modifiers: mods,
                        }),
                        PlatformInput::MouseMove(MouseMoveEvent { position: b, pressed_button: Some(MouseButton::Left), modifiers: mods }),
                        PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position: b, modifiers: mods, click_count: 1 }),
                    ];
                    for ev in steps {
                        cx.update_window(handle.into(), |_, window, cx| {
                            window.dispatch_event(ev, cx);
                            window.draw(cx).clear(cx);
                        })
                        .ok();
                        cx.background_executor().timer(Duration::from_millis(120)).await;
                    }
                }
                continue;
            }
            if kind == Some("f") || kind == Some("g") {
                // f:x:y:경로|경로 — OS 에서 파일을 끌어와 (x,y) 에 놓는다. g 는 놓지 않고 위에 머문다.
                let rest: Vec<&str> = click.splitn(4, ':').collect();
                if let [_, x, y, path] = rest[..]
                    && let (Ok(x), Ok(y)) = (x.parse::<f32>(), y.parse::<f32>())
                {
                    use gpui::{ExternalPaths, FileDropEvent};
                    let position = point(px(x), px(y));
                    let paths = ExternalPaths(path.split('|').map(std::path::PathBuf::from).collect());
                    let hover_only = kind == Some("g");
                    for ev in [
                        FileDropEvent::Entered { position, paths },
                        FileDropEvent::Pending { position },
                        FileDropEvent::Submit { position },
                    ]
                    .into_iter()
                    .filter(|e| !(hover_only && matches!(e, FileDropEvent::Submit { .. })))
                    {
                        cx.update_window(handle.into(), |_, window, cx| {
                            window.dispatch_event(PlatformInput::FileDrop(ev), cx);
                            window.draw(cx).clear(cx);
                        })
                        .ok();
                        cx.background_executor().timer(Duration::from_millis(150)).await;
                    }
                }
                cx.background_executor().timer(Duration::from_millis(1200)).await;
                continue;
            }
            if kind == Some("m") {
                // m:x:y — 마우스를 그 자리로 옮기기만 한다(hover 모양 확인용).
                let n: Vec<f32> = it.filter_map(|v| v.parse().ok()).collect();
                if let [x, y] = n[..] {
                    let ev = PlatformInput::MouseMove(MouseMoveEvent { position: point(px(x), px(y)), pressed_button: None, modifiers: Modifiers::default() });
                    cx.update_window(handle.into(), |_, window, cx| {
                        window.dispatch_event(ev, cx);
                        window.draw(cx).clear(cx);
                    })
                    .ok();
                    cx.background_executor().timer(Duration::from_millis(200)).await;
                }
                continue;
            }
            let button = match kind {
                Some("r") => MouseButton::Right,
                _ => MouseButton::Left,
            };
            let x: f32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let y: f32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let position = point(px(x), px(y));
            cx.update_window(handle.into(), |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }),
                    cx,
                );
                window.draw(cx).clear(cx);
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers: Modifiers::default(), click_count: 1 }),
                    cx,
                );
            })
            .ok();
            cx.background_executor().timer(Duration::from_millis(400)).await;
        }
        let keys: Vec<String> = std::env::var("TOPA_SNAPSHOT_KEYS")
            .map(|k| k.split(',').filter(|k| !k.is_empty()).map(String::from).collect())
            .unwrap_or_default();
        for key in keys {
            if let Ok(stroke) = Keystroke::parse_with_os(&key, gpui::OperatingSystem::Mac) {
                cx.update_window(handle.into(), |_, window, cx| window.dispatch_keystroke(stroke, cx)).ok();
            }
            cx.background_executor().timer(Duration::from_millis(400)).await;
        }
        cx.update_window(handle.into(), |_, window, cx| {
            {
                // 창이 가려져 있으면 첫 프레임 뒤로 다시 그려지지 않으니, 찍기 직전에 한 번 더 그린다.
                window.draw(cx).clear(cx);
                match window.render_to_image() {
                Ok(img) => {
                    if let Err(e) = img.save(&path) {
                        eprintln!("화면 저장 실패: {e}");
                    }
                }
                Err(e) => eprintln!("화면을 그리지 못함: {e}"),
                }
            }
        })
        .ok();
        cx.update(|cx| cx.quit());
    })
    .detach();
}
