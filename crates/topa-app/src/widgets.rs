//! 여러 곳에서 같이 쓰는 작은 부품. 버튼은 hover 와 "누르는 동안" 모양이 모두 있어야
//! 클릭했는지 눈으로 알 수 있다.

use gpui::{Div, ElementId, Stateful, Svg, div, prelude::*, px, svg, Rgba};

use crate::assets::Icon;
use crate::theme::Theme;

/// `size` 픽셀 정사각형 아이콘. 색은 `color`.
pub fn icon(icon: Icon, size: f32, color: Rgba) -> Svg {
    svg().path(icon.path()).size(px(size)).flex_none().text_color(color)
}

/// 아이콘 하나를 담는 정사각 버튼 바탕. hover 와 눌림 배경, 손가락 커서가 붙어 있다.
pub fn tool_button(id: impl Into<ElementId>, t: Theme, enabled: bool) -> Stateful<Div> {
    let base = div()
        .id(id)
        .w(px(28.0))
        .h(px(28.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.0));
    if enabled {
        base.cursor_pointer().hover(|d| d.bg(t.sel_inactive)).active(|d| d.bg(t.press))
    } else {
        // 쓸 수 없는 버튼은 흐리게 보이고 hover·눌림 반응이 없다.
        base.opacity(0.35)
    }
}

/// 대화상자 버튼: "이름 (단축키)" 를 한 줄로 보여 주고, 괄호 안은 조금 작고 옅게 그린다.
pub fn dialog_button(id: &'static str, label: &'static str, hint: &'static str, fill: Rgba, fg: Rgba) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(14.0))
        .py(px(7.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .bg(fill)
        .text_color(fg)
        .cursor_pointer()
        .child(div().child(label))
        .when(!hint.is_empty(), |d| d.child(div().text_size(px(11.0)).opacity(0.75).child(format!("({hint})"))))
}

/// 켜고 끄는 스위치(40×22). 켜짐은 강조색, 꺼짐은 회색 바탕에 동그라미가 왼쪽에 있다.
pub fn switch(id: impl Into<ElementId>, on: bool, t: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .w(px(40.0))
        .h(px(22.0))
        .flex_none()
        .rounded(px(11.0))
        .cursor_pointer()
        .bg(if on { t.accent } else { t.press })
        .child(div().absolute().top(px(2.0)).left(px(if on { 20.0 } else { 2.0 })).w(px(18.0)).h(px(18.0)).rounded(px(9.0)).bg(gpui::rgb(0xffffff)))
}

/// 분할 버튼 안의 한 칸. 고른 칸은 본문색 바탕에 굵게, 나머지는 옅게 그린다.
pub fn segment(id: impl Into<ElementId>, label: &'static str, on: bool, t: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .whitespace_nowrap()
        .when(on, |d| d.bg(t.bg).text_color(t.text).font_weight(gpui::FontWeight::SEMIBOLD).shadow_sm())
        .when(!on, |d| d.text_color(t.text2).hover(|d| d.text_color(t.text)))
        .child(label)
}
