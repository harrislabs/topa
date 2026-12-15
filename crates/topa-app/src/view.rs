//! 메인 화면. `topa_core::Layout` 트리를 그대로 GPUI 요소로 그린다.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, MouseButton, ParentElement, Render, Rgba,
    Styled, Window, WindowControlArea, div, prelude::*, px,
};
use topa_core::{Axis, Entry, EntryKind, Layout, LayoutNode, Location, Pane, PaneId, Vfs};
use topa_platform::LocalVfs;

use crate::preset::Preset;
use crate::theme::Theme;

const MAX_ROWS: usize = 300;

pub struct TopaView {
    theme: Theme,
    preset: Preset,
    layout: Layout,
    dirs: Vec<PathBuf>,
    entries: HashMap<PaneId, Vec<Entry>>,
    home: PathBuf,
}

impl TopaView {
    pub fn new(theme: Theme) -> Self {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut dirs: Vec<PathBuf> = ["", "Documents", "Downloads", "Desktop", "Pictures"]
            .iter()
            .map(|d| home.join(d))
            .filter(|p| p.is_dir())
            .collect();
        if dirs.is_empty() {
            dirs.push(PathBuf::from("."));
        }
        let mut view = Self {
            theme,
            preset: Preset::Grid,
            layout: Layout::single(Location::local(".")),
            dirs,
            entries: HashMap::new(),
            home,
        };
        view.apply_preset(Preset::Grid);
        view
    }

    fn apply_preset(&mut self, preset: Preset) {
        self.preset = preset;
        self.layout = preset.build(Location::local("."));
        for (i, id) in self.layout.pane_ids().into_iter().enumerate() {
            let dir = &self.dirs[i % self.dirs.len()];
            if let Some(pane) = self.layout.pane_mut(id) {
                pane.tabs[0].location = Location::local(&dir.to_string_lossy());
            }
        }
        self.refresh();
    }

    fn refresh(&mut self) {
        self.entries.clear();
        for id in self.layout.pane_ids() {
            let Some(pane) = self.layout.pane_mut(id) else { continue };
            let loc = pane.active_tab().location.clone();
            let mut list = LocalVfs.list(&loc).unwrap_or_default();
            list.retain(|e| !e.name.starts_with('.'));
            list.sort_by_key(|e| (e.kind != EntryKind::Dir, e.name.to_lowercase()));
            list.truncate(MAX_ROWS);
            self.entries.insert(id, list);
        }
    }

    // ---- 타이틀바 ----

    /// 직접 그리는 타이틀바. macOS 는 신호등 버튼이 왼쪽에 남고,
    /// 그 밖의 OS 는 오른쪽에 최소화/최대화/닫기 버튼을 그린다.
    fn titlebar(&self) -> impl IntoElement {
        let t = self.theme;
        let left_pad = if cfg!(target_os = "macos") { 92.0 } else { 12.0 };
        let bar = div()
            .window_control_area(WindowControlArea::Drag)
            .h(px(36.0))
            .flex_none()
            .flex()
            .items_center()
            .pl(px(left_pad))
            .bg(t.toolbar)
            .border_b_1()
            .border_color(t.line)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("topa"))
            .child(div().flex_1());
        #[cfg(not(target_os = "macos"))]
        let bar = {
            let button = |id: &'static str, glyph: &'static str, area: WindowControlArea| {
                div()
                    .id(id)
                    .window_control_area(area)
                    .w(px(46.0))
                    .h(px(36.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(t.text2)
                    .hover(|d| {
                        if area == WindowControlArea::Close {
                            d.bg(gpui::rgb(0xe81123)).text_color(gpui::rgb(0xffffff))
                        } else {
                            d.bg(t.sel_inactive)
                        }
                    })
                    .child(glyph)
            };
            bar.child(button("win-min", "—", WindowControlArea::Min))
                .child(button("win-max", "▢", WindowControlArea::Max))
                .child(button("win-close", "✕", WindowControlArea::Close))
        };
        bar
    }

    // ---- 툴바 ----

    fn layout_icon(&self, preset: Preset, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let on = preset == self.preset;
        let (w, h) = (18.0_f32, 14.0_f32);
        let mut icon = div().relative().w(px(w)).h(px(h));
        for &(x, y, rw, rh) in preset.rects() {
            icon = icon.child(
                div()
                    .absolute()
                    .left(px(x * w + 0.75))
                    .top(px(y * h + 0.75))
                    .w(px(rw * w - 1.5))
                    .h(px(rh * h - 1.5))
                    .rounded(px(2.0))
                    .border_1()
                    .border_color(if on { t.accent } else { t.text2 })
                    .bg(if on { t.accent_soft } else { t.bg }),
            );
        }
        div()
            .id(("preset", preset as usize))
            .w(px(30.0))
            .h(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .when(on, |d| d.bg(t.accent_soft))
            .hover(|d| d.bg(t.sel_inactive))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.apply_preset(preset);
                cx.notify();
            }))
            .child(icon)
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let mut icons = div().flex().gap(px(2.0));
        for p in Preset::ALL {
            icons = icons.child(self.layout_icon(p, cx));
        }
        div()
            .h(px(42.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(12.0))
            .bg(t.toolbar)
            .border_b_1()
            .border_color(t.line)
            .child(div().text_color(t.text2).child("‹   ›   ↑"))
            .child(
                div()
                    .flex()
                    .p(px(2.0))
                    .rounded(px(7.0))
                    .bg(t.sel_inactive)
                    .text_color(t.text2)
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(t.bg)
                            .text_color(t.text)
                            .child("목록"),
                    )
                    .child(div().px(px(10.0)).py(px(3.0)).child("아이콘")),
            )
            .child(div().w(px(1.0)).h(px(18.0)).bg(t.line))
            .child(icons)
    }

    // ---- 사이드바 ----

    fn sidebar(&self) -> impl IntoElement {
        let t = self.theme;
        let heading = |s: &str| {
            div()
                .mt(px(12.0))
                .mb(px(4.0))
                .px(px(8.0))
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text2)
                .child(s.to_string())
        };
        let item = |name: String, color: Rgba, on: bool| {
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .when(on, |d| d.bg(t.sel_inactive))
                .child(div().w(px(12.0)).h(px(12.0)).rounded(px(3.0)).bg(color))
                .child(name)
        };
        let mut favorites = div().flex().flex_col();
        for d in &self.dirs {
            let name = if *d == self.home {
                "홈".to_string()
            } else {
                d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            };
            favorites = favorites.child(item(name, t.accent, false));
        }
        div()
            .w(px(208.0))
            .flex_none()
            .flex()
            .flex_col()
            .p(px(8.0))
            .bg(t.sidebar)
            .border_r_1()
            .border_color(t.line)
            .child(heading("즐겨찾기"))
            .child(favorites)
            .child(heading("위치"))
            .child(item("로컬 디스크".into(), rgb_gray(), false))
    }

    // ---- 분할 트리 ----

    fn node(&self, node: &LayoutNode, cx: &mut Context<Self>) -> AnyElement {
        match node {
            LayoutNode::Pane(p) => self.pane(p, cx).into_any_element(),
            LayoutNode::Split { axis, children } => {
                let t = self.theme;
                let mut d = div().flex().size_full().gap(px(2.0)).bg(t.gap);
                d = match axis {
                    Axis::Horizontal => d.flex_row(),
                    Axis::Vertical => d.flex_col(),
                };
                for c in children {
                    d = d.child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .overflow_hidden()
                            .child(self.node(&c.node, cx)),
                    );
                }
                d.into_any_element()
            }
        }
    }

    fn pane(&self, pane: &Pane, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let id = pane.id;
        let focused = self.layout.focus() == id;
        let target = !focused && self.layout.copy_target() == Some(id);
        let loc = pane.active_tab().location.clone();
        let path = loc.path().to_string();
        let parts: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
        let title = parts.last().copied().unwrap_or("/").to_string();

        let mut crumb = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(5.0))
            .text_size(px(12.0))
            .text_color(t.text2)
            .border_b_1()
            .border_color(t.line)
            .overflow_hidden();
        let n = parts.len();
        for (i, part) in parts.iter().enumerate().skip(n.saturating_sub(4)) {
            if i + 1 == n {
                crumb = crumb.child(div().text_color(t.text).child(part.to_string()));
            } else {
                crumb = crumb.child(part.to_string()).child("›");
            }
        }

        let tabs = div()
            .flex()
            .flex_none()
            .h(px(28.0))
            .px(px(6.0))
            .pt(px(4.0))
            .bg(t.toolbar)
            .border_b_1()
            .border_color(t.line)
            .child(
                div()
                    .px(px(12.0))
                    .py(px(3.0))
                    .rounded_t(px(6.0))
                    .bg(t.bg)
                    .border_1()
                    .border_b_0()
                    .border_color(t.line)
                    .text_color(t.text)
                    .child(title),
            );

        let header = div()
            .flex()
            .px(px(10.0))
            .py(px(4.0))
            .text_size(px(11.0))
            .text_color(t.text2)
            .border_b_1()
            .border_color(t.line)
            .child(div().flex_1().child("이름"))
            .child(div().w(px(80.0)).flex_none().flex().justify_end().child("크기"));

        let mut list = div().flex().flex_col().flex_1().overflow_hidden().child(header);
        for (i, e) in self.entries.get(&id).into_iter().flatten().enumerate() {
            let is_dir = e.kind == EntryKind::Dir;
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(3.0))
                    .when(i % 2 == 1, |d| d.bg(t.bg_alt))
                    .child(
                        div()
                            .w(px(if is_dir { 14.0 } else { 11.0 }))
                            .h(px(if is_dir { 11.0 } else { 14.0 }))
                            .flex_none()
                            .rounded(px(2.0))
                            .bg(if is_dir { t.folder } else { t.file }),
                    )
                    .child(div().flex_1().truncate().child(e.name.clone()))
                    .child(
                        div()
                            .w(px(80.0))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .text_color(t.text2)
                            .child(if is_dir { "—".to_string() } else { human_size(e.size) }),
                    ),
            );
        }

        div()
            .id(("pane", id as usize))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg)
            .when(focused, |d| d.border_2().border_color(t.accent))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.layout.set_focus(id);
                    cx.notify();
                }),
            )
            .child(tabs)
            .child(crumb)
            .child(list)
            .when(target, |d| {
                d.child(
                    div()
                        .absolute()
                        .right(px(8.0))
                        .top(px(6.0))
                        .px(px(6.0))
                        .rounded(px(8.0))
                        .text_size(px(10.0))
                        .bg(t.accent_soft)
                        .text_color(t.accent)
                        .child("복사 대상"),
                )
            })
    }
}

fn rgb_gray() -> Rgba {
    gpui::rgb(0x8e8e93)
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[i]) }
}

impl Render for TopaView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let status = format!(
            "패널 {}개 · 포커스 {}",
            self.layout.pane_count(),
            self.layout.focus() + 1
        );
        let root = self.node(self.layout.root(), cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg)
            .text_color(t.text)
            .text_size(px(13.0))
            .child(self.titlebar())
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .child(self.sidebar())
                    .child(div().flex_1().min_w(px(0.0)).child(root)),
            )
            .child(
                div()
                    .h(px(26.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(12.0))
                    .bg(t.toolbar)
                    .border_t_1()
                    .border_color(t.line)
                    .text_size(px(12.0))
                    .text_color(t.text2)
                    .child(status),
            )
    }
}
