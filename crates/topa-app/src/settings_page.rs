//! 설정 화면: 앱 전체를 차지하는 페이지. 왼쪽 구역 목록, 오른쪽에 그 구역의 설정 줄들.
//! 설정 한 줄(`Row`)은 데이터로 정의하고, 검색과 그리기가 같은 표를 쓴다.
//! `view.rs` 의 자식 모듈이라 `TopaView` 의 비공개 필드를 그대로 읽고 쓴다.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Section {
    General,
    Appearance,
    Files,
    Connections,
    Keys,
    About,
}

impl Section {
    pub(super) const ALL: [Section; 6] =
        [Section::General, Section::Appearance, Section::Files, Section::Connections, Section::Keys, Section::About];

    fn label(self) -> &'static str {
        match self {
            Section::General => tr("일반"),
            Section::Appearance => tr("모양"),
            Section::Files => tr("파일 목록"),
            Section::Connections => tr("서버 목록"),
            Section::Keys => tr("단축키"),
            Section::About => tr("정보"),
        }
    }

    fn desc(self) -> &'static str {
        match self {
            Section::General => tr("언어와 업데이트."),
            Section::Appearance => tr("목록 크기와 레이아웃."),
            Section::Files => tr("목록에 보이는 항목."),
            Section::Connections => tr("FTP·SFTP 서버와 비밀번호."),
            Section::Keys => tr("명령과 단축키. 명령 팔레트(Ctrl+Shift+P)에서도 찾을 수 있습니다."),
            Section::About => tr("버전과 업데이트."),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Section::General => Icon::SetGeneral,
            Section::Appearance => Icon::SetAppearance,
            Section::Files => Icon::SetFiles,
            Section::Connections => Icon::SetConnections,
            Section::Keys => Icon::SetKeys,
            Section::About => Icon::SetAbout,
        }
    }
}

/// 설정 화면의 상태: 보고 있는 구역과 검색어.
pub(super) struct SettingsState {
    pub(super) section: Section,
    pub(super) ed: Edit,
}

impl SettingsState {
    pub(super) fn new() -> Self {
        Self { section: Section::General, ed: Edit::new("", false) }
    }
}

/// 줄을 눌렀을 때 하는 일.
#[derive(Clone, Copy, Debug)]
pub(super) enum Act {
    Language(&'static str),
    Updates,
    MenuOutside,
    AutoRefresh,
    ShellPrefetch,
    ShellRecall,
    ShellSafe,
    ShellItems,
    Sidebar,
    Hidden,
    ResetWidths,
    CheckUpdate,
    StartUpdate,
    RemoveSaved(usize),
    /// 목록 확대를 이만큼 바꾼다. 0 이면 기본값으로.
    Zoom(f32),
}

pub(super) enum Control {
    Switch(bool, Act),
    Segment(Vec<(&'static str, bool, Act)>),
    Stepper(String),
    Button(&'static str, Act),
    Presets,
    /// 표시할 키 조합과 검색용 글(영어 이름, 두 OS 의 키 조합).
    Keys(String, String),
    Text(String),
}

pub(super) struct Row {
    pub(super) section: Section,
    pub(super) group: &'static str,
    pub(super) label: String,
    pub(super) hint: String,
    pub(super) control: Control,
}

/// 검색어가 비어 있으면 `section` 의 줄들, 아니면 모든 구역에서 라벨·설명에 검색어가 든 줄들.
pub(super) fn visible<'a>(rows: &'a [Row], section: Section, query: &str) -> Vec<&'a Row> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return rows.iter().filter(|r| r.section == section).collect();
    }
    rows.iter()
        .filter(|r| {
            let extra = match &r.control {
                Control::Keys(keys, en) => format!("{keys} {en}").to_lowercase(),
                _ => String::new(),
            };
            r.label.to_lowercase().contains(&q) || r.hint.to_lowercase().contains(&q) || extra.contains(&q)
        })
        .collect()
}

/// 키 조합 문자열을 키캡 하나씩으로 나눈다(`Ctrl+Shift+T` → Ctrl, Shift, T. 맥의 `⇧⌘T` 는 글자마다).
fn key_caps(keys: &str) -> Vec<String> {
    if keys.contains('+') && keys.len() > 1 && !keys.ends_with('+') {
        keys.split('+').map(str::to_string).collect()
    } else if keys.is_ascii() {
        vec![keys.to_string()]
    } else {
        keys.chars().map(|c| c.to_string()).collect()
    }
}

impl TopaView {
    pub(super) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            self.settings = None;
        } else {
            self.settings = Some(SettingsState::new());
            self.palette = None;
            self.close_menu();
        }
        cx.notify();
    }

    pub(super) fn run_setting(&mut self, act: Act, cx: &mut Context<Self>) {
        match act {
            Act::Language(v) => self.set_language(v, cx),
            Act::Updates => self.toggle_check_updates(cx),
            Act::MenuOutside => self.toggle_menu_outside(cx),
            Act::AutoRefresh => self.toggle_auto_refresh(cx),
            Act::ShellPrefetch => self.toggle_shell_prefetch(cx),
            Act::ShellRecall => self.toggle_shell_recall(cx),
            Act::ShellSafe => self.toggle_shell_safe(cx),
            Act::ShellItems => self.toggle_shell_items(cx),
            Act::Sidebar => self.toggle_sidebar(cx),
            Act::Hidden => self.toggle_hidden(cx),
            Act::ResetWidths => {
                self.col_widths = topa_platform::settings::DEFAULT_COLUMN_WIDTHS;
                self.persist();
                cx.notify();
            }
            Act::CheckUpdate => self.check_for_update(cx),
            Act::StartUpdate => self.start_update(cx),
            Act::RemoveSaved(i) => {
                self.confirm_saved = self.saved.get(i).cloned();
                cx.notify();
            }
            Act::Zoom(by) => self.zoom_list(by, cx),
        }
    }

    /// 설정 화면 안의 키: Esc(검색어부터 지우고, 없으면 닫기), ↑↓ 구역 이동, 그 밖은 검색 칸 편집.
    pub(super) fn on_settings_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let mods = &event.keystroke.modifiers;
        let command = if cfg!(target_os = "macos") { mods.platform } else { mods.control };
        let key = event.keystroke.key.as_str();
        let Some(s) = self.settings.as_mut() else { return };
        match key {
            "escape" if !s.ed.text.is_empty() => s.ed = Edit::new("", false),
            "escape" => self.settings = None,
            "," if command => self.settings = None,
            "up" | "down" if s.ed.text.is_empty() => {
                let all = Section::ALL;
                let at = all.iter().position(|&x| x == s.section).unwrap_or(0);
                s.section = all[if key == "up" { (at + all.len() - 1) % all.len() } else { (at + 1) % all.len() }];
            }
            _ => {
                if !handle_edit_key(&mut s.ed, event, false, cx) {
                    return;
                }
            }
        }
        cx.notify();
    }

    fn settings_rows(&self) -> Vec<Row> {
        use Section::*;
        let mut rows: Vec<Row> = Vec::new();
        let mut add = |section, group: &'static str, label: &str, hint: &str, control| {
            rows.push(Row { section, group, label: label.to_string(), hint: hint.to_string(), control });
        };
        let lang = self.language.as_str();
        add(
            General,
            tr("언어"),
            tr("화면 언어"),
            tr("바꾸면 바로 적용됩니다."),
            Control::Segment(vec![
                (tr("시스템 설정 따름"), lang == "system", Act::Language("system")),
                ("한국어", lang == "ko", Act::Language("ko")),
                ("English", lang == "en", Act::Language("en")),
            ]),
        );
        add(General, tr("업데이트"), tr("시작할 때 새 버전 확인"), "", Control::Switch(self.check_updates, Act::Updates));
        add(General, tr("파일 목록"), tr("폴더 변경을 자동으로 반영"), tr("다른 프로그램에서 파일이 바뀌면 새로 고침 없이 목록을 갱신합니다."), Control::Switch(self.auto_refresh, Act::AutoRefresh));
        add(General, tr("우클릭 메뉴"), tr("탐색기 항목 지난번 목록 먼저 보이기"), tr("탐색기 항목을 읽는 동안 지난번에 읽은 같은 종류의 항목을 먼저 보여 줍니다."), Control::Switch(self.shell_recall, Act::ShellRecall));
        add(General, tr("우클릭 메뉴"), tr("우클릭에 탐색기 항목 포함"), tr("탐색기(셸) 확장이 만든 항목을 우클릭 메뉴에 이어 붙입니다. 읽기가 너무 오래 걸리면 자동으로 꺼집니다."), Control::Switch(topa_platform::shell_menu::items_enabled(), Act::ShellItems));
        add(General, tr("우클릭 메뉴"), tr("탐색기 메뉴 안전 모드"), tr("우클릭할 때만 탐색기 항목을 읽습니다. 미리 띄운 호스트·미리 읽기를 끕니다. 메뉴가 멈춘 적이 있으면 자동으로 며칠 켜집니다."), Control::Switch(self.shell_safe, Act::ShellSafe));
        add(General, tr("우클릭 메뉴"), tr("탐색기 메뉴 미리 읽기"), tr("마우스를 올린 항목의 탐색기 메뉴를 미리 읽어 두어 우클릭이 빨라집니다."), Control::Switch(self.shell_prefetch, Act::ShellPrefetch));
        add(General, tr("우클릭 메뉴"), tr("메뉴를 앱 창 밖까지 표시"), tr("끄면 메뉴가 앱 창 안에서만 그려집니다."), Control::Switch(self.menu_outside, Act::MenuOutside));
        add(Appearance, tr("목록"), tr("목록 확대"), tr("Ctrl+휠, Ctrl+ +/-/0 과 같은 값입니다 (80%–180%)."), Control::Stepper(format!("{}%", (self.zoom * 100.0).round())));
        add(Appearance, tr("레이아웃"), tr("레이아웃"), tr("패널 배치를 바꿉니다. 열어 둔 탭은 최대한 유지됩니다."), Control::Presets);
        add(Appearance, tr("레이아웃"), tr("사이드바 접기"), "", Control::Switch(self.sidebar_collapsed, Act::Sidebar));
        add(Files, tr("표시"), tr("숨김 파일 표시"), if cfg!(windows) { tr("숨김·시스템 속성이 있는 항목입니다.") } else { tr("이름이 . 으로 시작하는 항목입니다.") }, Control::Switch(self.show_hidden, Act::Hidden));
        add(Files, tr("열"), tr("열 표시"), tr("열 머리를 우클릭해 패널마다 따로 고릅니다."), Control::Text(tr("패널별").to_string()));
        add(Files, tr("열"), tr("열 너비"), tr("열 머리 경계를 끌어 바꾼 너비입니다."), Control::Button(tr("기본값으로"), Act::ResetWidths));
        if self.saved.is_empty() {
            add(Connections, tr("저장된 연결"), tr("저장된 연결이 없습니다"), tr("서버에 접속하면 여기에 남습니다."), Control::Text(String::new()));
        }
        for (i, c) in self.saved.iter().enumerate() {
            let hint = format!("{} · {}", c.proto.to_uppercase(), c.port);
            add(Connections, tr("저장된 연결"), &format!("{}@{}", c.user, c.host), &hint, Control::Button(tr("제거…"), Act::RemoveSaved(i)));
        }
        add(
            Connections,
            tr("보안"),
            tr("비밀번호 보관"),
            tr("접속 창에서 “보안 저장소에 저장”을 켜면 운영체제의 보안 저장소에 넣습니다."),
            Control::Text(String::new()),
        );
        for c in commands() {
            add(Keys, tr("명령"), tr(c.name), "", Control::Keys(c.keys().to_string(), format!("{} {} {}", i18n::tr_in(i18n::Lang::En, c.name), c.mac, c.other)));
        }
        add(About, "topa", tr("버전"), "", Control::Text(env!("CARGO_PKG_VERSION").to_string()));
        let found = matches!(self.update_check, UpdateCheck::Found(_));
        let status = match &self.update_check {
            UpdateCheck::Idle => String::new(),
            UpdateCheck::Checking => tr("확인하는 중…").to_string(),
            UpdateCheck::Latest => crate::trf!("최신 버전입니다 ({v})", v = env!("CARGO_PKG_VERSION")),
            UpdateCheck::Found(v) => crate::trf!("새 버전 {v} 이(가) 있습니다", v = v),
            UpdateCheck::Failed(e) => crate::trf!("확인 실패: {err}", err = e.trim_start_matches("업데이트 확인 실패: ")),
        };
        add(
            About,
            "topa",
            tr("업데이트"),
            &status,
            if found {
                Control::Button(tr("지금 업데이트"), Act::StartUpdate)
            } else {
                Control::Button(tr("지금 업데이트 확인"), Act::CheckUpdate)
            },
        );
        rows
    }

    pub(super) fn settings_page(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let Some(s) = self.settings.as_ref() else { return div().into_any_element() };
        let (focus, entity) = (self.main_focus.clone(), cx.entity());
        let rows = self.settings_rows();
        let shown = visible(&rows, s.section, &s.ed.text);
        let searching = !s.ed.text.trim().is_empty();

        let mut nav = div().w(px(200.0)).flex_none().flex().flex_col().gap(px(2.0)).p(px(10.0)).bg(t.sidebar).border_r_1().border_color(t.line);
        for (i, sec) in Section::ALL.into_iter().enumerate() {
            let on = !searching && sec == s.section;
            nav = nav.child(
                div()
                    .id(("set-nav", i))
                    .h(px(34.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .when(on, |d| d.bg(t.accent_soft).text_color(t.accent).font_weight(FontWeight::SEMIBOLD))
                    .when(!on, |d| d.hover(|d| d.bg(t.sel_inactive)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(s) = this.settings.as_mut() {
                            s.section = sec;
                            s.ed = Edit::new("", false);
                        }
                        cx.notify();
                    }))
                    .child(widgets::icon(sec.icon(), 16.0, if on { t.accent } else { t.text }))
                    .child(sec.label()),
            );
        }
        nav = nav.child(div().flex_1()).child(
            div().p(px(8.0)).text_size(px(11.0)).line_height(px(16.0)).text_color(t.text2).child(tr("변경은 바로 적용되고 설정 폴더에 저장됩니다.")),
        );

        // 줄들을 그룹(카드)으로 묶는다. 검색 중에는 구역 이름을 그룹 이름 앞에 붙인다.
        let mut groups: Vec<(String, Vec<(usize, &Row)>)> = Vec::new();
        for (i, r) in shown.iter().enumerate() {
            let title = if searching { format!("{} · {}", r.section.label(), r.group) } else { r.group.to_string() };
            match groups.last_mut() {
                Some((g, v)) if *g == title => v.push((i, r)),
                _ => groups.push((title, vec![(i, r)])),
            }
        }
        let mut body = div().max_w(px(680.0)).flex().flex_col().gap(px(22.0)).child(
            div()
                .child(div().text_size(px(20.0)).font_weight(FontWeight::SEMIBOLD).child(if searching { tr("검색 결과") } else { s.section.label() }))
                .child(div().mt(px(4.0)).text_color(t.text2).child(if searching { "" } else { s.section.desc() })),
        );
        if shown.is_empty() {
            body = body.child(div().text_color(t.text2).child(tr("일치하는 설정이 없습니다")));
        }
        for (title, list) in groups {
            let mut card = div().flex().flex_col().rounded(px(10.0)).border_1().border_color(t.line).bg(t.bg_alt).overflow_hidden();
            for (n, (i, r)) in list.iter().enumerate() {
                let i = *i;
                let control: gpui::AnyElement = match &r.control {
                    Control::Switch(on, act) => {
                        let act = *act;
                        widgets::switch(("set-switch", i), *on, t).on_click(cx.listener(move |this, _, _, cx| this.run_setting(act, cx))).into_any_element()
                    }
                    Control::Segment(options) => {
                        let mut seg = div().flex().p(px(2.0)).rounded(px(8.0)).bg(t.sel_inactive);
                        for (j, &(label, on, act)) in options.iter().enumerate() {
                            seg = seg.child(
                                widgets::segment(("set-seg", i * 16 + j), label, on, t).on_click(cx.listener(move |this, _, _, cx| this.run_setting(act, cx))),
                            );
                        }
                        seg.into_any_element()
                    }
                    Control::Stepper(text) => {
                        let step = |id: &'static str, label: &'static str, by: f32| {
                            div()
                                .id((id, i))
                                .w(px(28.0))
                                .h(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(t.line)
                                .bg(t.bg)
                                .cursor_pointer()
                                .hover(|d| d.bg(t.sel_inactive))
                                .active(|d| d.bg(t.press))
                                .on_click(cx.listener(move |this, _, _, cx| this.run_setting(Act::Zoom(by), cx)))
                                .child(label)
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(step("set-zoom-out", "−", -0.05))
                            .child(div().w(px(48.0)).flex().justify_center().child(text.clone()))
                            .child(step("set-zoom-in", "+", 0.05))
                            .child(
                                div()
                                    .id(("set-zoom-reset", i))
                                    .ml(px(4.0))
                                    .text_color(t.accent)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| this.run_setting(Act::Zoom(0.0), cx)))
                                    .child(tr("기본값")),
                            )
                            .into_any_element()
                    }
                    Control::Button(label, act) => {
                        let act = *act;
                        div()
                            .id(("set-btn", i))
                            .h(px(30.0))
                            .px(px(14.0))
                            .flex()
                            .items_center()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(t.line)
                            .bg(t.bg)
                            .cursor_pointer()
                            .hover(|d| d.bg(t.sel_inactive))
                            .active(|d| d.bg(t.press))
                            .on_click(cx.listener(move |this, _, _, cx| this.run_setting(act, cx)))
                            .child(*label)
                            .into_any_element()
                    }
                    Control::Presets => {
                        let mut row = div().flex().gap(px(2.0));
                        for p in Preset::ALL {
                            row = row.child(self.layout_icon(p, cx));
                        }
                        row.into_any_element()
                    }
                    Control::Keys(keys, _) => {
                        let mut row = div().flex().gap(px(4.0));
                        for cap in key_caps(keys) {
                            row = row.child(
                                div()
                                    .min_w(px(18.0))
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .flex()
                                    .justify_center()
                                    .text_size(px(12.0))
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_b_2()
                                    .border_color(t.line)
                                    .bg(t.bg)
                                    .child(cap),
                            );
                        }
                        row.into_any_element()
                    }
                    Control::Text(text) => div().text_color(t.text2).child(text.clone()).into_any_element(),
                };
                card = card.child(
                    div()
                        .min_h(px(44.0))
                        .px(px(16.0))
                        .py(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(20.0))
                        .when(n > 0, |d| d.border_t_1().border_color(t.line))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(div().font_weight(FontWeight::MEDIUM).child(r.label.clone()))
                                .when(!r.hint.is_empty(), |d| d.child(div().mt(px(2.0)).text_size(px(12.0)).line_height(px(17.0)).text_color(t.text2).child(r.hint.clone()))),
                        )
                        .child(div().flex_none().child(control)),
                );
            }
            body = body.child(
                div().flex().flex_col().gap(px(8.0)).child(div().px(px(4.0)).text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).text_color(t.text2).child(title)).child(card),
            );
        }

        let header = div()
            .h(px(44.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(12.0))
            .bg(t.toolbar)
            .border_b_1()
            .border_color(t.line)
            .child(
                widgets::tool_button("settings-back", t, true)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_settings(cx)))
                    .child(widgets::icon(Icon::ArrowLeft, 16.0, t.text)),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.0)).child(tr("설정")))
            .child(div().flex_1())
            .child(
                div()
                    .w(px(280.0))
                    .h(px(30.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.line)
                    .bg(t.bg)
                    .child(widgets::icon(Icon::Search, 14.0, t.text2))
                    .child(div().flex_1().min_w(px(0.0)).child(edit_line(&s.ed.text, s.ed.anchor, s.ed.cursor, false, Some((tr("설정 검색"), t.text2)), &t, 14.0, focus, entity))),
            );

        div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .bg(t.bg)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .child(nav)
                    .child(div().id("settings-main").flex_1().min_w(px(0.0)).overflow_y_scroll().px(px(40.0)).py(px(28.0)).child(body)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(section: Section, label: &str, hint: &str) -> Row {
        Row { section, group: "g", label: label.into(), hint: hint.into(), control: Control::Text(String::new()) }
    }

    #[test]
    fn section_and_search() {
        let rows = vec![
            row(Section::General, "화면 언어", ""),
            row(Section::Files, "숨김 파일 표시", "이름이 . 으로 시작"),
            row(Section::Keys, "새 탭", ""),
        ];
        assert_eq!(visible(&rows, Section::Files, "").len(), 1);
        // 검색 중에는 모든 구역에서 찾고, 설명도 본다.
        assert_eq!(visible(&rows, Section::General, "시작").len(), 1);
        assert_eq!(visible(&rows, Section::General, "  탭 ").len(), 1);
        assert_eq!(visible(&rows, Section::General, "없는말").len(), 0);
        // 키 조합과 영어 이름으로도 찾는다.
        let keyed = vec![Row { section: Section::Keys, group: "g", label: "새 탭".into(), hint: String::new(), control: Control::Keys("⌘T".into(), "New tab ⌘T Ctrl+T".into()) }];
        assert_eq!(visible(&keyed, Section::General, "ctrl+t").len(), 1);
        assert_eq!(visible(&keyed, Section::General, "new tab").len(), 1);
    }

    #[test]
    fn caps() {
        assert_eq!(key_caps("Ctrl+Shift+T"), ["Ctrl", "Shift", "T"]);
        assert_eq!(key_caps("Enter"), ["Enter"]);
        assert_eq!(key_caps("⇧⌘T"), ["⇧", "⌘", "T"]);
    }
}
