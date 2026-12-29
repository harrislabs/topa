//! 우클릭 메뉴 상자의 배치와 그리기. 상자는 앱 창 안에 그릴 수도 있고, 창 가장자리에서 잘리지 않게
//! 상자마다 OS 팝업 창(`WindowKind::PopUp`)으로 띄울 수도 있다. 둘이 같은 배치·그리기 코드를 쓴다.
//! `view.rs` 의 자식 모듈이라 `TopaView` 의 비공개 필드를 그대로 읽는다.

use super::*;
use gpui::{AnyWindowHandle, App, Entity, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions};

/// 메뉴 상자 한 장의 자리와 크기. 좌표는 배치 영역(창 안 또는 화면) 기준.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct PanelGeo {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// 상자 한 장을 담는 OS 팝업 창의 내용. 상태는 모두 `TopaView` 가 쥐고, 이 뷰는 그걸 그리기만 한다.
pub(super) struct MenuPopup {
    app: Entity<TopaView>,
    key: usize,
    geo: PanelGeo,
}

impl MenuPopup {
    fn new(app: Entity<TopaView>, key: usize, geo: PanelGeo, cx: &mut Context<Self>) -> Self {
        // 본창 상태(강조·하위 메뉴)가 바뀔 때마다 같이 다시 그린다.
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        Self { app, key, geo }
    }
}

impl Render for MenuPopup {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let key = self.key;
        // 창을 다시 만들지 않고 크기만 바꾼 경우를 위해 늘 최신 자리를 본창에서 읽는다.
        let geo = self.app.read(cx).popup_want.get(key).copied().unwrap_or(self.geo);
        self.app.update(cx, |app, cx| app.menu_panel(key, geo, 0.0, true, cx))
    }
}

/// 열려 있는 팝업 창 하나.
pub(super) struct PopupWin {
    uid: u64,
    geo: PanelGeo,
    /// 창은 비동기로 열리므로 처음에는 없다.
    handle: Option<AnyWindowHandle>,
}

const ITEM_H: f32 = 28.0;
const SEP_H: f32 = 9.0;

fn shell_item_h(i: &topa_platform::shell_menu::ShellItem) -> f32 {
    if i.separator { SEP_H } else { ITEM_H }
}

impl TopaView {
    /// 한 줄 글자 수로 어림한 상자 폭(한글·전각은 2칸으로 센다).
    fn menu_width_for(items: &[topa_platform::shell_menu::ShellItem], min: f32, vw: f32) -> f32 {
        let longest = items
            .iter()
            .map(|i| i.label.chars().map(|c| if c.is_ascii() { 7.0 } else { 13.0 }).sum::<f32>())
            .fold(0.0, f32::max);
        min.max(longest + 70.0).min((vw - 16.0).max(200.0))
    }

    /// 메뉴 상자들의 자리. `pos` 는 클릭 자리, `vw`·`vh` 는 배치 영역의 크기(같은 좌표계).
    /// 0 번은 우클릭 메뉴 카드이고 `k + 1` 번은 `k` 단계 하위 메뉴다.
    pub(super) fn menu_geometry(&self, pos: (f32, f32), vw: f32, vh: f32) -> Vec<PanelGeo> {
        let Some(m) = self.menu.as_ref() else { return Vec::new() };
        let rows = self.menu_rows(m.kind);
        let trail: Vec<usize> = self.shell.as_ref().map(|s| s.trail.clone()).unwrap_or_default();
        let main_rows_h: f32 = rows.iter().map(|r| if r.is_some() { ITEM_H } else { SEP_H }).sum();
        let top_items: &[topa_platform::shell_menu::ShellItem] =
            self.shell.as_ref().and_then(|s| s.level_items(0)).unwrap_or(&[]);
        // 탐색기 항목이 아직 없거나 오류면 안내 한 줄(약 34px)만 더한다. 실제로 넘칠 때만 올린다.
        let shell_h = match self.shell.as_ref() {
            None => 0.0,
            Some(s) if s.error.is_none() && s.level_items(0).is_some() => {
                // 지난번 항목을 보이는 중이면 맨 아래 안내 한 줄이 붙는다.
                let waiting = if s.menu.is_none() && s.stale.is_some() { 30.0 } else { 0.0 };
                top_items.iter().map(shell_item_h).sum::<f32>() + waiting
            }
            Some(_) => 34.0,
        };
        // 위치는 탐색기 항목이 몇 개든(늦게 읽혀도) 바뀌지 않게 클릭 자리에 고정한다. 우리 메뉴와 탐색기 줄 몇 개가 보일 만큼만
        // 아래쪽 여백을 지키고, 그보다 긴 부분은 카드 안에서 스크롤한다.
        let keep_shell = if self.shell.is_some() { shell_h.min(KEEP_SHELL_H) } else { 0.0 };
        let top = pos.1.min((vh - menu_height(&rows) - keep_shell - 8.0).max(8.0));
        let width = Self::menu_width_for(top_items, menu_width(m.kind), vw).min((vw - 16.0).max(200.0));
        let left = pos.0.min((vw - width - 8.0).max(8.0));
        // 카드 높이: 우리 항목 + (탐색기 줄이 있으면) 구분선과 줄들. 넘치면 화면 안으로 줄이고 안에서 스크롤한다.
        let shell_part = match self.shell.as_ref() {
            None => 0.0,
            Some(s) => {
                let body = match s.level_items(0) {
                    Some(items) if s.error.is_none() && !items.is_empty() => shell_h,
                    _ => 34.0,
                };
                SEP_H + body
            }
        };
        let card_h = (menu_height(&rows) + shell_part + 2.0).min((vh - top - 8.0).max(120.0));
        let mut out = vec![PanelGeo { left, top, width, height: card_h }];

        if let Some(state) = self.shell.as_ref() {
            let (mut pl, mut pt, mut pw) = (left, top, width);
            for (k, &row) in trail.iter().enumerate() {
                let (Some(parent), Some(children)) = (state.level_items(k), state.level_items(k + 1)) else { break };
                let above: f32 = parent[..row.min(parent.len())].iter().map(shell_item_h).sum();
                let scrolled = if k == 0 { f32::from(self.menu_scroll.offset().y) } else { 0.0 };
                let row_top = pt + 7.0 + above + scrolled + if k == 0 { main_rows_h + 9.0 } else { 0.0 };
                let est = 14.0 + if children.is_empty() { ITEM_H } else { children.iter().map(shell_item_h).sum::<f32>() };
                let sw = Self::menu_width_for(children, 180.0, vw);
                let sl = if pl + pw - 2.0 + sw <= vw - 8.0 { pl + pw - 2.0 } else { (pl - sw + 2.0).max(8.0) };
                let st = (row_top - 7.0).min(vh - est - 8.0).max(8.0);
                out.push(PanelGeo { left: sl, top: st, width: sw, height: (est + 2.0).min((vh - st - 8.0).max(120.0)) });
                (pl, pt, pw) = (sl, st, sw);
            }
        }
        out
    }

    /// 메뉴 상자 한 장을 그린다. `popup` 이면 자기 창 안(0,0)에 창 크기로, 아니면 `geo` 자리에 절대 위치로 그린다.
    /// `vh` 는 창 안 그리기에서 길어진 상자를 화면 안으로 제한하는 데 쓴다.
    pub(super) fn menu_panel(&self, key: usize, geo: PanelGeo, vh: f32, popup: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let Some(m) = self.menu.as_ref() else { return div().into_any_element() };
        if key == 0 {
            topa_platform::crash::crumb("메뉴 그림");
        }
        let rows = self.menu_rows(m.kind);
        let trail: Vec<usize> = self.shell.as_ref().map(|s| s.trail.clone()).unwrap_or_default();
        let deepest = trail.len();
        let main_base = rows.len();
        let note = |text: String| div().flex_none().px(px(14.0)).py(px(6.0)).text_size(px(12.0)).text_color(t.text2).child(text);
        let hover = m.hover;

        // 탐색기(셸) 항목 줄들. `level` 은 펼쳐진 단계(0 은 우클릭 메뉴 아래에 이어 붙는 최상위)다.
        // 강조는 가장 안쪽 단계에서는 키보드·마우스 번호를, 그보다 바깥 단계에서는 펼쳐 둔 줄을 따른다.
        let level_rows = |level: usize,
                          items: &[topa_platform::shell_menu::ShellItem],
                          loading: bool,
                          cx: &mut Context<Self>|
         -> Vec<AnyElement> {
            let mut out: Vec<AnyElement> = Vec::new();
            if items.is_empty() && loading {
                out.push(note(tr("불러오는 중…").into()).into_any_element());
            }
            let base = if level == 0 { main_base } else { 0 };
            let any_checked = items.iter().any(|i| i.checked);
            for (n, item) in items.iter().enumerate() {
                if item.separator {
                    out.push(div().h(px(1.0)).flex_none().mx(px(6.0)).my(px(4.0)).bg(t.line).into_any_element());
                    continue;
                }
                let (id, has_sub, enabled) = (item.id, item.submenu, !item.disabled);
                let hl = enabled && ((level == deepest && hover == Some(base + n)) || trail.get(level) == Some(&n));
                out.push(
                    div()
                        .id(("shell-item", level * 1000 + n))
                        .mx(px(6.0))
                        .px(px(10.0))
                        .h(px(28.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_between()
                        .rounded(px(6.0))
                        .text_color(if enabled { t.text } else { t.text2 })
                        .when(hl, |d| d.bg(t.sel_inactive))
                        .when(enabled, |d| {
                            d.active(|d| d.bg(t.press))
                                .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                                    if *on {
                                        this.shell_row_hover(level, n, has_sub, base, cx);
                                    } else {
                                        this.shell_row_leave(level, n, base, cx);
                                    }
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if has_sub {
                                        this.shell_row_open(level, n, cx);
                                    } else {
                                        this.shell_pick(level, n, id, cx);
                                    }
                                }))
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .when(any_checked, |d| {
                                    d.child(div().w(px(14.0)).h(px(14.0)).flex_none().when(item.checked, |d| {
                                        d.child(widgets::icon(Icon::Check, 14.0, if enabled { t.text } else { t.text2 }))
                                    }))
                                })
                                .child(div().whitespace_nowrap().child(item.label.clone())),
                        )
                        .when(has_sub, |d| d.child(widgets::icon(Icon::ChevronRight, 12.0, t.text2)))
                        .into_any_element(),
                );
            }
            out
        };

        // 메뉴 상자 한 장(우클릭 메뉴와 각 하위 메뉴가 같은 모양). 길어지면 안에서 스크롤한다.
        let panel = |id: gpui::ElementId| {
            let (left, top) = if popup { (0.0, 0.0) } else { (geo.left, geo.top) };
            div()
                .id(id)
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(geo.width))
                .when(popup, |d| d.h(px(geo.height)))
                .when(!popup, |d| d.max_h(px((vh - geo.top - 8.0).max(120.0))))
                .overflow_y_scroll()
                .py(px(6.0))
                .flex()
                .flex_col()
                .rounded(px(12.0))
                .bg(t.bg)
                .border_1()
                .border_color(t.line)
                .when(!popup, |d| d.shadow_lg())
                .text_size(px(13.0))
                // 메뉴 안쪽 클릭이 바깥 배경으로 새어 닫히지 않게 한다.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                // 메뉴 안에서 휠로 스크롤할 때는 닫히지 않게 한다(바깥에서 돌리면 닫힌다).
                .on_scroll(|_, _, cx| cx.stop_propagation())
        };

        if key > 0 {
            let k = key - 1;
            let Some(state) = self.shell.as_ref() else { return div().into_any_element() };
            let Some(children) = state.level_items(k + 1) else { return div().into_any_element() };
            let loading = state.loading.as_ref().is_some_and(|l| l.len() == k + 1);
            return panel(("shell-sub", k).into()).children(level_rows(k + 1, children, loading, cx)).into_any_element();
        }

        let mut shell_rows: Vec<AnyElement> = Vec::new();
        if let Some(state) = self.shell.as_ref() {
            if let Some(err) = state.error.clone() {
                shell_rows.push(note(err).into_any_element());
            } else if let Some(items) = state.level_items(0) {
                shell_rows = level_rows(0, items, state.loading.is_some(), cx);
                // 지난번 항목을 보이는 중이면 아직 확인 전이라는 표시(읽기에 실패하면 그 안내)를 맨 아래에 둔다.
                if state.menu.is_none() && state.stale.is_some() {
                    let text = state.stale_note.clone().unwrap_or_else(|| tr("탐색기 항목 확인 중…").into());
                    shell_rows.push(note(text).into_any_element());
                }
            } else {
                shell_rows.push(note(tr("탐색기 메뉴를 불러오는 중…").into()).into_any_element());
            }
        }
        let mut card = panel("context-menu".into()).track_scroll(&self.menu_scroll);
        for (n, row) in rows.into_iter().enumerate() {
            card = match row {
                None => card.child(div().h(px(1.0)).flex_none().mx(px(6.0)).my(px(4.0)).bg(t.line)),
                Some((label, key, enabled, action, check)) => card.child(
                    div()
                        .id(("menu-item", n))
                        .when(enabled && deepest == 0 && m.hover == Some(n), |d| d.bg(t.sel_inactive))
                        .mx(px(6.0))
                        .px(px(10.0))
                        .h(px(28.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_between()
                        .rounded(px(6.0))
                        .text_color(if !enabled {
                            t.text2
                        } else if matches!(action, MenuAction::Delete) {
                            rgb(ERROR_COLOR)
                        } else {
                            t.text
                        })
                        .when(enabled, |d| {
                            d.active(|d| d.bg(t.press))
                                .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                                    if *on {
                                        this.shell_own_row_hover(cx);
                                    } else {
                                        this.shell_own_row_leave();
                                    }
                                    this.set_menu_hover(n, *on, cx);
                                }))
                                .on_click(cx.listener(move |this, _, window, cx| this.run_menu_item_any(action, window, cx)))
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .when_some(check, |d, on| {
                                    d.child(div().w(px(14.0)).h(px(14.0)).flex_none().when(on, |d| {
                                        d.child(widgets::icon(Icon::Check, 14.0, if enabled { t.text } else { t.text2 }))
                                    }))
                                })
                                .child(label),
                        )
                        .child(div().text_size(px(12.0)).opacity(0.7).child(key)),
                ),
            };
        }
        if !shell_rows.is_empty() {
            card = card.child(div().h(px(1.0)).flex_none().mx(px(6.0)).my(px(4.0)).bg(t.line)).children(shell_rows);
        }
        card.into_any_element()
    }

    /// 메뉴 항목 실행. 팝업 창에서 눌렀으면 본창 컨텍스트로 넘겨 실행한다(본창에 포커스를 주는 동작이 있어서).
    pub(super) fn run_menu_item_any(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        match self.main_window {
            Some(main) if main != window.window_handle() => {
                let entity = cx.entity();
                cx.defer(move |app| {
                    main.update(app, |_, w, app| entity.update(app, |this, cx| this.run_menu_item(action, w, cx))).ok();
                });
            }
            _ => self.run_menu_item(action, window, cx),
        }
    }

    /// 창 밖으로 띄울 때의 상자 자리(화면 좌표). 쓸 수 없으면 `None`(창 안에 그린다).
    pub(super) fn menu_popup_geometry(&self, window: &Window, cx: &App) -> Option<Vec<PanelGeo>> {
        if !self.menu_outside || self.popup_failed {
            return None;
        }
        let m = self.menu.as_ref()?;
        let display = window.display(cx)?;
        let area = display.bounds();
        let wo = window.bounds().origin;
        let (ox, oy): (f32, f32) = (area.origin.x.into(), area.origin.y.into());
        let pos = (f32::from(wo.x) + f32::from(m.pos.x) - ox, f32::from(wo.y) + f32::from(m.pos.y) - oy);
        let geos = self.menu_geometry(pos, area.size.width.into(), area.size.height.into());
        Some(geos.into_iter().map(|g| PanelGeo { left: g.left + ox, top: g.top + oy, ..g }).collect())
    }

    /// 팝업 하나를 정리한다. 아직 열리는 중이면 열리는 대로 닫도록 표시해 둔다.
    fn drop_popup(&mut self, p: PopupWin, cx: &mut Context<Self>) {
        match p.handle {
            Some(h) => {
                h.update(cx, |_, w, _| w.remove_window()).ok();
            }
            None => {
                self.popup_dead.insert(p.uid);
            }
        }
    }

    /// 열려 있는 팝업 창을 `want` 에 맞춘다. 달라진 상자(와 그 위에 겹친 상자)만 닫고 다시 연다.
    pub(super) fn sync_menu_popups(&mut self, want: Vec<PanelGeo>, display: Option<gpui::DisplayId>, cx: &mut Context<Self>) {
        // 왼쪽 위 모서리가 같으면 창을 그대로 두고 크기만 바꾼다(다시 만들면 깜빡인다). 창 위치는 바꿀 수 없어
        // 모서리가 달라졌거나 아직 열리는 중인 창만 닫고 다시 연다.
        let keep = self
            .popups
            .iter()
            .zip(&want)
            .take_while(|(p, g)| {
                p.geo == **g || (p.handle.is_some() && p.geo.left == g.left && p.geo.top == g.top)
            })
            .count();
        for (p, g) in self.popups.iter_mut().zip(&want).take(keep) {
            if p.geo != *g {
                if let Some(h) = p.handle {
                    let size = gpui::size(px(g.width), px(g.height));
                    h.update(cx, |_, w, _| w.resize(size)).ok();
                }
                p.geo = *g;
            }
        }
        let stale: Vec<PopupWin> = self.popups.drain(keep..).collect();
        for p in stale {
            self.drop_popup(p, cx);
        }
        for (key, geo) in want.iter().enumerate().skip(keep) {
            let app = cx.entity();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: gpui::point(px(geo.left), px(geo.top)),
                    size: gpui::size(px(geo.width), px(geo.height)),
                })),
                titlebar: None,
                focus: false,
                show: true,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                display_id: display,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };
            let geo = *geo;
            topa_platform::crash::crumb("팝업 열기");
            std::thread::spawn(move || topa_platform::append_log("shell.log", &format!("메뉴 팝업 열기 {key}: {geo:?}")));
            self.popup_uid += 1;
            let uid = self.popup_uid;
            let task = cx.open_window(options, move |_, cx| cx.new(|cx| MenuPopup::new(app, key, geo, cx)));
            self.popups.push(PopupWin { uid, geo, handle: None });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| match result {
                    Ok(handle) => {
                        topa_platform::crash::crumb("팝업 열림");
                        let handle: AnyWindowHandle = handle.into();
                        if this.popup_dead.remove(&uid) {
                            handle.update(cx, |_, w, _| w.remove_window()).ok();
                        } else if let Some(p) = this.popups.iter_mut().find(|p| p.uid == uid) {
                            p.handle = Some(handle);
                        }
                    }
                    Err(e) => {
                        // 팝업을 못 열면 이후로는 창 안 그리기로 돌아간다.
                        topa_platform::append_log("shell.log", &format!("메뉴 팝업 창을 열지 못했습니다: {e}"));
                        this.popup_failed = true;
                        let all = std::mem::take(&mut this.popups);
                        for p in all {
                            this.drop_popup(p, cx);
                        }
                        this.popup_want.clear();
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }
}
