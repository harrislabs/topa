//! 메인 화면. `topa_core::Layout` 트리를 그대로 GPUI 요소로 그린다.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Image, ImageFormat, Context, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    Bounds, ElementInputHandler, EntityInputHandler, MouseButton, MouseDownEvent, MouseUpEvent, NavigationDirection, UTF16Selection, canvas, MouseMoveEvent, SharedString, Pixels, Point, ParentElement, Render, Rgba, Styled, Window, WindowControlArea, div, img, prelude::*,
    px, rgb, rgba, uniform_list, ScrollStrategy, UniformListScrollHandle,
};
use topa_core::{
    Axis, Entry, EntryKind, Layout, LayoutNode, Location, Pane, PaneId, Progress, VfsRegistry,
    copy_as, copy_into, delete_tree, duplicate_name, move_into,
};
use topa_platform::{LocalVfs, PaneTabs, SavedConnection, Settings, saved, secrets};
use topa_remote::{FtpProfile, FtpVfs, SftpProfile, SftpVfs};
use topa_update::Update;

use crate::assets::Icon;
use crate::edit::{Edit, byte_to_utf16, utf16_to_byte};
use crate::i18n::{self, tr};
use crate::listing::{self, SortKey};
use crate::preset::Preset;
#[path = "menu_popup.rs"]
mod menu_popup;
#[path = "settings_page.rs"]
mod settings_page;
use settings_page::SettingsState;
use crate::theme::Theme;
use crate::widgets;

const ERROR_COLOR: u32 = 0xd92d20;

/// 패널 하나의 목록 상태.
enum PaneData {
    Loading,
    Ready(Arc<Vec<Entry>>),
    Failed(String),
}

struct Field {
    label: &'static str,
    edit: Edit,
    secret: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Proto {
    Ftp,
    Sftp,
}

impl Proto {
    fn label(self) -> &'static str {
        match self {
            Proto::Ftp => "FTP",
            Proto::Sftp => "SFTP",
        }
    }

    fn default_port(self) -> &'static str {
        match self {
            Proto::Ftp => "21",
            Proto::Sftp => "22",
        }
    }
}

/// 입력한 접속 정보.
enum Target {
    Ftp(FtpProfile),
    Sftp(SftpProfile),
}

/// 접속 입력 창의 상태.
struct ConnectForm {
    proto: Proto,
    fields: [Field; 5],
    active: usize,
    error: Option<String>,
    busy: bool,
    /// 성공하면 비밀번호를 OS 보안 저장소에 넣는다.
    remember_password: bool,
}

impl ConnectForm {
    fn new() -> Self {
        let field = |label, value: &str, secret| Field { label, edit: Edit::new(value, false), secret };
        Self {
            proto: Proto::Ftp,
            fields: [
                field(tr("호스트"), "", false),
                field(tr("포트"), "21", false),
                field(tr("사용자"), "", false),
                field(tr("비밀번호"), "", true),
                field(tr("키 파일"), "", false),
            ],
            active: 0,
            error: None,
            busy: false,
            remember_password: false,
        }
    }

    /// 프로토콜을 바꾸고, 포트가 이전 기본값 그대로면 새 기본값으로 바꾼다.
    fn set_proto(&mut self, proto: Proto) {
        if self.fields[1].edit.text == self.proto.default_port() {
            self.fields[1].edit = Edit::new(proto.default_port(), false);
        }
        self.proto = proto;
        self.active = self.active.min(self.visible() - 1);
    }

    /// 지금 프로토콜에서 보이는 입력 칸 수. 키 파일 칸은 SFTP 에만 있다.
    fn visible(&self) -> usize {
        if self.proto == Proto::Sftp { 5 } else { 4 }
    }

    /// 저장된 접속 정보로 채운 입력 창. 비밀번호 칸에 커서를 둔다.
    fn from_saved(c: &SavedConnection) -> Self {
        let mut form = Self::new();
        form.proto = if c.proto == "sftp" { Proto::Sftp } else { Proto::Ftp };
        form.fields[0].edit = Edit::new(&c.host, false);
        form.fields[1].edit = Edit::new(&c.port.to_string(), false);
        form.fields[2].edit = Edit::new(&c.user, false);
        form.active = 3;
        if let Some(pw) = secrets::load(&secrets::account_key(&c.proto, &c.user, &c.host, c.port)) {
            form.fields[3].edit = Edit::new(&pw, false);
            form.remember_password = true;
        }
        form
    }

    fn target(&self) -> Result<Target, String> {
        let host = self.fields[0].edit.text.trim().to_string();
        if host.is_empty() {
            return Err(tr("호스트를 입력하세요").into());
        }
        let port = self.fields[1]
            .edit
            .text
            .trim()
            .parse::<u16>()
            .map_err(|_| tr("포트는 1~65535 사이 숫자여야 합니다").to_string())?;
        let user = self.fields[2].edit.text.trim().to_string();
        let password = self.fields[3].edit.text.clone();
        Ok(match self.proto {
            Proto::Ftp => {
                let user = if user.is_empty() { "anonymous".to_string() } else { user };
                Target::Ftp(FtpProfile { host, port, user, password })
            }
            Proto::Sftp => {
                if user.is_empty() {
                    return Err(tr("SFTP 는 사용자를 입력해야 합니다").into());
                }
                let key = self.fields[4].edit.text.trim();
                let key_path = (!key.is_empty()).then(|| key.to_string());
                Target::Sftp(SftpProfile { host, port, user, password, key_path })
            }
        })
    }
}

/// 업데이트 안내의 상태. 상태 줄 오른쪽에 보여 준다.
#[derive(Clone)]
enum UpdateState {
    /// 새 버전이 있고, 누르면 받아서 교체한다.
    Available(Update),
    /// 받아서 교체하는 중.
    Working(Update),
}

/// `update.log` 한 줄: 현재 시각 + 버전 + 내용.
fn log_line(message: &str) -> String {
    format!("{} v{} {message}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), env!("CARGO_PKG_VERSION"))
}

/// 설정 화면에 보여 주는 업데이트 확인 결과.
#[derive(Clone, PartialEq)]
enum UpdateCheck {
    Idle,
    Checking,
    Latest,
    Found(String),
    Failed(String),
}

/// 경로 칸을 직접 고치는 중인 상태.
struct PathEdit {
    pane: PaneId,
    ed: Edit,
    /// 아래에 펼친 후보(자동 완성이나 최근 위치)와 고른 줄.
    sugg: Vec<String>,
    sel: Option<usize>,
    /// 후보가 최근 위치 목록이면 true(글자를 쳐도 다시 계산하지 않는다).
    recent: bool,
}

impl PathEdit {
    fn new(pane: PaneId, ed: Edit) -> Self {
        Self { pane, ed, sugg: Vec::new(), sel: None, recent: false }
    }
}

/// 입력 중인 로컬 경로에서 이어질 폴더 후보(전체 경로, 폴더는 끝에 구분자). 읽을 수 없으면 비어 있다.
/// 주소 칸에 친 글자의 `~`(홈)와 `%이름%`(환경 변수, 예: `%APPDATA%`)를 실제 값으로 바꾼다. 모르는 변수는 그대로 둔다.
fn expand_input(text: &str, home: &Path) -> String {
    let text = match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => format!("{}{rest}", home.display()),
        _ => text.to_string(),
    };
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 && let Some(val) = lookup_env(&after[..end]) => {
                out.push_str(&val);
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 환경 변수 값. Windows 처럼 대소문자를 가리지 않고 찾는다.
fn lookup_env(name: &str) -> Option<String> {
    if let Ok(v) = std::env::var(name) {
        return Some(v);
    }
    std::env::vars().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v)
}

fn path_suggestions(text: &str, home: &Path) -> Vec<String> {
    let expanded = expand_input(text, home);
    let sep_at = expanded.rfind(['/', '\\']);
    let Some(at) = sep_at else { return Vec::new() };
    let (dir, prefix) = (&expanded[..=at], expanded[at + 1..].to_lowercase());
    let sep = &expanded[at..=at];
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = read
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.to_lowercase().starts_with(&prefix) && (!n.starts_with('.') || prefix.starts_with('.')))
        .take(2000)
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.truncate(8);
    let shown_dir = if expanded != text { text[..text.rfind(['/', '\\']).map_or(0, |i| i + 1)].to_string() } else { dir.to_string() };
    names.into_iter().map(|n| format!("{shown_dir}{n}{sep}")).collect()
}

/// 패널 아래 필터 칸에 입력 중인 상태. 이름에 글자가 들어 있는 항목만 남긴다.
struct FilterEdit {
    pane: PaneId,
    ed: Edit,
}

/// 이름 앞부분을 이어 쳐서 항목을 고르는 입력. 마지막 입력 뒤 1초가 지나면 새로 시작한다.
struct TypeSelect {
    text: String,
    at: Instant,
}

const TYPE_SELECT_RESET: Duration = Duration::from_millis(1000);

/// 이름에 `query`(대소문자 무시)가 들어 있는 항목만 남긴다.
fn filter_entries(list: &[Entry], query: &str) -> Vec<Entry> {
    let q = query.to_lowercase();
    list.iter().filter(|e| e.name.to_lowercase().contains(&q)).cloned().collect()
}

/// 이름이 `prefix`(대소문자 무시)로 시작하는 첫 항목의 번호.
fn find_prefix(list: &[Entry], prefix: &str) -> Option<usize> {
    let p = prefix.to_lowercase();
    list.iter().position(|e| e.name.to_lowercase().starts_with(&p))
}

pub struct TopaView {
    theme: Theme,
    preset: Preset,
    layout: Layout,
    dirs: Vec<PathBuf>,
    data: HashMap<PaneId, PaneData>,
    selected: HashMap<PaneId, Selection>,
    /// 패널별 목록 스크롤 핸들. 키보드로 선택을 옮길 때 보이는 곳으로 스크롤한다.
    scrolls: HashMap<PaneId, UniformListScrollHandle>,
    /// 지금 보이지 않는 탭의 목록·선택·스크롤. 탭으로 돌아오면 그대로 되살린다.
    tab_cache: HashMap<(PaneId, u32), TabCache>,
    /// 다른 프로그램으로 파일을 끌어내는 OS 끌기 루프가 도는 중(Windows).
    #[cfg_attr(not(windows), allow(dead_code))]
    drag_out_active: bool,
    registry: VfsRegistry,
    ftp: Arc<FtpVfs>,
    sftp: Arc<SftpVfs>,
    home: PathBuf,
    form: Option<ConnectForm>,
    /// 저장해 둔 접속 정보(비밀번호 제외). 사이드바에 보여 준다.
    saved: Vec<SavedConnection>,
    form_focus: FocusHandle,
    /// 화면 전체 단축키를 받는 포커스.
    main_focus: FocusHandle,
    /// 사이드바를 아이콘 열로 접었는지.
    sidebar_collapsed: bool,
    /// 펼쳤을 때의 너비. 가장자리를 끌어 바꾼다.
    sidebar_width: f32,
    /// 사이드바 가장자리를 끌고 있는 중.
    resizing: bool,
    /// 패널 분할선을 끄는 중.
    split_drag: Option<SplitDrag>,
    palette: Option<Palette>,
    undo: Vec<UndoOp>,
    /// 되돌린 작업. 새 작업을 하면 비운다.
    redo: Vec<UndoOp>,
    preview: Option<Preview>,
    /// 상태 표시줄 위에 전송 작업 목록을 펼쳐 둔 상태.
    transfer_panel: bool,
    /// 열 너비(수정한 날짜·유형·크기)와 열 경계를 끄는 중인 상태 `(열, 시작 x, 시작 너비)`.
    col_widths: [f32; 3],
    col_drag: Option<(usize, f32, f32)>,
    /// 분할 컨테이너(길 → 너비·높이)를 마지막으로 그렸을 때 잰 크기.
    split_sizes: SplitSizes,
    transfer: Option<ActiveTransfer>,
    /// 진행 중인 작업이 끝나면 차례로 시작할 작업.
    queue: VecDeque<Job>,
    /// 대기열을 처리하는 동안 실패한 작업의 안내. 다 끝나면 한꺼번에 보여 준다.
    queue_failures: Vec<String>,
    /// 삭제 확인 창에 떠 있는 항목.
    confirm_delete: Option<PendingDelete>,
    /// 창이 지금 활성인지. 비활성이면 포커스 패널도 파란 강조를 끄고 회색으로 보인다.
    window_active: bool,
    /// 확인을 기다리는 저장된 연결 제거.
    confirm_saved: Option<SavedConnection>,
    /// 열려 있는 속성 창.
    props: Option<Properties>,
    props_seq: u64,
    /// 마우스가 마지막으로 있던 자리. 키보드로 메뉴를 열 때 그 자리에 연다.
    mouse: Point<Pixels>,
    /// 같은 이름이 있을 때 덮어쓸지 묻는 창.
    confirm_overwrite: Option<PendingOverwrite>,
    /// 패널별 탭 막대 스크롤. 탭이 많을 때 활성 탭을 보이는 곳으로 옮기는 데 쓴다.
    tab_scrolls: HashMap<PaneId, gpui::ScrollHandle>,
    /// 우클릭 메뉴 카드의 스크롤(탐색기 항목이 길어 넘칠 때).
    menu_scroll: gpui::ScrollHandle,
    /// 우클릭 메뉴를 창 밖(OS 팝업 창)으로 띄운다. 끄거나 팝업을 못 열면 창 안에 그린다.
    menu_outside: bool,
    popup_failed: bool,
    popups: Vec<menu_popup::PopupWin>,
    popup_uid: u64,
    popup_dead: HashSet<u64>,
    popup_want: Vec<menu_popup::PanelGeo>,
    /// 보이는 로컬 폴더가 바뀌면 자동으로 다시 읽는다(`watch_tick`).
    auto_refresh: bool,
    watch: Option<WatchState>,
    /// 우클릭 전에 탐색기 메뉴를 미리 읽어 둔다.
    shell_prefetch: bool,
    /// 탐색기 항목을 읽는 동안 지난번 항목을 먼저 보인다.
    shell_recall: bool,
    shell_safe: bool,
    /// 마우스가 올라가 있는 목록 행(패널, 번호).
    hover_row: Option<(PaneId, usize)>,
    /// 미리 읽으려는 대상과 그 대상이 바뀐 시각, 이미 요청했는지.
    pf_want: Option<(String, Vec<PathBuf>)>,
    pf_since: Instant,
    pf_done: bool,
    main_window: Option<gpui::AnyWindowHandle>,
    /// 복사·잘라 두기로 담아 둔 항목(붙여넣기용).
    file_clip: Option<FileClip>,
    /// 최근에 닫은 탭(패널, 위치). 마지막이 가장 최근이다.
    closed_tabs: Vec<(PaneId, Location)>,
    /// 폴더마다 마지막으로 골라 둔 항목 이름. 뒤로·앞으로 갈 때 그 자리를 되살린다.
    last_pick: HashMap<String, String>,
    /// 다음에 목록이 읽히면 선택할 이름(상위 폴더로 올라왔을 때 나온 폴더 등).
    pending_select: HashMap<PaneId, String>,
    /// 행이나 열 머리를 눌렀다는 표시. 목록의 빈 곳을 눌렀을 때만 선택을 비우려고 쓴다.
    row_down: bool,
    /// 이름 바꾸기 입력 창.
    renaming: Option<Renaming>,
    /// 입력 칸 안에서 마우스를 눌러 끄는 중(글자 선택).
    edit_drag: bool,
    /// 목록 빈 곳에서 끌어 사각형으로 고르는 중.
    marquee: Option<Marquee>,
    /// 우클릭 메뉴.
    menu: Option<ContextMenu>,
    /// "추가 옵션 보기"로 읽어 온 셸 메뉴.
    shell: Option<ShellState>,
    /// 셸 메뉴를 읽기 시작할 때마다 올라가는 번호. 오래된 결과를 가려내는 데 쓴다.
    shell_gen: u64,
    /// 사용자가 켜 둔 열(이름은 항상 보임). 좁은 패널에서는 이와 별개로 더 숨긴다.
    /// 패널별 열 표시. 없으면 `default_cols`.
    show_cols: HashMap<PaneId, ShowCols>,
    default_cols: ShowCols,
    /// 상태 표시줄에 남기는 마지막 작업 결과.
    notice: Option<String>,
    path_edit: Option<PathEdit>,
    /// 패널 아래 필터 칸. 켜져 있는 동안 `data` 에는 걸러진 목록이, `unfiltered` 에는 전체가 있다.
    filter: Option<FilterEdit>,
    unfiltered: HashMap<PaneId, Arc<Vec<Entry>>>,
    type_select: Option<TypeSelect>,
    /// 이름이 `.` 으로 시작하는 숨김 항목을 보일지.
    show_hidden: bool,
    /// 최근 방문한 로컬 폴더(새것이 앞).
    recent: Vec<String>,
    /// 목록 확대 배율.
    zoom: f32,
    /// 패널별 현재 폴더가 놓인 볼륨의 남은 공간(로컬만).
    free_space: HashMap<PaneId, u64>,
    /// 패널별 정렬 기준과 방향(true 가 오름차순). 없으면 이름 오름차순.
    sort: HashMap<PaneId, (SortKey, bool)>,
    /// 패널 너비 추정치(화면 폭을 균등 분할). 좁으면 열을 숨기는 데 쓴다.
    pane_widths: HashMap<PaneId, f32>,
    /// 실행할 때 새 버전을 확인할지(설정 파일에서 끈다).
    check_updates: bool,
    /// 화면 언어 설정: `system` / `ko` / `en`.
    language: String,
    settings: Option<SettingsState>,
    update: Option<UpdateState>,
    update_check: UpdateCheck,
    /// OS 기본 아이콘. 키는 즐겨찾기 폴더 경로, 네트워크는 `NETWORK_ICON`.
    icons: HashMap<String, Arc<Image>>,
    /// 사이드바 "기기" 구역의 볼륨들.
    volumes: Vec<topa_platform::volumes::Volume>,
    /// 타이틀바에 그리는 앱 아이콘.
    app_icon: Arc<Image>,
    /// 파일 형식별 아이콘. `None` 은 가져오지 못했다는 뜻(대체 그림을 쓴다).
    type_icons: HashMap<String, Option<Arc<Image>>>,
    /// 지금 백그라운드에서 가져오는 중인 형식.
    type_icons_loading: HashSet<String>,
}

/// topa 의 우클릭 메뉴에 이미 있는 명령이라 셸 메뉴에서는 숨기는 동사들.
const SHELL_HIDE_VERBS: &[&str] = &["open", "cut", "copy", "paste", "delete", "rename", "explore"];
const NETWORK_ICON: &str = "<network>";

#[derive(Clone, Copy, PartialEq, Eq)]
enum TransferOp {
    Copy,
    Move,
    Delete,
}

impl TransferOp {
    fn verb(self) -> &'static str {
        match self {
            Self::Copy => i18n::verb("copy"),
            Self::Move => i18n::verb("move"),
            Self::Delete => i18n::verb("delete"),
        }
    }

    /// 진행 중 상태줄에 쓰는 동사.
    fn verb_ing(self) -> &'static str {
        match self {
            Self::Copy => i18n::verb_ing("copy"),
            Self::Move => i18n::verb_ing("move"),
            Self::Delete => i18n::verb_ing("delete"),
        }
    }
}

/// 목록의 빈 곳에서 끌어 그리는 선택 사각형. y 는 목록 내용 기준(스크롤해도 따라간다), x 는 창 기준.
struct Marquee {
    pane: PaneId,
    start: (f32, f32),
    cur: Point<Pixels>,
    /// Ctrl·Shift 로 시작했으면 원래 선택에 더한다.
    base: BTreeSet<usize>,
}

/// 내용 기준 세로 범위 `a..b` 와 겹치는 행 번호 범위(`rows` 개 중). 겹치는 행이 없으면 `None`.
fn rows_between(a: f32, b: f32, item_h: f32, rows: usize) -> Option<(usize, usize)> {
    if rows == 0 || item_h <= 0.0 {
        return None;
    }
    let (lo, hi) = (a.min(b), a.max(b));
    let total = rows as f32 * item_h;
    if hi < 0.0 || lo >= total {
        return None;
    }
    let first = (lo.max(0.0) / item_h) as usize;
    let last = ((hi.min(total - 0.01)) / item_h) as usize;
    Some((first.min(rows - 1), last.min(rows - 1)))
}

/// 폴더 변경 감시 상태. 이벤트는 모아 두었다가 잠잠해지면(또는 오래 이어지면) 한 번에 처리한다.
struct WatchState {
    watcher: topa_platform::watch::DirWatcher,
    rx: std::sync::mpsc::Receiver<PathBuf>,
    /// 현재 감시 중인 (패널, 정규화한 폴더).
    panes: Vec<(PaneId, PathBuf)>,
    /// 감시를 건 원래 경로 목록(바뀌었는지 비교용).
    raw: Vec<PathBuf>,
    dirty: HashSet<PathBuf>,
    first: Option<Instant>,
    last: Option<Instant>,
}

/// 지난 실행이 우클릭 도중 죽어 안전한 방식으로 바꿨다는 알림을 처음 화면에 띄울지.
static MENU_RECOVERY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn note_menu_recovery() {
    MENU_RECOVERY.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// 경로 비교용: 심볼릭 링크 표기 차이를 걷어 낸다(없는 경로는 그대로).
fn norm_path(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// 패널 하나의 선택. `anchor` 는 Shift 로 범위를 잡을 때의 기준 행.
#[derive(Default, Clone)]
struct Selection {
    anchor: usize,
    /// 키보드로 움직이는 쪽 끝. Shift+방향키는 `anchor` 와 `cursor` 사이를 선택한다.
    cursor: usize,
    items: BTreeSet<usize>,
    /// Ctrl+방향키로 선택은 두고 커서만 옮긴 상태. 커서 행에 테두리를 그린다.
    ring: bool,
}

/// 우클릭 메뉴가 열린 위치.
struct ContextMenu {
    pos: Point<Pixels>,
    kind: MenuKind,
    /// 강조된 줄. 항목 줄(`menu_rows`)에 이어 탐색기 항목이 붙은 순서의 번호이고, 마우스와 키보드가 같이 쓴다.
    hover: Option<usize>,
}

/// 메뉴 한 줄: 이름, 단축키, 쓸 수 있는지, 동작, 체크 상태(없으면 체크 칸 없음).
type MenuRow = (&'static str, &'static str, bool, MenuAction, Option<bool>);

/// 우클릭한 자리에 따라 다른 메뉴가 뜬다.
#[derive(Clone, Copy, PartialEq)]
enum MenuKind {
    /// 항목 행.
    Items,
    /// 목록의 빈 곳: 폴더 자체에 하는 일.
    Background,
    /// 열 머리: 열 표시를 켜고 끈다.
    Columns(PaneId),
    /// 사이드바의 즐겨찾기 항목(번호).
    Favorite(usize),
    /// 경로 상자: 경로 복사.
    Path,
    /// 탭 막대의 탭(패널, 탭 번호).
    Tab(PaneId, usize),
    /// 사이드바 "기기" 의 볼륨(번호).
    Volume(usize),
    /// 사이드바 "네트워크" 의 저장된 연결(번호).
    Saved(usize),
}

/// 읽어 온(또는 읽는 중인) 셸 메뉴와 지금 들어가 있는 하위 메뉴 경로.
#[derive(Default)]
struct ShellState {
    menu: Option<topa_platform::shell_menu::ShellMenu>,
    error: Option<String>,
    /// 최상위부터 하위 메뉴로 들어간 항목 번호(자식 목록 안의 위치).
    trail: Vec<usize>,
    /// 하위 메뉴를 호스트에서 읽어 오는 데 쓰는 손잡이.
    handle: Option<topa_platform::shell_menu::ShellHandle>,
    /// 읽는 중인 하위 메뉴의 경로(`trail` 과 같은 형태).
    loading: Option<Vec<usize>>,
    /// 더 깊은 하위 메뉴가 열려 있는데 마우스가 얕은 단계의 다른 줄에 들어와 닫기를 잠시 미뤄 둔 것
    /// (단계, 줄 번호 — 우클릭 메뉴 자체의 줄이면 `OWN_ROW`, 번호표). 깊은 상자로 가는 길에 다른 줄을 스치는 것이라
    /// 그 안에 깊은 상자에 들어오면 취소한다.
    pending: Option<(usize, usize, u64)>,
    /// `pending` 번호표를 매기는 값.
    ticks: u64,
    /// 실제 메뉴가 오기 전에 보이는 지난번 항목(이 종류를 지난번에 읽은 것). ids 는 0 이라 실행할 수 없다.
    stale: Option<Vec<topa_platform::shell_menu::ShellItem>>,
    /// 지난번 항목을 읽기 전에 누른 줄의 이름. 실제 메뉴가 오면 같은 이름의 항목을 실행한다.
    pending_pick: Option<String>,
    /// 지난번 항목의 하위 메뉴를 읽기 전에 연 최상위 줄의 이름. 실제 메뉴가 오면 그 줄을 다시 연다.
    stale_drill: Option<String>,
    /// 지난번 항목을 보이는 중에 읽기가 실패했다는 안내.
    stale_note: Option<String>,
}

/// `ShellState::pending` 에서 "우클릭 메뉴 자체의 줄"을 가리키는 줄 번호.
const OWN_ROW: usize = usize::MAX;
/// 하위 메뉴가 열려 있을 때 다른 줄에 들어와도 닫지 않고 기다리는 시간.
const SHELL_CLOSE_DELAY_MS: u64 = 300;

/// 마우스가 `level` 단계의 `n` 번째 줄에 들어왔을 때 열려 있는 하위 메뉴(`trail`)를 어떻게 할지.
#[derive(Debug, PartialEq, Eq)]
enum HoverPlan {
    /// 이미 이 줄에서 펼쳐진 하위 메뉴: 그대로 둔다.
    Keep,
    /// 더 깊이 열린 게 없다: 바로 이 줄로 옮긴다.
    Now,
    /// 더 깊은 하위 메뉴가 열려 있다: 깊은 상자로 가는 길일 수 있어 잠시 뒤 옮긴다.
    Later,
}

fn hover_plan(trail: &[usize], level: usize, n: usize, has_sub: bool) -> HoverPlan {
    if has_sub && trail.get(level) == Some(&n) {
        HoverPlan::Keep
    } else if trail.len() > level {
        HoverPlan::Later
    } else {
        HoverPlan::Now
    }
}

impl ShellState {
    /// `trail` 이 가리키는 항목(하위 메뉴 줄)을 가변으로 찾는다.
    fn item_at_mut(&mut self, path: &[usize]) -> Option<&mut topa_platform::shell_menu::ShellItem> {
        let mut items = match (self.menu.as_mut(), self.stale.as_mut()) {
            (Some(m), _) => &mut m.items,
            (None, Some(stale)) => stale,
            _ => return None,
        };
        let (last, rest) = path.split_last()?;
        for &i in rest {
            items = &mut items.get_mut(i)?.children;
        }
        items.get_mut(*last)
    }

    /// `level` 단계에 펼쳐진 항목들(0 은 최상위, 1 은 첫 하위 메뉴 …).
    fn level_items(&self, level: usize) -> Option<&[topa_platform::shell_menu::ShellItem]> {
        let mut items = self.menu.as_ref().map(|m| m.items.as_slice()).or(self.stale.as_deref())?;
        for &i in self.trail.get(..level)? {
            items = items.get(i)?.children.as_slice();
        }
        Some(items)
    }

    /// 가장 안쪽에 열린 단계의 항목들. 키보드는 이 단계를 움직인다.
    fn current(&self) -> Option<&[topa_platform::shell_menu::ShellItem]> {
        self.level_items(self.trail.len())
    }
}

/// 사이드바 항목 우클릭 메뉴의 동작 종류.
#[derive(Clone, Copy)]
enum SidebarOpen {
    Tab,
    Other,
    Copy,
}

#[derive(Clone, Copy, PartialEq)]
enum MenuAction {
    Open,
    OpenSettings,
    NewFolder,
    NewFile,
    Properties,
    Duplicate,
    Rename,
    Delete,
    SelectAll,
    ToggleColumn(PaneId, Column),
    ToggleFavorite,
    RemoveFavorite(usize),
    MoveFavorite(usize, i8),
    /// 선택한 항목(없으면 현재 폴더)의 경로를 복사한다.
    CopyPath,
    /// 선택한 항목을 복사·잘라 두거나, 담아 둔 항목을 붙여넣는다.
    ClipCopy,
    ClipCut,
    Paste,
    /// 선택한 폴더를 새 탭·반대편 패널에서 연다.
    OpenNewTab,
    OpenOther,
    /// 사이드바 즐겨찾기·기기를 새 탭·반대편 패널에서 열거나 경로를 복사한다.
    FavOpenTab(usize),
    FavOpenOther(usize),
    FavCopyPath(usize),
    VolOpenTab(usize),
    VolOpenOther(usize),
    VolCopyPath(usize),
    /// 저장된 연결로 접속 창을 열거나, 확인 뒤 목록에서 지운다.
    SavedConnect(usize),
    SavedRemove(usize),
    /// 탭 우클릭 메뉴(패널, 탭 번호).
    TabDuplicate(PaneId, usize),
    TabSend(PaneId, usize),
    TabCloseOthers(PaneId, usize),
    TabCloseRight(PaneId, usize),
    TabCopyPath(PaneId, usize),
    /// 포커스 패널 아래에 이름 필터 칸을 연다.
    Filter,
    /// 숨김 항목 보기를 켜고 끈다.
    ToggleHidden,
    /// 경로 상자에 보이는 현재 폴더 경로를 복사한다.
    CopyBarPath,
    NewTab,
    CloseTab,
    ReopenTab,
    GoUp,
    GoBack,
    GoForward,
    Refresh,
    SwapPanes,
    MirrorPane,
    ToggleSidebar,
    EditPath,
    Palette,
    Help,
    ToggleTransfers,
    Undo,
    Redo,
    InvertSelection,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ClearSelection,
    QuickLook,
}

/// 빠른 보기(Space)에 보이는 내용.
struct Preview {
    name: String,
    body: PreviewBody,
}

enum PreviewBody {
    Image(Arc<Image>),
    /// 파일 앞부분 글자와, 잘렸는지.
    Text(String, bool),
    /// 미리 볼 수 없는 항목의 설명.
    Info(String),
}

/// 빠른 보기에서 읽는 글자 파일의 최대 크기.
const PREVIEW_TEXT_BYTES: usize = 64 * 1024;
/// 빠른 보기에서 그리는 최대 줄 수.
const PREVIEW_TEXT_LINES: usize = 200;
/// 빠른 보기에서 읽는 그림 파일의 최대 크기.
const PREVIEW_IMAGE_BYTES: u64 = 30 * 1024 * 1024;

fn image_format(ext: &str) -> Option<ImageFormat> {
    Some(match ext {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        "bmp" => ImageFormat::Bmp,
        _ => return None,
    })
}

/// 되돌릴 수 있는 작업. 되돌릴 방법이 없는 것(휴지통 삭제, 영구 삭제, 덮어쓴 항목)은 담지 않는다.
#[derive(Clone)]
enum UndoOp {
    Rename { dir: Location, from: String, to: String },
    NewFolder { path: Location },
    /// 빈 파일 만들기. 되돌릴 때는 아직 비어 있을 때만 지운다.
    NewFile { path: Location },
    /// 여러 항목 이름 바꾸기: (원래 이름, 바뀐 이름).
    RenameMany { dir: Location, pairs: Vec<(String, String)> },
    /// 같은 폴더 안 복제: (원본, 새 항목, 종류).
    Duplicate { pairs: Vec<(Location, Location, EntryKind)> },
    /// 복사로 새로 생긴 항목들, 그리고 다시 실행할 때 쓰는 원본: (원본, 복사한 폴더, 종류).
    Copy { created: Vec<(Location, EntryKind)>, sources: Vec<(Location, Location, EntryKind)> },
    /// 옮긴 항목들: (옮겨진 위치, 원래 폴더, 종류).
    Move { moved: Vec<(Location, Location, EntryKind)> },
}

/// 되돌리기 목록에 남겨 두는 작업 수.
const UNDO_KEPT: usize = 20;

/// 키보드로 고를 수 있는 메뉴 줄.
#[derive(Clone, Copy)]
enum NavItem {
    Row(MenuAction),
    Shell { id: u32, has_sub: bool },
}

/// `from` 다음(`forward` 가 아니면 이전)의 고를 수 있는 줄. 끝에서 반대쪽으로 이어지고, `from` 이 없으면 처음(끝)부터 찾는다.
fn menu_step(nav: &[Option<NavItem>], from: Option<usize>, forward: bool) -> Option<usize> {
    let n = nav.len();
    if n == 0 {
        return None;
    }
    let mut i = match (from, forward) {
        (Some(f), _) => f.min(n - 1),
        (None, true) => n - 1,
        (None, false) => 0,
    };
    for _ in 0..n {
        i = if forward { (i + 1) % n } else { (i + n - 1) % n };
        if nav[i].is_some() {
            return Some(i);
        }
    }
    None
}

/// 우클릭 메뉴의 폭.
fn menu_width(kind: MenuKind) -> f32 {
    match kind {
        MenuKind::Items | MenuKind::Background => 250.0,
        MenuKind::Favorite(_) | MenuKind::Volume(_) | MenuKind::Saved(_) => 220.0,
        _ => 200.0,
    }
}

/// 우클릭 메뉴를 클릭 자리에 둘 때 아래쪽에 최소한 남겨 두는 탐색기 줄 높이(약 3줄).
const KEEP_SHELL_H: f32 = 84.0;

/// 우클릭 메뉴 상자의 세로 길이(항목 28, 구분선 9, 위아래 여백과 테두리 14).
fn menu_height(rows: &[Option<MenuRow>]) -> f32 {
    rows.iter().map(|r| if r.is_some() { 28.0 } else { 9.0 }).sum::<f32>() + 14.0
}

/// 명령 팔레트·단축키 도움말에 나오는 명령. 이름은 문구 표의 키이고 단축키는 OS 에 맞춰 둘 중 하나를 쓴다.
struct Command {
    name: &'static str,
    mac: &'static str,
    other: &'static str,
    action: MenuAction,
}

impl Command {
    fn keys(&self) -> &'static str {
        if cfg!(target_os = "macos") { self.mac } else { self.other }
    }
}

fn commands() -> Vec<Command> {
    use MenuAction::*;
    let c = |name, mac, other, action| Command { name, mac, other, action };
    vec![
        c("열기", "↵", "Enter", Open),
        c("새 탭에서 열기", "⌘↵", "Ctrl+Enter", OpenNewTab),
        c("반대편 패널에서 열기", "⌥⌘↵", "Ctrl+Alt+Enter", OpenOther),
        c("현재 폴더를 반대편에도 열기", "⌥⌘O", "Ctrl+Alt+O", MirrorPane),
        c("패널 맞바꾸기", "⌘U", "Ctrl+U", SwapPanes),
        c("새 탭", "⌘T", "Ctrl+T", NewTab),
        c("탭 닫기", "⌘W", "Ctrl+W", CloseTab),
        c("닫은 탭 다시 열기", "⇧⌘T", "Ctrl+Shift+T", ReopenTab),
        c("상위 폴더", "⌘↑", "Alt+↑", GoUp),
        c("뒤로", "⌘[", "Alt+←", GoBack),
        c("앞으로", "⌘]", "Alt+→", GoForward),
        c("새로 고침", "⌘R", "Ctrl+R", Refresh),
        c("경로 입력", "⌘L", "Ctrl+L", EditPath),
        c("이름으로 거르기", "⌘F", "Ctrl+F", Filter),
        c("숨김 파일 켜기/끄기", "⇧⌘.", "Ctrl+H", ToggleHidden),
        c("모두 선택", "⌘A", "Ctrl+A", SelectAll),
        c("확대", "⌘=", "Ctrl+=", ZoomIn),
        c("축소", "⌘-", "Ctrl+-", ZoomOut),
        c("확대 되돌리기", "⌘0", "Ctrl+0", ZoomReset),
        c("선택 반전", "", "", InvertSelection),
        c("선택 해제", "", "", ClearSelection),
        c("복사해 두기", "⌘C", "Ctrl+C", ClipCopy),
        c("잘라 두기", "⌘X", "Ctrl+X", ClipCut),
        c("붙여넣기", "⌘V", "Ctrl+V", Paste),
        c("이름 바꾸기", "F2", "F2", Rename),
        c("새 폴더", "⇧⌘N", "Ctrl+Shift+N", NewFolder),
        c("새 파일", "⌥⌘N", "Ctrl+Alt+N", NewFile),
        c("속성", "", "Alt+Enter", Properties),
        c("복제", "", "", Duplicate),
        c("삭제", "⌘⌫", "Delete", Delete),
        c("경로 복사", "⇧⌘C", "Ctrl+Shift+C", CopyPath),
        c("사이드바 접기/펼치기", "⌘B", "Ctrl+B", ToggleSidebar),
        c("빠른 보기", "Space", "Space", QuickLook),
        c("실행 취소", "⌘Z", "Ctrl+Z", Undo),
        c("다시 실행", "⇧⌘Z", "Ctrl+Y", Redo),
        c("전송 작업 보기/숨기기", "", "", ToggleTransfers),
        c("명령 팔레트", "⇧⌘P", "Ctrl+Shift+P", Palette),
        c("단축키 도움말", "⌘/", "Ctrl+/", Help),
        c("설정", "⌘,", "Ctrl+,", OpenSettings),
    ]
}

/// 명령 팔레트(`help` 면 단축키 도움말). 팔레트는 입력한 글자가 이름에 들어 있는 명령만 보인다.
struct Palette {
    ed: Edit,
    sel: usize,
    help: bool,
}

/// 이름을 바꾸는 중인 항목과 입력 중인 새 이름.
struct Renaming {
    /// 이름 바꾸기가 아니라 새 폴더(또는 새 파일) 이름을 묻는 중이면 true.
    create: bool,
    /// `create` 일 때 폴더가 아니라 빈 파일을 만든다.
    file: bool,
    /// 여러 항목을 한꺼번에 바꾸는 중이면 그 이름들(목록 순서). 비어 있으면 하나만 바꾼다.
    batch: Vec<String>,
    pane: PaneId,
    old: String,
    ed: Edit,
}

/// 여러 항목의 새 이름: `기본이름 (1).확장자`, `기본이름 (2).확장자` …
/// 확장자는 각자 그대로 두고, 숫자는 선택한 순서를 따른다.
fn batch_names(base: &str, names: &[String]) -> Vec<String> {
    names
        .iter()
        .enumerate()
        .map(|(i, old)| {
            let ext = match old.rfind('.') {
                Some(dot) if dot > 0 => &old[dot..],
                _ => "",
            };
            format!("{base} ({}){ext}", i + 1)
        })
        .collect()
}

/// 대상에 같은 이름이 있어 선택을 기다리는 복사·이동.
struct PendingOverwrite {
    /// 겹치는 이름들.
    names: Vec<String>,
    /// 확인을 받은 뒤 그대로 시작할 작업.
    request: TransferRequest,
}

/// 아직 대기열에 넣기 전의 복사·이동·삭제 요청. 겹치는 이름을 확인한 뒤 `Job` 이 된다.
struct TransferRequest {
    op: TransferOp,
    from: PaneId,
    to: Option<PaneId>,
    src_dir: Location,
    dst_dir: Option<Location>,
    entries: Vec<Entry>,
    permanent: bool,
}

/// 복사·잘라 두기로 담아 둔 항목. 붙여넣기는 이것을 포커스 패널의 폴더로 보낸다.
#[derive(Clone)]
struct FileClip {
    op: TransferOp,
    dir: Location,
    entries: Vec<Entry>,
}

/// 마지막으로 닫은 탭을 기억하는 개수.
const CLOSED_TABS_KEPT: usize = 10;

/// 속성 창의 내용. 폴더 크기는 따로 세어 오므로 처음엔 `sizing` 이 true 다.
struct Properties {
    id: u64,
    title: String,
    rows: Vec<(&'static str, String)>,
    /// 폴더 안을 세는 중. 끝나면 크기와 내용 줄이 채워진다.
    sizing: bool,
}

/// 폴더 안의 (파일 수, 폴더 수, 바이트 합). 읽지 못하는 폴더는 건너뛴다.
fn tree_size(vfs: &dyn topa_core::Vfs, at: &Location, stop: &AtomicBool) -> (u64, u64, u64) {
    let (mut files, mut dirs, mut bytes) = (0, 0, 0);
    let mut todo = vec![at.clone()];
    while let Some(dir) = todo.pop() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(list) = vfs.list(&dir) else { continue };
        for e in list {
            match e.kind {
                EntryKind::Dir => {
                    dirs += 1;
                    todo.push(dir.join(&e.name));
                }
                EntryKind::File => {
                    files += 1;
                    bytes += e.size;
                }
            }
        }
    }
    (files, dirs, bytes)
}

/// 확인을 기다리는 삭제.
struct PendingDelete {
    /// true 면 휴지통을 거치지 않고 바로 지운다.
    permanent: bool,
    pane: PaneId,
    entries: Vec<Entry>,
}

/// 진행 중인 복사·이동·삭제.
/// 보이지 않게 된 탭의 화면 상태.
struct TabCache {
    location: Location,
    list: Arc<Vec<Entry>>,
    selection: Selection,
    /// 목록 맨 위에 보이던 행 번호.
    top: usize,
}

/// 사이드바에서 끌고 있는 즐겨찾기.
struct DraggedFavorite {
    index: usize,
    label: String,
}

/// 분할 컨테이너 길 → (너비, 높이).
type SplitSizes = std::rc::Rc<std::cell::RefCell<HashMap<Vec<usize>, (f32, f32)>>>;

/// 분할선 끌기 상태. 분할선 `index` 는 자식 `index` 와 `index + 1` 사이.
struct SplitDrag {
    path: Vec<usize>,
    index: usize,
    axis: Axis,
    start: f32,
    weights: Vec<f32>,
    /// 두 자식이 차지하는 화면 길이(픽셀).
    pair_px: f32,
}

/// 목록에서 끌고 있는 항목. 끌기를 시작한 행(`index`)이 선택에 들어 있으면 선택 전체, 아니면 그 행 하나를 뜻한다.
struct DraggedItems {
    pane: PaneId,
    index: usize,
}

/// 탭 막대에서 끌고 있는 탭.
struct DraggedTab {
    pane: PaneId,
    index: usize,
    label: String,
}

/// 탭을 끄는 동안 마우스를 따라다니는 그림.
struct TabGhost(String);

impl Render for TabGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.0))
            .py(px(3.0))
            .rounded(px(6.0))
            .bg(rgb(0x3b82f6))
            .text_color(rgb(0xffffff))
            .text_size(px(12.0))
            .child(self.0.clone())
    }
}

/// 대기열에 줄 세우는 복사·이동·삭제 한 건.
struct Job {
    op: TransferOp,
    from: PaneId,
    to: Option<PaneId>,
    src_dir: Location,
    dst_dir: Option<Location>,
    entries: Vec<Entry>,
    overwrite: bool,
    permanent: bool,
}

struct ActiveTransfer {
    op: TransferOp,
    progress: Arc<Progress>,
    /// 복사하는 항목 이름.
    label: String,
    /// 파일 하나를 복사할 때만 아는 전체 크기. 폴더는 훑어 보기 전에는 모른다.
    total: Option<u64>,
}

/// 분할된 패널 사이 구분선 두께. 크기 조절 손잡이(`SPLIT_HANDLE`)는 이 선 위에 걸친다.
const SPLIT_GAP: f32 = 1.0;
const SPLIT_HANDLE: f32 = 6.0;
const SIDEBAR_MIN: f32 = 160.0;
const SIDEBAR_MAX: f32 = 420.0;
const SIDEBAR_RAIL: f32 = 52.0;
/// 끌다가 이 너비보다 좁아지면 아이콘 열로 접는다.
const SIDEBAR_COLLAPSE_BELOW: f32 = (SIDEBAR_RAIL + SIDEBAR_MIN) / 2.0;

impl TopaView {
    pub fn new(theme: Theme, cx: &mut Context<Self>) -> Self {
        // 첫 우클릭이 호스트 프로세스를 띄우느라 느리지 않게 미리 하나 준비해 둔다.
        topa_platform::shell_menu::prewarm();
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        // 즐겨찾기는 topa 안에서 관리한다. 처음 실행할 때만 흔한 폴더로 채운다.
        let dirs: Vec<PathBuf> = topa_platform::favorites::load().unwrap_or_else(|| {
            ["", "Documents", "Downloads", "Desktop", "Pictures"]
                .iter()
                .map(|d| home.join(d))
                .filter(|p| p.is_dir())
                .collect()
        });
        let saved = Settings::load();
        i18n::set(i18n::resolve(&saved.language, &topa_platform::locale::system_locale()));
        let preset = Preset::from_key(&saved.preset).unwrap_or(Preset::Grid);
        let ftp = Arc::new(FtpVfs::new());
        let mut registry = VfsRegistry::new();
        registry.register(Arc::new(LocalVfs));
        registry.register(ftp.clone());
        let sftp = Arc::new(SftpVfs::with_known_hosts(topa_platform::known_hosts::load(), |host, fingerprint| {
            if let Err(err) = topa_platform::known_hosts::append(host, fingerprint) {
                eprintln!("호스트 키를 저장하지 못했습니다: {err}");
            }
        }));
        registry.register(sftp.clone());

        let mut icons = HashMap::new();
        let mut keep = |key: String, png: Option<Vec<u8>>| {
            if let Some(png) = png {
                icons.insert(key, Arc::new(Image::from_bytes(ImageFormat::Png, png)));
            }
        };
        for d in &dirs {
            keep(d.to_string_lossy().into_owned(), topa_platform::icons::file_icon_png(d));
        }
        let volumes = topa_platform::volumes::list();
        for v in &volumes {
            keep(v.path.to_string_lossy().into_owned(), topa_platform::icons::file_icon_png(&v.path));
        }
        keep(NETWORK_ICON.into(), topa_platform::icons::network_icon_png());

        let mut view = Self {
            theme,
            preset,
            layout: Layout::single(Location::local(".")),
            dirs,
            data: HashMap::new(),
            selected: HashMap::new(),
            scrolls: HashMap::new(),
            registry,
            ftp,
            sftp,
            home,
            form: None,
            form_focus: cx.focus_handle(),
            main_focus: cx.focus_handle(),
            sidebar_collapsed: saved.sidebar_collapsed,
            sidebar_width: saved.sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX),
            resizing: false,
            split_drag: None,
            palette: None,
            undo: Vec::new(),
            redo: Vec::new(),
            preview: None,
            transfer_panel: false,
            col_widths: saved.column_widths.map(|w| w.clamp(COL_MIN, COL_MAX)),
            col_drag: None,
            split_sizes: Default::default(),
            transfer: None,
            queue: VecDeque::new(),
            tab_cache: HashMap::new(),
            drag_out_active: false,
            queue_failures: Vec::new(),
            confirm_delete: None,
            window_active: true,
            confirm_saved: None,
            props: None,
            props_seq: 0,
            mouse: gpui::point(px(300.0), px(120.0)),
            renaming: None,
            edit_drag: false,
            marquee: None,
            saved: saved::load(),
            confirm_overwrite: None,
            tab_scrolls: HashMap::new(),
            menu_scroll: gpui::ScrollHandle::new(),
            menu_outside: saved.menu_outside
                && (!cfg!(feature = "snapshot") || std::env::var_os("TOPA_MENU_OUTSIDE").is_some())
                && std::env::var_os("TOPA_MENU_INSIDE").is_none(),
            popup_failed: false,
            popups: Vec::new(),
            popup_uid: 0,
            popup_dead: HashSet::new(),
            popup_want: Vec::new(),
            auto_refresh: saved.auto_refresh,
            watch: None,
            shell_prefetch: saved.shell_prefetch,
            shell_recall: saved.shell_recall,
            shell_safe: saved.shell_safe,
            hover_row: None,
            pf_want: None,
            pf_since: Instant::now(),
            pf_done: false,
            main_window: None,
            file_clip: None,
            closed_tabs: Vec::new(),
            last_pick: HashMap::new(),
            pending_select: HashMap::new(),
            row_down: false,
            menu: None,
            shell: None,
            shell_gen: 0,
            show_cols: HashMap::new(),
            default_cols: ShowCols::from_hidden(&saved.hidden_columns),
            notice: MENU_RECOVERY
                .swap(false, std::sync::atomic::Ordering::SeqCst)
                .then(|| tr("지난 우클릭 중 앱이 멈추거나 종료되어 안전한 방식(창 안에서 그리기)으로 바꿨습니다. 설정에서 다시 켤 수 있습니다").to_string()),
            path_edit: None,
            filter: None,
            unfiltered: HashMap::new(),
            type_select: None,
            show_hidden: saved.show_hidden,
            recent: saved.recent.clone(),
            zoom: saved.zoom,
            free_space: HashMap::new(),
            sort: HashMap::new(),
            pane_widths: HashMap::new(),
            check_updates: saved.check_updates,
            language: saved.language.clone(),
            settings: None,
            update_check: UpdateCheck::Idle,
            update: None,
            icons,
            app_icon: Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/app-icon.png").to_vec())),
            volumes,
            type_icons: HashMap::new(),
            type_icons_loading: HashSet::new(),
        };
        view.build_layout(preset, false, cx);
        view.restore_tabs(&saved.panes, cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                if this.update(cx, |this, cx| {
                    topa_platform::crash::beat();
                    this.watch_tick(cx);
                    this.prefetch_tick();
                })
                .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        if view.check_updates {
            view.check_for_update(cx);
        }
        view
    }

    // ---- 업데이트 ----

    /// 백그라운드에서 새 버전이 있는지 본다. 결과는 설정 화면에 보이고 `update.log` 에도 남는다.
    fn check_for_update(&mut self, cx: &mut Context<Self>) {
        self.update_check = UpdateCheck::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async { topa_update::check(env!("CARGO_PKG_VERSION")) })
                .await;
            this.update(cx, |this, cx| {
                match found {
                    Ok(Some(update)) => {
                        topa_platform::append_log("update.log", &log_line(&format!("새 버전 {}", update.version)));
                        this.update_check = UpdateCheck::Found(update.version.to_string());
                        if !matches!(this.update, Some(UpdateState::Working(_))) {
                            this.update = Some(UpdateState::Available(update));
                        }
                    }
                    Ok(None) => {
                        topa_platform::append_log("update.log", &log_line("최신 버전"));
                        this.update_check = UpdateCheck::Latest;
                    }
                    Err(err) => {
                        topa_platform::append_log("update.log", &log_line(&format!("확인 실패: {err}")));
                        this.update_check = UpdateCheck::Failed(err);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 새 버전을 받아 서명을 확인하고 교체한 뒤 다시 켠다.
    fn start_update(&mut self, cx: &mut Context<Self>) {
        let Some(UpdateState::Available(update)) = self.update.clone() else { return };
        self.update = Some(UpdateState::Working(update.clone()));
        self.notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let job = update.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let dir = std::env::temp_dir().join(format!("topa-update-{}", std::process::id()));
                    let file = topa_update::download(&job, &dir, &mut |_, _| {})?;
                    // 쉬고 있는 셸 메뉴 호스트가 실행 파일을 붙잡고 있지 않게 먼저 거둔다.
                    topa_platform::shell_menu::shutdown_hosts();
                    topa_update::install(&file)?;
                    topa_update::relaunch()
                })
                .await;
            this.update(cx, |this, cx| match result {
                Ok(()) => cx.quit(),
                Err(err) => {
                    topa_platform::append_log("update.log", &log_line(&format!("설치 실패: {err}")));
                    this.update = Some(UpdateState::Available(update));
                    this.notice = Some(crate::trf!("업데이트하지 못했습니다: {err}", err = err));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    // ---- 상태 변경 ----

    fn apply_preset(&mut self, preset: Preset, cx: &mut Context<Self>) {
        self.build_layout(preset, true, cx);
    }

    /// `keep_tabs` 가 거짓이면(처음 켤 때) 이전 탭을 옮기지 않는다.
    fn build_layout(&mut self, preset: Preset, keep_tabs: bool, cx: &mut Context<Self>) {
        // 레이아웃을 바꿔도 열어 둔 탭은 남긴다: 패널 순서대로 옮기고, 패널이 줄어 남는 탭은
        // 마지막 패널에 이어 붙인다. 새로 생긴 패널은 즐겨찾기 폴더로 시작한다.
        let old: Vec<(Vec<Location>, usize)> = if keep_tabs {
            self.layout
                .pane_ids()
                .into_iter()
                .filter_map(|id| self.layout.pane(id))
                .map(|p| (p.tabs.iter().map(|t| t.location.clone()).collect(), p.active))
                .collect()
        } else {
            Vec::new()
        };
        let old_cols: Vec<ShowCols> = if keep_tabs {
            self.layout.pane_ids().into_iter().map(|id| self.cols(id)).collect()
        } else {
            Vec::new()
        };
        self.show_cols.clear();
        self.preset = preset;
        self.layout = preset.build(Location::local("."));
        self.filter = None;
        self.unfiltered.clear();
        self.free_space.clear();
        self.data.clear();
        self.selected.clear();
        self.tab_cache.clear();
        let ids = self.layout.pane_ids();
        let last = ids.len().saturating_sub(1);
        for (i, id) in ids.into_iter().enumerate() {
            if let Some(c) = old_cols.get(i) {
                self.show_cols.insert(id, *c);
            }
            let fallback = if self.dirs.is_empty() { &self.home } else { &self.dirs[i % self.dirs.len()] };
            let mut tabs: Vec<Location> = Vec::new();
            let mut active = 0;
            if let Some((locations, act)) = old.get(i) {
                tabs.extend(locations.iter().cloned());
                active = *act;
            }
            if i == last {
                for (locations, _) in old.iter().skip(i + 1) {
                    tabs.extend(locations.iter().cloned());
                }
            }
            if tabs.is_empty() {
                tabs.push(Location::local(&fallback.to_string_lossy()));
            }
            if let Some(pane) = self.layout.pane_mut(id) {
                pane.set_tabs(tabs, active);
            }
            self.load(id, cx);
        }
    }

    /// 저장해 둔 탭을 패널 순서대로 되살린다. 없어졌거나 폴더가 아닌 경로는 건너뛴다.
    fn restore_tabs(&mut self, panes: &[PaneTabs], cx: &mut Context<Self>) {
        for (id, saved) in self.layout.pane_ids().into_iter().zip(panes) {
            if let Some(h) = &saved.hidden_columns {
                self.show_cols.insert(id, ShowCols::from_hidden(h));
            }
            let paths: Vec<&String> = saved.paths.iter().filter(|p| Path::new(p).is_dir()).collect();
            if paths.is_empty() {
                continue;
            }
            if let Some(pane) = self.layout.pane_mut(id) {
                pane.set_tabs(paths.iter().map(|p| Location::local(p)).collect(), saved.active);
            }
            self.load(id, cx);
        }
    }

    fn pane_location(&self, id: PaneId) -> Option<Location> {
        self.layout.pane(id).map(|p| p.active_tab().location.clone())
    }

    /// 150ms 마다 불린다: 우클릭할 만한 대상(마우스가 올라간 행, 없으면 선택, 그것도 없으면 현재 폴더)이
    /// 한 틱 이상 그대로면 그 대상의 탐색기 메뉴를 미리 읽어 둔다. 우클릭 때 바로 쓴다.
    fn prefetch_tick(&mut self) {
        use topa_platform::shell_menu::ShellMenu;
        let enabled = self.shell_prefetch
            && topa_platform::shell_menu::supported()
            && !topa_platform::shell_menu::safe_mode()
            && self.window_active
            && self.menu.is_none()
            && self.transfer.is_none();
        if !enabled {
            self.pf_want = None;
            return;
        }
        let pane = self.hover_row.map(|(p, _)| p).unwrap_or_else(|| self.layout.focus());
        let want = self.prefetch_target(pane);
        if want != self.pf_want {
            self.pf_want = want;
            self.pf_since = Instant::now();
            self.pf_done = false;
            return;
        }
        if self.pf_done || self.pf_since.elapsed() < Duration::from_millis(400) {
            return;
        }
        self.pf_done = true;
        if let Some((dir, paths)) = self.pf_want.clone() {
            std::thread::spawn(move || ShellMenu::prefetch(&dir, &paths));
        }
    }

    /// 지금 우클릭하면 읽게 될 대상. 로컬 폴더가 아니거나 목록이 아직 없으면 `None`.
    fn prefetch_target(&self, pane: PaneId) -> Option<(String, Vec<PathBuf>)> {
        let dir = self.pane_location(pane).filter(|l| l.scheme() == "local")?;
        let Some(PaneData::Ready(list)) = self.data.get(&pane) else { return None };
        let path_of = |e: &Entry| PathBuf::from(dir.join(&e.name).path());
        let selected = self.selected.get(&pane);
        let paths: Vec<PathBuf> = match self.hover_row.filter(|(p, _)| *p == pane) {
            Some((_, i)) if selected.is_some_and(|s| s.items.contains(&i)) => {
                selected.map(|s| s.items.iter().filter_map(|&k| list.get(k)).map(path_of).collect()).unwrap_or_default()
            }
            Some((_, i)) => list.get(i).map(path_of).into_iter().collect(),
            None if self.layout.focus() == pane => {
                selected.map(|s| s.items.iter().filter_map(|&k| list.get(k)).map(path_of).collect()).unwrap_or_default()
            }
            None => Vec::new(),
        };
        Some((dir.path().to_string(), paths))
    }

    /// 150ms 마다 불린다: 감시 대상을 보이는 로컬 폴더에 맞추고, 모인 변경을 처리한다.
    fn watch_tick(&mut self, cx: &mut Context<Self>) {
        if !self.auto_refresh {
            self.watch = None;
            return;
        }
        let locals: Vec<(PaneId, PathBuf)> = self
            .layout
            .pane_ids()
            .into_iter()
            .filter_map(|id| self.pane_location(id).filter(|l| l.scheme() == "local").map(|l| (id, PathBuf::from(l.path()))))
            .collect();
        if self.watch.is_none() {
            let Some((watcher, rx)) = topa_platform::watch::DirWatcher::new() else { return };
            self.watch = Some(WatchState {
                watcher,
                rx,
                panes: Vec::new(),
                raw: Vec::new(),
                dirty: HashSet::new(),
                first: None,
                last: None,
            });
        }
        let Some(w) = self.watch.as_mut() else { return };
        let raw: Vec<PathBuf> = locals.iter().map(|(_, p)| p.clone()).collect();
        if raw != w.raw {
            w.watcher.set(&raw);
            w.panes = locals.iter().map(|(id, p)| (*id, norm_path(p))).collect();
            w.raw = raw;
        }
        let now = Instant::now();
        while let Ok(p) = w.rx.try_recv() {
            // 변경된 항목의 폴더(폴더 자신이 바뀐 경우는 그 폴더)를 모은다.
            let dir = if w.panes.iter().any(|(_, d)| *d == norm_path(&p)) { Some(p) } else { p.parent().map(Path::to_path_buf) };
            if let Some(dir) = dir {
                w.dirty.insert(norm_path(&dir));
                w.first.get_or_insert(now);
                w.last = Some(now);
            }
        }
        let (Some(first), Some(last)) = (w.first, w.last) else { return };
        // 300ms 동안 조용해지면 처리하고, 계속 바뀌어도 1초에는 한 번 처리한다.
        if now.duration_since(last) < Duration::from_millis(300) && now.duration_since(first) < Duration::from_secs(1) {
            return;
        }
        let dirty = std::mem::take(&mut w.dirty);
        w.first = None;
        w.last = None;
        let targets: Vec<PaneId> = w.panes.iter().filter(|(_, d)| dirty.contains(d)).map(|(id, _)| *id).collect();
        for id in targets {
            self.load_with(id, true, cx);
        }
    }

    /// 창이 다시 활성화될 때: 감시가 놓친 변화를 잡도록 보이는 로컬 폴더를 한 번 조용히 다시 읽는다.
    pub fn reload_local_panes(&mut self, cx: &mut Context<Self>) {
        if !self.auto_refresh {
            return;
        }
        for id in self.layout.pane_ids() {
            if self.pane_location(id).is_some_and(|l| l.scheme() == "local") && matches!(self.data.get(&id), Some(PaneData::Ready(_))) {
                self.load_with(id, true, cx);
            }
        }
    }

    /// 패널의 현재 위치 목록을 백그라운드에서 읽어 온다. 읽는 동안 화면은 멈추지 않는다.
    fn load(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.load_with(id, false, cx);
    }

    /// `keep` 이면 보이는 목록·선택·스크롤을 그대로 두고 조용히 새로 읽는다(탭으로 돌아왔을 때).
    fn load_with(&mut self, id: PaneId, keep: bool, cx: &mut Context<Self>) {
        let Some(loc) = self.pane_location(id) else { return };
        if !keep {
            self.clear_filter(id);
            self.selected.remove(&id);
            let handle = self.scrolls.entry(id).or_default().clone();
            handle.scroll_to_item_strict(0, ScrollStrategy::Top);
        }
        let Some(vfs) = self.registry.get(&loc) else {
            self.data.insert(id, PaneData::Failed(tr("지원하지 않는 위치입니다").into()));
            return;
        };
        if !(keep && matches!(self.data.get(&id), Some(PaneData::Ready(_)))) {
            self.data.insert(id, PaneData::Loading);
        }
        let (sort_key, ascending) = self.sort.get(&id).copied().unwrap_or((SortKey::Name, true));
        let show_hidden = self.show_hidden;
        cx.spawn(async move |this, cx| {
            let requested = loc.clone();
            // 목록 조회와 정렬은 백그라운드에서 끝내서, 항목이 많아도 화면 스레드는 막지 않는다.
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut list = vfs.list(&requested)?;
                    if !show_hidden {
                        list.retain(|e| !e.hidden);
                    }
                    listing::sort_entries(&mut list, sort_key, ascending);
                    let free = (requested.scheme() == "local")
                        .then(|| topa_platform::free_space(Path::new(requested.path())))
                        .flatten();
                    Ok::<_, topa_core::VfsError>((list, free))
                })
                .await;
            this.update(cx, |this, cx| {
                // 기다리는 사이 다른 곳으로 이동했다면 오래된 결과는 버린다.
                if this.pane_location(id).as_ref() != Some(&loc) {
                    return;
                }
                let state = match result {
                    Ok((list, free)) => {
                        match free {
                            Some(n) => this.free_space.insert(id, n),
                            None => this.free_space.remove(&id),
                        };
                        // 필터가 켜져 있으면 전체 목록은 따로 두고 걸러서 보여 준다.
                        let list = match this.filter.as_ref().filter(|f| f.pane == id) {
                            Some(f) => {
                                let shown = filter_entries(&list, &f.ed.text);
                                this.unfiltered.insert(id, Arc::new(list));
                                shown
                            }
                            None => list,
                        };
                        // 선택은 이름으로 따라간다(항목이 생기거나 없어져도 같은 파일이 골라진 채 남는다).
                        let old_names = match (this.selected.get(&id), this.data.get(&id)) {
                            (Some(sel), Some(PaneData::Ready(old))) => {
                                let name = |i: usize| old.get(i).map(|e| e.name.clone());
                                Some((
                                    sel.items.iter().filter_map(|&i| name(i)).collect::<Vec<_>>(),
                                    name(sel.cursor),
                                    name(sel.anchor),
                                ))
                            }
                            _ => None,
                        };
                        if let Some(sel) = this.selected.get_mut(&id) {
                            match old_names {
                                Some((items, cursor, anchor)) => {
                                    let at = |n: &str| list.iter().position(|e| e.name == n);
                                    let last = list.len().saturating_sub(1);
                                    sel.items = items.iter().filter_map(|n| at(n)).collect();
                                    sel.cursor = cursor.as_deref().and_then(at).unwrap_or(sel.cursor.min(last));
                                    sel.anchor = anchor.as_deref().and_then(at).unwrap_or(sel.anchor.min(last));
                                }
                                None => {
                                    sel.items.retain(|&i| i < list.len());
                                    sel.cursor = sel.cursor.min(list.len().saturating_sub(1));
                                    sel.anchor = sel.anchor.min(list.len().saturating_sub(1));
                                }
                            }
                        }
                        // 상위로 올라오거나 뒤로 왔을 때 기억해 둔 항목을 고르고 그 자리로 스크롤한다.
                        if let Some(at) = this.pending_select.remove(&id).and_then(|n| list.iter().position(|e| e.name == n)) {
                            this.selected.insert(id, Selection { anchor: at, cursor: at, items: BTreeSet::from([at]), ring: false });
                            if let Some(h) = this.scrolls.get(&id) {
                                h.scroll_to_item(at, ScrollStrategy::Center);
                            }
                        }
                        // 폴더 내용이 달라졌으면 미리 읽어 둔 메뉴는 낡았다.
                        let changed = match this.data.get(&id) {
                            Some(PaneData::Ready(old)) => {
                                old.len() != list.len() || old.iter().zip(list.iter()).any(|(a, b)| a.name != b.name)
                            }
                            _ => true,
                        };
                        if changed {
                            topa_platform::shell_menu::discard_prefetch();
                            this.pf_done = false;
                        }
                        PaneData::Ready(Arc::new(list))
                    }
                    Err(err) => {
                        this.pending_select.remove(&id);
                        PaneData::Failed(err.to_string())
                    }
                };
                this.data.insert(id, state);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---- 필터 · 타이핑 선택 · 숨김 항목 ----

    /// Cmd/Ctrl+F: 포커스 패널 아래에 필터 칸을 연다. 이미 열려 있으면 그 패널로 옮긴다.
    fn open_palette(&mut self, help: bool, cx: &mut Context<Self>) {
        self.close_menu();
        self.palette = Some(Palette { ed: Edit::new("", false), sel: 0, help });
        cx.notify();
    }

    /// 팔레트에 입력한 글자가 이름(현재 언어)에 들어 있는 명령의 번호들.
    fn palette_matches(&self) -> Vec<usize> {
        let Some(p) = self.palette.as_ref() else { return Vec::new() };
        let q = p.ed.text.trim().to_lowercase();
        commands()
            .iter()
            .enumerate()
            .filter(|(_, c)| q.is_empty() || i18n::tr_in(i18n::Lang::En, c.name).to_lowercase().contains(&q) || c.name.contains(&q))
            .map(|(i, _)| i)
            .collect()
    }

    fn run_palette_command(&mut self, index: usize, cx: &mut Context<Self>) {
        self.palette = None;
        if let Some(c) = commands().into_iter().nth(index) {
            self.run_menu_action(c.action, cx);
        }
        cx.notify();
    }

    /// 팔레트·도움말이 열려 있는 동안의 키. 글자는 입력기(`EntityInputHandler`)로 들어온다.
    fn on_palette_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let mods = &event.keystroke.modifiers;
        let command = if cfg!(target_os = "macos") { mods.platform } else { mods.control };
        let key = event.keystroke.key.as_str();
        let help = self.palette.as_ref().is_some_and(|p| p.help);
        let matches = self.palette_matches();
        match key {
            "escape" => self.palette = None,
            "/" if command && help => self.palette = None,
            "up" | "down" if !help => {
                if let Some(p) = self.palette.as_mut() {
                    let n = matches.len().max(1);
                    p.sel = if key == "up" { (p.sel + n - 1) % n } else { (p.sel + 1) % n };
                }
            }
            "enter" if !help => {
                if let Some(&i) = self.palette.as_ref().and_then(|p| matches.get(p.sel)) {
                    self.run_palette_command(i, cx);
                }
            }
            _ if !help => {
                let Some(p) = self.palette.as_mut() else { return };
                if !handle_edit_key(&mut p.ed, event, false, cx) {
                    return;
                }
                p.sel = 0;
            }
            _ => return,
        }
        cx.notify();
    }

    fn open_filter(&mut self, cx: &mut Context<Self>) {
        let id = self.layout.focus();
        if self.filter.as_ref().is_some_and(|f| f.pane == id) {
            return;
        }
        if let Some(old) = self.filter.as_ref().map(|f| f.pane) {
            self.clear_filter(old);
        }
        let Some(PaneData::Ready(list)) = self.data.get(&id) else { return };
        self.unfiltered.insert(id, list.clone());
        self.filter = Some(FilterEdit { pane: id, ed: Edit::new("", false) });
        self.path_edit = None;
        self.type_select = None;
        cx.notify();
    }

    /// 필터를 닫고 전체 목록을 되살린다. 고른 항목은 이름으로 따라간다. 알림은 부르는 쪽이 한다.
    fn clear_filter(&mut self, id: PaneId) {
        if self.filter.as_ref().is_some_and(|f| f.pane == id) {
            self.filter = None;
        }
        let Some(full) = self.unfiltered.remove(&id) else { return };
        let Some(PaneData::Ready(shown)) = self.data.get(&id) else { return };
        let chosen: Vec<&str> = self
            .selected
            .get(&id)
            .map(|s| s.items.iter().filter_map(|&i| shown.get(i).map(|e| e.name.as_str())).collect())
            .unwrap_or_default();
        let items: BTreeSet<usize> =
            full.iter().enumerate().filter(|(_, e)| chosen.contains(&e.name.as_str())).map(|(i, _)| i).collect();
        let cursor = items.iter().next().copied().unwrap_or(0);
        self.selected.insert(id, Selection { anchor: cursor, cursor, items, ring: false });
        if let Some(h) = self.scrolls.get(&id) {
            h.scroll_to_item(cursor, ScrollStrategy::Nearest);
        }
        self.data.insert(id, PaneData::Ready(full));
    }

    /// 필터 글자가 바뀌었다: 전체 목록에서 다시 걸러 첫 항목을 고른다.
    fn refilter(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.filter.as_ref() else { return };
        let (id, query) = (f.pane, f.ed.text.clone());
        let Some(full) = self.unfiltered.get(&id) else { return };
        let shown = filter_entries(full, &query);
        let sel = if shown.is_empty() {
            Selection::default()
        } else {
            Selection { anchor: 0, cursor: 0, items: BTreeSet::from([0]), ring: false }
        };
        self.selected.insert(id, sel);
        if let Some(h) = self.scrolls.get(&id) {
            h.scroll_to_item_strict(0, ScrollStrategy::Top);
        }
        self.data.insert(id, PaneData::Ready(Arc::new(shown)));
        cx.notify();
    }

    /// 필터 칸이 떠 있을 때의 키. 처리했으면 true, 아니면 일반 단축키(방향키·F 키 등)로 넘긴다.
    fn on_filter_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let mods = &event.keystroke.modifiers;
        let command = if cfg!(target_os = "macos") { mods.platform } else { mods.control };
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => {
                if let Some(id) = self.filter.as_ref().map(|f| f.pane) {
                    self.clear_filter(id);
                }
            }
            "f" if command => {}
            // 거르기 칸이 열려 있어도 이 키들은 파일 목록을 다룬다.
            "a" | "z" | "y" if command => return false,
            "c" | "x" if command && !self.filter.as_ref().is_some_and(|f| f.ed.has_selection()) => return false,
            _ => {
                let Some(f) = self.filter.as_mut() else { return false };
                if !handle_edit_key(&mut f.ed, event, false, cx) {
                    return false;
                }
                self.refilter(cx);
            }
        }
        cx.notify();
        true
    }

    /// 글자를 치면 이름이 그 글자로 시작하는 항목으로 선택을 옮긴다(이어 치면 이어서 찾는다).
    fn type_select(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let mods = &event.keystroke.modifiers;
        if mods.platform || mods.control || mods.alt {
            return;
        }
        let Some(ch) = event.keystroke.key_char.as_deref().filter(|c| !c.chars().any(char::is_control)) else {
            return;
        };
        let now = Instant::now();
        let mut text = match self.type_select.take() {
            Some(t) if now.duration_since(t.at) < TYPE_SELECT_RESET => t.text,
            _ => String::new(),
        };
        if ch == " " && text.is_empty() {
            return;
        }
        text.push_str(ch);
        let pane = self.layout.focus();
        let hit = match self.data.get(&pane) {
            Some(PaneData::Ready(list)) => find_prefix(list, &text),
            _ => None,
        };
        self.type_select = Some(TypeSelect { text, at: now });
        if let Some(i) = hit {
            self.move_cursor(|_, _| i, false, cx);
        }
    }

    /// 숨김 항목을 보일지 바꾸고 모든 패널을 다시 읽는다.
    fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.show_hidden = !self.show_hidden;
        for id in self.layout.pane_ids() {
            self.load_with(id, true, cx);
        }
        self.persist();
        cx.notify();
    }

    /// 활성 탭의 위치를 복제한 새 탭을 만들어 연다.
    fn new_tab(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(loc) = self.pane_location(id) else { return };
        self.stash_tab(id);
        if let Some(pane) = self.layout.pane_mut(id) {
            pane.add_tab(loc);
        }
        self.tab_changed(id, cx);
    }

    /// 활성 탭 바로 뒤에 `loc` 를 새 탭으로 연다.
    fn open_tab_at(&mut self, id: PaneId, loc: Location, cx: &mut Context<Self>) {
        self.stash_tab(id);
        if let Some(p) = self.layout.pane_mut(id) {
            p.add_tab(loc);
        }
        self.tab_changed(id, cx);
    }

    /// `from` 이 아닌 패널 하나(복사 대상이 있으면 그것). 패널이 하나뿐이면 `None`.
    fn other_pane(&self, from: PaneId) -> Option<PaneId> {
        self.layout.copy_target().filter(|&p| p != from).or_else(|| self.layout.pane_ids().into_iter().find(|&p| p != from))
    }

    /// 사이드바·경로 조각을 눌렀을 때: Cmd/Ctrl 은 새 탭, Alt 는 반대편 패널, 아니면 현재 탭에서 연다.
    fn open_location(&mut self, pane: PaneId, loc: Location, m: gpui::Modifiers, cx: &mut Context<Self>) {
        let command = if cfg!(target_os = "macos") { m.platform } else { m.control };
        if m.alt && let Some(other) = self.other_pane(pane) {
            self.navigate(other, loc, cx);
        } else if command {
            self.open_tab_at(pane, loc, cx);
        } else {
            self.navigate(pane, loc, cx);
        }
    }

    /// 선택한 폴더 하나(없으면 None)의 위치.
    fn selected_dir(&self, pane: PaneId) -> Option<Location> {
        match (self.selected_entries(pane).as_slice(), self.pane_location(pane)) {
            ([e], Some(dir)) if e.kind == EntryKind::Dir => Some(dir.join(&e.name)),
            _ => None,
        }
    }

    fn open_selected_dir_in_new_tab(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        if let Some(loc) = self.selected_dir(pane) {
            self.open_tab_at(pane, loc, cx);
        }
    }

    /// Cmd/Ctrl+Alt+Enter: 선택한 폴더를 반대편 패널에서 연다.
    fn open_selected_in_other_pane(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let Some(loc) = self.selected_dir(pane) else { return };
        match self.other_pane(pane) {
            Some(other) => self.navigate(other, loc, cx),
            None => {
                self.notice = Some(tr("반대편 패널이 없습니다. 레이아웃을 둘 이상으로 나누세요").into());
                cx.notify();
            }
        }
    }

    /// Cmd/Ctrl+Alt+O: 지금 폴더를 반대편 패널에도 연다.
    fn mirror_to_other_pane(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let (Some(loc), Some(other)) = (self.pane_location(pane), self.other_pane(pane)) else {
            self.notice = Some(tr("반대편 패널이 없습니다. 레이아웃을 둘 이상으로 나누세요").into());
            cx.notify();
            return;
        };
        self.navigate(other, loc, cx);
    }

    /// Cmd/Ctrl+U: 포커스 패널과 반대편 패널이 보는 폴더를 맞바꾼다.
    fn swap_panes(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let Some(other) = self.other_pane(pane) else {
            self.notice = Some(tr("반대편 패널이 없습니다. 레이아웃을 둘 이상으로 나누세요").into());
            cx.notify();
            return;
        };
        if let (Some(a), Some(b)) = (self.pane_location(pane), self.pane_location(other)) {
            self.navigate(pane, b, cx);
            self.navigate(other, a, cx);
        }
    }

    /// Cmd/Ctrl+Alt+방향키·숫자: 패널 순서대로 이전·다음(또는 번호) 패널로 포커스를 옮긴다.
    fn focus_pane(&mut self, to: Result<isize, usize>, cx: &mut Context<Self>) {
        let ids = self.layout.pane_ids();
        let at = ids.iter().position(|&p| p == self.layout.focus()).unwrap_or(0);
        let next = match to {
            Ok(delta) => (at as isize + delta).rem_euclid(ids.len() as isize) as usize,
            Err(n) => n,
        };
        if let Some(&id) = ids.get(next) {
            self.layout.set_focus(id);
            cx.notify();
        }
    }

    fn tab_location(&self, id: PaneId, index: usize) -> Option<Location> {
        self.layout.pane(id).and_then(|p| p.tabs.get(index)).map(|t| t.location.clone())
    }

    fn tab_duplicate(&mut self, id: PaneId, index: usize, cx: &mut Context<Self>) {
        let Some(loc) = self.tab_location(id, index) else { return };
        self.stash_tab(id);
        if let Some(p) = self.layout.pane_mut(id) {
            p.select_tab(index);
            p.add_tab(loc);
        }
        self.tab_changed(id, cx);
    }

    /// 탭을 반대편 패널로 보낸다.
    fn tab_send(&mut self, id: PaneId, index: usize, cx: &mut Context<Self>) {
        match self.other_pane(id) {
            Some(other) => self.move_tab_across(id, index, other, cx),
            None => {
                self.notice = Some(tr("반대편 패널이 없습니다. 레이아웃을 둘 이상으로 나누세요").into());
                cx.notify();
            }
        }
    }

    fn tab_close_others(&mut self, id: PaneId, index: usize, cx: &mut Context<Self>) {
        let len = self.layout.pane(id).map_or(0, |p| p.tabs.len());
        for j in (index + 1..len).rev() {
            self.close_tab(id, j, cx);
        }
        for j in (0..index).rev() {
            self.close_tab(id, j, cx);
        }
    }

    fn tab_close_right(&mut self, id: PaneId, index: usize, cx: &mut Context<Self>) {
        let len = self.layout.pane(id).map_or(0, |p| p.tabs.len());
        for j in (index + 1..len).rev() {
            self.close_tab(id, j, cx);
        }
    }

    fn tab_copy_path(&mut self, id: PaneId, index: usize, cx: &mut Context<Self>) {
        let Some(loc) = self.tab_location(id, index) else { return };
        let text = if loc.scheme() == "local" { loc.path().to_string() } else { loc.as_str().to_string() };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
        self.notice = Some(crate::trf!("경로를 복사했습니다: {text}", text = text));
        cx.notify();
    }

    /// Cmd/Ctrl+Shift+T: 가장 최근에 닫은 탭을 다시 연다.
    fn reopen_tab(&mut self, cx: &mut Context<Self>) {
        let Some((pane, loc)) = self.closed_tabs.pop() else {
            self.notice = Some(tr("다시 열 탭이 없습니다").into());
            cx.notify();
            return;
        };
        let id = if self.layout.pane(pane).is_some() { pane } else { self.layout.focus() };
        self.stash_tab(id);
        if let Some(p) = self.layout.pane_mut(id) {
            p.add_tab(loc);
        }
        self.tab_changed(id, cx);
    }

    fn close_tab(&mut self, id: PaneId, index: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.layout.pane_mut(id) else { return };
        let was_active = pane.active;
        let closed = pane.tabs.get(index).map(|t| (t.id, t.location.clone()));
        if !pane.close_tab(index) {
            return;
        }
        if let Some((tab, loc)) = closed {
            self.tab_cache.remove(&(id, tab));
            self.closed_tabs.push((id, loc));
            if self.closed_tabs.len() > CLOSED_TABS_KEPT {
                self.closed_tabs.remove(0);
            }
        }
        // 활성 탭이 그대로면 목록을 다시 읽지 않는다.
        if index == was_active {
            self.tab_changed(id, cx);
        } else {
            self.persist();
            cx.notify();
        }
    }

    fn select_tab(&mut self, id: PaneId, index: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.layout.pane(id) else { return };
        if index >= pane.tabs.len() || index == pane.active {
            return;
        }
        self.stash_tab(id);
        if let Some(pane) = self.layout.pane_mut(id) {
            pane.select_tab(index);
        }
        self.tab_changed(id, cx);
    }

    fn cycle_tab(&mut self, id: PaneId, delta: isize, cx: &mut Context<Self>) {
        let Some(pane) = self.layout.pane(id) else { return };
        if pane.tabs.len() > 1 {
            self.stash_tab(id);
            if let Some(pane) = self.layout.pane_mut(id) {
                pane.cycle_tab(delta);
            }
            self.tab_changed(id, cx);
        }
    }

    /// 탭 막대에서 끌어다 놓은 탭을 `to` 자리로 옮긴다(같은 패널 안에서만).
    fn move_tab(&mut self, id: PaneId, from: usize, to: usize, cx: &mut Context<Self>) {
        if let Some(pane) = self.layout.pane_mut(id) {
            pane.move_tab(from, to);
        }
        self.persist();
        cx.notify();
    }

    /// 보고 있던 탭의 목록·선택·스크롤을 기억해 둔다. 활성 탭을 바꾸기 직전에 부른다.
    fn stash_tab(&mut self, id: PaneId) {
        self.clear_filter(id);
        let (Some(pane), Some(PaneData::Ready(list))) = (self.layout.pane(id), self.data.get(&id)) else {
            return;
        };
        let tab = pane.active_tab();
        let top = self.scrolls.get(&id).map_or(0, |h| {
            let state = h.0.borrow();
            // `contents` 는 전체 행의 높이이므로 행 수로 나누면 한 행의 높이다.
            match state.last_item_size {
                Some(size) if size.contents.height > px(0.0) && !list.is_empty() => {
                    let row_h = size.contents.height / list.len() as f32;
                    ((-state.base_handle.offset().y) / row_h).round().max(0.0) as usize
                }
                _ => 0,
            }
        });
        let cache = TabCache {
            location: tab.location.clone(),
            list: list.clone(),
            selection: self.selected.get(&id).cloned().unwrap_or_default(),
            top,
        };
        self.tab_cache.insert((id, tab.id), cache);
    }

    /// 활성 탭이 바뀌었다. 기억해 둔 화면이 있으면 되살리고 조용히 새로 읽고, 없으면 새로 읽는다.
    fn tab_changed(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.layout.set_focus(id);
        if let Some(active) = self.layout.pane(id).map(|p| p.active) {
            self.tab_scrolls.entry(id).or_default().scroll_to_item(active);
        }
        self.notice = None;
        let cached = self.layout.pane(id).and_then(|p| {
            let tab = p.active_tab();
            self.tab_cache.remove(&(id, tab.id)).filter(|c| c.location == tab.location)
        });
        match cached {
            Some(c) => {
                self.data.insert(id, PaneData::Ready(c.list));
                self.selected.insert(id, c.selection);
                let handle = self.scrolls.entry(id).or_default().clone();
                handle.scroll_to_item_strict(c.top, ScrollStrategy::Top);
                self.load_with(id, true, cx);
            }
            None => self.load(id, cx),
        }
        self.persist();
        cx.notify();
    }

    /// 떠나기 전에 지금 폴더에서 고른 항목의 이름을 기억해 둔다(뒤로 가면 그 자리를 되살린다).
    fn remember_pick(&mut self, id: PaneId) {
        let (Some(loc), Some(PaneData::Ready(list)), Some(sel)) =
            (self.pane_location(id), self.data.get(&id), self.selected.get(&id))
        else {
            return;
        };
        if let Some(e) = list.get(sel.cursor).filter(|_| !sel.items.is_empty()) {
            if self.last_pick.len() > 200 {
                self.last_pick.clear();
            }
            self.last_pick.insert(loc.as_str().to_string(), e.name.clone());
        }
    }

    fn navigate(&mut self, id: PaneId, location: Location, cx: &mut Context<Self>) {
        self.remember_pick(id);
        if let Some(pane) = self.layout.pane_mut(id) {
            let active = pane.active;
            pane.tabs[active].go(location);
        }
        self.after_location_change(id, cx);
    }

    fn after_location_change(&mut self, id: PaneId, cx: &mut Context<Self>) {
        if let Some(loc) = self.pane_location(id)
            && loc.scheme() == "local"
        {
            let path = loc.path().to_string();
            self.recent.retain(|r| *r != path);
            self.recent.insert(0, path);
            self.recent.truncate(topa_platform::settings::RECENT_KEPT);
        }
        self.notice = None;
        self.path_edit = None;
        self.clear_filter(id);
        self.load(id, cx);
        self.persist();
        cx.notify();
    }

    fn go_back(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.remember_pick(id);
        let moved = self.layout.pane_mut(id).is_some_and(|p| {
            let active = p.active;
            p.tabs[active].go_back()
        });
        if moved {
            if let Some(name) = self.pane_location(id).and_then(|l| self.last_pick.get(l.as_str()).cloned()) {
                self.pending_select.insert(id, name);
            }
            self.after_location_change(id, cx);
        }
    }

    fn go_forward(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.remember_pick(id);
        let moved = self.layout.pane_mut(id).is_some_and(|p| {
            let active = p.active;
            p.tabs[active].go_forward()
        });
        if moved {
            if let Some(name) = self.pane_location(id).and_then(|l| self.last_pick.get(l.as_str()).cloned()) {
                self.pending_select.insert(id, name);
            }
            self.after_location_change(id, cx);
        }
    }

    /// 같은 위치를 다시 읽는다. 선택과 스크롤은 그대로 둔다.
    fn refresh(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.notice = None;
        self.reload_volumes();
        self.load_with(id, true, cx);
        cx.notify();
    }

    /// 열 머리를 눌렀을 때: 같은 열이면 방향을 뒤집고, 다른 열이면 오름차순으로 시작한다.
    /// 다시 읽지 않고 가진 목록만 다시 정렬하며, 선택한 항목은 이름으로 따라간다.
    fn set_sort(&mut self, id: PaneId, key: SortKey, cx: &mut Context<Self>) {
        let ascending = match self.sort.get(&id) {
            Some(&(k, asc)) if k == key => !asc,
            _ => true,
        };
        self.sort.insert(id, (key, ascending));
        if let Some(PaneData::Ready(list)) = self.data.get(&id) {
            let chosen: Vec<String> = self
                .selected
                .get(&id)
                .map(|s| s.items.iter().filter_map(|&i| list.get(i).map(|e| e.name.clone())).collect())
                .unwrap_or_default();
            let cursor_name = self.selected.get(&id).and_then(|s| list.get(s.cursor)).map(|e| e.name.clone());
            let mut sorted = (**list).clone();
            listing::sort_entries(&mut sorted, key, ascending);
            let index_of = |name: &str| sorted.iter().position(|e| e.name == name);
            if let Some(sel) = self.selected.get_mut(&id) {
                sel.items = chosen.iter().filter_map(|n| index_of(n)).collect();
                if let Some(c) = cursor_name.as_deref().and_then(index_of) {
                    sel.cursor = c;
                    sel.anchor = c;
                }
            }
            self.data.insert(id, PaneData::Ready(Arc::new(sorted)));
        }
        if let Some(full) = self.unfiltered.get_mut(&id) {
            let mut all = (**full).clone();
            listing::sort_entries(&mut all, key, ascending);
            *full = Arc::new(all);
        }
        cx.notify();
    }

    /// 경로 칸을 직접 고칠 수 있게 연다. 내용은 통째로 선택된 상태로 시작한다.
    fn start_path_edit(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(loc) = self.pane_location(id) else { return };
        let text = if loc.scheme() == "local" { loc.path().to_string() } else { loc.remote_path().to_string() };
        self.layout.set_focus(id);
        self.path_edit = Some(PathEdit::new(id, Edit::new(&text, true)));
        cx.notify();
    }

    /// 경로 입력 칸의 자동 완성 후보를 다시 계산한다(로컬만).
    fn refresh_suggestions(&mut self) {
        let home = self.home.clone();
        let Some(p) = self.path_edit.as_mut() else { return };
        p.recent = false;
        p.sel = None;
        let local = self.layout.pane(p.pane).is_some_and(|pane| pane.active_tab().location.scheme() == "local");
        p.sugg = if local && !p.ed.text.trim().is_empty() && !p.ed.has_selection() { path_suggestions(&p.ed.text, &home) } else { Vec::new() };
    }

    /// F4·Alt+↓: 최근에 방문한 폴더를 후보로 펼친다.
    fn show_recent_paths(&mut self) {
        let recent = self.recent.clone();
        if let Some(p) = self.path_edit.as_mut() {
            p.recent = true;
            p.sel = None;
            p.sugg = recent;
        }
    }

    /// 입력한 경로로 이동한다. 로컬은 폴더가 있어야 하고, 원격은 같은 서버의 경로로 본다.
    fn commit_path_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.path_edit.take() else { return };
        let text = edit.ed.text.trim().to_string();
        let Some(current) = self.pane_location(edit.pane) else { return };
        if text.is_empty() {
            cx.notify();
            return;
        }
        let target = if current.scheme() == "local" {
            let expanded = expand_input(&text, &self.home);
            if !Path::new(&expanded).is_dir() {
                self.path_edit = Some(PathEdit::new(edit.pane, Edit::new(&text, false)));
                self.notice = Some(crate::trf!("'{text}' 폴더를 찾을 수 없습니다", text = text));
                cx.notify();
                return;
            }
            Location::local(&expanded)
        } else {
            let path = if text.starts_with('/') { text } else { format!("/{text}") };
            Location::new(format!("{}://{}{}", current.scheme(), current.authority(), path))
        };
        self.navigate(edit.pane, target, cx);
    }

    fn on_path_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "f4" | "down" if event.keystroke.key == "f4" || m.alt => {
                cx.stop_propagation();
                self.show_recent_paths();
            }
            key @ ("up" | "down") if self.path_edit.as_ref().is_some_and(|p| !p.sugg.is_empty()) => {
                cx.stop_propagation();
                if let Some(p) = self.path_edit.as_mut() {
                    let n = p.sugg.len();
                    p.sel = Some(match (p.sel, key) {
                        (None, "down") => 0,
                        (None, _) => n - 1,
                        (Some(i), "down") => (i + 1) % n,
                        (Some(i), _) => (i + n - 1) % n,
                    });
                }
            }
            "tab" if self.path_edit.as_ref().is_some_and(|p| !p.sugg.is_empty()) => {
                cx.stop_propagation();
                if let Some(p) = self.path_edit.as_mut() {
                    let pick = p.sel.unwrap_or(0).min(p.sugg.len() - 1);
                    let text = p.sugg[pick].clone();
                    p.ed = Edit::new(&text, false);
                }
                self.refresh_suggestions();
            }
            "enter" => {
                cx.stop_propagation();
                // 고른 후보가 있으면 그 경로로 간다.
                if let Some(p) = self.path_edit.as_mut()
                    && let Some(i) = p.sel
                    && let Some(text) = p.sugg.get(i).cloned()
                {
                    p.ed = Edit::new(&text, false);
                }
                return self.commit_path_edit(cx);
            }
            "escape" => {
                cx.stop_propagation();
                self.path_edit = None;
            }
            _ => {
                let Some(p) = self.path_edit.as_mut() else { return };
                let before = p.ed.text.clone();
                if !handle_edit_key(&mut p.ed, event, false, cx) {
                    return;
                }
                let changed = p.ed.text != before;
                cx.stop_propagation();
                if changed {
                    self.refresh_suggestions();
                }
            }
        }
        cx.notify();
    }

    /// 패널에서 선택한 항목들(목록 순서).
    fn selected_entries(&self, pane: PaneId) -> Vec<Entry> {
        match (self.data.get(&pane), self.selected.get(&pane)) {
            (Some(PaneData::Ready(list)), Some(sel)) => {
                sel.items.iter().filter_map(|&i| list.get(i).cloned()).collect()
            }
            _ => Vec::new(),
        }
    }

    /// 키보드로 선택을 옮긴다. `extend` 이면 Shift 처럼 기준 행부터 범위로 선택한다.
    fn move_cursor(&mut self, to: impl FnOnce(Option<usize>, usize) -> usize, extend: bool, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let Some(PaneData::Ready(list)) = self.data.get(&pane) else { return };
        if list.is_empty() {
            return;
        }
        let last = list.len() - 1;
        let sel = self.selected.entry(pane).or_default();
        let had = !sel.items.is_empty();
        let cursor = to(had.then_some(sel.cursor), last).min(last);
        sel.cursor = cursor;
        sel.ring = false;
        if extend && had {
            let (lo, hi) = (sel.anchor.min(cursor), sel.anchor.max(cursor));
            sel.items = (lo..=hi).collect();
        } else {
            sel.anchor = cursor;
            sel.items = BTreeSet::from([cursor]);
        }
        if let Some(h) = self.scrolls.get(&pane) {
            h.scroll_to_item(cursor, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// 목록 확대 배율을 바꾼다. `by` 가 0 이면 기본으로 되돌린다.
    fn zoom_list(&mut self, by: f32, cx: &mut Context<Self>) {
        let (lo, hi) = topa_platform::settings::ZOOM_RANGE;
        let next = if by == 0.0 { 1.0 } else { ((self.zoom + by) * 20.0).round() / 20.0 };
        self.zoom = next.clamp(lo, hi);
        self.persist();
        cx.notify();
    }

    /// Ctrl+방향키: 선택은 그대로 두고 커서만 옮긴다.
    fn move_ring(&mut self, to: impl FnOnce(usize, usize) -> usize, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let Some(PaneData::Ready(list)) = self.data.get(&pane) else { return };
        if list.is_empty() {
            return;
        }
        let last = list.len() - 1;
        let sel = self.selected.entry(pane).or_default();
        sel.cursor = to(sel.cursor.min(last), last).min(last);
        sel.ring = true;
        if let Some(h) = self.scrolls.get(&pane) {
            h.scroll_to_item(sel.cursor, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// Ctrl+Space: 커서 행을 선택에 넣거나 뺀다.
    fn toggle_cursor_row(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let Some(PaneData::Ready(list)) = self.data.get(&pane) else { return };
        if list.is_empty() {
            return;
        }
        let last = list.len() - 1;
        let sel = self.selected.entry(pane).or_default();
        let at = sel.cursor.min(last);
        if !sel.items.remove(&at) {
            sel.items.insert(at);
        }
        sel.cursor = at;
        sel.anchor = at;
        sel.ring = true;
        cx.notify();
    }

    /// 선택 반전.
    fn invert_selection(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        if let Some(PaneData::Ready(list)) = self.data.get(&pane) {
            let sel = self.selected.entry(pane).or_default();
            let items: BTreeSet<usize> = (0..list.len()).filter(|i| !sel.items.contains(i)).collect();
            sel.cursor = items.iter().next().copied().unwrap_or(0);
            sel.anchor = sel.cursor;
            sel.items = items;
            sel.ring = false;
            cx.notify();
        }
    }

    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        if let Some(sel) = self.selected.get_mut(&pane) {
            sel.items.clear();
            sel.ring = false;
            cx.notify();
        }
    }

    /// Tab / Shift+Tab: 다음·이전 패널로 포커스를 옮긴다.
    fn cycle_focus(&mut self, backward: bool, cx: &mut Context<Self>) {
        let ids = self.layout.pane_ids();
        let Some(at) = ids.iter().position(|&p| p == self.layout.focus()) else { return };
        let next = if backward { (at + ids.len() - 1) % ids.len() } else { (at + 1) % ids.len() };
        self.layout.set_focus(ids[next]);
        cx.notify();
    }

    /// Enter: 커서가 가리키는 폴더로 들어간다.
    fn open_cursor(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let entries = self.selected_entries(pane);
        if let ([entry], Some(loc)) = (entries.as_slice(), self.pane_location(pane)) {
            self.open_entry(pane, &loc, entry, cx);
        }
    }

    /// 폴더면 들어가고, 로컬 파일이면 OS 기본 앱으로 연다.
    fn open_entry(&mut self, pane: PaneId, dir: &Location, entry: &Entry, cx: &mut Context<Self>) {
        let target = dir.join(&entry.name);
        if entry.kind == EntryKind::Dir {
            self.navigate(pane, target, cx);
        } else if target.scheme() == "local" {
            let path = PathBuf::from(target.path());
            self.notice = Some(match topa_platform::open_with_default(&path) {
                Ok(()) => crate::trf!("열기: {name}", name = entry.name),
                Err(err) => crate::trf!("열기 실패: {err}", err = err),
            });
            cx.notify();
        } else {
            self.notice = Some(tr("원격 파일은 먼저 로컬로 복사한 뒤 열 수 있습니다").into());
            cx.notify();
        }
    }

    /// 폴더를 새 탭에서 연다. 폴더가 아니면 아무것도 하지 않는다.
    fn open_in_new_tab(&mut self, pane: PaneId, dir: &Location, entry: &Entry, cx: &mut Context<Self>) {
        if entry.kind != EntryKind::Dir {
            return;
        }
        let target = dir.join(&entry.name);
        if let Some(p) = self.layout.pane_mut(pane) {
            p.add_tab(target);
        }
        self.tab_changed(pane, cx);
    }

    /// F7: 새 폴더 이름을 묻는다.
    fn ask_new_folder(&mut self, cx: &mut Context<Self>) {
        if self.transfer.is_some() {
            return;
        }
        let pane = self.layout.focus();
        self.renaming = Some(Renaming { create: true, file: false, batch: Vec::new(), pane, old: String::new(), ed: Edit::new(tr("새 폴더"), true) });
        cx.notify();
    }

    /// 클릭한 자리에 우클릭 메뉴를 연다. 화면 가장자리에서 잘리지 않게 안쪽으로 당긴다.
    fn open_menu(&mut self, pos: Point<Pixels>, window: &Window, kind: MenuKind, cx: &mut Context<Self>) {
        topa_platform::crash::crumb("우클릭 시작");
        self.open_menu_kind(pos, window, kind);
        self.open_shell_menu(cx);
    }

    fn open_menu_kind(&mut self, pos: Point<Pixels>, window: &Window, kind: MenuKind) {
        let size = window.viewport_size();
        let x: f32 = pos.x.into();
        let y: f32 = pos.y.into();
        let (w, h): (f32, f32) = (size.width.into(), size.height.into());
        self.menu_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        self.menu = Some(ContextMenu {
            // 세로는 메뉴 내용 높이를 아는 그리는 쪽에서 맞춘다.
            // 창 밖으로 띄울 때는 클릭 자리를 그대로 두고(화면 기준으로 배치), 창 안에 그릴 때는 배치 쪽에서 안쪽으로 당긴다.
            pos: if self.menu_outside && !self.popup_failed {
                gpui::point(px(x.max(0.0)), px(y.max(0.0)))
            } else {
                gpui::point(px(x.min(w - menu_width(kind) - 8.0).max(0.0)), px(y.min(h - 8.0).max(0.0)))
            },
            kind,
            hover: None,
        });
    }

    /// 우클릭 메뉴를 닫는다. 읽어 둔 셸 메뉴가 있으면 호스트 프로세스도 함께 정리된다.
    fn close_menu(&mut self) {
        topa_platform::crash::menu_open_done();
        self.menu = None;
        self.shell = None;
        // 아직 오지 않은 읽기 결과는 버려지게 한다.
        self.shell_gen += 1;
        // 쓰고 난 호스트가 돌아오면 같은 대상을 다시 미리 읽을 수 있게 한다.
        self.pf_done = false;
    }

    /// "추가 옵션 보기": 선택한 항목(없으면 폴더의 빈 곳)의 탐색기 메뉴를 백그라운드에서 읽어 온다.
    fn open_shell_menu(&mut self, cx: &mut Context<Self>) {
        if !topa_platform::shell_menu::supported() {
            return;
        }
        if !topa_platform::shell_menu::items_enabled() {
            // 꺼져 있으면 호스트를 띄우지 않고 안내 한 줄만 보인다.
            self.shell = Some(ShellState { error: Some(tr("탐색기 항목이 꺼져 있습니다. 설정에서 켤 수 있습니다").to_string()), ..Default::default() });
            self.shell_gen += 1;
            return;
        }
        let pane = self.layout.focus();
        let Some(dir) = self.pane_location(pane) else { return };
        if dir.scheme() != "local" {
            return;
        }
        let paths: Vec<PathBuf> =
            self.selected_entries(pane).iter().map(|e| PathBuf::from(dir.join(&e.name).path())).collect();
        let dir = dir.path().to_string();
        // 이 종류를 우클릭했다고 기억해, 다음 실행의 웜업 대상으로 쓴다.
        // 폴더인지는 목록 정보로 안다(디스크나 네트워크 경로를 화면 스레드에서 건드리지 않는다).
        let first_is_dir = self.selected_entries(pane).first().map(|e| e.kind == EntryKind::Dir);
        let kind = topa_platform::shell_cache::kind_of_with(&paths, first_is_dir);
        topa_platform::crash::crumb("종류 결정");
        {
            let kind = kind.clone();
            std::thread::spawn(move || topa_platform::shell_cache::record_kind(&kind));
        }
        // 미리 읽어 둔 메뉴가 있으면 처음부터 완성된 모습으로 연다.
        if self.shell_prefetch
            && let Some(mut menu) = topa_platform::shell_menu::ShellMenu::take_prefetched(&dir, &paths)
        {
            menu.items = topa_platform::shell_menu::prune(&menu.items, SHELL_HIDE_VERBS);
            self.shell = Some(ShellState { handle: Some(menu.handle()), menu: Some(menu), ..Default::default() });
            self.shell_gen += 1;
            std::thread::spawn(|| topa_platform::append_log("shell.log", "우클릭 → 탐색기 항목 도착: 0ms(미리 읽음)"));
            cx.notify();
            return;
        }
        // 우클릭 메뉴는 바로 보여 주고, 탐색기 항목은 읽는 대로 아래에 이어 붙인다.
        // 같은 종류를 지난번에 읽어 둔 게 있으면, 실제 항목이 올 때까지 그것을 먼저 보인다.
        let mut state = ShellState::default();
        if self.shell_recall
            && let Some(items) = topa_platform::shell_cache::load_menu(&kind)
        {
            let items = topa_platform::shell_menu::prune(&items, SHELL_HIDE_VERBS);
            if !items.is_empty() {
                topa_platform::crash::crumb("지난 항목 있음");
                state.stale = Some(items);
            }
        }
        self.shell = Some(state);
        self.shell_gen += 1;
        topa_platform::crash::crumb("비동기 읽기 시작");
        // 실제로 호스트에서 읽을 때만 "우클릭 도중" 표지를 남긴다.
        topa_platform::crash::menu_open_begin();
        let generation = self.shell_gen;
        let started = std::time::Instant::now();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { topa_platform::shell_menu::ShellMenu::open(&dir, &paths) })
                .await;
            let took = started.elapsed().as_millis();
            std::thread::spawn(move || topa_platform::append_log("shell.log", &format!("우클릭 → 탐색기 항목 도착: {took}ms")));
            this.update(cx, |this, cx| {
                // 기다리는 사이 메뉴가 닫혔거나 다시 열렸으면 결과(와 호스트)를 버린다.
                if this.shell_gen != generation {
                    return;
                }
                topa_platform::crash::crumb("실제 항목 도착");
                let mut follow: (Option<u32>, Option<usize>) = (None, None);
                if let Some(state) = this.shell.as_mut() {
                    match result {
                        Ok(mut menu) => {
                            // 우리 메뉴와 겹치는 항목은 뺀다.
                            menu.items = topa_platform::shell_menu::prune(&menu.items, SHELL_HIDE_VERBS);
                            state.handle = Some(menu.handle());
                            // 지난번 항목을 먼저 보였다면 실제 항목으로 바꾸고, 그 사이 누르거나 연 줄은 같은 이름으로 이어 간다.
                            let pick = state.pending_pick.take();
                            let drill = state.stale_drill.take();
                            if state.stale.take().is_some() {
                                state.trail.clear();
                                state.loading = None;
                            }
                            follow.0 = pick.and_then(|l| {
                                menu.items.iter().find(|i| !i.separator && !i.submenu && !i.disabled && i.label == l).map(|i| i.id)
                            });
                            follow.1 = drill.and_then(|l| menu.items.iter().position(|i| i.submenu && !i.disabled && i.label == l));
                            state.menu = Some(menu);
                        }
                        Err(e) if state.stale.is_some() => {
                            // 읽지 못해도 지난번 항목은 남기고 안내만 붙인다.
                            let note = format!("탐색기 항목 읽기 실패(지난번 항목 유지): {e}");
                            std::thread::spawn(move || topa_platform::append_log("shell.log", &note));
                            state.pending_pick = None;
                            state.stale_drill = None;
                            state.loading = None;
                            state.stale_note = Some(tr("읽지 못했습니다. 다시 우클릭해 보세요.").into());
                        }
                        Err(e) => state.error = Some(e),
                    }
                    cx.notify();
                }
                topa_platform::crash::crumb("도착 처리 끝");
                // 읽기가 끝나(성공·실패 모두) 메뉴가 안정됐다: 우클릭 도중 죽지 않았다는 표지를 지운다.
                topa_platform::crash::menu_open_done();
                if let Some(id) = follow.0 {
                    this.invoke_shell_item(id, cx);
                } else if let Some(n) = follow.1 {
                    this.drill_shell(n, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// 셸 메뉴의 항목을 실행하고 메뉴를 닫는다. 폴더 내용이 바뀌었을 수 있어 잠시 뒤 다시 읽는다.
    fn invoke_shell_item(&mut self, id: u32, cx: &mut Context<Self>) {
        let menu = self.shell.take().and_then(|s| s.menu);
        self.close_menu();
        if let Some(menu) = menu {
            // 호스트가 확장 호출에 막혀 파이프를 안 읽어도 화면이 멈추지 않게 별도 스레드에서 보낸다.
            std::thread::spawn(move || menu.invoke(id));
            let pane = self.layout.focus();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                this.update(cx, |this, cx| this.load_with(pane, true, cx)).ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// 즐겨찾기에 넣거나 뺄 폴더: 폴더 하나를 선택했으면 그 폴더, 선택이 없으면 보고 있는 폴더.
    fn favorite_target(&self) -> Option<PathBuf> {
        let pane = self.layout.focus();
        let dir = self.pane_location(pane)?;
        if dir.scheme() != "local" {
            return None;
        }
        match self.selected_entries(pane).as_slice() {
            [] => Some(PathBuf::from(dir.path())),
            [e] if e.kind == EntryKind::Dir => Some(PathBuf::from(dir.join(&e.name).path())),
            _ => None,
        }
    }

    fn save_favorites(&self) {
        if let Err(err) = topa_platform::favorites::save(&self.dirs) {
            eprintln!("즐겨찾기를 저장하지 못했습니다: {err}");
        }
    }

    /// 연결된 볼륨 목록을 다시 읽는다(새로 고침 때).
    fn reload_volumes(&mut self) {
        self.volumes = topa_platform::volumes::list();
        for v in &self.volumes {
            let key = v.path.to_string_lossy().into_owned();
            if !self.icons.contains_key(&key)
                && let Some(png) = topa_platform::icons::file_icon_png(&v.path)
            {
                self.icons.insert(key, Arc::new(Image::from_bytes(ImageFormat::Png, png)));
            }
        }
    }

    fn toggle_favorite(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.favorite_target() else { return };
        if let Some(i) = self.dirs.iter().position(|d| *d == path) {
            self.remove_favorite(i, cx);
            return;
        }
        if let Some(png) = topa_platform::icons::file_icon_png(&path) {
            self.icons.insert(path.to_string_lossy().into_owned(), Arc::new(Image::from_bytes(ImageFormat::Png, png)));
        }
        self.dirs.push(path);
        self.save_favorites();
        cx.notify();
    }

    fn remove_favorite(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.dirs.len() {
            self.dirs.remove(i);
            self.save_favorites();
            cx.notify();
        }
    }

    /// 끌어다 놓아서 `from` 번 즐겨찾기를 `to` 자리로 옮긴다.
    fn move_favorite_to(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from < self.dirs.len() && to < self.dirs.len() && from != to {
            let d = self.dirs.remove(from);
            self.dirs.insert(to, d);
            self.save_favorites();
            cx.notify();
        }
    }

    fn move_favorite(&mut self, i: usize, by: i8, cx: &mut Context<Self>) {
        let j = i as isize + by as isize;
        if i < self.dirs.len() && j >= 0 && (j as usize) < self.dirs.len() {
            self.dirs.swap(i, j as usize);
            self.save_favorites();
            cx.notify();
        }
    }

    /// 패널의 열 표시 설정. 따로 정하지 않았으면 기본값.
    fn cols(&self, pane: PaneId) -> ShowCols {
        self.show_cols.get(&pane).copied().unwrap_or(self.default_cols)
    }

    fn hidden_columns_of(c: ShowCols) -> Vec<String> {
        [("modified", c.modified), ("kind", c.kind), ("size", c.size)]
            .into_iter()
            .filter(|(_, on)| !on)
            .map(|(k, _)| k.to_string())
            .collect()
    }

    fn toggle_column(&mut self, pane: PaneId, col: Column, cx: &mut Context<Self>) {
        let mut c = self.cols(pane);
        c.toggle(col);
        self.show_cols.insert(pane, c);
        self.close_menu();
        self.persist();
        cx.notify();
    }

    /// 마우스가 메뉴의 `pos` 번째 줄에 들어오거나 나갔을 때의 강조.
    fn set_menu_hover(&mut self, pos: usize, on: bool, cx: &mut Context<Self>) {
        if let Some(m) = self.menu.as_mut() {
            let next = if on { Some(pos) } else if m.hover == Some(pos) { None } else { m.hover };
            if next != m.hover {
                m.hover = next;
                cx.notify();
            }
        }
    }

    /// 마우스가 `level` 단계의 `n` 번째 탐색기 줄에 올라왔다. 더 안쪽 하위 메뉴가 없으면 바로, 있으면
    /// 잠시 뒤(그 사이 깊은 상자로 들어가면 취소) 그 안쪽을 닫고, 하위 메뉴 줄이면 그 옆에 펼친다.
    /// 이미 그 줄에서 펼쳐진 하위 메뉴는 그대로 둔다.
    fn shell_row_hover(&mut self, level: usize, n: usize, has_sub: bool, base: usize, cx: &mut Context<Self>) {
        let Some(s) = self.shell.as_mut() else { return };
        let plan = hover_plan(&s.trail, level, n, has_sub);
        // 더 깊은 단계 상자에 들어왔으면(또는 펼쳐 둔 줄로 돌아왔으면) 미뤄 둔 닫기는 취소한다.
        if s.pending.is_some_and(|(pl, _, _)| level > pl || (level == pl && plan == HoverPlan::Keep)) {
            s.pending = None;
        }
        match plan {
            HoverPlan::Keep => {
                if let Some(m) = self.menu.as_mut() {
                    m.hover = None;
                }
            }
            HoverPlan::Now => {
                s.trail.truncate(level);
                s.pending = None;
                if let Some(m) = self.menu.as_mut() {
                    m.hover = Some(base + n);
                }
                if has_sub {
                    self.drill_shell_after_hover(base + n, n, cx);
                }
            }
            HoverPlan::Later => {
                self.shell_close_later(level, n, base, cx);
            }
        }
        cx.notify();
    }

    /// 줄에서 마우스가 나갔다. 가장 깊은 단계의 줄일 때만 강조를 거둔다(단계마다 번호가 겹쳐, 얕은 단계의
    /// "나감"이 방금 깊은 단계 줄에 준 강조를 지우지 않게 한다). 이 줄 때문에 미뤄 둔 닫기도 취소한다.
    fn shell_row_leave(&mut self, level: usize, n: usize, base: usize, cx: &mut Context<Self>) {
        let deepest = self.shell.as_ref().map_or(0, |s| s.trail.len());
        if let Some(s) = self.shell.as_mut()
            && s.pending.is_some_and(|(pl, pn, _)| pl == level && pn == n)
        {
            s.pending = None;
        }
        if level == deepest {
            self.set_menu_hover(base + n, false, cx);
        }
    }

    /// 마우스가 우클릭 메뉴 자체의 줄에 올라왔다: 열려 있는 탐색기 하위 메뉴가 있으면 잠시 뒤 모두 닫는다.
    fn shell_own_row_hover(&mut self, cx: &mut Context<Self>) {
        if self.shell.as_ref().is_some_and(|s| !s.trail.is_empty()) {
            self.shell_close_later(0, OWN_ROW, 0, cx);
        }
    }

    /// 우클릭 메뉴 자체의 줄에서 마우스가 나갔다: 그 줄 때문에 미뤄 둔 닫기를 취소한다.
    fn shell_own_row_leave(&mut self) {
        if let Some(s) = self.shell.as_mut()
            && s.pending.is_some_and(|(_, pn, _)| pn == OWN_ROW)
        {
            s.pending = None;
        }
    }

    /// `level` 단계의 `n` 번째 줄(`OWN_ROW` 면 우클릭 메뉴 자체의 줄)로 옮기는 일을 잠시 미룬다. 그 사이 마우스가
    /// 같은 줄에 머물러 있으면 `level` 보다 안쪽을 닫고 하위 메뉴 줄이면 그 옆에 펼친다.
    fn shell_close_later(&mut self, level: usize, n: usize, base: usize, cx: &mut Context<Self>) {
        let Some(s) = self.shell.as_mut() else { return };
        if s.pending.is_some_and(|(pl, pn, _)| pl == level && pn == n) {
            return; // 이미 기다리는 중이다.
        }
        s.ticks += 1;
        let tick = s.ticks;
        s.pending = Some((level, n, tick));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(SHELL_CLOSE_DELAY_MS)).await;
            this.update(cx, |this, cx| {
                let sub = {
                    let Some(s) = this.shell.as_mut() else { return };
                    if s.pending != Some((level, n, tick)) {
                        return;
                    }
                    s.pending = None;
                    s.trail.truncate(level);
                    n != OWN_ROW && s.level_items(level).and_then(|items| items.get(n)).is_some_and(|i| i.submenu && !i.disabled)
                };
                if sub {
                    this.drill_shell(n, cx);
                } else if n != OWN_ROW && let Some(m) = this.menu.as_mut() {
                    m.hover = Some(base + n);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 하위 메뉴 줄을 눌렀다: `level` 단계의 `n` 번째 줄의 하위 메뉴를 옆에 펼친다.
    fn shell_row_open(&mut self, level: usize, n: usize, cx: &mut Context<Self>) {
        if self.shell.as_ref().is_some_and(|s| s.trail.get(level) == Some(&n)) {
            return;
        }
        if let Some(s) = self.shell.as_mut() {
            s.trail.truncate(level);
        }
        self.drill_shell(n, cx);
    }

    /// 하위 메뉴 줄에 마우스가 잠시 머물면 그 하위 메뉴로 들어간다.
    fn drill_shell_after_hover(&mut self, pos: usize, n: usize, cx: &mut Context<Self>) {
        let depth = self.shell.as_ref().map_or(0, |s| s.trail.len());
        let delay = topa_platform::menu_show_delay_ms();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(delay)).await;
            this.update(cx, |this, cx| {
                let same = this.menu.as_ref().is_some_and(|m| m.hover == Some(pos))
                    && this.shell.as_ref().is_some_and(|s| s.trail.len() == depth);
                if same {
                    this.drill_shell(n, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// 셸 항목 줄을 눌렀다(하위 메뉴가 없는 줄). 실제 메뉴가 왔으면 바로 실행하고,
    /// 지난번 항목을 보이는 중이면 이름을 기억해 두었다가 실제 항목이 오면 그 줄을 실행한다.
    fn shell_pick(&mut self, level: usize, n: usize, id: u32, cx: &mut Context<Self>) {
        let waiting = self.shell.as_ref().is_some_and(|s| s.menu.is_none() && s.stale.is_some());
        if !waiting {
            self.invoke_shell_item(id, cx);
            return;
        }
        if level != 0 {
            return;
        }
        if let Some(s) = self.shell.as_mut()
            && s.stale_note.is_none()
        {
            s.pending_pick = s.level_items(0).and_then(|items| items.get(n)).map(|i| i.label.clone());
        }
        cx.notify();
    }

    /// 탐색기 하위 메뉴로 들어간다(`n` 은 지금 보이는 항목들 안의 번호).
    fn drill_shell(&mut self, n: usize, cx: &mut Context<Self>) {
        let mut expand = None;
        if let Some(s) = self.shell.as_mut() {
            s.trail.push(n);
            // 아직 펼치지 않은 하위 메뉴면 호스트에 내용을 묻는다.
            let path = s.trail.clone();
            if let (Some(handle), Some(item)) = (s.handle.clone(), s.item_at_mut(&path))
                && item.submenu
                && item.children.is_empty()
            {
                expand = Some((handle, item.id, path));
            }
            if let Some((_, _, path)) = &expand {
                s.loading = Some(path.clone());
            }
            // 지난번 항목의 하위 메뉴: 실제 메뉴가 올 때까지 "불러오는 중"으로 두고, 왔을 때 같은 줄을 다시 연다.
            if expand.is_none() && s.menu.is_none() && s.stale.is_some() && s.stale_note.is_none() {
                let path = s.trail.clone();
                let top_label = path.first().and_then(|&i| s.level_items(0).and_then(|items| items.get(i))).map(|i| i.label.clone());
                if s.item_at_mut(&path).is_some_and(|i| i.submenu && i.children.is_empty()) {
                    s.loading = Some(path.clone());
                    if path.len() == 1 {
                        s.stale_drill = top_label;
                    }
                }
            }
        }
        if let Some((handle, token, path)) = expand {
            let generation = self.shell_gen;
            cx.spawn(async move |this, cx| {
                let result = cx.background_executor().spawn(async move { handle.expand(token) }).await;
                this.update(cx, |this, cx| {
                    if this.shell_gen != generation {
                        return;
                    }
                    if let Some(s) = this.shell.as_mut() {
                        if s.loading.as_ref() == Some(&path) {
                            s.loading = None;
                        }
                        match result {
                            Ok(children) => {
                                let children = topa_platform::shell_menu::prune(&children, SHELL_HIDE_VERBS);
                                if let Some(item) = s.item_at_mut(&path) {
                                    item.children = children;
                                    // 비어 있으면 다시 묻지 않게 하위 메뉴 표시를 거둔다.
                                    item.submenu = !item.children.is_empty();
                                }
                            }
                            Err(e) => {
                                // 하위 메뉴만 못 펼쳤다: 전체 항목을 오류 문구로 덮지 않고 그 단계에서 물러난다.
                                topa_platform::append_log("shell.log", &format!("하위 메뉴 펼치기 실패: {e}"));
                                if s.trail.starts_with(&path) {
                                    s.trail.truncate(path.len().saturating_sub(1));
                                }
                                // 같은 실패가 호버할 때마다 되풀이되지 않게 하위 메뉴 표시를 거둔다.
                                if let Some(item) = s.item_at_mut(&path) {
                                    item.submenu = false;
                                }
                            }
                        }
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        if let Some(m) = self.menu.as_mut() {
            m.hover = None;
        }
        cx.notify();
    }

    /// 탐색기 하위 메뉴에서 한 단계 나온다.
    fn shell_back(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = self.shell.as_mut() {
            s.trail.pop();
        }
        if let Some(m) = self.menu.as_mut() {
            m.hover = None;
        }
        cx.notify();
    }

    /// 키보드로 고를 수 있는 줄들. 그려지는 순서(항목 줄, 이어서 탐색기 항목)와 번호가 같고, 구분선·흐린 줄은 `None`.
    fn menu_nav(&self, kind: MenuKind) -> Vec<Option<NavItem>> {
        let drilled = self.shell.as_ref().is_some_and(|s| !s.trail.is_empty());
        let mut nav = Vec::new();
        if !drilled {
            nav.extend(self.menu_rows(kind).into_iter().map(|r| r.and_then(|(_, _, ok, a, _)| ok.then_some(NavItem::Row(a)))));
        }
        if let Some(items) = self.shell.as_ref().and_then(|s| s.current()) {
            nav.extend(items.iter().map(|i| {
                (!i.separator && !i.disabled).then_some(NavItem::Shell { id: i.id, has_sub: i.submenu })
            }));
        }
        nav
    }

    /// 우클릭 메뉴가 열려 있는 동안의 키: ↑↓ 이동, Enter 실행, → 하위 메뉴, ← 뒤로, Esc 닫기.
    fn on_menu_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, hover)) = self.menu.as_ref().map(|m| (m.kind, m.hover)) else { return };
        let drilled = self.shell.as_ref().is_some_and(|s| !s.trail.is_empty());
        let nav = self.menu_nav(kind);
        let shell_base = if drilled { 0 } else { self.menu_rows(kind).len() };
        let set = |this: &mut Self, h: Option<usize>| {
            if let Some(m) = this.menu.as_mut() {
                m.hover = h;
            }
        };
        match event.keystroke.key.as_str() {
            "escape" => self.close_menu(),
            "down" => set(self, menu_step(&nav, hover, true)),
            "up" => set(self, menu_step(&nav, hover, false)),
            "home" => set(self, menu_step(&nav, None, true)),
            "end" => set(self, menu_step(&nav, None, false)),
            "left" if drilled => self.shell_back(cx),
            "right" => {
                if let Some(pos) = hover
                    && let Some(Some(NavItem::Shell { has_sub: true, .. })) = nav.get(pos)
                {
                    self.drill_shell(pos - shell_base, cx);
                }
            }
            "enter" | "space" => {
                if let Some(pos) = hover {
                    match nav.get(pos).copied().flatten() {
                        Some(NavItem::Row(action)) => self.run_menu_item(action, window, cx),
                        Some(NavItem::Shell { has_sub: true, .. }) => self.drill_shell(pos - shell_base, cx),
                        Some(NavItem::Shell { id, .. }) => {
                            let level = self.shell.as_ref().map_or(0, |s| s.trail.len());
                            self.shell_pick(level, pos - shell_base, id, cx);
                        }
                        None => {}
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// 키보드(Shift+F10·메뉴 키)로 우클릭 메뉴를 연다: 선택한 항목이 있으면 항목 메뉴, 없으면 빈 곳 메뉴.
    fn open_menu_by_key(&mut self, window: &Window, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let kind = if self.selected_entries(pane).is_empty() { MenuKind::Background } else { MenuKind::Items };
        self.open_menu(self.mouse, window, kind, cx);
        // 첫 줄부터 바로 ↑↓ 로 고를 수 있게 한다.
        let first = self.menu.as_ref().map(|m| m.kind).and_then(|k| menu_step(&self.menu_nav(k), None, true));
        if let Some(m) = self.menu.as_mut() {
            m.hover = first;
        }
        cx.notify();
    }

    /// 우클릭 메뉴의 줄들(`None` 은 구분선). 그리기와 키보드 이동이 같은 목록을 쓰고, 단축키는 `commands()` 표에서 가져온다.
    fn menu_rows(&self, kind: MenuKind) -> Vec<Option<MenuRow>> {
        use MenuAction::*;
        let cmds = commands();
        let key = |a: MenuAction| cmds.iter().find(|c| c.action == a).map_or("", |c| c.keys());
        let pane = self.layout.focus();
        let entries = self.selected_entries(pane);
        let one = entries.len() == 1;
        let any = !entries.is_empty();
        let open_dir_ok = one && entries.first().is_some_and(|e| e.kind == EntryKind::Dir);
        let other_ok = self.layout.copy_target().is_some();
        let local = self.pane_location(pane).is_some_and(|l| l.scheme() == "local");
        let mut rows: Vec<Option<MenuRow>> = Vec::new();
        match kind {
            MenuKind::Favorite(i) => {
                let last = self.dirs.len().saturating_sub(1);
                rows.push(Some((tr("새 탭에서 열기"), "", true, FavOpenTab(i), None)));
                rows.push(Some((tr("반대편 패널에서 열기"), "", other_ok, FavOpenOther(i), None)));
                rows.push(Some((tr("경로 복사"), "", true, FavCopyPath(i), None)));
                rows.push(None);
                rows.push(Some((tr("위로 이동"), "", i > 0, MoveFavorite(i, -1), None)));
                rows.push(Some((tr("아래로 이동"), "", i < last, MoveFavorite(i, 1), None)));
                rows.push(None);
                rows.push(Some((tr("즐겨찾기에서 제거"), "", true, RemoveFavorite(i), None)));
            }
            MenuKind::Volume(i) => {
                rows.push(Some((tr("새 탭에서 열기"), "", true, VolOpenTab(i), None)));
                rows.push(Some((tr("반대편 패널에서 열기"), "", other_ok, VolOpenOther(i), None)));
                rows.push(Some((tr("경로 복사"), "", true, VolCopyPath(i), None)));
            }
            MenuKind::Saved(i) => {
                rows.push(Some((tr("연결"), "", true, SavedConnect(i), None)));
                rows.push(None);
                rows.push(Some((tr("목록에서 제거…"), "", true, SavedRemove(i), None)));
            }
            MenuKind::Tab(pid, ti) => {
                let count = self.layout.pane(pid).map_or(0, |p| p.tabs.len());
                rows.push(Some((tr("탭 복제"), "", true, TabDuplicate(pid, ti), None)));
                rows.push(Some((tr("반대편 패널로 보내기"), "", count > 1 && self.other_pane(pid).is_some(), TabSend(pid, ti), None)));
                rows.push(None);
                rows.push(Some((tr("다른 탭 닫기"), "", count > 1, TabCloseOthers(pid, ti), None)));
                rows.push(Some((tr("오른쪽 탭 닫기"), "", ti + 1 < count, TabCloseRight(pid, ti), None)));
                rows.push(None);
                rows.push(Some((tr("경로 복사"), "", true, TabCopyPath(pid, ti), None)));
            }
            MenuKind::Path => rows.push(Some((tr("경로 복사"), "", true, CopyBarPath, None))),
            MenuKind::Columns(pid) => {
                let c = self.cols(pid);
                // 이름 열은 항상 보여야 하므로 눌러도 바뀌지 않는 체크 항목으로 둔다.
                rows.push(Some((tr("이름"), "", false, SelectAll, Some(true))));
                rows.push(Some((tr("수정한 날짜"), "", true, ToggleColumn(pid, Column::Modified), Some(c.modified))));
                rows.push(Some((tr("유형"), "", true, ToggleColumn(pid, Column::Kind), Some(c.kind))));
                rows.push(Some((tr("크기"), "", true, ToggleColumn(pid, Column::Size), Some(c.size))));
            }
            MenuKind::Items => {
                rows.push(Some((tr("열기"), key(Open), one, Open, None)));
                // 폴더 하나를 골랐을 때만 새 탭·반대편 패널로 여는 줄을 보인다.
                if open_dir_ok {
                    rows.push(Some((tr("새 탭에서 열기"), key(OpenNewTab), true, OpenNewTab, None)));
                    rows.push(Some((tr("반대편 패널에서 열기"), key(OpenOther), other_ok, OpenOther, None)));
                }
                rows.push(None);
                rows.push(Some((tr("복사해 두기"), key(ClipCopy), any, ClipCopy, None)));
                rows.push(Some((tr("잘라 두기"), key(ClipCut), any, ClipCut, None)));
                rows.push(Some((tr("붙여넣기"), key(Paste), self.file_clip.is_some(), Paste, None)));
                rows.push(None);
                rows.push(Some((tr("이름 바꾸기"), key(Rename), any, Rename, None)));
                rows.push(Some((tr("복제"), key(Duplicate), any && local, Duplicate, None)));
                rows.push(None);
                rows.push(Some((tr("경로 복사"), key(CopyPath), true, CopyPath, None)));
                if let Some(target) = self.favorite_target() {
                    let already = self.dirs.contains(&target);
                    rows.push(Some((if already { tr("즐겨찾기에서 제거") } else { tr("즐겨찾기에 추가") }, "", true, ToggleFavorite, None)));
                }
                rows.push(None);
                // 로컬은 휴지통으로 가고(Shift 로 영구 삭제), 원격은 바로 지워진다.
                rows.push(Some((if local { tr("휴지통으로 이동") } else { tr("삭제") }, key(Delete), any, Delete, None)));
                rows.push(None);
                rows.push(Some((tr("속성"), key(Properties), true, Properties, None)));
            }
            MenuKind::Background => {
                rows.push(Some((tr("새 폴더"), key(NewFolder), true, NewFolder, None)));
                rows.push(Some((tr("새 파일"), key(NewFile), true, NewFile, None)));
                rows.push(Some((tr("붙여넣기"), key(Paste), self.file_clip.is_some(), Paste, None)));
                rows.push(None);
                rows.push(Some((tr("모두 선택"), key(SelectAll), true, SelectAll, None)));
                rows.push(Some((tr("선택 반전"), key(InvertSelection), true, InvertSelection, None)));
                rows.push(Some((tr("현재 폴더 경로 복사"), key(CopyPath), true, CopyPath, None)));
                rows.push(None);
                rows.push(Some((tr("새로 고침"), key(Refresh), true, Refresh, None)));
                rows.push(Some((tr("이름으로 거르기"), key(Filter), true, Filter, None)));
                rows.push(Some((
                    if self.show_hidden { tr("숨김 파일 숨기기") } else { tr("숨김 파일 보기") },
                    key(ToggleHidden),
                    true,
                    ToggleHidden,
                    None,
                )));
                if let Some(target) = self.favorite_target() {
                    let already = self.dirs.contains(&target);
                    rows.push(None);
                    rows.push(Some((if already { tr("즐겨찾기에서 제거") } else { tr("즐겨찾기에 추가") }, "", true, ToggleFavorite, None)));
                }
            }
        }
        rows
    }

    fn run_menu_action(&mut self, action: MenuAction, cx: &mut Context<Self>) {
        self.close_menu();
        match action {
            MenuAction::NewTab => self.new_tab(self.layout.focus(), cx),
            MenuAction::CloseTab => {
                let id = self.layout.focus();
                if let Some(active) = self.layout.pane(id).map(|p| p.active) {
                    self.close_tab(id, active, cx);
                }
            }
            MenuAction::ReopenTab => self.reopen_tab(cx),
            MenuAction::GoUp => self.go_up(self.layout.focus(), cx),
            MenuAction::GoBack => self.go_back(self.layout.focus(), cx),
            MenuAction::GoForward => self.go_forward(self.layout.focus(), cx),
            MenuAction::Refresh => self.refresh(self.layout.focus(), cx),
            MenuAction::SwapPanes => self.swap_panes(cx),
            MenuAction::MirrorPane => self.mirror_to_other_pane(cx),
            MenuAction::ToggleSidebar => self.toggle_sidebar(cx),
            MenuAction::EditPath => self.start_path_edit(self.layout.focus(), cx),
            MenuAction::Undo => self.undo(cx),
            MenuAction::Redo => self.redo(cx),
            MenuAction::QuickLook => self.toggle_preview(cx),
            MenuAction::ToggleTransfers => {
                self.transfer_panel = !self.transfer_panel;
                cx.notify();
            }
            MenuAction::Palette => self.open_palette(false, cx),
            MenuAction::Help => self.open_palette(true, cx),
            MenuAction::OpenSettings => self.toggle_settings(cx),
            MenuAction::Open => self.open_cursor(cx),
            MenuAction::NewFolder => self.ask_new_folder(cx),
            MenuAction::NewFile => self.ask_new_file(cx),
            MenuAction::Properties => self.ask_properties(cx),
            MenuAction::Duplicate => self.duplicate_selected(cx),
            MenuAction::Rename => self.ask_rename(cx),
            MenuAction::Delete => self.ask_delete(false, cx),
            MenuAction::SelectAll => self.select_all(cx),
            MenuAction::InvertSelection => self.invert_selection(cx),
            MenuAction::ZoomIn => self.zoom_list(0.1, cx),
            MenuAction::ZoomOut => self.zoom_list(-0.1, cx),
            MenuAction::ZoomReset => self.zoom_list(0.0, cx),
            MenuAction::ClearSelection => self.clear_selection(cx),
            MenuAction::ToggleColumn(pid, col) => self.toggle_column(pid, col, cx),
            MenuAction::ToggleFavorite => self.toggle_favorite(cx),
            MenuAction::RemoveFavorite(i) => self.remove_favorite(i, cx),
            MenuAction::MoveFavorite(i, by) => self.move_favorite(i, by, cx),
            MenuAction::OpenNewTab => self.open_selected_dir_in_new_tab(cx),
            MenuAction::OpenOther => self.open_selected_in_other_pane(cx),
            MenuAction::TabDuplicate(id, i) => self.tab_duplicate(id, i, cx),
            MenuAction::TabSend(id, i) => self.tab_send(id, i, cx),
            MenuAction::TabCloseOthers(id, i) => self.tab_close_others(id, i, cx),
            MenuAction::TabCloseRight(id, i) => self.tab_close_right(id, i, cx),
            MenuAction::TabCopyPath(id, i) => self.tab_copy_path(id, i, cx),
            MenuAction::ClipCopy => self.clip_selection(TransferOp::Copy, cx),
            MenuAction::ClipCut => self.clip_selection(TransferOp::Move, cx),
            MenuAction::Paste => self.paste(false, cx),
            MenuAction::Filter => self.open_filter(cx),
            MenuAction::ToggleHidden => self.toggle_hidden(cx),
            MenuAction::CopyPath => self.copy_paths(false, cx),
            MenuAction::CopyBarPath => self.copy_paths(true, cx),
            MenuAction::FavOpenTab(i) => self.open_sidebar_path(self.dirs.get(i).cloned(), SidebarOpen::Tab, cx),
            MenuAction::FavOpenOther(i) => self.open_sidebar_path(self.dirs.get(i).cloned(), SidebarOpen::Other, cx),
            MenuAction::FavCopyPath(i) => self.open_sidebar_path(self.dirs.get(i).cloned(), SidebarOpen::Copy, cx),
            MenuAction::VolOpenTab(i) => self.open_sidebar_path(self.volumes.get(i).map(|v| v.path.clone()), SidebarOpen::Tab, cx),
            MenuAction::VolOpenOther(i) => self.open_sidebar_path(self.volumes.get(i).map(|v| v.path.clone()), SidebarOpen::Other, cx),
            MenuAction::VolCopyPath(i) => self.open_sidebar_path(self.volumes.get(i).map(|v| v.path.clone()), SidebarOpen::Copy, cx),
            // 접속 창은 창(포커스)이 필요해 `run_menu_item` 이 따로 처리한다.
            MenuAction::SavedConnect(_) => {}
            MenuAction::SavedRemove(i) => self.confirm_saved = self.saved.get(i).cloned(),
        }
        cx.notify();
    }

    /// 사이드바 항목(즐겨찾기·기기)의 우클릭 메뉴 동작: 새 탭이나 반대편 패널에서 열거나 경로를 복사한다.
    fn open_sidebar_path(&mut self, path: Option<PathBuf>, how: SidebarOpen, cx: &mut Context<Self>) {
        let Some(path) = path else { return };
        let focus = self.layout.focus();
        let loc = Location::local(&path.to_string_lossy());
        match how {
            SidebarOpen::Tab => self.open_tab_at(focus, loc, cx),
            SidebarOpen::Other => {
                if let Some(other) = self.other_pane(focus) {
                    self.navigate(other, loc, cx);
                }
            }
            SidebarOpen::Copy => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.to_string_lossy().into_owned()));
                self.notice = Some(tr("경로를 복사했습니다").into());
            }
        }
    }

    /// 메뉴 줄을 실행한다. 접속 창처럼 창이 필요한 동작만 여기서 먼저 처리한다.
    fn run_menu_item(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        if let MenuAction::SavedConnect(i) = action {
            self.close_menu();
            if let Some(c) = self.saved.get(i).cloned() {
                self.open_saved(&c, window, cx);
            }
            cx.notify();
        } else {
            self.run_menu_action(action, cx);
        }
    }

    /// 저장된 연결을 목록과 보안 저장소에서 지운다.
    fn remove_saved(&mut self, c: &SavedConnection, cx: &mut Context<Self>) {
        secrets::delete(&secrets::account_key(&c.proto, &c.user, &c.host, c.port));
        self.saved.retain(|s| s != c);
        if let Err(err) = saved::save(&self.saved) {
            eprintln!("접속 정보를 저장하지 못했습니다: {err}");
        }
        cx.notify();
    }

    /// 경로를 클립보드에 넣는다. `bar` 이면 포커스 패널의 현재 폴더, 아니면 선택한 항목(없으면 현재 폴더).
    fn copy_paths(&mut self, bar: bool, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let Some(loc) = self.pane_location(pane) else { return };
        let show = |l: &Location| if l.scheme() == "local" { l.path().to_string() } else { l.as_str().to_string() };
        let entries = if bar { Vec::new() } else { self.selected_entries(pane) };
        let text = if entries.is_empty() {
            show(&loc)
        } else {
            // Windows 는 탐색기의 "경로로 복사" 처럼 따옴표로 감싼다.
            let quote = cfg!(windows) && loc.scheme() == "local";
            entries
                .iter()
                .map(|e| {
                    let p = show(&loc.join(&e.name));
                    if quote { format!("\"{p}\"") } else { p }
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.notice = Some(tr("경로를 복사했습니다").into());
        cx.notify();
    }

    /// 패널의 모든 항목을 선택한다.
    fn select_all(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        if let Some(PaneData::Ready(list)) = self.data.get(&pane) {
            let items: BTreeSet<usize> = (0..list.len()).collect();
            self.selected.insert(pane, Selection { anchor: 0, cursor: list.len().saturating_sub(1), items, ring: false });
            cx.notify();
        }
    }

    /// F2: 선택한 항목의 새 이름을 묻는다.
    fn ask_rename(&mut self, cx: &mut Context<Self>) {
        if self.transfer.is_some() {
            return;
        }
        let pane = self.layout.focus();
        let mut entries = self.selected_entries(pane);
        match entries.len() {
            1 => {
                let entry = entries.remove(0);
                let ed = match entry.name.rfind('.') {
                    // 파일은 확장자를 빼고 이름만 먼저 고른다.
                    Some(dot) if dot > 0 && entry.kind != EntryKind::Dir => Edit::with_selection(&entry.name, 0..byte_to_utf16(&entry.name, dot)),
                    _ => Edit::new(&entry.name, true),
                };
                self.renaming = Some(Renaming { create: false, file: false, batch: Vec::new(), pane, ed, old: entry.name });
            }
            0 => self.notice = Some(tr("이름을 바꿀 항목을 먼저 선택하세요").into()),
            _ => {
                let batch: Vec<String> = entries.into_iter().map(|e| e.name).collect();
                self.renaming = Some(Renaming { create: false, file: false, batch, pane, old: String::new(), ed: Edit::new("", false) });
            }
        }
        cx.notify();
    }

    /// 새 빈 파일의 이름을 묻는다.
    fn ask_new_file(&mut self, cx: &mut Context<Self>) {
        if self.transfer.is_some() {
            return;
        }
        let pane = self.layout.focus();
        let name = tr("새 파일.txt");
        let stem = name.rfind('.').unwrap_or(name.len());
        let ed = Edit::with_selection(name, 0..byte_to_utf16(name, stem));
        self.renaming = Some(Renaming { create: true, file: true, batch: Vec::new(), pane, old: String::new(), ed });
        cx.notify();
    }

    fn confirm_rename(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.renaming.take() else { return };
        let new_name = r.ed.text.trim().to_string();
        if !r.batch.is_empty() {
            return self.confirm_batch_rename(r, new_name, cx);
        }
        if new_name.is_empty() || (!r.create && new_name == r.old) {
            cx.notify();
            return;
        }
        if new_name.contains(['/', '\\']) {
            self.notice = Some(tr("이름에는 / 와 \\ 를 쓸 수 없습니다").into());
            cx.notify();
            return;
        }
        let Some(dir) = self.pane_location(r.pane) else { return };
        let (from, to) = (dir.join(&r.old), dir.join(&new_name));
        let Some(vfs) = self.registry.get(&dir) else { return };
        let pane = r.pane;
        let made = to.clone();
        if r.create {
            let file = r.file;
            // 같은 이름이 이미 보이면 덮어쓰지 않고 멈춘다(파일은 만들기가 덮어쓰기라서 먼저 막는다).
            if let Some(PaneData::Ready(list)) = self.data.get(&pane)
                && file
                && list.iter().any(|e| e.name == new_name)
            {
                self.notice = Some(crate::trf!("이미 '{name}' 이(가) 있습니다", name = new_name));
                cx.notify();
                return;
            }
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { if file { create_empty_file(vfs.as_ref(), &to) } else { vfs.make_dir(&to) } })
                    .await;
                this.update(cx, |this, cx| {
                    this.notice = Some(match result {
                        Ok(()) if file => {
                            this.push_undo(UndoOp::NewFile { path: made });
                            crate::trf!("새 파일: {name}", name = new_name)
                        }
                        Ok(()) => {
                            this.push_undo(UndoOp::NewFolder { path: made });
                            crate::trf!("새 폴더: {name}", name = new_name)
                        }
                        Err(err) if file => crate::trf!("새 파일 만들기 실패: {err}", err = err),
                        Err(err) => crate::trf!("새 폴더 만들기 실패: {err}", err = err),
                    });
                    if this.pane_location(pane).as_ref() == Some(&dir) {
                        this.load(pane, cx);
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { vfs.rename(&from, &to) })
                .await;
            this.update(cx, |this, cx| {
                this.notice = Some(match result {
                    Ok(()) => {
                        this.push_undo(UndoOp::Rename { dir: dir.clone(), from: r.old.clone(), to: new_name.clone() });
                        crate::trf!("이름 바꿈: {old} → {new}", old = r.old, new = new_name)
                    }
                    Err(err) => crate::trf!("이름 바꾸기 실패: {err}", err = err),
                });
                if this.pane_location(pane).as_ref() == Some(&dir) {
                    this.load(pane, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// 여러 항목의 이름을 `기본이름 (번호).확장자` 로 바꾼다.
    fn confirm_batch_rename(&mut self, r: Renaming, base: String, cx: &mut Context<Self>) {
        if base.is_empty() {
            cx.notify();
            return;
        }
        if base.contains(['/', '\\']) {
            self.notice = Some(tr("이름에는 / 와 \\ 를 쓸 수 없습니다").into());
            cx.notify();
            return;
        }
        let Some(dir) = self.pane_location(r.pane) else { return };
        let Some(vfs) = self.registry.get(&dir) else { return };
        let targets = batch_names(&base, &r.batch);
        // 바꾸려는 이름이 폴더에 이미 있는 다른 항목과 겹치면 하나도 바꾸지 않는다.
        if let Some(PaneData::Ready(list)) = self.data.get(&r.pane)
            && let Some(clash) = targets.iter().zip(&r.batch).find(|(t, old)| t != old && list.iter().any(|e| &e.name == *t))
        {
            self.notice = Some(crate::trf!("이미 '{name}' 이(가) 있어 바꾸지 않았습니다", name = clash.0));
            cx.notify();
            return;
        }
        let pairs: Vec<(String, String)> = r.batch.iter().cloned().zip(targets).filter(|(a, b)| a != b).collect();
        let pane = r.pane;
        let count = pairs.len();
        let (job_dir, job) = (dir.clone(), pairs.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut done = Vec::new();
                    for (from, to) in &job {
                        if let Err(err) = vfs.rename(&job_dir.join(from), &job_dir.join(to)) {
                            return (done, Err(err));
                        }
                        done.push((from.clone(), to.clone()));
                    }
                    (done, Ok(()))
                })
                .await;
            this.update(cx, |this, cx| {
                let (done, outcome) = result;
                if !done.is_empty() {
                    this.push_undo(UndoOp::RenameMany { dir: dir.clone(), pairs: done });
                }
                this.notice = Some(match outcome {
                    Ok(()) => crate::trf!("{n}개 항목의 이름을 바꿨습니다", n = count),
                    Err(err) => crate::trf!("이름 바꾸기 실패: {err}", err = err),
                });
                if this.pane_location(pane).as_ref() == Some(&dir) {
                    this.load(pane, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn on_rename_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        // 글자 입력은 OS 입력기를 거쳐 `EntityInputHandler` 로 들어온다(한글 조합 포함).
        // 여기서는 그 밖의 키만 처리하고, 처리한 키는 입력기로 새지 않게 막는다.
        match event.keystroke.key.as_str() {
            "enter" => {
                cx.stop_propagation();
                return self.confirm_rename(cx);
            }
            "escape" => {
                cx.stop_propagation();
                self.renaming = None;
            }
            _ => {
                let Some(r) = self.renaming.as_mut() else { return };
                // 조합 중인 글자는 입력기가 직접 지운다.
                if !handle_edit_key(&mut r.ed, event, false, cx) {
                    return;
                }
                cx.stop_propagation();
            }
        }
        cx.notify();
    }

    /// 입력 칸을 눌렀다: 커서를 옮기고, 두 번이면 단어, 세 번 이상이면 전체를 고른다. Shift 는 선택을 넓힌다.
    fn edit_mouse_down(&mut self, at: usize, clicks: usize, shift: bool, cx: &mut Context<Self>) {
        let Some(e) = self.editor() else { return };
        match clicks {
            1 => e.place(at, shift),
            2 => e.select_word_at(at),
            _ => e.select_all(),
        }
        self.edit_drag = clicks == 1;
        cx.notify();
    }

    fn edit_mouse_drag(&mut self, at: usize, cx: &mut Context<Self>) {
        if !self.edit_drag {
            return;
        }
        if let Some(e) = self.editor() {
            e.place(at, true);
            cx.notify();
        }
    }

    /// 지금 글자를 받는 입력 칸. 이름 바꾸기 창이 있으면 그것, 아니면 접속 창의 선택된 칸.
    fn editor(&mut self) -> Option<&mut Edit> {
        if let Some(s) = self.settings.as_mut() {
            return Some(&mut s.ed);
        }
        if let Some(p) = self.palette.as_mut() {
            return (!p.help).then_some(&mut p.ed);
        }
        if let Some(p) = self.path_edit.as_mut() {
            return Some(&mut p.ed);
        }
        if let Some(r) = self.renaming.as_mut() {
            return Some(&mut r.ed);
        }
        if self.form.is_none()
            && let Some(f) = self.filter.as_mut()
        {
            return Some(&mut f.ed);
        }
        let form = self.form.as_mut()?;
        Some(&mut form.fields[form.active].edit)
    }

    /// 글자를 받는 칸이 필터 칸이면 목록을 다시 거른다.
    fn refilter_if_editing(&mut self, cx: &mut Context<Self>) {
        if self.filter.is_some() && self.path_edit.is_none() && self.renaming.is_none() && self.form.is_none() {
            self.refilter(cx);
        }
    }

    /// 선택한 항목을 같은 폴더에 `이름 - 복사본` 으로 복제한다.
    fn duplicate(&mut self, pane: PaneId, entries: Vec<Entry>, cx: &mut Context<Self>) {
        let Some(dir) = self.pane_location(pane) else { return };
        let Some(PaneData::Ready(list)) = self.data.get(&pane) else { return };
        let mut taken: std::collections::HashSet<String> = list.iter().map(|e| e.name.clone()).collect();
        let mut pairs: Vec<(Location, Location, EntryKind)> = Vec::new();
        for e in &entries {
            let name = duplicate_name(&e.name, e.kind, &taken);
            taken.insert(name.clone());
            pairs.push((dir.join(&e.name), dir.join(&name), e.kind));
        }
        let registry = self.registry.clone();
        self.notice = Some(tr("복제하는 중…").into());
        cx.notify();
        let job = pairs.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let progress = Progress::default();
                    let mut made = Vec::new();
                    for (src, to, kind) in &job {
                        if let Err(err) = copy_as(&registry, src, *kind, to, &progress) {
                            return (made, Err(err));
                        }
                        made.push((src.clone(), to.clone(), *kind));
                    }
                    (made, Ok(()))
                })
                .await;
            this.update(cx, |this, cx| {
                let (made, outcome) = result;
                let n = made.len();
                if !made.is_empty() {
                    this.push_undo(UndoOp::Duplicate { pairs: made });
                }
                this.notice = Some(match outcome {
                    Ok(()) => crate::trf!("{n}개 항목을 복제했습니다", n = n),
                    Err(err) => crate::trf!("복제하지 못했습니다: {err}", err = err),
                });
                if this.pane_location(pane).as_ref() == Some(&dir) {
                    this.load(pane, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 선택한 항목을 현재 폴더에 복제한다(메뉴·팔레트).
    fn duplicate_selected(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let entries = self.selected_entries(pane);
        if entries.is_empty() {
            self.notice = Some(tr("복제할 항목을 먼저 선택하세요").into());
            cx.notify();
        } else {
            self.duplicate(pane, entries, cx);
        }
    }

    /// Alt+Enter: 선택한 항목(없으면 현재 폴더)의 속성을 보여 준다.
    fn ask_properties(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let Some(dir) = self.pane_location(pane) else { return };
        let mut entries = self.selected_entries(pane);
        let here = entries.is_empty();
        if here {
            entries.push(Entry { name: dir.display_name(), kind: EntryKind::Dir, size: 0, modified: None, hidden: false });
        }
        let local = dir.scheme() == "local";
        let mut rows: Vec<(&'static str, String)> = Vec::new();
        let (title, place, first) = if let [e] = entries.as_slice() {
            let place = if here { dir.parent().map_or_else(|| dir.path().to_string(), |p| p.path().to_string()) } else { dir.path().to_string() };
            rows.push((tr("이름"), e.name.clone()));
            rows.push((tr("종류"), listing::type_label(e)));
            (e.name.clone(), place, Some(e.clone()))
        } else {
            rows.push((tr("종류"), crate::trf!("{n}개 항목", n = entries.len())));
            (crate::trf!("{n}개 항목", n = entries.len()), dir.path().to_string(), None)
        };
        rows.push((tr("위치"), place));
        let folders: Vec<Location> = entries.iter().filter(|e| e.kind == EntryKind::Dir).map(|e| if here { dir.clone() } else { dir.join(&e.name) }).collect();
        let file_bytes: u64 = entries.iter().filter(|e| e.kind == EntryKind::File).map(|e| e.size).sum();
        if folders.is_empty() {
            rows.push((tr("크기"), crate::trf!("{size} ({bytes}바이트)", size = human_size(file_bytes), bytes = group_digits(file_bytes))));
        } else {
            rows.push((tr("크기"), tr("계산 중…").to_string()));
        }
        if let Some(e) = &first {
            rows.push((tr("수정한 날짜"), listing::format_modified(e.modified)));
            if local && !here {
                let path = std::path::PathBuf::from(dir.join(&e.name).path());
                if let Ok(meta) = std::fs::metadata(&path) {
                    if let Ok(made) = meta.created() {
                        rows.push((tr("만든 날짜"), listing::format_modified(Some(made))));
                    }
                    rows.push((tr("읽기 전용"), if meta.permissions().readonly() { tr("예") } else { tr("아니요") }.to_string()));
                }
                let hidden = e.hidden;
                rows.push((tr("숨김"), if hidden { tr("예") } else { tr("아니요") }.to_string()));
            }
        }
        self.props_seq += 1;
        let id = self.props_seq;
        let sizing = !folders.is_empty();
        self.props = Some(Properties { id, title, rows, sizing });
        cx.notify();
        if !sizing || !local {
            if sizing && let Some(p) = self.props.as_mut() {
                p.sizing = false;
                if let Some(r) = p.rows.iter_mut().find(|r| r.0 == tr("크기")) {
                    r.1 = "—".into();
                }
            }
            return;
        }
        let Some(vfs) = self.registry.get(&dir) else { return };
        let stop = Arc::new(AtomicBool::new(false));
        cx.spawn(async move |this, cx| {
            let flag = stop.clone();
            let (files, dirs, bytes) = cx
                .background_executor()
                .spawn(async move {
                    let mut total = (0u64, 0u64, file_bytes);
                    total.0 = 0;
                    for f in &folders {
                        let (a, b, c) = tree_size(vfs.as_ref(), f, &flag);
                        total = (total.0 + a, total.1 + b, total.2 + c);
                    }
                    total
                })
                .await;
            this.update(cx, |this, cx| {
                match this.props.as_mut() {
                    Some(p) if p.id == id => {
                        p.sizing = false;
                        if let Some(r) = p.rows.iter_mut().find(|r| r.0 == tr("크기")) {
                            r.1 = crate::trf!("{size} ({bytes}바이트)", size = human_size(bytes), bytes = group_digits(bytes));
                        }
                        p.rows.push((tr("내용"), crate::trf!("파일 {files}개, 폴더 {dirs}개", files = files, dirs = dirs)));
                    }
                    _ => stop.store(true, Ordering::Relaxed),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// F8 / Delete: 선택한 항목을 지울지 먼저 묻는다.
    fn ask_delete(&mut self, permanent: bool, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let entries = self.selected_entries(pane);
        if entries.is_empty() {
            self.notice = Some(tr("삭제할 항목을 먼저 선택하세요").into());
        } else {
            self.confirm_delete = Some(PendingDelete { permanent, pane, entries });
        }
        cx.notify();
    }

    /// 덮어쓰기 창의 선택(true 덮어쓰기, false 건너뛰기)으로 전송을 다시 시작한다.
    fn answer_overwrite(&mut self, overwrite: bool, cx: &mut Context<Self>) {
        if let Some(p) = self.confirm_overwrite.take() {
            self.submit_job(p.request, overwrite, cx);
        }
    }

    fn confirm_delete_now(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.confirm_delete.take() {
            self.start_transfer(TransferOp::Delete, Some(p), cx);
        }
    }

    /// 포커스된 패널에서 선택한 항목을 "복사 대상" 패널의 폴더로 복사·이동하거나 지운다.
    /// 복사·이동·삭제를 시작한다. 이미 진행 중인 작업이 있으면 대기열 뒤에 줄을 세운다.
    fn start_transfer(&mut self, op: TransferOp, pending: Option<PendingDelete>, cx: &mut Context<Self>) {
        let verb = op.verb();
        let from = pending.as_ref().map_or_else(|| self.layout.focus(), |p| p.pane);
        let to = if op == TransferOp::Delete {
            None
        } else {
            let Some(to) = self.layout.copy_target() else {
                self.notice = Some(crate::trf!("{verb}할 대상 패널이 없습니다. 레이아웃을 둘 이상으로 나누세요", verb = verb));
                cx.notify();
                return;
            };
            Some(to)
        };
        let permanent = pending.as_ref().is_some_and(|p| p.permanent);
        let entries = pending.map_or_else(|| self.selected_entries(from), |p| p.entries);
        let (false, Some(src_dir)) = (entries.is_empty(), self.pane_location(from)) else {
            self.notice = Some(crate::trf!("{verb}할 항목을 먼저 선택하세요", verb = verb));
            cx.notify();
            return;
        };
        let dst_dir = to.and_then(|to| self.pane_location(to));
        if op != TransferOp::Delete && dst_dir.is_none() {
            self.notice = Some(crate::trf!("{verb}할 항목을 먼저 선택하세요", verb = verb));
            cx.notify();
            return;
        }
        self.request_transfer(TransferRequest { op, from, to, src_dir, dst_dir, entries, permanent }, cx);
    }

    /// 요청을 검사한다: 같은 폴더면 거절하고, 대상에 같은 이름이 있으면 덮어쓸지 묻고, 아니면 바로 시작한다.
    fn request_transfer(&mut self, r: TransferRequest, cx: &mut Context<Self>) {
        let verb = r.op.verb();
        // 폴더를 자기 자신이나 그 안쪽으로 복사·이동하면 끝없이 이어지므로 막는다.
        if let Some(dst) = r.dst_dir.as_ref() {
            let dst = dst.as_str().trim_end_matches('/');
            let inside = r.entries.iter().filter(|e| e.kind == EntryKind::Dir).any(|e| {
                let src = r.src_dir.join(&e.name);
                let src = src.as_str().trim_end_matches('/');
                dst == src || dst.starts_with(&format!("{src}/"))
            });
            if inside {
                self.notice = Some(tr("폴더를 자기 자신 안으로는 옮길 수 없습니다").into());
                cx.notify();
                return;
            }
        }
        if r.dst_dir.as_ref() == Some(&r.src_dir) {
            self.notice = Some(crate::trf!("같은 폴더로는 {verb}할 수 없습니다", verb = verb));
            cx.notify();
            return;
        }
        if r.op != TransferOp::Delete
            && let Some(to) = r.to
        {
            // 대상 패널에 이미 불러온 목록으로 겹치는 이름을 찾는다.
            let names: Vec<String> = match self.data.get(&to) {
                Some(PaneData::Ready(list)) => {
                    r.entries.iter().filter(|e| list.iter().any(|d| d.name == e.name)).map(|e| e.name.clone()).collect()
                }
                _ => Vec::new(),
            };
            if !names.is_empty() {
                self.confirm_overwrite = Some(PendingOverwrite { names, request: r });
                cx.notify();
                return;
            }
        }
        self.submit_job(r, false, cx);
    }

    /// 확인을 마친 요청을 작업으로 만들어 시작하거나 대기열에 세운다.
    fn submit_job(&mut self, r: TransferRequest, overwrite: bool, cx: &mut Context<Self>) {
        let TransferRequest { op, from, to, src_dir, dst_dir, entries, permanent } = r;
        let job = Job { op, from, to, src_dir, dst_dir, entries, overwrite, permanent };
        if self.transfer.is_some() {
            self.queue.push_back(job);
            self.notice = Some(crate::trf!("대기열에 추가했습니다 (대기 {n}건)", n = self.queue.len()));
            cx.notify();
        } else {
            self.run_job(job, cx);
        }
    }

    /// 끌기가 시작된 행에 해당하는 항목들(행이 선택에 들어 있으면 선택 전체).
    /// 행을 끌던 포인터가 창 밖으로 나가면 OS 끌기로 넘겨 다른 프로그램(탐색기·메신저 등)에 파일을 건넨다(Windows 로컬 항목만).
    /// OS 의 끌기 루프는 끝날 때까지 돌아오지 않고 그 안에서 창 메시지가 처리되므로, 이벤트 처리 바깥의 비동기 작업에서 돌린다.
    fn maybe_drag_out(&mut self, e: &gpui::DragMoveEvent<DraggedItems>, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        {
            if self.drag_out_active || e.event.pressed_button != Some(MouseButton::Left) {
                return;
            }
            let (p, size) = (e.event.position, window.viewport_size());
            if p.x >= px(0.0) && p.y >= px(0.0) && p.x <= size.width && p.y <= size.height {
                return;
            }
            let d = e.drag(cx);
            let (pane, index) = (d.pane, d.index);
            let Some(dir) = self.pane_location(pane).filter(|l| l.scheme() == "local") else { return };
            let paths: Vec<String> = self
                .dragged_entries(&DraggedItems { pane, index })
                .iter()
                .map(|en| dir.join(&en.name).path().to_string())
                .collect();
            if paths.is_empty() {
                return;
            }
            self.drag_out_active = true;
            topa_platform::append_log("drag-out.log", &format!("창 밖으로 나감 at=({:?},{:?}) 항목 {}개", p.x, p.y, paths.len()));
            let (handle, at) = (window.window_handle(), p);
            cx.spawn(async move |this, cx| {
                // 앱 안의 끌기는 끝내고(놓을 곳은 이제 OS 가 정한다) OS 끌기를 돌린다.
                cx.update_window(handle, |_, window, cx| {
                    cx.stop_active_drag(window);
                })
                .ok();
                let effect = topa_platform::windows::drag_files_out(&paths);
                // 끌기 루프가 가져간 왼쪽 버튼 떼기를 창에 알려, 눌린 채로 남은 상태를 푼다.
                cx.update_window(handle, |_, window, cx| {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Left,
                            position: at,
                            modifiers: gpui::Modifiers::default(),
                            click_count: 1,
                        }),
                        cx,
                    );
                })
                .ok();
                this.update(cx, |this, cx| {
                    this.drag_out_active = false;
                    // 받은 쪽이 옮겼다면 원본 폴더 목록이 달라졌으므로 다시 읽는다.
                    if effect == Some(topa_platform::windows::DragOutEffect::Move) {
                        for id in this.layout.pane_ids() {
                            if this.pane_location(id).as_ref() == Some(&dir) {
                                this.load_with(id, true, cx);
                            }
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        #[cfg(not(windows))]
        let _ = (e, window, cx);
    }

    fn dragged_entries(&self, d: &DraggedItems) -> Vec<Entry> {
        let Some(PaneData::Ready(list)) = self.data.get(&d.pane) else { return Vec::new() };
        match self.selected.get(&d.pane) {
            Some(sel) if sel.items.contains(&d.index) => sel.items.iter().filter_map(|&i| list.get(i).cloned()).collect(),
            _ => list.get(d.index).cloned().into_iter().collect(),
        }
    }

    /// 끌어다 놓은 항목을 `dst_dir` 로 복사한다(Shift·Alt 를 누르고 놓으면 이동).
    /// 그 폴더를 지금 보여 주는 패널이 있으면 겹치는 이름을 미리 확인하고 끝난 뒤 목록도 새로 읽는다.
    fn drop_items(&mut self, d: &DraggedItems, dst_dir: Location, m: gpui::Modifiers, cx: &mut Context<Self>) {
        let Some(src_dir) = self.pane_location(d.pane) else { return };
        let entries = self.dragged_entries(d);
        if entries.is_empty() {
            return;
        }
        if dst_dir == src_dir {
            // 같은 폴더 안에서 Ctrl(맥은 ⌘·⌥)을 누르고 놓으면 그 자리에 복사본을 만든다.
            if (m.control || m.platform || m.alt) && !m.shift {
                self.duplicate(d.pane, entries, cx);
            }
            return;
        }
        let op = if m.shift || m.alt { TransferOp::Move } else { TransferOp::Copy };
        let dst_pane = self.layout.pane_ids().into_iter().find(|&p| self.pane_location(p).as_ref() == Some(&dst_dir));
        self.layout.set_focus(d.pane);
        self.request_transfer(
            TransferRequest { op, from: d.pane, to: dst_pane, src_dir, dst_dir: Some(dst_dir), entries, permanent: false },
            cx,
        );
    }

    /// 파일 관리자 밖(OS 탐색기 등)에서 끌어온 파일을 `dst_dir` 로 복사한다(Shift·Alt 를 누르면 이동).
    /// 원래 폴더가 다른 것끼리는 폴더별로 나눠 차례로 요청한다.
    fn drop_external(&mut self, paths: &[PathBuf], dst_pane: Option<PaneId>, dst_dir: Location, m: gpui::Modifiers, cx: &mut Context<Self>) {
        let op = if m.shift || m.alt { TransferOp::Move } else { TransferOp::Copy };
        let mut groups: Vec<(PathBuf, Vec<Entry>)> = Vec::new();
        for path in paths {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { continue };
            let Ok(meta) = std::fs::metadata(path) else { continue };
            let entry = Entry {
                name: name.to_string_lossy().into_owned(),
                kind: if meta.is_dir() { EntryKind::Dir } else { EntryKind::File },
                size: if meta.is_dir() { 0 } else { meta.len() },
                modified: meta.modified().ok(),
                hidden: false,
            };
            match groups.iter_mut().find(|(d, _)| d == parent) {
                Some((_, v)) => v.push(entry),
                None => groups.push((parent.to_path_buf(), vec![entry])),
            }
        }
        if let Some(p) = dst_pane {
            self.layout.set_focus(p);
        }
        for (dir, entries) in groups {
            let src_dir = Location::local(&dir.to_string_lossy());
            self.request_transfer(
                TransferRequest { op, from: PaneId::MAX, to: dst_pane, src_dir, dst_dir: Some(dst_dir.clone()), entries, permanent: false },
                cx,
            );
        }
    }

    /// 탭을 다른 패널로 옮긴다(위치만 옮기고 방문 기록은 새로 시작한다). 마지막 탭은 옮기지 않는다.
    fn move_tab_across(&mut self, from: PaneId, index: usize, to: PaneId, cx: &mut Context<Self>) {
        let Some(loc) = self.tab_location(from, index) else { return };
        if from == to {
            return;
        }
        if self.layout.pane(from).is_none_or(|p| p.tabs.len() < 2) {
            self.notice = Some(tr("마지막 탭은 보낼 수 없습니다").into());
            cx.notify();
            return;
        }
        self.open_tab_at(to, loc, cx);
        self.close_tab(from, index, cx);
        // 닫은 탭이 아니라 옮긴 탭이므로 "닫은 탭 복원" 목록에서는 뺀다.
        self.closed_tabs.pop();
    }

    /// Cmd/Ctrl+C·X: 선택한 항목을 담아 둔다. 붙여넣기(Cmd/Ctrl+V)가 포커스 패널의 폴더로 보낸다.
    fn clip_selection(&mut self, op: TransferOp, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let entries = self.selected_entries(pane);
        let Some(dir) = self.pane_location(pane) else { return };
        if entries.is_empty() {
            self.notice = Some(crate::trf!("{verb}할 항목을 먼저 선택하세요", verb = op.verb()));
            cx.notify();
            return;
        }
        let label = if entries.len() == 1 { entries[0].name.clone() } else { crate::trf!("{n}개 항목", n = entries.len()) };
        let key = if cfg!(target_os = "macos") { "⌘V" } else { "Ctrl+V" };
        self.notice = Some(if op == TransferOp::Copy {
            crate::trf!("복사해 둠: {label} · 붙여넣기 {key}", label = label, key = key)
        } else {
            crate::trf!("잘라 둠: {label} · 붙여넣기 {key}", label = label, key = key)
        });
        self.file_clip = Some(FileClip { op, dir, entries });
        cx.notify();
    }

    /// Cmd/Ctrl+V: 담아 둔 항목을 포커스 패널의 폴더로 보낸다. `as_move` 면 복사로 담았어도 이동한다.
    fn paste(&mut self, as_move: bool, cx: &mut Context<Self>) {
        let Some(clip) = self.file_clip.clone() else {
            self.notice = Some(tr("붙여넣을 항목이 없습니다. 먼저 복사하거나 잘라 두세요").into());
            cx.notify();
            return;
        };
        let to = self.layout.focus();
        let Some(dst_dir) = self.pane_location(to) else { return };
        let op = if as_move { TransferOp::Move } else { clip.op };
        // 원본 폴더를 보여 주는 다른 패널(없으면 없는 번호)은 이동 뒤에 목록을 새로 읽는다.
        let from = self
            .layout
            .pane_ids()
            .into_iter()
            .find(|&p| p != to && self.pane_location(p).as_ref() == Some(&clip.dir))
            .unwrap_or(PaneId::MAX);
        if op == TransferOp::Move && dst_dir != clip.dir {
            self.file_clip = None;
        }
        self.request_transfer(
            TransferRequest { op, from, to: Some(to), src_dir: clip.dir, dst_dir: Some(dst_dir), entries: clip.entries, permanent: false },
            cx,
        );
    }

    /// 대기열의 다음 작업을 시작한다. 없으면 false.
    fn run_next_job(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(job) = self.queue.pop_front() else { return false };
        self.run_job(job, cx);
        true
    }

    fn run_job(&mut self, job: Job, cx: &mut Context<Self>) {
        let Job { op, from, to, src_dir, dst_dir, entries, overwrite, permanent } = job;
        let verb = op.verb();
        let progress = Arc::new(Progress::default());
        progress.overwrite.store(overwrite, Ordering::Relaxed);
        self.notice = None;
        let label =
            if entries.len() == 1 { entries[0].name.clone() } else { crate::trf!("{n}개 항목", n = entries.len()) };
        self.transfer = Some(ActiveTransfer {
            op,
            progress: progress.clone(),
            label,
            // 파일만 있으면 전체 크기를 안다. 폴더가 섞이면 훑어 보기 전에는 모른다.
            total: (op != TransferOp::Delete && entries.iter().all(|e| e.kind == EntryKind::File))
                .then(|| entries.iter().map(|e| e.size).sum()),
        });

        // 작업은 백그라운드 스레드에서 하고, 화면은 0.1초마다 진행 상황을 읽어 그린다.
        let registry = self.registry.clone();
        // 로컬 폴더의 삭제는 기본적으로 휴지통으로 보낸다. 원격은 휴지통이 없어 바로 지운다.
        let to_trash = op == TransferOp::Delete && !permanent && src_dir.scheme() == "local";
        let done = Arc::new(AtomicBool::new(false));
        let outcome = Arc::new(Mutex::new(None));
        let undo_slot: Arc<Mutex<Option<UndoOp>>> = Arc::new(Mutex::new(None));
        {
            let undo_slot = undo_slot.clone();
            let (progress, done, outcome) = (progress.clone(), done.clone(), outcome.clone());
            let dst_dir = dst_dir.clone();
            let src_dir = src_dir.clone();
            cx.background_executor()
                .spawn(async move {
                    // 항목을 차례로 처리한다. 하나가 실패해도 나머지는 계속하고(취소 제외),
                    // 처음 만난 오류를 결과로 남긴다.
                    let mut result = Ok(());
                    // 되돌릴 수 있게, 시작 전에 대상 폴더에 이미 있던 이름을 알아 둔다.
                    let existing: Option<HashSet<String>> = dst_dir.as_ref().and_then(|d| {
                        registry.get(d)?.list(d).ok().map(|l| l.into_iter().map(|e| e.name).collect())
                    });
                    for entry in &entries {
                        let (src, kind) = (src_dir.join(&entry.name), entry.kind);
                        let one = match (op, &dst_dir) {
                            (TransferOp::Copy, Some(dst)) => copy_into(&registry, &src, kind, dst, &progress),
                            (TransferOp::Move, Some(dst)) => move_into(&registry, &src, kind, dst, &progress),
                            _ if to_trash => topa_platform::move_to_trash(&PathBuf::from(src.path()))
                                .map_err(topa_core::VfsError::new),
                            _ => delete_tree(&registry, &src, kind, &progress),
                        };
                        if result.is_ok() {
                            result = one;
                        }
                        if progress.cancelled() {
                            break;
                        }
                    }
                    if let (Ok(()), false, Some(existing), Some(dst)) = (&result, progress.cancelled(), existing, dst_dir.as_ref()) {
                        let fresh: Vec<&Entry> = entries.iter().filter(|e| !existing.contains(&e.name)).collect();
                        let op_undo = match op {
                            TransferOp::Copy if !fresh.is_empty() => {
                                Some(UndoOp::Copy {
                                    created: fresh.iter().map(|e| (dst.join(&e.name), e.kind)).collect(),
                                    sources: fresh.iter().map(|e| (src_dir.join(&e.name), dst.clone(), e.kind)).collect(),
                                })
                            }
                            TransferOp::Move if !fresh.is_empty() => Some(UndoOp::Move {
                                moved: fresh.iter().map(|e| (dst.join(&e.name), src_dir.clone(), e.kind)).collect(),
                            }),
                            _ => None,
                        };
                        *undo_slot.lock().expect("되돌리기 잠금") = op_undo;
                    }
                    *outcome.lock().expect("결과 잠금") = Some(result);
                    done.store(true, Ordering::Release);
                })
                .detach();
        }
        cx.spawn(async move |this, cx| {
            while !done.load(Ordering::Acquire) {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
            let result = outcome.lock().expect("결과 잠금").take().expect("결과");
            let recorded = undo_slot.lock().expect("되돌리기 잠금").take();
            this.update(cx, |this, cx| {
                if let Some(op) = recorded {
                    this.push_undo(op);
                }
                let p = this.transfer.take().map(|t| (t.label, t.progress));
                if let Some((label, p)) = p {
                    let (files, skipped) =
                        (p.files.load(Ordering::Relaxed), p.skipped.load(Ordering::Relaxed));
                    let cancelled = p.cancelled();
                    let message = match &result {
                        _ if cancelled => crate::trf!("{verb} 취소됨: {label}", verb = verb, label = label),
                        Ok(()) if skipped > 0 => crate::trf!(
                            "{verb} 완료: {label} · {files}개 {verb}, 이미 있어서 {skipped}개 건너뜀",
                            verb = verb,
                            label = label,
                            files = files,
                            skipped = skipped
                        ),
                        Ok(()) => crate::trf!("{verb} 완료: {label} · {files}개 파일", verb = verb, label = label, files = files),
                        Err(err) => crate::trf!("{verb} 실패: {label} · {err}", verb = verb, label = label, err = err),
                    };
                    if result.is_err() && !cancelled {
                        this.queue_failures.push(message.clone());
                    }
                    this.notice = Some(message);
                }
                // 바뀐 폴더의 목록을 새로 읽어 결과를 보여 준다.
                for (pane, dir) in [(Some(from), Some(src_dir)), (to, dst_dir)] {
                    if let (Some(pane), Some(dir)) = (pane, dir)
                        && this.pane_location(pane).as_ref() == Some(&dir)
                        && (pane == from && op != TransferOp::Copy || pane != from)
                    {
                        this.load(pane, cx);
                    }
                }
                if !this.run_next_job(cx) && !this.queue_failures.is_empty() {
                    this.notice = Some(this.queue_failures.join(" · "));
                    this.queue_failures.clear();
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Space: 커서 항목의 빠른 보기를 켜거나 끈다. 로컬 항목만 본다.
    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview.take().is_some() {
            cx.notify();
            return;
        }
        self.refresh_preview(cx);
    }

    /// 지금 커서 항목으로 빠른 보기 내용을 만든다.
    fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        let pane = self.layout.focus();
        let (Some(dir), Some(entry)) = (self.pane_location(pane), self.selected_entries(pane).into_iter().next()) else {
            return;
        };
        if dir.scheme() != "local" {
            self.notice = Some(tr("원격 항목은 빠른 보기를 지원하지 않습니다").into());
            cx.notify();
            return;
        }
        let path = PathBuf::from(dir.join(&entry.name).path());
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let body = if entry.kind == EntryKind::Dir {
            PreviewBody::Info(tr("폴더").to_string())
        } else if let Some(format) = image_format(&ext) {
            if entry.size > PREVIEW_IMAGE_BYTES {
                PreviewBody::Info(crate::trf!("미리 볼 수 없는 형식 · {size}", size = human_size(entry.size)))
            } else {
                match std::fs::read(&path) {
                    Ok(bytes) => PreviewBody::Image(Arc::new(Image::from_bytes(format, bytes))),
                    Err(err) => PreviewBody::Info(crate::trf!("열 수 없습니다: {err}", err = err)),
                }
            }
        } else {
            use std::io::Read;
            let mut buf = Vec::new();
            let read = std::fs::File::open(&path).and_then(|f| f.take(PREVIEW_TEXT_BYTES as u64 + 1).read_to_end(&mut buf));
            match read {
                Ok(_) if !buf.contains(&0) => {
                    let cut = buf.len() > PREVIEW_TEXT_BYTES || entry.size as usize > PREVIEW_TEXT_BYTES;
                    buf.truncate(PREVIEW_TEXT_BYTES);
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    PreviewBody::Text(text, cut)
                }
                Ok(_) => PreviewBody::Info(crate::trf!("미리 볼 수 없는 형식 · {size}", size = human_size(entry.size))),
                Err(err) => PreviewBody::Info(crate::trf!("열 수 없습니다: {err}", err = err)),
            }
        };
        self.preview = Some(Preview { name: entry.name, body });
        cx.notify();
    }

    fn push_undo(&mut self, op: UndoOp) {
        self.redo.clear();
        Self::keep(&mut self.undo, op);
    }

    fn keep(stack: &mut Vec<UndoOp>, op: UndoOp) {
        stack.push(op);
        if stack.len() > UNDO_KEPT {
            stack.remove(0);
        }
    }

    /// Cmd/Ctrl+Z: 가장 최근에 한 이름 바꾸기·새 폴더·복사·이동을 되돌린다.
    fn undo(&mut self, cx: &mut Context<Self>) {
        self.replay(false, cx);
    }

    /// Cmd/Ctrl+Y(Shift+Z): 되돌린 작업을 다시 한다.
    fn redo(&mut self, cx: &mut Context<Self>) {
        self.replay(true, cx);
    }

    fn replay(&mut self, redo: bool, cx: &mut Context<Self>) {
        if self.transfer.is_some() {
            self.notice = Some(tr("전송이 끝난 뒤에 되돌릴 수 있습니다").into());
            cx.notify();
            return;
        }
        let Some(op) = (if redo { self.redo.pop() } else { self.undo.pop() }) else {
            self.notice = Some(if redo { tr("다시 할 작업이 없습니다") } else { tr("되돌릴 작업이 없습니다") }.into());
            cx.notify();
            return;
        };
        let registry = self.registry.clone();
        let what = match &op {
            UndoOp::Rename { .. } => tr("이름 바꾸기"),
            UndoOp::NewFolder { .. } => tr("새 폴더"),
            UndoOp::NewFile { .. } => tr("새 파일"),
            UndoOp::RenameMany { .. } => tr("이름 바꾸기"),
            UndoOp::Copy { .. } => tr("복사"),
            UndoOp::Duplicate { .. } => tr("복제"),
            UndoOp::Move { .. } => tr("이동"),
        };
        self.notice = Some(if redo { crate::trf!("다시 하는 중: {what}", what = what) } else { crate::trf!("되돌리는 중: {what}", what = what) });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let run = op.clone();
            let result = cx.background_executor().spawn(async move { run_op(&registry, &run, redo) }).await;
            this.update(cx, |this, cx| {
                this.notice = Some(match &result {
                    Ok(()) if redo => crate::trf!("다시 함: {what}", what = what),
                    Ok(()) => crate::trf!("되돌림: {what}", what = what),
                    Err(err) => crate::trf!("되돌리지 못했습니다: {err}", err = err),
                });
                if result.is_ok() {
                    Self::keep(if redo { &mut this.undo } else { &mut this.redo }, op);
                }
                for pane in this.layout.pane_ids() {
                    this.load(pane, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn cancel_copy(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = &self.transfer {
            // 기다리던 작업도 함께 취소한다.
            self.queue.clear();
            t.progress.request_cancel();
            cx.notify();
        }
    }

    fn go_up(&mut self, id: PaneId, cx: &mut Context<Self>) {
        if let Some(current) = self.pane_location(id)
            && let Some(parent) = current.parent()
        {
            // 올라간 곳에서 방금 나온 폴더를 골라 둔다.
            self.pending_select.insert(id, current.display_name());
            self.navigate(id, parent, cx);
        }
    }

    fn set_language(&mut self, language: &str, cx: &mut Context<Self>) {
        self.language = language.to_string();
        i18n::set(i18n::resolve(language, &topa_platform::locale::system_locale()));
        self.persist();
        cx.notify();
    }

    fn toggle_menu_outside(&mut self, cx: &mut Context<Self>) {
        self.menu_outside = !self.menu_outside;
        self.persist();
        cx.notify();
    }

    fn toggle_shell_items(&mut self, cx: &mut Context<Self>) {
        topa_platform::shell_menu::set_shell_items_user(!topa_platform::shell_menu::items_enabled());
        self.pf_done = false;
        self.persist();
        cx.notify();
    }

    fn toggle_shell_safe(&mut self, cx: &mut Context<Self>) {
        self.shell_safe = !self.shell_safe;
        topa_platform::shell_menu::set_manual_safe(self.shell_safe);
        self.pf_done = false;
        self.persist();
        cx.notify();
    }

    fn toggle_shell_recall(&mut self, cx: &mut Context<Self>) {
        self.shell_recall = !self.shell_recall;
        self.persist();
        cx.notify();
    }

    fn toggle_shell_prefetch(&mut self, cx: &mut Context<Self>) {
        self.shell_prefetch = !self.shell_prefetch;
        topa_platform::shell_menu::set_speculative(self.shell_prefetch);
        if !self.shell_prefetch {
            topa_platform::shell_menu::discard_prefetch();
        }
        self.persist();
        cx.notify();
    }

    fn toggle_auto_refresh(&mut self, cx: &mut Context<Self>) {
        self.auto_refresh = !self.auto_refresh;
        self.persist();
        cx.notify();
    }

    fn toggle_check_updates(&mut self, cx: &mut Context<Self>) {
        self.check_updates = !self.check_updates;
        self.persist();
        cx.notify();
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.persist();
        cx.notify();
    }

    /// 지금 상태를 설정 파일에 저장한다. 실패해도 앱 동작에는 영향이 없다.
    fn persist(&self) {
        let settings = Settings {
            sidebar_collapsed: self.sidebar_collapsed,
            sidebar_width: self.sidebar_width,
            preset: self.preset.key().to_string(),
            panes: self
                .layout
                .pane_ids()
                .into_iter()
                .filter_map(|id| self.layout.pane(id))
                .map(|pane| {
                    let local = |t: &&topa_core::Tab| t.location.scheme() == "local";
                    let active = pane.tabs[..pane.active].iter().filter(local).count();
                    PaneTabs {
                        active,
                        paths: pane.tabs.iter().filter(local).map(|t| t.location.path().to_string()).collect(),
                        hidden_columns: Some(Self::hidden_columns_of(self.cols(pane.id))),
                    }
                })
                .collect(),
            check_updates: self.check_updates,
            menu_outside: self.menu_outside,
            auto_refresh: self.auto_refresh,
            shell_prefetch: self.shell_prefetch,
            shell_recall: self.shell_recall,
            shell_safe: self.shell_safe,
            shell_items: topa_platform::shell_menu::items_user_pref(),
            language: self.language.clone(),
            hidden_columns: Vec::new(),
            show_hidden: self.show_hidden,
            column_widths: self.col_widths,
            zoom: self.zoom,
            recent: self.recent.clone(),
        };
        if let Err(err) = settings.save() {
            eprintln!("설정을 저장하지 못했습니다: {err}");
        }
    }

    /// 가장자리를 끄는 동안 마우스 위치로 너비를 정한다. 너무 좁아지면 접는다.
    /// 사각형을 `to` 까지 늘리고 그 안에 걸리는 행을 고른다. 목록 가장자리 밖으로 나가면 그쪽으로 스크롤한다.
    fn drag_marquee(&mut self, to: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(m) = self.marquee.as_mut() else { return };
        m.cur = to;
        let (pane, start, base) = (m.pane, m.start, m.base.clone());
        let Some(PaneData::Ready(list)) = self.data.get(&pane) else { return };
        let rows = list.len();
        let Some(h) = self.scrolls.get(&pane) else { return };
        let (top, bottom, y_off, item_h) = {
            let state = h.0.borrow();
            let b = state.base_handle.bounds();
            let item_h: f32 = state.last_item_size.map_or(0.0, |s| f32::from(s.contents.height) / rows.max(1) as f32);
            (f32::from(b.top()), f32::from(b.bottom()), f32::from(state.base_handle.offset().y), item_h)
        };
        let y: f32 = to.y.into();
        // 위·아래 가장자리를 넘으면 그만큼 스크롤.
        let over = if y < top { y - top } else if y > bottom { y - bottom } else { 0.0 };
        if over != 0.0 {
            let state = h.0.borrow();
            let off = state.base_handle.offset();
            let max = state.base_handle.max_offset().y;
            let ny = (f32::from(off.y) - over.clamp(-24.0, 24.0)).clamp(-f32::from(max), 0.0);
            state.base_handle.set_offset(gpui::point(off.x, px(ny)));
        }
        let y_off = if over != 0.0 { f32::from(h.0.borrow().base_handle.offset().y) } else { y_off };
        let cur_y = y - top - y_off;
        let mut items = base;
        if let Some((a, b)) = rows_between(start.1, cur_y, item_h, rows) {
            items.extend(a..=b);
        }
        let sel = self.selected.entry(pane).or_default();
        sel.cursor = items.iter().next_back().copied().unwrap_or(0);
        sel.anchor = items.iter().next().copied().unwrap_or(0);
        sel.items = items;
        sel.ring = false;
        cx.notify();
    }

    fn on_main_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.mouse = event.position;
        if self.marquee.is_some() {
            if event.pressed_button == Some(MouseButton::Left) {
                self.drag_marquee(event.position, cx);
            } else {
                self.marquee = None;
                cx.notify();
            }
            return;
        }
        if let Some((col, start, w0)) = self.col_drag {
            let x: f32 = event.position.x.into();
            self.col_widths[col] = (w0 - (x - start)).clamp(COL_MIN, COL_MAX);
            cx.notify();
            return;
        }
        if let Some(d) = &self.split_drag {
            let pos: f32 = if d.axis == Axis::Horizontal { event.position.x.into() } else { event.position.y.into() };
            let sum = d.weights[d.index] + d.weights[d.index + 1];
            let a = (d.weights[d.index] + (pos - d.start) / d.pair_px.max(1.0) * sum).clamp(sum * 0.12, sum * 0.88);
            let mut w = d.weights.clone();
            w[d.index] = a;
            w[d.index + 1] = sum - a;
            let path = d.path.clone();
            self.layout.set_split_weights(&path, &w);
            cx.notify();
            return;
        }
        if !self.resizing {
            return;
        }
        let x: f32 = event.position.x.into();
        if x < SIDEBAR_COLLAPSE_BELOW {
            self.sidebar_collapsed = true;
        } else {
            self.sidebar_collapsed = false;
            self.sidebar_width = x.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        }
        cx.notify();
    }

    /// 화면 전체 단축키. macOS 는 Cmd, 그 밖의 OS 는 Ctrl.
    fn on_main_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let mods = &event.keystroke.modifiers;
        let command = if cfg!(target_os = "macos") { mods.platform } else { mods.control };
        if self.form.is_some() {
            return;
        }
        if command && event.keystroke.key == "," {
            self.toggle_settings(cx);
            return;
        }
        if self.settings.is_some() && self.confirm_saved.is_none() {
            self.on_settings_key(event, cx);
            return;
        }
        if self.palette.is_some() {
            self.on_palette_key(event, cx);
            return;
        }
        if self.preview.is_some() {
            match event.keystroke.key.as_str() {
                "escape" | "space" => self.preview = None,
                "up" => {
                    self.move_cursor(|c, last| c.map_or(last, |c| c.saturating_sub(1)), false, cx);
                    self.refresh_preview(cx);
                }
                "down" => {
                    self.move_cursor(|c, _| c.map_or(0, |c| c + 1), false, cx);
                    self.refresh_preview(cx);
                }
                _ => return,
            }
            cx.notify();
            return;
        }
        if self.menu.is_some() {
            self.on_menu_key(event, window, cx);
            return;
        }
        if self.confirm_saved.is_some() {
            match event.keystroke.key.as_str() {
                "enter" => {
                    if let Some(c) = self.confirm_saved.take() {
                        self.remove_saved(&c, cx);
                    }
                }
                "escape" => self.confirm_saved = None,
                _ => {}
            }
            cx.notify();
            return;
        }
        if self.renaming.is_some() {
            self.on_rename_key(event, cx);
            return;
        }
        if self.path_edit.is_some() {
            self.on_path_key(event, cx);
            return;
        }
        if self.filter.is_some() && self.confirm_overwrite.is_none() && self.confirm_delete.is_none() && self.on_filter_key(event, cx) {
            return;
        }
        if self.confirm_overwrite.is_some() {
            match event.keystroke.key.as_str() {
                "enter" => self.answer_overwrite(true, cx),
                "s" => self.answer_overwrite(false, cx),
                "escape" => {
                    self.confirm_overwrite = None;
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        if self.props.is_some() {
            if matches!(event.keystroke.key.as_str(), "escape" | "enter" | "space") {
                self.props = None;
                cx.notify();
            }
            return;
        }
        if self.confirm_delete.is_some() {
            match event.keystroke.key.as_str() {
                "enter" => {
                    if mods.shift && let Some(p) = self.confirm_delete.as_mut() {
                        p.permanent = true;
                    }
                    self.confirm_delete_now(cx)
                }
                "escape" => {
                    self.confirm_delete = None;
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" if command && mods.alt => self.open_selected_in_other_pane(cx),
            "enter" if mods.alt => self.ask_properties(cx),
            "o" if command && mods.alt => self.mirror_to_other_pane(cx),
            "left" | "up" if command && mods.alt => self.focus_pane(Ok(-1), cx),
            "right" | "down" if command && mods.alt => self.focus_pane(Ok(1), cx),
            key @ ("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9") if command && mods.alt => {
                self.focus_pane(Err(key.parse::<usize>().unwrap_or(1) - 1), cx)
            }
            "space" if mods.control && !mods.alt && !mods.shift => self.toggle_cursor_row(cx),
            "d" if command && !mods.alt => self.ask_delete(false, cx),
            "space" if !command && !mods.alt && !mods.shift && self.type_select.as_ref().is_none_or(|t| t.at.elapsed() >= TYPE_SELECT_RESET) => {
                self.toggle_preview(cx)
            }
            "u" if command => self.swap_panes(cx),
            "=" | "+" if command => self.zoom_list(0.1, cx),
            "-" if command => self.zoom_list(-0.1, cx),
            "0" if command => self.zoom_list(0.0, cx),
            "z" if command && mods.shift => self.redo(cx),
            "y" if command && !cfg!(target_os = "macos") => self.redo(cx),
            "z" if command => self.undo(cx),
            "p" if command && mods.shift => self.open_palette(false, cx),
            "/" if command => self.open_palette(true, cx),
            "f1" => self.open_palette(true, cx),
            "b" if command => self.toggle_sidebar(cx),
            "a" if command => self.select_all(cx),
            "c" if command && mods.shift => self.copy_paths(false, cx),
            "c" if command => self.clip_selection(TransferOp::Copy, cx),
            "x" if command => self.clip_selection(TransferOp::Move, cx),
            "v" if command => self.paste(mods.alt, cx),
            "n" if command && mods.shift => self.ask_new_folder(cx),
            "n" if command && mods.alt => self.ask_new_file(cx),
            "t" if command && mods.shift => self.reopen_tab(cx),
            "[" if command && mods.shift => self.cycle_tab(self.layout.focus(), -1, cx),
            "]" if command && mods.shift => self.cycle_tab(self.layout.focus(), 1, cx),
            "[" if command => self.go_back(self.layout.focus(), cx),
            "]" if command => self.go_forward(self.layout.focus(), cx),
            "up" if (cfg!(target_os = "macos") && command) || mods.alt => self.go_up(self.layout.focus(), cx),
            "down" if cfg!(target_os = "macos") && command => self.open_cursor(cx),
            "backspace" | "delete" if cfg!(target_os = "macos") && command => self.ask_delete(false, cx),
            "tab" if mods.control => self.cycle_tab(self.layout.focus(), if mods.shift { -1 } else { 1 }, cx),
            "t" if command => self.new_tab(self.layout.focus(), cx),
            "w" if command => {
                let id = self.layout.focus();
                if let Some(active) = self.layout.pane(id).map(|p| p.active) {
                    self.close_tab(id, active, cx);
                }
            }
            "l" if command => self.start_path_edit(self.layout.focus(), cx),
            "f" if command => self.open_filter(cx),
            "." if command && mods.shift => self.toggle_hidden(cx),
            "h" if command && !cfg!(target_os = "macos") => self.toggle_hidden(cx),
            "left" if mods.alt => self.go_back(self.layout.focus(), cx),
            "right" if mods.alt => self.go_forward(self.layout.focus(), cx),
            "r" if command => self.refresh(self.layout.focus(), cx),
            "pageup" if mods.control => self.cycle_tab(self.layout.focus(), -1, cx),
            "pagedown" if mods.control => self.cycle_tab(self.layout.focus(), 1, cx),
            key @ ("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9") if command => {
                let index = key.parse::<usize>().unwrap_or(1) - 1;
                self.select_tab(self.layout.focus(), index, cx);
            }
            "up" if mods.control && !mods.alt && !mods.platform => self.move_ring(|c, _| c.saturating_sub(1), cx),
            "down" if mods.control && !mods.alt && !mods.platform => self.move_ring(|c, _| c + 1, cx),
            "home" if mods.control && !mods.alt => self.move_ring(|_, _| 0, cx),
            "end" if mods.control && !mods.alt => self.move_ring(|_, last| last, cx),
            "up" => self.move_cursor(|c, last| c.map_or(last, |c| c.saturating_sub(1)), mods.shift, cx),
            "down" => self.move_cursor(|c, _| c.map_or(0, |c| c + 1), mods.shift, cx),
            "pageup" => self.move_cursor(|c, last| c.map_or(last, |c| c.saturating_sub(10)), mods.shift, cx),
            "pagedown" => self.move_cursor(|c, _| c.map_or(0, |c| c + 10), mods.shift, cx),
            "home" => self.move_cursor(|_, _| 0, mods.shift, cx),
            "end" => self.move_cursor(|_, last| last, mods.shift, cx),
            "tab" => self.cycle_focus(mods.shift, cx),
            "enter" if command => {
                let pane = self.layout.focus();
                if let ([entry], Some(loc)) = (self.selected_entries(pane).as_slice(), self.pane_location(pane)) {
                    self.open_in_new_tab(pane, &loc, entry, cx);
                }
            }
            "enter" => self.open_cursor(cx),
            "backspace" => {
                let pane = self.layout.focus();
                self.go_up(pane, cx);
            }
            "f5" => self.refresh(self.layout.focus(), cx),
            "f10" if mods.shift => self.open_menu_by_key(window, cx),
            "menu" => self.open_menu_by_key(window, cx),
            "f2" => self.ask_rename(cx),
            "f7" => self.ask_new_folder(cx),
            "f8" | "delete" => self.ask_delete(mods.shift, cx),
            "escape" => {
                if self.transfer.is_some() {
                    self.cancel_copy(cx);
                } else {
                    // 전송 중이 아니면 Esc 는 선택을 비운다.
                    let pane = self.layout.focus();
                    if self.selected.get(&pane).is_some_and(|s| !s.items.is_empty()) {
                        self.selected.insert(pane, Selection::default());
                        cx.notify();
                    }
                }
            }
            _ => self.type_select(event, cx),
        }
    }

    fn open_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form = Some(ConnectForm::new());
        self.form_focus.focus(window, cx);
        cx.notify();
    }

    fn open_saved(&mut self, c: &SavedConnection, window: &mut Window, cx: &mut Context<Self>) {
        self.form = Some(ConnectForm::from_saved(c));
        self.form_focus.focus(window, cx);
        cx.notify();
    }

    fn submit_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else { return };
        if form.busy {
            return;
        }
        let target = match form.target() {
            Ok(t) => t,
            Err(msg) => {
                form.error = Some(msg);
                return;
            }
        };
        form.busy = true;
        form.error = None;
        let remember = {
            let (host, port, user) = match &target {
                Target::Ftp(p) => (p.host.clone(), p.port, p.user.clone()),
                Target::Sftp(p) => (p.host.clone(), p.port, p.user.clone()),
            };
            SavedConnection { proto: form.proto.label().to_lowercase(), host, port, user }
        };
        let password = form.remember_password.then(|| form.fields[3].edit.text.clone());
        let ftp = self.ftp.clone();
        let sftp = self.sftp.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match target {
                        Target::Ftp(p) => ftp.connect(p),
                        Target::Sftp(p) => sftp.connect(p),
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(root) => {
                        this.form = None;
                        let key = secrets::account_key(&remember.proto, &remember.user, &remember.host, remember.port);
                        let mut save_error = None;
                        match password {
                            Some(pw) => {
                                if let Err(err) = secrets::save(&key, &pw) {
                                    save_error = Some(crate::trf!("비밀번호를 저장하지 못했습니다: {err}", err = err));
                                }
                            }
                            None => secrets::delete(&key),
                        }
                        saved::remember(&mut this.saved, remember);
                        if let Err(err) = saved::save(&this.saved) {
                            eprintln!("접속 정보를 저장하지 못했습니다: {err}");
                        }
                        let focus = this.layout.focus();
                        this.navigate(focus, root, cx);
                        // 이동하면 알림이 지워지므로 이동한 뒤에 남긴다.
                        if save_error.is_some() {
                            this.notice = save_error;
                        }
                    }
                    Err(err) => {
                        if let Some(form) = this.form.as_mut() {
                            form.busy = false;
                            form.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn on_form_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else { return };
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        match key {
            "escape" => self.form = None,
            "enter" => self.submit_form(cx),
            "tab" => {
                let n = form.visible();
                form.active = (form.active + if mods.shift { n - 1 } else { 1 }) % n;
            }
            // 비밀번호 저장 체크박스를 키보드로 켜고 끈다.
            "s" if mods.platform || mods.control => form.remember_password = !form.remember_password,
            // 글자 입력은 OS 입력기를 거쳐 `EntityInputHandler` 로 들어온다(한글 조합 포함).
            _ => {
                let secret = form.fields[form.active].secret;
                if !handle_edit_key(&mut form.fields[form.active].edit, event, secret, cx) {
                    return;
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    // ---- 타이틀바 ----

    /// 직접 그리는 타이틀바. macOS 는 신호등 버튼이 왼쪽에 남고,
    /// 그 밖의 OS 는 오른쪽에 최소화/최대화/닫기 버튼을 그린다.
    fn titlebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let left_pad = if cfg!(target_os = "macos") { 92.0 } else { 12.0 };
        let mut icons = div().flex().gap(px(2.0));
        for p in Preset::ALL {
            icons = icons.child(self.layout_icon(p, cx));
        }
        // 끌기 영역과 캡션 버튼은 반드시 형제여야 한다. Windows 는 그려진 순서대로 처음 맞는
        // 영역을 쓰기 때문에, 끌기 영역이 버튼을 감싸면 버튼 클릭이 전부 끌기로 처리된다.
        // 툴바 버튼도 끌기 영역의 자식이 아니라 형제로 둔다.
        let bar = div()
            .h(px(40.0))
            .flex_none()
            .flex()
            .items_center()
            .bg(t.toolbar)
            .border_b_1()
            .border_color(t.line)
            .child(
                div()
                    .window_control_area(WindowControlArea::Drag)
                    .h_full()
                    .flex()
                    .flex_none()
                    .items_center()
                    .pl(px(left_pad))
                    .pr(px(10.0))
                    .child(img(self.app_icon.clone()).w(px(20.0)).h(px(20.0)).flex_none()),
            )
            .child(
                widgets::tool_button("toggle-sidebar", t, true)
                    .when(!self.sidebar_collapsed, |d| d.bg(t.sel_inactive))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
                    .child(widgets::icon(Icon::Sidebar, 16.0, t.text)),
            )
            .child(div().window_control_area(WindowControlArea::Drag).flex_1().h_full())
            .child(icons)
            .child(
                div().px(px(10.0)).child(
                    widgets::tool_button("open-settings", t, true)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_settings(cx);
                        }))
                        .child(widgets::icon(Icon::Gear, 16.0, t.text)),
                ),
            );
        #[cfg(not(target_os = "macos"))]
        let bar = {
            let maximized = window.is_maximized();
            let button = |id: &'static str, glyph: Icon, area: WindowControlArea| {
                let close = area == WindowControlArea::Close;
                div()
                    .id(id)
                    .window_control_area(area)
                    .w(px(46.0))
                    .h_full()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .text_color(t.text)
                    .hover(|d| if close { d.bg(rgb(0xe81123)).text_color(rgb(0xffffff)) } else { d.bg(t.sel_inactive) })
                    .active(|d| if close { d.bg(rgb(0xc42b1c)).text_color(rgb(0xffffff)) } else { d.bg(t.press) })
                    .child(widgets::icon(glyph, 10.0, t.text))
            };
            bar.child(button("win-min", Icon::WinMin, WindowControlArea::Min))
                .child(button(
                    "win-max",
                    if maximized { Icon::WinRestore } else { Icon::WinMax },
                    WindowControlArea::Max,
                ))
                .child(button("win-close", Icon::WinClose, WindowControlArea::Close))
        };
        #[cfg(target_os = "macos")]
        let _ = window;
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
            .cursor_pointer()
            .when(on, |d| d.bg(t.accent_soft))
            .hover(|d| d.bg(t.sel_inactive))
            .active(|d| d.bg(t.press))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.apply_preset(preset, cx);
                this.persist();
                cx.notify();
            }))
            .child(icon)
    }

    // ---- 사이드바 ----

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let rail = self.sidebar_collapsed;
        let heading = |s: &str, glyph: Icon| {
            if rail {
                // 접힌 상태에서는 제목 대신 아이콘 하나만 가운데에 둔다.
                div()
                    .mt(px(6.0))
                    .mb(px(4.0))
                    .flex()
                    .justify_center()
                    .child(widgets::icon(glyph, 14.0, t.text2))
            } else {
                div()
                    .mt(px(6.0))
                    .mb(px(4.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text2)
                    .child(widgets::icon(glyph, 12.0, t.text2))
                    .child(s.to_string())
            }
        };
        // 구역 사이 구분선.
        let divider = || div().h(px(1.0)).mx(px(if rail { 6.0 } else { 8.0 })).mt(px(8.0)).bg(t.divider);
        // 펼치면 "아이콘 + 이름", 접으면 글자가 든 아이콘만 보인다.
        let item = |id: String, name: String, fallback: Icon, color: Rgba, icon: Option<Arc<Image>>| {
            let base = div()
                .id(id)
                .flex()
                .items_center()
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(|d| d.bg(t.sel_inactive))
                .active(|d| d.bg(t.press));
            if rail {
                // 펼친 목록과 같은 18px 아이콘. 칸만 넉넉히 두어 누르기 쉽게 한다.
                let base = base.justify_center().py(px(8.0)).tooltip({
                    let name = name.clone();
                    move |_, cx| cx.new(|_| Tip(name.clone())).into()
                });
                match icon {
                    Some(icon) => base.child(img(icon).w(px(18.0)).h(px(18.0))),
                    None => base.child(
                        div().w(px(18.0)).h(px(18.0)).flex().items_center().justify_center().child(widgets::icon(
                            fallback, 15.0, color,
                        )),
                    ),
                }
            } else {
                let base = base.gap(px(8.0)).px(px(8.0)).py(px(4.0));
                let base = match icon {
                    Some(icon) => base.child(img(icon).w(px(18.0)).h(px(18.0)).flex_none()),
                    None => base.child(
                        div().w(px(18.0)).h(px(18.0)).flex_none().flex().items_center().justify_center().child(
                            widgets::icon(fallback, 15.0, color),
                        ),
                    ),
                };
                base
                    .child(div().flex_1().truncate().child(name))
            }
        };

        let accent_soft = t.accent_soft;
        // 지금 보고 있는 폴더(포커스 패널)와 같은 항목은 강조해 어디에 있는지 알려 준다.
        let here = self.pane_location(self.layout.focus());
        let mut favorites = div().flex().flex_col();
        for (i, d) in self.dirs.iter().enumerate() {
            let name = if *d == self.home {
                tr("홈").to_string()
            } else {
                d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| d.display().to_string())
            };
            let loc = Location::local(&d.to_string_lossy());
            let drop_loc = loc.clone();
            favorites = favorites.child(
                item(
                    format!("fav-{i}"),
                    name.clone(),
                    Icon::Folder,
                    t.accent,
                    self.icons.get(d.to_string_lossy().as_ref()).cloned(),
                )
                .when(here.as_ref() == Some(&loc), |d| d.bg(t.accent_soft).text_color(t.accent))
                .on_click(cx.listener({
                    let loc = loc.clone();
                    move |this, ev: &ClickEvent, _, cx| {
                        let focus = this.layout.focus();
                        this.open_location(focus, loc.clone(), ev.modifiers(), cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, _, cx| {
                        let focus = this.layout.focus();
                        this.open_tab_at(focus, loc.clone(), cx);
                    }),
                )
                .on_drag(DraggedFavorite { index: i, label: name.clone() }, |d, _, _, cx| {
                    cx.new(|_| TabGhost(d.label.clone()))
                })
                .drag_over::<DraggedFavorite>(move |style, _, _, _| style.bg(accent_soft))
                .on_drop(cx.listener(move |this, d: &DraggedFavorite, _, cx| this.move_favorite_to(d.index, i, cx)))
                .drag_over::<DraggedItems>(move |style, _, _, _| style.bg(accent_soft))
                .on_drop(cx.listener({
                    let drop_loc = drop_loc.clone();
                    move |this, d: &DraggedItems, window, cx| {
                        this.drop_items(d, drop_loc.clone(), window.modifiers(), cx);
                    }
                }))
                .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(accent_soft))
                .on_drop(cx.listener({
                    let drop_loc = drop_loc.clone();
                    move |this, d: &gpui::ExternalPaths, window, cx| {
                        this.drop_external(d.paths(), None, drop_loc.clone(), window.modifiers(), cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        this.open_menu_kind(ev.position, window, MenuKind::Favorite(i));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ),
            );
        }

        if self.dirs.is_empty() && !rail {
            favorites = favorites.child(
                div().px(px(8.0)).py(px(4.0)).text_size(px(12.0)).text_color(t.text2).child(tr("폴더를 우클릭해 추가하세요")),
            );
        }

        let mut devices = div().flex().flex_col();
        for (i, v) in self.volumes.iter().enumerate() {
            let loc = Location::local(&v.path.to_string_lossy());
            let middle = loc.clone();
            devices = devices.child(
                item(format!("vol-{i}"), v.name.clone(), Icon::Folder, rgb(0x8a8f98), self.icons.get(v.path.to_string_lossy().as_ref()).cloned())
                    .when(here.as_ref() == Some(&loc), |d| d.bg(t.accent_soft).text_color(t.accent))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        let focus = this.layout.focus();
                        this.open_location(focus, loc.clone(), ev.modifiers(), cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, _, cx| {
                            let focus = this.layout.focus();
                            this.open_tab_at(focus, middle.clone(), cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            this.open_menu_kind(ev.position, window, MenuKind::Volume(i));
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            );
        }

        let mut network = div().flex().flex_col();
        for (i, (authority, root)) in self.ftp.connections().into_iter().enumerate() {
            let label = format!("{} · FTP", authority.rsplit('@').next().unwrap_or(&authority));
            network = network.child(item(format!("ftp-{i}"), label, Icon::Network, rgb(0x2fa84f), self.icons.get(NETWORK_ICON).cloned()).when(here.as_ref() == Some(&root), |d| d.bg(t.accent_soft).text_color(t.accent)).on_click(
                cx.listener(move |this, _, _, cx| {
                    let focus = this.layout.focus();
                    this.navigate(focus, root.clone(), cx);
                }),
            ));
        }
        for (i, (authority, root)) in self.sftp.connections().into_iter().enumerate() {
            let label = format!("{} · SFTP", authority.rsplit('@').next().unwrap_or(&authority));
            network = network.child(item(format!("sftp-{i}"), label, Icon::Network, rgb(0x2fa84f), self.icons.get(NETWORK_ICON).cloned()).when(here.as_ref() == Some(&root), |d| d.bg(t.accent_soft).text_color(t.accent)).on_click(
                cx.listener(move |this, _, _, cx| {
                    let focus = this.layout.focus();
                    this.navigate(focus, root.clone(), cx);
                }),
            ));
        }
        let live: Vec<String> = self
            .ftp
            .connections()
            .into_iter()
            .map(|(a, _)| format!("ftp {a}"))
            .chain(self.sftp.connections().into_iter().map(|(a, _)| format!("sftp {a}")))
            .collect();
        for (i, c) in self.saved.iter().enumerate() {
            // 지금 연결되어 있는 서버는 위에 이미 있으므로 건너뛴다.
            if live.iter().any(|l| *l == format!("{} {}@{}:{}", c.proto, c.user, c.host, c.port)) {
                continue;
            }
            let label = format!("{}@{} · {}", c.user, c.host, c.proto.to_uppercase());
            let open = c.clone();
            network = network.child(
                item(format!("saved-{i}"), label, Icon::Star, rgb(0x8a8f98), self.icons.get(NETWORK_ICON).cloned())
                    .on_click(cx.listener(move |this, _, window, cx| this.open_saved(&open, window, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            // 바로 지우지 않고 메뉴를 연다. 제거는 확인을 거친다.
                            this.open_menu_kind(ev.position, window, MenuKind::Saved(i));
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            );
        }
        network = network.child(
            item("ftp-new".into(), tr("새 연결… (FTP·SFTP)").into(), Icon::Plus, rgb(0xe08a00), None)
                .on_click(cx.listener(|this, _, window, cx| this.open_form(window, cx))),
        );

        let width = if rail { SIDEBAR_RAIL } else { self.sidebar_width };
        div()
            .relative()
            .w(px(width))
            .flex_none()
            .flex()
            .flex_col()
            .p(px(8.0))
            .bg(t.sidebar)
            .border_r_1()
            .border_color(t.line)
            .child(heading(tr("즐겨찾기"), Icon::Star))
            .child(favorites)
            .children((!self.volumes.is_empty()).then(divider))
            .children((!self.volumes.is_empty()).then(|| heading(tr("기기"), Icon::Folder)))
            .children((!self.volumes.is_empty()).then_some(devices))
            .child(divider())
            .child(heading(tr("네트워크"), Icon::Network))
            .child(network)
            // 오른쪽 가장자리의 끌기 손잡이.
            .child(
                div()
                    .id("sidebar-resize")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(-3.0))
                    .w(px(6.0))
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.resizing = true;
                            cx.notify();
                        }),
                    ),
            )
    }

    // ---- 분할 트리 ----

    fn node(&self, node: &LayoutNode, path: &[usize], cx: &mut Context<Self>) -> AnyElement {
        match node {
            LayoutNode::Pane(p) => self.pane(p, cx).into_any_element(),
            LayoutNode::Split { axis, children } => {
                let t = self.theme;
                let axis = *axis;
                let mut d = div().relative().flex().size_full().gap(px(SPLIT_GAP)).bg(t.line);
                d = match axis {
                    Axis::Horizontal => d.flex_row(),
                    Axis::Vertical => d.flex_col(),
                };
                // 이 분할의 크기를 재서 분할선을 끌 때 픽셀을 weight 로 바꾸는 데 쓴다.
                let (sizes, key) = (self.split_sizes.clone(), path.to_vec());
                d = d.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, _, _| {
                            sizes.borrow_mut().insert(key.clone(), (bounds.size.width.into(), bounds.size.height.into()));
                        },
                    )
                    .absolute()
                    .size_full(),
                );
                let last = children.len().saturating_sub(1);
                let weights: Vec<f32> = children.iter().map(|c| c.weight).collect();
                for (i, c) in children.iter().enumerate() {
                    let mut item = div().relative().min_w(px(0.0)).min_h(px(0.0));
                    item.style().flex_grow = Some(c.weight);
                    item.style().flex_shrink = Some(1.0);
                    item.style().flex_basis = Some(px(0.0).into());
                    let mut child_path = path.to_vec();
                    child_path.push(i);
                    item = item.child(self.node(&c.node, &child_path, cx));
                    if i < last {
                        let (path, weights) = (path.to_vec(), weights.clone());
                        let handle = div().id(("split", hash_path(&path, i))).absolute();
                        let handle = match axis {
                            Axis::Horizontal => handle.top_0().bottom_0().right(px(-(SPLIT_HANDLE + SPLIT_GAP) / 2.0)).w(px(SPLIT_HANDLE)).cursor_col_resize(),
                            Axis::Vertical => handle.left_0().right_0().bottom(px(-(SPLIT_HANDLE + SPLIT_GAP) / 2.0)).h(px(SPLIT_HANDLE)).cursor_row_resize(),
                        };
                        item = item.child(
                            handle
                                .hover(move |s| s.bg(t.accent_soft))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                        let (w, h) = this.split_sizes.borrow().get(&path).copied().unwrap_or((600.0, 400.0));
                                        let total = if axis == Axis::Horizontal { w } else { h };
                                        let sum: f32 = weights.iter().sum::<f32>().max(0.01);
                                        let pair = weights[i] + weights[i + 1];
                                        let avail = total - SPLIT_GAP * (weights.len() as f32 - 1.0);
                                        let pos = if axis == Axis::Horizontal { e.position.x } else { e.position.y };
                                        if e.click_count >= 2 {
                                            this.layout.set_split_weights(&path, &vec![1.0; weights.len()]);
                                            this.persist();
                                        } else {
                                            this.split_drag = Some(SplitDrag {
                                                path: path.clone(),
                                                index: i,
                                                axis,
                                                start: pos.into(),
                                                weights: weights.clone(),
                                                pair_px: avail * pair / sum,
                                            });
                                        }
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                ),
                        );
                    }
                    d = d.child(item);
                }
                d.into_any_element()
            }
        }
    }

    /// 형식의 아이콘. 아직 없으면 백그라운드에서 가져오도록 걸어 두고 `None` 을 돌려준다.
    /// 가져오면 화면을 다시 그리므로, 그동안은 대체 그림이 보인다.
    fn type_icon(&mut self, key: &str, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        if let Some(icon) = self.type_icons.get(key) {
            return icon.clone();
        }
        if self.type_icons_loading.insert(key.to_string()) {
            let key = key.to_string();
            cx.spawn(async move |this, cx| {
                let k = key.clone();
                let png = cx
                    .background_executor()
                    .spawn(async move { topa_platform::icons::type_icon_png(&k) })
                    .await;
                this.update(cx, |this, cx| {
                    let icon = png.map(|p| Arc::new(Image::from_bytes(ImageFormat::Png, p)));
                    this.type_icons_loading.remove(&key);
                    this.type_icons.insert(key, icon);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        None
    }

    /// 목록의 보이는 범위(`range`)에 해당하는 행들.
    fn rows(
        &mut self,
        id: PaneId,
        entries: &[Entry],
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let focused = self.layout.focus() == id;
        let t = self.theme.for_pane(focused);
        // 창이 비활성이면 포커스 패널의 선택도 회색으로(파란 강조는 활성 창에서만).
        let active = focused && self.window_active;
        let selected = self.selected.get(&id).cloned().unwrap_or_default();
        let col_w = self.col_widths;
        let zoom = self.zoom;
        let inline_rename = self
            .renaming
            .as_ref()
            .filter(|r| !r.create && r.batch.is_empty() && r.pane == id)
            .map(|r| (r.old.clone(), r.ed.text.clone(), r.ed.anchor, r.ed.cursor));
        let pane_w = self.pane_widths.get(&id).copied().unwrap_or(600.0);
        let (show_modified, show_kind, show_size) = visible_columns(pane_w, self.cols(id));
        // 이름 칸에 쓸 수 있는 너비의 어림값(아이콘·여백·다른 열을 뺀 값).
        let name_w = pane_w
            - 76.0
            - [(show_modified, 0), (show_kind, 1), (show_size, 2)]
                .iter()
                .filter(|(on, _)| *on)
                .map(|(_, i)| self.col_widths[*i])
                .sum::<f32>();
        range
            .map(|i| {
                let e = &entries[i];
                let is_dir = e.kind == EntryKind::Dir;
                let icon = self.type_icon(&type_key(e), cx);
                let sel = selected.items.contains(&i);
                let ring = (selected.ring && active).then_some(selected.cursor);
                let (row_bg, row_fg, meta_fg) = match (sel, active) {
                    (true, true) => (Some(t.accent), rgb(0xffffff), rgba(0xffffffcc)),
                    (true, false) => (Some(t.sel_dim), t.text, t.text2),
                    _ if i % 2 == 1 => (Some(t.bg_alt), t.text, t.text2),
                    _ => (None, t.text, t.text2),
                };
                let drag_label = if sel && selected.items.len() > 1 {
                    crate::trf!("{n}개 항목", n = selected.items.len())
                } else {
                    e.name.clone()
                };
                let folder_name = e.name.clone();
                div()
                    .id(("row", i))
                    .w_full()
                    .on_drag(DraggedItems { pane: id, index: i }, move |_, _, _, cx| cx.new(|_| TabGhost(drag_label.clone())))
                    .when(is_dir, |d| {
                        let folder_name2 = folder_name.clone();
                        d.drag_over::<DraggedItems>(move |style, _, _, _| style.bg(t.accent_soft))
                            .on_drop(cx.listener(move |this, d: &DraggedItems, window, cx| {
                                if let Some(dir) = this.pane_location(id) {
                                    this.drop_items(d, dir.join(&folder_name), window.modifiers(), cx);
                                }
                                cx.stop_propagation();
                            }))
                            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(t.accent_soft))
                            .on_drop(cx.listener(move |this, d: &gpui::ExternalPaths, window, cx| {
                                if let Some(dir) = this.pane_location(id) {
                                    this.drop_external(d.paths(), None, dir.join(&folder_name2), window.modifiers(), cx);
                                }
                                cx.stop_propagation();
                            }))
                    })
                    .when(!sel, |d| d.hover(|d| d.bg(Rgba { a: 0.6, ..t.sel_inactive })))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, _| {
                        if *hovered {
                            this.hover_row = Some((id, i));
                        } else if this.hover_row == Some((id, i)) {
                            this.hover_row = None;
                        }
                    }))
                    .relative()
                    .when(ring == Some(i), |d| {
                        d.child(div().absolute().top_0().left_0().size_full().border_1().border_color(if sel && active { rgb(0xffffff) } else { t.accent }))
                    })
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.row_down = true))
                    .flex()
                    .items_center()
                    .px(px(10.0))
                    .py(px(3.0 * zoom))
                    .text_size(px(13.0 * zoom))
                    .text_color(row_fg)
                    .when_some(row_bg, |d, bg| d.bg(bg))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.layout.set_focus(id);
                            let sel = this.selected.entry(id).or_default();
                            if !sel.items.contains(&i) {
                                *sel = Selection { anchor: i, cursor: i, items: BTreeSet::from([i]), ring: false };
                            }
                            this.open_menu(ev.position, window, MenuKind::Items, cx);
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.layout.set_focus(id);
                            if let Some(loc) = this.pane_location(id)
                                && let Some(PaneData::Ready(list)) = this.data.get(&id)
                                && let Some(entry) = list.get(i).cloned()
                            {
                                this.open_in_new_tab(id, &loc, &entry, cx);
                            }
                        }),
                    )
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        this.layout.set_focus(id);
                        let m = ev.modifiers();
                        let command = if cfg!(target_os = "macos") { m.platform } else { m.control };
                        let sel = this.selected.entry(id).or_default();
                        sel.cursor = i;
                        sel.ring = false;
                        if m.shift {
                            let (lo, hi) = (sel.anchor.min(i), sel.anchor.max(i));
                            sel.items = (lo..=hi).collect();
                        } else if command {
                            if !sel.items.remove(&i) {
                                sel.items.insert(i);
                            }
                            sel.anchor = i;
                        } else {
                            sel.items = BTreeSet::from([i]);
                            sel.anchor = i;
                        }
                        if ev.click_count() >= 2
                            && let Some(loc) = this.pane_location(id)
                            && let Some(PaneData::Ready(list)) = this.data.get(&id)
                            && let Some(entry) = list.get(i).cloned()
                        {
                            this.open_entry(id, &loc, &entry, cx);
                        }
                        cx.notify();
                    }))
                    .child(match icon {
                        Some(icon) => img(icon).w(px(18.0 * zoom)).h(px(18.0 * zoom)).flex_none().mr(px(8.0)).into_any_element(),
                        None => div()
                            .w(px(if is_dir { 14.0 } else { 11.0 }))
                            .h(px(if is_dir { 11.0 } else { 14.0 }))
                            .ml(px(2.0))
                            .mr(px(10.0))
                            .flex_none()
                            .rounded(px(2.0))
                            .bg(if is_dir { t.folder } else { t.file })
                            .into_any_element(),
                    })
                                        .child(match inline_rename.as_ref().filter(|(old, ..)| *old == e.name) {
                        Some((_, text, anchor, cursor)) => {
                            let (focus, entity) = (self.main_focus.clone(), cx.entity());
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .h(px(22.0))
                                .px(px(4.0))
                                .flex()
                                .items_center()
                                .overflow_hidden()
                                .rounded(px(4.0))
                                .bg(t.bg)
                                .text_color(t.text)
                                .border_1()
                                .border_color(t.accent)
                                .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
                                .child(edit_line(text, *anchor, *cursor, false, None, &t, 14.0, focus, entity))
                                .into_any_element()
                        }
                        None => div().flex_1().min_w(px(0.0)).truncate().child(middle_ellipsis(&e.name, name_w)).into_any_element(),
                    })
                    .when(show_modified, |d| {
                        d.child(
                            div()
                                .w(px(col_w[0]))
                                .flex_none()
                                .px(px(8.0))
                                .truncate()
                                .text_color(meta_fg)
                                .child(listing::format_modified(e.modified)),
                        )
                    })
                    .when(show_kind, |d| {
                        d.child(
                            div()
                                .w(px(col_w[1]))
                                .flex_none()
                                .px(px(8.0))
                                .truncate()
                                .text_color(meta_fg)
                                .child(listing::type_label(e)),
                        )
                    })
                    .when(show_size, |d| {
                        d.child(
                            div()
                                .w(px(col_w[2]))
                                .flex_none()
                                .px(px(8.0))
                                .flex()
                                .justify_end()
                                .text_color(meta_fg)
                                .child(if is_dir { "".to_string() } else { human_size(e.size) }),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }

    fn pane(&self, pane: &Pane, cx: &mut Context<Self>) -> impl IntoElement {
        let id = pane.id;
        let focused = self.layout.focus() == id;
        let t = self.theme.for_pane(focused);
        let active_pane = focused && self.window_active;
        let target = !focused && self.layout.copy_target() == Some(id);
        let tab = pane.active_tab();
        let loc = tab.location.clone();
        let width = self.pane_widths.get(&id).copied().unwrap_or(600.0);
        let (show_modified, show_kind, show_size) = visible_columns(width, self.cols(id));

        // ---- 탭 줄 ----
        let many = pane.tabs.len() > 1;
        let accent_soft = t.accent_soft;
        let mut tabs = div()
            .flex()
            .flex_none()
            .items_end()
            .gap(px(2.0))
            .h(px(34.0))
            .px(px(8.0))
            .pt(px(6.0))
            // 회색 띠 위에서 활성 탭만 본문과 같은 색으로 이어진다.
            .bg(t.toolbar)
            .overflow_hidden()
            .id(("tab-bar", id as usize))
            .drag_over::<DraggedTab>(move |style, d, _, _| if d.pane != id { style.bg(accent_soft) } else { style })
            .on_drop(cx.listener(move |this, d: &DraggedTab, _, cx| {
                if d.pane != id {
                    this.move_tab_across(d.pane, d.index, id, cx);
                }
            }))
            .drag_over::<DraggedItems>(move |style, _, _, _| style.bg(accent_soft))
            .on_drop(cx.listener(move |this, d: &DraggedItems, _, cx| {
                // 폴더 하나를 탭 막대의 빈 곳에 놓으면 새 탭으로 연다.
                let entries = this.dragged_entries(d);
                if let ([e], Some(dir)) = (entries.as_slice(), this.pane_location(d.pane))
                    && e.kind == EntryKind::Dir
                {
                    this.open_tab_at(id, dir.join(&e.name), cx);
                }
            }))
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(accent_soft))
            .on_drop(cx.listener(move |this, d: &gpui::ExternalPaths, _, cx| {
                // 폴더 하나를 앱 밖에서 탭 막대의 빈 곳에 놓으면 새 탭으로 연다.
                if let [p] = d.paths()
                    && p.is_dir()
                {
                    this.open_tab_at(id, Location::local(&p.to_string_lossy()), cx);
                }
            }))
            // 탭이 없는 빈 줄을 더블클릭하면 새 탭.
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if ev.click_count() >= 2 {
                    this.layout.set_focus(id);
                    this.new_tab(id, cx);
                }
            }));
        // 탭은 왼쪽 칸(휠로 가로 스크롤)에, `+` 는 오른쪽에 고정해서 탭이 많아도 `+` 가 잘리지 않게 한다.
        let tab_scroll = self.tab_scrolls.get(&id).cloned().unwrap_or_default();
        let mut strip = div()
            .id(("tab-strip", id as usize))
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .items_end()
            .gap(px(2.0))
            .overflow_x_scroll()
            .track_scroll(&tab_scroll);
        for (i, tab) in pane.tabs.iter().enumerate() {
            let active = i == pane.active;
            // 같은 이름의 탭이 또 있으면 부모 폴더 이름을 덧붙여 구분한다.
            let name = tab.location.display_name();
            let title = match tab.location.parent() {
                Some(parent) if pane.tabs.iter().enumerate().any(|(j, o)| j != i && o.location.display_name() == name) => {
                    format!("{name} — {}", parent.display_name())
                }
                _ => name,
            };
            let full_path = if tab.location.scheme() == "local" { tab.location.path().to_string() } else { tab.location.as_str().to_string() };
            let slot = (id as usize) << 16 | i;
            let group: gpui::SharedString = format!("tab-{slot}").into();
            let mut item = div()
                .id(("tab", slot))
                .group(group.clone())
                .flex()
                .items_center()
                .gap(px(6.0))
                .h(px(28.0))
                .min_w(px(84.0))
                .max_w(px(180.0))
                .pl(px(10.0))
                // 닫기 버튼이 없을 때(탭이 하나)는 왼쪽과 같은 여백을 둔다.
                .pr(px(if many { 4.0 } else { 10.0 }))
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(t.bg).text_color(t.text).when(active_pane, |d| d.font_weight(FontWeight::SEMIBOLD).border_t_2().border_color(t.accent))
                })
                .when(!active, |d| {
                    d.text_color(t.text2).hover(|d| d.bg(t.bg_alt)).active(|d| d.bg(t.press))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.layout.set_focus(id);
                        this.select_tab(id, i, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, _, cx| {
                        // 가운데 버튼으로 탭 닫기.
                        this.close_tab(id, i, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_drag(
                    DraggedTab { pane: id, index: i, label: tab.location.display_name() },
                    |d, _, _, cx| cx.new(|_| TabGhost(d.label.clone())),
                )
                .drag_over::<DraggedTab>(move |style, _, _, _| style.bg(accent_soft))
                .on_drop(cx.listener(move |this, d: &DraggedTab, _, cx| {
                    if d.pane == id {
                        this.move_tab(id, d.index, i, cx);
                    } else {
                        this.move_tab_across(d.pane, d.index, id, cx);
                    }
                    cx.stop_propagation();
                }))
                .drag_over::<DraggedItems>(move |style, _, _, _| style.bg(accent_soft))
                .on_drop(cx.listener({
                    let dst = tab.location.clone();
                    move |this, d: &DraggedItems, window, cx| {
                        this.drop_items(d, dst.clone(), window.modifiers(), cx);
                        cx.stop_propagation();
                    }
                }))
                .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(accent_soft))
                .on_drop(cx.listener({
                    let dst = tab.location.clone();
                    move |this, d: &gpui::ExternalPaths, window, cx| {
                        this.drop_external(d.paths(), None, dst.clone(), window.modifiers(), cx);
                        cx.stop_propagation();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        this.layout.set_focus(id);
                        this.close_menu();
                        this.open_menu_kind(ev.position, window, MenuKind::Tab(id, i));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .tooltip(move |_, cx| cx.new(|_| Tip(full_path.clone())).into())
                // 원격 위치의 탭은 제목 앞에 네트워크 아이콘을 붙여 로컬 탭과 구분한다.
                .when(tab.location.scheme() != "local", |d| d.child(widgets::icon(Icon::Network, 11.0, if active { t.text } else { t.text2 })))
                .child(div().flex_1().min_w(px(0.0)).truncate().child(title));
            if many {
                // 닫기 버튼은 활성 탭이거나 마우스가 올라간 탭에서만 보인다.
                item = item.child(
                    widgets::tool_button(("tab-close", slot), t, true)
                        .w(px(20.0))
                        .h(px(20.0))
                        .rounded(px(5.0))
                        .when(!active, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
                        .child(widgets::icon(Icon::Close, 10.0, t.text2))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.close_tab(id, i, cx);
                                cx.stop_propagation();
                            }),
                        ),
                );
            }
            strip = strip.child(item);
        }
        tabs = tabs.child(strip).child(
            widgets::tool_button(("tab-new", id as usize), t, true)
                .w(px(24.0))
                .h(px(24.0))
                .mb(px(2.0))
                .child(widgets::icon(Icon::Plus, 12.0, t.text2))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.new_tab(id, cx);
                        cx.stop_propagation();
                    }),
                ),
        );

        // ---- 이동 줄: 뒤로·앞으로·위로·새로고침 + 경로 ----
        let nav_button = |key: &'static str, glyph: Icon, enabled: bool| {
            widgets::tool_button((key, id as usize), t, enabled)
                .child(widgets::icon(glyph, 14.0, t.text))
        };
        let go_back = nav_button("nav-back", Icon::ArrowLeft, tab.can_go_back()).when(tab.can_go_back(), |d| {
            d.on_click(cx.listener(move |this, _, _, cx| {
                this.layout.set_focus(id);
                this.go_back(id, cx);
            }))
        });
        let go_forward =
            nav_button("nav-forward", Icon::ArrowRight, tab.can_go_forward()).when(tab.can_go_forward(), |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.layout.set_focus(id);
                    this.go_forward(id, cx);
                }))
            });
        let can_up = loc.parent().is_some();
        let go_up = nav_button("nav-up", Icon::ArrowUp, can_up).when(can_up, |d| {
            d.on_click(cx.listener(move |this, _, _, cx| {
                this.layout.set_focus(id);
                this.go_up(id, cx);
            }))
        });
        let reload = nav_button("nav-refresh", Icon::Refresh, true).on_click(cx.listener(move |this, _, _, cx| {
            this.layout.set_focus(id);
            this.refresh(id, cx);
        }));

        let editing = self.path_edit.as_ref().filter(|p| p.pane == id);
        let mut path_box = div()
            .id(("path-box", id as usize))
            .flex_1()
            .min_w(px(0.0))
            .h(px(28.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .rounded(px(6.0))
            .bg(t.bg_alt)
            .border_1()
            .border_color(if editing.is_some() { t.accent } else { t.line })
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.layout.set_focus(id);
                    this.close_menu();
                    this.open_menu_kind(ev.position, window, MenuKind::Path);
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        if let Some(edit) = editing {
            let (focus, entity) = (self.main_focus.clone(), cx.entity());
            path_box = path_box.child(edit_line(&edit.ed.text, edit.ed.anchor, edit.ed.cursor, false, None, &t, 14.0, focus, entity));
        } else {
            // 위치의 조상들을 루트부터 늘어놓는다. 조각을 누르면 그 폴더로 이동한다.
            let mut chain = vec![loc.clone()];
            while let Some(parent) = chain.last().and_then(|l| l.parent()) {
                chain.push(parent);
            }
            chain.reverse();
            let remote = loc.scheme() != "local";
            // 원격이면 루트(서버)는 칩 하나로 늘 맨 앞에 보이고, 나머지 조각만 접는다.
            let first = usize::from(remote);
            let mut start = chain.len().saturating_sub(4).max(first);
            // 이름이 길면 더 접어(현재 폴더는 늘 보인다) 오른쪽의 빈 곳이 남게 한다.
            while start + 1 < chain.len() && chain[start..].iter().map(|c| c.display_name().chars().count() + 3).sum::<usize>() > 46 {
                start += 1;
            }
            let last = chain.len() - 1;
            let mut crumbs = div().flex().flex_shrink(1.0).min_w(px(0.0)).overflow_hidden().items_center().gap(px(2.0)).text_size(px(12.0));
            if remote {
                let root = chain[0].clone();
                let (bg, fg) = if active_pane { (t.accent_soft, t.accent) } else { (t.sel_inactive, t.text2) };
                let full = format!("{}://{}", loc.scheme(), loc.authority());
                crumbs = crumbs.child(
                    div()
                        .id(("crumb-server", id as usize))
                        .h(px(20.0))
                        .px(px(7.0))
                        .mr(px(2.0))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .rounded(px(10.0))
                        .cursor_pointer()
                        .bg(bg)
                        .text_color(fg)
                        .hover(|d| d.opacity(0.8))
                        .child(widgets::icon(Icon::Network, 11.0, fg))
                        .child(div().text_size(px(10.0)).font_weight(FontWeight::BOLD).child(loc.scheme().to_uppercase()))
                        .child(loc.server_label())
                        .tooltip(move |_, cx| cx.new(|_| Tip(full.clone())).into())
                        .on_click(cx.listener({
                            let root = root.clone();
                            move |this, ev: &ClickEvent, _, cx| {
                                this.layout.set_focus(id);
                                this.open_location(id, root.clone(), ev.modifiers(), cx);
                                cx.stop_propagation();
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(move |this, _, _, cx| {
                                this.layout.set_focus(id);
                                this.open_tab_at(id, root.clone(), cx);
                                cx.stop_propagation();
                            }),
                        ),
                );
            }
            if start > first {
                // 앞쪽 조각은 접는다. 눌러서 경로를 직접 고치면 전체가 보인다.
                crumbs = crumbs.child(
                    div()
                        .id(("crumb-more", id as usize))
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .text_color(t.text2)
                        .hover(|d| d.bg(t.sel_inactive))
                        .active(|d| d.bg(t.press))
                        .child("…")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.start_path_edit(id, cx);
                            cx.stop_propagation();
                        })),
                );
            }
            for (i, place) in chain.into_iter().enumerate().skip(start) {
                if i > start || remote {
                    crumbs = crumbs.child(widgets::icon(Icon::ChevronRight, 10.0, t.text2));
                }
                let name = place.display_name();
                let go = place.clone();
                crumbs = crumbs.child(
                    div()
                        .id(("crumb", id as usize * 64 + i))
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .text_color(if i == last { t.text } else { t.text2 })
                        .hover(|d| d.bg(t.sel_inactive))
                        .active(|d| d.bg(t.press))
                        .child(name)
                        .on_click(cx.listener({
                            let go = go.clone();
                            move |this, ev: &ClickEvent, _, cx| {
                                this.layout.set_focus(id);
                                this.open_location(id, go.clone(), ev.modifiers(), cx);
                                cx.stop_propagation();
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(move |this, _, _, cx| {
                                this.layout.set_focus(id);
                                this.open_tab_at(id, go.clone(), cx);
                                cx.stop_propagation();
                            }),
                        ),
                );
            }
            path_box = path_box
                .child(crumbs)
                // 조각 오른쪽의 빈 곳을 누르면 경로를 직접 고친다.
                .child(
                    div()
                        .id(("path-blank", id as usize))
                        .flex_1()
                        .flex_shrink_0()
                        .h_full()
                        .min_w(px(32.0))
                        .cursor_text()
                        .on_click(cx.listener(move |this, _, _, cx| this.start_path_edit(id, cx))),
                );
        }
        let nav = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.0))
            .h(px(40.0))
            .px(px(8.0))
            .bg(t.bg)
            .border_b_1()
            .border_color(t.line)
            .child(go_back)
            .child(go_forward)
            .child(go_up)
            .child(reload)
            .child(div().w(px(6.0)).flex_none())
            .child(path_box);

        // ---- 열 머리: 이름 | 수정한 날짜 | 유형 | 크기 ----
        let (sort_key, ascending) = self.sort.get(&id).copied().unwrap_or((SortKey::Name, true));
        let head_cell = |key: SortKey, label: &'static str, col: Option<usize>, right: bool, divider: bool| {
            let sorted = sort_key == key;
            let cell = div()
                .id(("col-head", id as usize * 8 + key as usize))
                .h(px(26.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .cursor_pointer()
                .text_color(if sorted { t.text } else { t.text2 })
                .hover(|d| d.bg(t.sel_inactive))
                .active(|d| d.bg(t.press))
                .when(divider, |d| d.border_l_1().border_color(t.line))
                .when(right, |d| d.justify_end())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.layout.set_focus(id);
                    this.set_sort(id, key, cx);
                }))
                .child(label)
                .when(sorted, |d| {
                    d.child(widgets::icon(if ascending { Icon::ChevronUp } else { Icon::ChevronDown }, 10.0, t.text2))
                });
            match col {
                Some(c) => cell
                    .w(px(self.col_widths[c]))
                    .flex_none()
                    .relative()
                    .child(
                        // 왼쪽 경계의 끌기 손잡이. 두 번 누르면 기본 너비로.
                        div()
                            .id(("col-resize", id as usize * 8 + c))
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(-3.0))
                            .w(px(6.0))
                            .cursor_col_resize()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                    if e.click_count >= 2 {
                                        this.col_widths[c] = topa_platform::settings::DEFAULT_COLUMN_WIDTHS[c];
                                        this.persist();
                                    } else {
                                        this.col_drag = Some((c, e.position.x.into(), this.col_widths[c]));
                                    }
                                    this.row_down = true;
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            ),
                    ),
                None => cell.flex_1().min_w(px(0.0)).pl(px(18.0 * self.zoom + 8.0)),
            }
        };
        let header = div()
            .flex()
            .flex_none()
            .px(px(10.0))
            .text_size(px(11.0))
            .border_b_1()
            .border_color(t.line)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.row_down = true))
            .child(head_cell(SortKey::Name, tr("이름"), None, false, false))
            .when(show_modified, |d| d.child(head_cell(SortKey::Modified, tr("수정한 날짜"), Some(0), false, true)))
            .when(show_kind, |d| d.child(head_cell(SortKey::Kind, tr("유형"), Some(1), false, true)))
            .when(show_size, |d| d.child(head_cell(SortKey::Size, tr("크기"), Some(2), true, true)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.layout.set_focus(id);
                    this.open_menu_kind(ev.position, window, MenuKind::Columns(id));
                    cx.stop_propagation();
                    cx.notify();
                }),
            );

        let entity = cx.entity();
        let mut list = div()
            .flex()
            .flex_col()
            .flex_1()
            .overflow_hidden()
            .relative()
            // Ctrl(맥은 ⌘)+휠은 스크롤 대신 목록을 확대·축소한다.
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let entity = entity.clone();
                        window.on_mouse_event(move |ev: &gpui::ScrollEvent, phase, _, cx| {
                            let command = if cfg!(target_os = "macos") { ev.modifiers.platform } else { ev.modifiers.control };
                            if phase.capture() && command && bounds.contains(&ev.position) {
                                let dy: f32 = match ev.delta {
                                    gpui::ScrollDelta::Pixels(p) => p.y.into(),
                                    gpui::ScrollDelta::Lines(l) => l.y * 40.0,
                                };
                                if dy != 0.0 {
                                    entity.update(cx, |this, cx| this.zoom_list(if dy > 0.0 { 0.05 } else { -0.05 }, cx));
                                }
                                cx.stop_propagation();
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            // 행이나 열 머리가 아닌 빈 곳을 누르면 선택을 비운다(Shift·Cmd/Ctrl 을 누른 채면 그대로 둔다).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    if std::mem::take(&mut this.row_down) {
                        return;
                    }
                    let m = ev.modifiers;
                    let additive = m.shift || m.platform || m.control;
                    if !additive && this.selected.get(&id).is_some_and(|s| !s.items.is_empty()) {
                        this.selected.insert(id, Selection::default());
                        cx.notify();
                    }
                    // 끌면 사각형으로 고른다. 시작점은 스크롤을 뺀 목록 내용 기준으로 기억한다.
                    if let Some(h) = this.scrolls.get(&id) {
                        let state = h.0.borrow();
                        let top: f32 = (state.base_handle.bounds().top() + state.base_handle.offset().y).into();
                        let (x, y): (f32, f32) = (ev.position.x.into(), ev.position.y.into());
                        let base = if additive { this.selected.get(&id).map(|s| s.items.clone()).unwrap_or_default() } else { BTreeSet::new() };
                        drop(state);
                        this.marquee = Some(Marquee { pane: id, start: (x, y - top), cur: ev.position, base });
                    }
                }),
            )
            .child(header);
        let notice = |text: String, color: Rgba| {
            div().px(px(12.0)).py(px(10.0)).text_color(color).child(text)
        };
        match self.data.get(&id) {
            None | Some(PaneData::Loading) => {
                list = list.child(notice(tr("불러오는 중…").into(), t.text2));
            }
            Some(PaneData::Failed(msg)) => {
                list = list.child(notice(msg.clone(), rgb(ERROR_COLOR)));
            }
            Some(PaneData::Ready(entries)) if entries.is_empty() => {
                // 비어 있음·일치 없음은 목록 한가운데에 옅게 한 줄로 보여 준다.
                let text = if self.filter.as_ref().is_some_and(|f| f.pane == id) { tr("일치하는 항목 없음") } else { tr("비어 있음") };
                list = list.child(div().flex_1().flex().items_center().justify_center().text_color(t.text2).child(text));
            }
            Some(PaneData::Ready(entries)) => {
                // 화면에 보이는 행만 만든다. 10만 개짜리 폴더도 한 화면 분량만 그린다.
                let entries = entries.clone();
                list = list.child(
                    uniform_list(
                        ("rows", id as usize),
                        entries.len(),
                        cx.processor(move |this, range: Range<usize>, _, cx| {
                            this.rows(id, &entries, range, cx)
                        }),
                    )
                    .when_some(self.scrolls.get(&id), |l, h| l.track_scroll(h))
                    .flex_1(),
                );
            }
        }

        // 패널은 플랫하다(모서리·그림자 없음). 테두리는 파일을 끌어 올렸을 때만 accent 로 보이고, 평소엔 면색과 같다.
        div()
            .id(("pane", id as usize))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(t.bg)
            .border_1()
            .border_color(t.bg)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.layout.set_focus(id);
                    this.path_edit = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    // 행이 아닌 빈 곳: 선택을 비우고 메뉴를 연다.
                    this.layout.set_focus(id);
                    this.selected.insert(id, Selection::default());
                    this.open_menu(ev.position, window, MenuKind::Background, cx);
                    cx.notify();
                }),
            )
            .drag_over::<DraggedItems>(move |style, _, _, _| style.border_color(t.accent))
            .on_drop(cx.listener(move |this, d: &DraggedItems, window, cx| {
                if let Some(dir) = this.pane_location(id) {
                    this.drop_items(d, dir, window.modifiers(), cx);
                }
            }))
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.border_color(t.accent))
            .on_drop(cx.listener(move |this, d: &gpui::ExternalPaths, window, cx| {
                if let Some(dir) = this.pane_location(id) {
                    this.drop_external(d.paths(), Some(id), dir, window.modifiers(), cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(move |this, _, _, cx| {
                    this.layout.set_focus(id);
                    this.go_back(id, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(move |this, _, _, cx| {
                    this.layout.set_focus(id);
                    this.go_forward(id, cx);
                }),
            )
            .child(tabs)
            .child(nav)
            .child(list)
            .children(self.path_edit.as_ref().filter(|p| p.pane == id && !p.sugg.is_empty()).map(|p| {
                let mut card = div()
                    .id(("path-suggest", id as usize))
                    .absolute()
                    .top(px(75.0))
                    .left(px(46.0))
                    .right(px(8.0))
                    .max_w(px(560.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .bg(t.bg)
                    .border_1()
                    .border_color(t.line)
                    .shadow_lg()
                    .text_size(px(12.5))
                    .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()));
                if p.recent {
                    card = card.child(div().px(px(10.0)).py(px(3.0)).text_size(px(11.0)).text_color(t.text2).child(tr("최근 위치")));
                }
                for (i, text) in p.sugg.iter().enumerate() {
                    let on = p.sel == Some(i);
                    card = card.child(
                        div()
                            .id(("path-suggest-row", i))
                            .h(px(26.0))
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .truncate()
                            .cursor_pointer()
                            .when(on, |d| d.bg(t.accent).text_color(rgb(0xffffff)))
                            .when(!on, |d| d.hover(|d| d.bg(t.sel_inactive)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(p) = this.path_edit.as_mut() {
                                        p.sel = Some(i);
                                        if let Some(text) = p.sugg.get(i).cloned() {
                                            p.ed = Edit::new(&text, false);
                                        }
                                    }
                                    this.commit_path_edit(cx);
                                }),
                            )
                            .child(middle_ellipsis(text, 500.0)),
                    );
                }
                card
            }))
            .children(self.filter.as_ref().filter(|f| f.pane == id).map(|f| {
                let (focus, entity) = (self.main_focus.clone(), cx.entity());
                let shown = match self.data.get(&id) {
                    Some(PaneData::Ready(l)) => l.len(),
                    _ => 0,
                };
                let total = self.unfiltered.get(&id).map_or(shown, |l| l.len());
                div()
                    .id(("filter-bar", id as usize))
                    .h(px(34.0))
                    .flex_none()
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .border_t_1()
                    .border_color(t.line)
                    .text_size(px(12.0))
                    .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
                    .child(widgets::icon(Icon::Search, 13.0, t.accent))
                    .child(edit_line(&f.ed.text, f.ed.anchor, f.ed.cursor, false, Some((tr("이름 필터"), t.text2)), &t, 14.0, focus, entity))
                    .child(div().text_color(t.text2).child(crate::trf!("{shown}/{total}개", shown = shown, total = total)))
                    .child(
                        widgets::tool_button(("filter-close", id as usize), t, true)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.clear_filter(id);
                                cx.notify();
                            }))
                            .child(widgets::icon(Icon::Close, 12.0, t.text2)),
                    )
            }))
            .when(target, |d| {
                d.child(
                    div()
                        .absolute()
                        .right(px(10.0))
                        .top(px(8.0))
                        .px(px(6.0))
                        .rounded(px(8.0))
                        .text_size(px(10.0))
                        .bg(t.accent_soft)
                        .text_color(t.accent)
                        .child(tr("복사 대상")),
                )
            })
    }

    // ---- 접속 창 ----

    fn proto_switch(&self, form: &ConnectForm, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let mut row = div().flex().gap(px(6.0));
        for (i, proto) in [Proto::Ftp, Proto::Sftp].into_iter().enumerate() {
            let on = form.proto == proto;
            row = row.child(
                div()
                    .id(("proto", i))
                    .px(px(12.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .when(on, |d| d.bg(t.accent).text_color(rgb(0xffffff)))
                    .when(!on, |d| d.bg(t.sel_inactive))
                    .child(proto.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = this.form.as_mut() {
                            form.set_proto(proto);
                        }
                        cx.notify();
                    })),
            );
        }
        row
    }

    fn connect_dialog(&self, form: &ConnectForm, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let mut card = div()
            .id("connect-card")
            .track_focus(&self.form_focus)
            .on_key_down(cx.listener(Self::on_form_key))
            .w(px(360.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(18.0))
            .rounded(px(10.0))
            .bg(t.bg)
            .border_1()
            .border_color(t.line)
            .shadow_lg()
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.0)).child(tr("서버 연결")))
            .child(self.proto_switch(form, cx));

        for (i, f) in form.fields.iter().enumerate() {
            if i >= form.visible() {
                break;
            }
            let active = form.active == i;
            let shown = if f.secret { "•".repeat(f.edit.text.chars().count()) } else { f.edit.text.clone() };
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(div().w(px(64.0)).text_color(t.text2).child(f.label))
                    .child(
                        div()
                            .id(("field", i))
                            .flex_1()
                            .h(px(28.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .rounded(px(6.0))
                            .bg(t.bg_alt)
                            .border_1()
                            .border_color(if active { t.accent } else { t.line })
                            .overflow_hidden()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(form) = this.form.as_mut() {
                                    form.active = i;
                                }
                                this.form_focus.focus(window, cx);
                                cx.notify();
                            }))
                            .when(active, |d| {
                                // 입력기가 이 칸에 글자를 넣도록 연결한다.
                                let (focus, entity) = (self.form_focus.clone(), cx.entity());
                                d.child(edit_line(&f.edit.text, f.edit.anchor, f.edit.cursor, f.secret, None, &t, 14.0, focus, entity))
                            })
                            .when(!active, |d| d.child(shown.clone())),
                    ),
            );
        }

        if form.proto == Proto::Sftp {
            card = card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.text2)
                    .child(tr("키 파일(비공개 키 경로)을 적으면 키로 로그인하며, 비밀번호 칸은 키의 암호입니다(없으면 비워 두세요).")),
            );
        }
        let on = form.remember_password;
        card = card.child(
            div()
                .id("form-remember")
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(12.0))
                .text_color(t.text2)
                .cursor_pointer()
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(form) = this.form.as_mut() {
                        form.remember_password = !form.remember_password;
                    }
                    this.form_focus.focus(window, cx);
                    cx.notify();
                }))
                .child(div().text_color(if on { t.accent } else { t.text2 }).child(if on { "☑" } else { "☐" }))
                .child(crate::trf!(
                    "비밀번호를 이 컴퓨터의 보안 저장소에 저장 ({key}+S)",
                    key = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" }
                )),
        );

        if let Some(err) = &form.error {
            card = card.child(div().text_size(px(12.0)).text_color(rgb(ERROR_COLOR)).child(err.clone()));
        }

        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .px(px(14.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .when(primary, |d| d.bg(t.accent).text_color(rgb(0xffffff)))
                .when(!primary, |d| d.bg(t.sel_inactive))
                .child(label)
        };
        card.child(
            div()
                .flex()
                .justify_end()
                .gap(px(8.0))
                .mt(px(4.0))
                .child(button("form-cancel", tr("취소"), false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.form = None;
                        cx.notify();
                    },
                )))
                .child(
                    button("form-ok", if form.busy { tr("연결 중…") } else { tr("연결") }, true)
                        .on_click(cx.listener(|this, _, _, cx| this.submit_form(cx))),
                ),
        )
    }
}

/// 항목의 아이콘 종류. 폴더는 하나, 파일은 확장자별이다.
fn type_key(e: &Entry) -> String {
    if e.kind == EntryKind::Dir {
        return "public.folder".into();
    }
    match e.name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_lowercase(),
        _ => "public.data".into(),
    }
}

/// 마우스를 올렸을 때 나오는 짧은 설명.
struct Tip(String);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(rgb(0x2b2b2e))
            .text_color(rgb(0xffffff))
            .text_size(px(12.0))
            .child(self.0.clone())
    }
}

/// 열 너비. 머리와 행이 같은 값을 쓴다.
const COL_MIN: f32 = 56.0;
const COL_MAX: f32 = 360.0;

/// 패널 너비에 따라 (수정한 날짜, 유형) 열을 보일지. 좁으면 유형, 더 좁으면 수정한 날짜도 숨긴다.
/// 분할 트리를 따라 각 패널의 너비를 어림한다(자식은 같은 비율로 나뉜다).
fn hash_path(path: &[usize], i: usize) -> usize {
    path.iter().fold(i + 1, |h, &p| h.wrapping_mul(31).wrapping_add(p + 1))
}

fn estimate_widths(node: &LayoutNode, width: f32, out: &mut HashMap<PaneId, f32>) {
    match node {
        LayoutNode::Pane(p) => {
            out.insert(p.id, width);
        }
        LayoutNode::Split { axis, children } => {
            let sum: f32 = children.iter().map(|c| c.weight).sum::<f32>().max(0.01);
            for c in children {
                let share = if *axis == Axis::Horizontal { width * c.weight / sum } else { width };
                estimate_widths(&c.node, share, out);
            }
        }
    }
}

fn visible_columns(width: f32, cols: ShowCols) -> (bool, bool, bool) {
    (cols.modified && width >= 380.0, cols.kind && width >= 520.0, cols.size)
}

/// 사용자가 켜 둔 열.
#[derive(Clone, Copy)]
struct ShowCols {
    modified: bool,
    kind: bool,
    size: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Column {
    Modified,
    Kind,
    Size,
}

impl ShowCols {
    fn from_hidden(hidden: &[String]) -> Self {
        let on = |k: &str| !hidden.iter().any(|h| h == k);
        Self { modified: on("modified"), kind: on("kind"), size: on("size") }
    }

    fn toggle(&mut self, col: Column) {
        match col {
            Column::Modified => self.modified = !self.modified,
            Column::Kind => self.kind = !self.kind,
            Column::Size => self.size = !self.size,
        }
    }
}

/// 가로 진행 막대. `fraction` 이 0 이면 크기를 모르는 작업이라 빈 막대만 보인다.
fn progress_bar(t: Theme, fraction: f32, width: f32) -> gpui::Div {
    div()
        .w(px(width))
        .h(px(4.0))
        .flex_none()
        .rounded(px(2.0))
        .bg(t.line)
        .child(div().h_full().w(px(width * fraction)).rounded(px(2.0)).bg(t.accent))
}

/// 대기 중인 작업의 이름표.
fn job_label(j: &Job) -> String {
    match j.entries.as_slice() {
        [e] => e.name.clone(),
        many => crate::trf!("{n}개 항목", n = many.len()),
    }
}

/// 이름이 `width`(px) 안에 안 들어갈 것 같으면 가운데를 `…` 로 줄이고 끝(확장자)을 남긴다.
/// 글자 폭은 어림값(영문 7px, 한글 등 13px)이라 실제보다 조금 일찍 줄일 수 있다.
fn middle_ellipsis(name: &str, width: f32) -> String {
    let w = |c: char| if c.is_ascii() { 7.0 } else { 13.0 };
    let total: f32 = name.chars().map(w).sum();
    if total <= width || width < 80.0 {
        return name.to_string();
    }
    let budget = width - 12.0;
    let chars: Vec<char> = name.chars().collect();
    // 끝에서 확장자와 앞 몇 글자(전체의 약 1/3, 최소 확장자+3)를 남긴다.
    let mut tail = 0.0;
    let mut tail_n = 0;
    let want = (budget / 3.0).max(60.0);
    for &c in chars.iter().rev() {
        if tail + w(c) > want {
            break;
        }
        tail += w(c);
        tail_n += 1;
    }
    let mut head = 0.0;
    let mut head_n = 0;
    for &c in &chars {
        if head + w(c) + tail + 10.0 > budget || head_n + tail_n >= chars.len() {
            break;
        }
        head += w(c);
        head_n += 1;
    }
    if head_n + tail_n >= chars.len() {
        return name.to_string();
    }
    format!("{}…{}", chars[..head_n].iter().collect::<String>(), chars[chars.len() - tail_n..].iter().collect::<String>())
}

/// 1234567 → "1,234,567".
fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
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

impl EntityInputHandler for TopaView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let e = self.editor()?;
        let total = e.text.encode_utf16().count();
        let range = range.start.min(total)..range.end.min(total);
        *adjusted = Some(range.clone());
        Some(e.text[utf16_to_byte(&e.text, range.start)..utf16_to_byte(&e.text, range.end)].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let e = self.editor()?;
        Some(UTF16Selection { range: e.selection(), reversed: e.cursor < e.anchor })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        if let Some(p) = self.palette.as_ref() {
            return p.ed.marked.clone();
        }
        if let Some(p) = self.path_edit.as_ref() {
            return p.ed.marked.clone();
        }
        if let Some(r) = self.renaming.as_ref() {
            return r.ed.marked.clone();
        }
        if self.form.is_none()
            && let Some(f) = self.filter.as_ref()
        {
            return f.ed.marked.clone();
        }
        let form = self.form.as_ref()?;
        form.fields[form.active].edit.marked.clone()
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        if let Some(e) = self.editor() {
            e.marked = None;
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(e) = self.editor() {
            e.insert(&text.replace(['\r', '\n'], ""), range);
            e.marked = None;
        }
        self.refresh_suggestions();
        self.refilter_if_editing(cx);
        if let Some(p) = self.palette.as_mut() {
            p.sel = 0;
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(e) = self.editor() {
            let placed = e.insert(new_text, range);
            e.marked = (!new_text.is_empty()).then_some(placed);
        }
        self.refresh_suggestions();
        self.refilter_if_editing(cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // 후보 창을 입력 칸 근처에 띄우는 데만 쓰인다.
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// 빈 파일을 만든다.
fn create_empty_file(vfs: &dyn topa_core::Vfs, at: &Location) -> Result<(), topa_core::VfsError> {
    vfs.create_write(at)?.finish()
}

/// 되돌리기(`redo` 가 false) 또는 다시 하기. 한 단계의 작업을 실제로 한다.
fn run_op(registry: &VfsRegistry, op: &UndoOp, redo: bool) -> Result<(), topa_core::VfsError> {
    let progress = Progress::default();
    let vfs = |l: &Location| registry.get(l).ok_or_else(|| topa_core::VfsError::new("저장소를 찾을 수 없습니다"));
    match (op, redo) {
        (UndoOp::Rename { dir, from, to }, false) => vfs(dir)?.rename(&dir.join(to), &dir.join(from)),
        (UndoOp::Rename { dir, from, to }, true) => vfs(dir)?.rename(&dir.join(from), &dir.join(to)),
        // 비어 있을 때만 지운다. 그 사이 안에 넣은 것은 건드리지 않는다.
        (UndoOp::NewFolder { path }, false) => vfs(path)?.remove_dir(path),
        (UndoOp::NewFolder { path }, true) => vfs(path)?.make_dir(path),
        (UndoOp::NewFile { path }, false) => {
            let v = vfs(path)?;
            // 그 사이 내용이 들어갔으면 지우지 않는다.
            let parent = path.parent().ok_or_else(|| topa_core::VfsError::new("위치를 찾을 수 없습니다"))?;
            let name = path.display_name();
            let empty = v.list(&parent)?.iter().any(|e| e.name == name && e.kind == EntryKind::File && e.size == 0);
            if empty { v.remove_file(path) } else { Err(topa_core::VfsError::new("내용이 있는 파일이라 지우지 않았습니다")) }
        }
        (UndoOp::NewFile { path }, true) => create_empty_file(vfs(path)?.as_ref(), path),
        (UndoOp::RenameMany { dir, pairs }, false) => {
            let v = vfs(dir)?;
            for (from, to) in pairs.iter().rev() {
                v.rename(&dir.join(to), &dir.join(from))?;
            }
            Ok(())
        }
        (UndoOp::RenameMany { dir, pairs }, true) => {
            let v = vfs(dir)?;
            for (from, to) in pairs {
                v.rename(&dir.join(from), &dir.join(to))?;
            }
            Ok(())
        }
        (UndoOp::Copy { created, .. }, false) => {
            for (loc, kind) in created {
                delete_tree(registry, loc, *kind, &progress)?;
            }
            Ok(())
        }
        (UndoOp::Copy { sources, .. }, true) => {
            for (src, dst, kind) in sources {
                copy_into(registry, src, *kind, dst, &progress)?;
            }
            Ok(())
        }
        (UndoOp::Duplicate { pairs }, false) => {
            for (_, made, kind) in pairs {
                delete_tree(registry, made, *kind, &progress)?;
            }
            Ok(())
        }
        (UndoOp::Duplicate { pairs }, true) => {
            for (src, made, kind) in pairs {
                copy_as(registry, src, *kind, made, &progress)?;
            }
            Ok(())
        }
        (UndoOp::Move { moved }, false) => {
            for (loc, back_to, kind) in moved {
                move_into(registry, loc, *kind, back_to, &progress)?;
            }
            Ok(())
        }
        (UndoOp::Move { moved }, true) => {
            for (loc, back_to, kind) in moved {
                if let Some(dst) = loc.parent() {
                    move_into(registry, &back_to.join(&loc.display_name()), *kind, &dst, &progress)?;
                }
            }
            Ok(())
        }
    }
}

/// 입력 칸 안의 글자·선택·커서를 그리고 입력기와 마우스(클릭·끌기·더블클릭)를 연결한다.
/// 칸의 바탕·테두리·크기는 부르는 쪽이 정한다. 위치는 UTF-16 단위, `secret` 이면 글자마다 점 하나로 보인다.
#[allow(clippy::too_many_arguments)]
fn edit_line(
    text: &str,
    anchor: usize,
    cursor: usize,
    secret: bool,
    placeholder: Option<(&'static str, Rgba)>,
    t: &Theme,
    cursor_h: f32,
    focus: FocusHandle,
    entity: gpui::Entity<TopaView>,
) -> gpui::Div {
    let shown: String = if secret { "•".repeat(text.chars().count()) } else { text.to_string() };
    let at = |u: usize| {
        let before = &text[..utf16_to_byte(text, u)];
        if secret { before.chars().count() * '•'.len_utf8() } else { before.len() }
    };
    let (lo, hi) = (at(anchor.min(cursor)), at(anchor.max(cursor)));
    let source = text.to_string();
    let hit = SharedString::from(shown.clone());
    let mut row = div().flex_1().min_w(px(0.0)).relative().flex().items_center().overflow_hidden();
    row = row.child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
                let style = window.text_style();
                let size = style.font_size.to_pixels(window.rem_size());
                let line = window.text_system().shape_line(hit.clone(), size, &[style.to_run(hit.len())], None);
                // 화면 글자 위치(바이트)를 입력 칸 글자의 UTF-16 위치로 바꾼다.
                let to_utf16 = {
                    let source = source.clone();
                    move |byte: usize| {
                        if secret {
                            source.chars().take(byte / '•'.len_utf8()).map(char::len_utf16).sum()
                        } else {
                            byte_to_utf16(&source, byte)
                        }
                    }
                };
                let index = {
                    let (line, to_utf16) = (line.clone(), to_utf16.clone());
                    move |x: Pixels| to_utf16(line.closest_index_for_x(x - bounds.left()))
                };
                let (down, e1) = (index.clone(), entity.clone());
                window.on_mouse_event(move |ev: &MouseDownEvent, phase, _, cx| {
                    if phase.bubble() && ev.button == MouseButton::Left && bounds.contains(&ev.position) {
                        let (at, count, shift) = (down(ev.position.x), ev.click_count, ev.modifiers.shift);
                        e1.update(cx, |this, cx| this.edit_mouse_down(at, count, shift, cx));
                    }
                });
                let (moved, e2) = (index, entity.clone());
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase.bubble() && ev.pressed_button == Some(MouseButton::Left) {
                        let at = moved(ev.position.x);
                        e2.update(cx, |this, cx| this.edit_mouse_drag(at, cx));
                    }
                });
                let e3 = entity.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase.bubble() && ev.button == MouseButton::Left {
                        e3.update(cx, |this, _| this.edit_drag = false);
                    }
                });
            },
        )
        .absolute()
        .size_full(),
    );
    row = row.child(shown[..lo].to_string());
    if lo == hi {
        row = row.child(div().w(px(1.0)).h(px(cursor_h)).flex_none().bg(t.accent));
        if shown.is_empty()
            && let Some((hint, color)) = placeholder
        {
            row = row.child(div().ml(px(2.0)).text_color(color).child(hint));
        }
    } else {
        row = row.child(div().bg(t.accent).text_color(rgb(0xffffff)).child(shown[lo..hi].to_string()));
    }
    row.child(shown[hi..].to_string())
}

/// 입력 칸 공통 키 처리(선택·단어 이동·복사·붙여넣기·되돌리기). 처리했으면 true.
/// 조합 중인 글자는 입력기가 다루므로 처리하지 않는다. `secret` 이면 복사·잘라내기를 막는다.
fn handle_edit_key(ed: &mut Edit, event: &KeyDownEvent, secret: bool, cx: &mut gpui::App) -> bool {
    let m = &event.keystroke.modifiers;
    let mac = cfg!(target_os = "macos");
    let cmd = if mac { m.platform } else { m.control };
    let word = if mac { m.alt } else { m.control };
    let key = event.keystroke.key.as_str();
    match key {
        // 맥의 ⌘←/→ 는 줄의 처음·끝.
        "left" | "right" if mac && m.platform => ed.edit_key(if key == "left" { "home" } else { "end" }, m.shift, false),
        "backspace" | "delete" | "left" | "right" | "home" | "end" => ed.edit_key(key, m.shift, word),
        "a" if cmd => {
            ed.select_all();
            true
        }
        "c" | "x" if cmd => {
            if !secret {
                let text = if key == "x" { ed.cut() } else { ed.selected_text().map(str::to_string) };
                if let Some(text) = text {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                }
            }
            true
        }
        "v" if cmd => {
            if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                ed.insert(&text.replace(['\r', '\n'], ""), None);
            }
            true
        }
        "z" if cmd && !m.shift => {
            ed.undo();
            true
        }
        "y" if cmd && !mac => {
            ed.redo();
            true
        }
        "z" if cmd => {
            ed.redo();
            true
        }
        _ => false,
    }
}

impl Render for TopaView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        // 화면 캡처용 빌드의 숨은 창은 늘 비활성으로 보고되므로, 그쪽에서는 활성으로 본다(`TOPA_SNAPSHOT_INACTIVE` 로 비활성 모습을 찍는다).
        self.window_active = window.is_window_active() || (cfg!(feature = "snapshot") && std::env::var_os("TOPA_SNAPSHOT_INACTIVE").is_none());
        // 포커스가 어디에도 없으면(창을 처음 열었거나 접속 창을 닫은 뒤) 단축키를 받도록 되돌린다.
        if window.focused(cx).is_none() {
            self.main_focus.focus(window, cx);
        }
        for id in self.layout.pane_ids() {
            self.tab_scrolls.entry(id).or_default();
        }
        let focus = self.layout.focus();
        let count = match self.data.get(&focus) {
            Some(PaneData::Ready(list)) => {
                let mut text = match self.unfiltered.get(&focus) {
                    Some(full) => crate::trf!("{shown}/{total}개 항목", shown = list.len(), total = full.len()),
                    None => crate::trf!("{n}개 항목", n = list.len()),
                };
                // 선택한 항목 수와 파일 크기 합계(폴더는 크기를 모르므로 합치지 않는다).
                let chosen = self.selected_entries(focus);
                if !chosen.is_empty() {
                    let bytes: u64 = chosen.iter().filter(|e| e.kind != EntryKind::Dir).map(|e| e.size).sum();
                    let files = chosen.iter().filter(|e| e.kind != EntryKind::Dir).count();
                    text.push_str(" · ");
                    text.push_str(&if files > 0 {
                        crate::trf!("{n}개 선택 ({size})", n = chosen.len(), size = human_size(bytes))
                    } else {
                        crate::trf!("{n}개 선택", n = chosen.len())
                    });
                }
                if let Some(free) = self.free_space.get(&focus) {
                    text.push_str(" · ");
                    text.push_str(&crate::trf!("여유 {size}", size = human_size(*free)));
                }
                text
            }
            Some(PaneData::Failed(_)) => tr("오류").to_string(),
            _ => tr("불러오는 중").to_string(),
        };
        let busy = self.transfer.is_some();
        if !busy {
            self.transfer_panel = false;
        }
        let bar = self.transfer.as_ref().map(|tr_| {
            let fraction = match tr_.total {
                Some(total) if total > 0 => {
                    (tr_.progress.bytes.load(Ordering::Relaxed) as f32 / total as f32).clamp(0.0, 1.0)
                }
                _ => 0.0,
            };
            progress_bar(t, fraction, 90.0)
        });
        let status = if let Some(t) = &self.transfer {
            let bytes = t.progress.bytes.load(Ordering::Relaxed);
            let files = t.progress.files.load(Ordering::Relaxed);
            let amount = match t.total {
                Some(total) if total > 0 => {
                    format!("{}% ({} / {})", (bytes * 100 / total).min(100), human_size(bytes), human_size(total))
                }
                _ => crate::trf!("{size} · 파일 {files}개 끝", size = human_size(bytes), files = files),
            };
            let cancelling = if t.progress.cancelled() { tr(" · 취소하는 중…") } else { tr(" · Esc 로 취소") };
            let waiting = if self.queue.is_empty() { String::new() } else { crate::trf!(" · 대기 {n}건", n = self.queue.len()) };
            crate::trf!("{verb} 중: {label} · {amount}{waiting}{cancelling}", verb = t.op.verb_ing(), label = t.label, amount = amount, waiting = waiting, cancelling = cancelling)
        } else if let Some(notice) = &self.notice {
            notice.clone()
        } else {
            count
        };
        let update_chip = self.update.as_ref().map(|state| match state {
            UpdateState::Available(u) => div()
                .id("update-chip")
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .bg(t.accent_soft)
                .text_color(t.accent)
                .cursor_pointer()
                .hover(|d| d.bg(t.accent_soft).opacity(0.85))
                .active(|d| d.opacity(0.7))
                .child(crate::trf!("새 버전 {v} · 업데이트", v = u.version))
                .on_click(cx.listener(|this, _, _, cx| this.start_update(cx)))
                .into_any_element(),
            UpdateState::Working(u) => div().child(crate::trf!("{v} 내려받는 중…", v = u.version)).into_any_element(),
        });
        // 패널 너비를 화면 폭에서 균등 분할로 어림해 둔다. 좁은 패널은 열을 줄이는 데 쓴다.
        let side = if self.sidebar_collapsed { SIDEBAR_RAIL } else { self.sidebar_width };
        let avail = (window.viewport_size().width.to_f64() as f32 - side - 12.0).max(200.0);
        self.pane_widths.clear();
        estimate_widths(self.layout.root(), avail, &mut self.pane_widths);
        let root_node = self.layout.root().clone();
        let root = self.node(&root_node, &[], cx);
        let dialog = self.form.as_ref().map(|form| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000059))
                .child(self.connect_dialog(form, cx))
        });
        let confirm = self.confirm_delete.as_ref().map(|p| {
            let local = self.pane_location(p.pane).is_some_and(|l| l.scheme() == "local");
            let can_trash = !p.permanent && local;
            // 휴지통으로 보낼 수 있을 때만 Shift 로 영구 삭제로 바꾼다. 그 밖(원격 등)은 늘 영구 삭제.
            let shift = window.modifiers().shift;
            let permanent = !can_trash || shift;
            let danger = rgb(ERROR_COLOR);
            let (name, is_dir) = match p.entries.as_slice() {
                [e] => (e.name.clone(), e.kind == EntryKind::Dir),
                many => (crate::trf!("{n}개 항목", n = many.len()), false),
            };
            let accent = if permanent { danger } else { t.accent };
            let badge_bg = if permanent { rgba(0xd92d2022) } else { rgba(0x0a64f022) };
            let desc = if permanent {
                tr("영구적으로 삭제합니다. 되돌릴 수 없습니다.").to_string()
            } else {
                tr("휴지통으로 보냅니다. 되돌릴 수 있습니다.").to_string()
            };
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000066))
                .child(
                    div()
                        .w(px(400.0))
                        .max_w(gpui::relative(0.92))
                        .p(px(22.0))
                        .flex()
                        .flex_col()
                        .gap(px(16.0))
                        .rounded(px(12.0))
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.line)
                        .shadow_lg()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(14.0))
                                .child(
                                    div()
                                        .w(px(44.0))
                                        .h(px(44.0))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(22.0))
                                        .bg(badge_bg)
                                        .child(widgets::icon(Icon::Trash, 22.0, accent)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .min_w(px(0.0))
                                        .child(
                                            div()
                                                .text_size(px(16.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(tr("삭제할까요?")),
                                        )
                                        .child(div().h(px(40.0)).overflow_hidden().text_size(px(12.5)).text_color(if permanent { danger } else { t.text2 }).child(desc)),
                                ),
                        )
                        .child(
                            div()
                                .px(px(12.0))
                                .py(px(9.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .rounded(px(8.0))
                                .bg(t.bg_alt)
                                .border_1()
                                .border_color(t.line)
                                .when(is_dir, |d| d.child(widgets::icon(Icon::Folder, 16.0, t.accent)))
                                .child(div().flex_1().min_w(px(0.0)).truncate().child(name)),
                        )
                        // Shift 로 바뀌어도 크기·버튼 자리가 그대로이도록 안내 줄은 늘 같은 높이, 확인 버튼은 고정 너비.
                        .child(
                            div()
                                .h(px(16.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.0))
                                .text_color(t.text2)
                                .child(match (can_trash, shift) {
                                    // 기본 버튼 강조와 Esc 취소는 따로 적지 않고, 영구 삭제로 바꾸는 방법만 알린다.
                                    (true, false) => {
                                        if cfg!(target_os = "macos") { tr("⇧ 영구 삭제") } else { tr("Shift 영구 삭제") }
                                    }
                                    _ => "",
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(8.0))
                                        .child(
                                            widgets::dialog_button("delete-cancel", tr("취소"), "", t.sel_inactive, t.text)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.confirm_delete = None;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            widgets::dialog_button(
                                                "delete-ok",
                                                if permanent { tr("영구 삭제") } else { tr("휴지통으로") },
                                                "",
                                                accent,
                                                rgb(0xffffff),
                                            )
                                            .w(px(104.0))
                                            .justify_center()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if window.modifiers().shift && let Some(p) = this.confirm_delete.as_mut() {
                                                    p.permanent = true;
                                                }
                                                this.confirm_delete_now(cx)
                                            })),
                                        ),
                                ),
                        ),
                )
        });
        let confirm_saved = self.confirm_saved.as_ref().map(|c| {
            let label = format!("{}@{} · {}", c.user, c.host, c.proto.to_uppercase());
            let danger = rgb(ERROR_COLOR);
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000066))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(400.0))
                        .max_w(gpui::relative(0.92))
                        .p(px(22.0))
                        .flex()
                        .flex_col()
                        .gap(px(16.0))
                        .rounded(px(12.0))
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.line)
                        .shadow_lg()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(div().text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD).child(tr("저장된 연결을 제거할까요?")))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(t.text2)
                                        .child(tr("목록과 이 컴퓨터의 보안 저장소에 저장한 비밀번호가 지워집니다.")),
                                ),
                        )
                        .child(
                            div()
                                .px(px(12.0))
                                .py(px(9.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .rounded(px(8.0))
                                .bg(t.bg_alt)
                                .border_1()
                                .border_color(t.line)
                                .child(div().flex_1().min_w(px(0.0)).truncate().child(label)),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.0))
                                .child(widgets::dialog_button("saved-cancel", tr("취소"), "Esc", t.sel_inactive, t.text).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.confirm_saved = None;
                                        cx.notify();
                                    }),
                                ))
                                .child(widgets::dialog_button("saved-ok", tr("제거"), "Enter", danger, rgb(0xffffff)).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        if let Some(c) = this.confirm_saved.take() {
                                            this.remove_saved(&c, cx);
                                        }
                                        cx.notify();
                                    }),
                                )),
                        ),
                )
        });
        let overwrite_dialog = self.confirm_overwrite.as_ref().map(|p| {
            let shown: Vec<&str> = p.names.iter().take(3).map(String::as_str).collect();
            let more = p.names.len().saturating_sub(3);
            let mut list = shown.join(", ");
            if more > 0 {
                list.push_str(&crate::trf!(" 외 {n}개", n = more));
            }
            let button = widgets::dialog_button;
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000059))
                .child(
                    div()
                        .w(px(440.0))
                        .max_w(gpui::relative(0.92))
                        .p(px(18.0))
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .rounded(px(12.0))
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.line)
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(crate::trf!("같은 이름이 {n}개 있습니다", n = p.names.len())),
                        )
                        .child(div().text_color(t.text2).child(list))
                        .child(div().text_color(t.text2).child(
                            tr("덮어쓰면 대상의 같은 이름 파일이 새 파일로 바뀝니다. 건너뛰면 그 항목만 그대로 둡니다."),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .justify_end()
                                .gap(px(8.0))
                                .child(
                                    button("ow-cancel", tr("취소"), "Esc", t.sel_inactive, t.text).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.confirm_overwrite = None;
                                            cx.notify();
                                        }),
                                    ),
                                )
                                .child(
                                    button("ow-skip", tr("건너뛰기"), "S", t.sel_inactive, t.text)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_overwrite(false, cx))),
                                )
                                .child(
                                    button("ow-ok", tr("덮어쓰기"), "Enter", t.accent, rgb(0xffffff))
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_overwrite(true, cx))),
                                ),
                        ),
                )
        });
        let preview = self.preview.as_ref().map(|p| {
            let mono = if cfg!(target_os = "macos") { "Menlo" } else if cfg!(windows) { "Consolas" } else { "DejaVu Sans Mono" };
            let body = match &p.body {
                PreviewBody::Image(image) => div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(10.0))
                    .child(img(image.clone()).w(px(640.0)).h(px(430.0)).object_fit(gpui::ObjectFit::Contain))
                    .into_any_element(),
                PreviewBody::Text(text, cut) => {
                    let lines: Vec<&str> = text.lines().take(PREVIEW_TEXT_LINES).collect();
                    let more = *cut || text.lines().count() > PREVIEW_TEXT_LINES;
                    div()
                        .id("preview-text")
                        .flex_1()
                        .min_h(px(0.0))
                        .p(px(12.0))
                        .overflow_y_scroll()
                        .font_family(mono)
                        .text_size(px(12.0))
                        .children(lines.into_iter().map(|l| div().whitespace_nowrap().child(if l.is_empty() { " ".to_string() } else { l.replace('\t', "    ") })))
                        .when(more, |d| d.child(div().pt(px(8.0)).text_color(t.text2).child("…")))
                        .into_any_element()
                }
                PreviewBody::Info(msg) => div().flex_1().flex().items_center().justify_center().text_color(t.text2).child(msg.clone()).into_any_element(),
            };
            div()
                .id("preview-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000059))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.preview = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("preview-card")
                        .w(px(680.0))
                        .h(px(500.0))
                        .max_w_full()
                        .max_h_full()
                        .flex()
                        .flex_col()
                        .rounded(px(12.0))
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.line)
                        .shadow_lg()
                        .text_size(px(13.0))
                        .text_color(t.text)
                        .overflow_hidden()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .h(px(38.0))
                                .flex_none()
                                .px(px(14.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .border_b_1()
                                .border_color(t.line)
                                .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(p.name.clone()))
                                .child(div().text_size(px(11.0)).text_color(t.text2).child(tr("Space·Esc 로 닫기 · ↑↓ 다른 항목"))),
                        )
                        .child(body),
                )
        });
        let transfer_panel = (self.transfer_panel && self.transfer.is_some()).then(|| {
            let mut card = div()
                .id("transfer-panel")
                .absolute()
                .right(px(12.0))
                .bottom(px(32.0))
                .w(px(360.0))
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .rounded(px(10.0))
                .bg(t.bg)
                .border_1()
                .border_color(t.line)
                .shadow_lg()
                .text_size(px(12.0))
                .text_color(t.text)
                .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()));
            if let Some(a) = self.transfer.as_ref() {
                let bytes = a.progress.bytes.load(Ordering::Relaxed);
                let (fraction, amount) = match a.total {
                    Some(total) if total > 0 => {
                        ((bytes as f32 / total as f32).clamp(0.0, 1.0), format!("{} / {}", human_size(bytes), human_size(total)))
                    }
                    _ => (0.0, crate::trf!("{size} · 파일 {files}개 끝", size = human_size(bytes), files = a.progress.files.load(Ordering::Relaxed))),
                };
                card = card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(crate::trf!("{verb} 중: {label}", verb = a.op.verb_ing(), label = a.label)))
                        .child(progress_bar(t, fraction, 336.0))
                        .child(div().text_color(t.text2).child(amount)),
                );
            }
            for (i, j) in self.queue.iter().enumerate() {
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(div().flex_1().min_w(px(0.0)).truncate().text_color(t.text2).child(crate::trf!("대기: {verb} · {label}", verb = j.op.verb(), label = job_label(j))))
                        .child(
                            widgets::tool_button(("queue-remove", i), t, true)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if i < this.queue.len() {
                                        this.queue.remove(i);
                                    }
                                    cx.notify();
                                }))
                                .child(widgets::icon(Icon::Close, 12.0, t.text2)),
                        ),
                );
            }
            card.child(
                div().flex().justify_end().child(
                    div()
                        .id("transfer-cancel-all")
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .bg(t.sel_inactive)
                        .hover(|d| d.bg(t.press))
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_copy(cx)))
                        .child(tr("모두 취소")),
                ),
            )
        });
        let palette = self.palette.as_ref().map(|p| {
            let (focus, entity) = (self.main_focus.clone(), cx.entity());
            let all = commands();
            let matches = self.palette_matches();
            let sel = p.sel.min(matches.len().saturating_sub(1));
            let shown: Vec<usize> = if p.help { (0..all.len()).collect() } else { matches.clone() };
            // 목록이 길면 선택한 줄이 보이는 10줄만 그린다.
            let start = if p.help { 0 } else { sel.saturating_sub(9) };
            let end = if p.help { shown.len() } else { (start + 10).min(shown.len()) };
            let mut list = div().id("palette-list").flex().flex_col().p(px(6.0)).max_h(px(470.0));
            if p.help {
                list = list.overflow_y_scroll();
            }
            if shown.is_empty() {
                list = list.child(div().p(px(10.0)).text_color(t.text2).child(tr("일치하는 명령이 없습니다")));
            }
            for (row, &ci) in shown.iter().enumerate().take(end).skip(start) {
                let c = &all[ci];
                let active = !p.help && row == sel;
                list = list.child(
                    div()
                        .id(("palette-row", ci))
                        .h(px(28.0))
                        .flex_none()
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .when(active, |d| d.bg(t.accent).text_color(rgb(0xffffff)))
                        .when(!active, |d| d.hover(|d| d.bg(t.sel_inactive)))
                        .on_click(cx.listener(move |this, _, _, cx| this.run_palette_command(ci, cx)))
                        .child(tr(c.name))
                        .child(div().text_size(px(12.0)).text_color(if active { rgb(0xffffff) } else { t.text2 }).child(c.keys())),
                );
            }
            let input = div()
                .h(px(40.0))
                .flex_none()
                .px(px(14.0))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(t.line)
                .child(edit_line(&p.ed.text, p.ed.anchor, p.ed.cursor, false, Some((tr("명령 검색…"), t.text2)), &t, 16.0, focus, entity));
            div()
                .id("palette-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(90.0))
                .bg(rgba(0x00000040))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.palette = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("palette-card")
                        .relative()
                        .w(px(480.0))
                        .flex()
                        .flex_col()
                        .rounded(px(10.0))
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.line)
                        .shadow_lg()
                        .text_size(px(13.0))
                        .text_color(t.text)
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(if p.help {
                            div().h(px(40.0)).flex_none().px(px(14.0)).flex().items_center().border_b_1().border_color(t.line).font_weight(FontWeight::SEMIBOLD).child(tr("단축키"))
                        } else {
                            input
                        })
                        .child(list),
                )
        });
        self.main_window = Some(window.window_handle());
        // 메뉴 상자: 창 밖으로 띄울 수 있으면 상자마다 OS 팝업 창(`menu_popup.rs`), 아니면 창 안에 절대 위치로 그린다.
        let outside = if self.menu.is_some() { self.menu_popup_geometry(window, cx) } else { None };
        let want: Vec<menu_popup::PanelGeo> = outside.clone().unwrap_or_default();
        if want != self.popup_want {
            self.popup_want = want.clone();
            let display = window.display(cx).map(|d| d.id());
            let entity = cx.entity();
            cx.defer(move |app| {
                entity.update(app, |this, cx| this.sync_menu_popups(want, display, cx));
            });
        }
        let menu = self.menu.as_ref().map(|m| {
            let (vw, vh): (f32, f32) = (window.viewport_size().width.into(), window.viewport_size().height.into());
            let mut layer = div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_menu();
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.close_menu();
                        cx.notify();
                    }),
                )
                .on_scroll(cx.listener(|this, _, _, cx| {
                    this.close_menu();
                    cx.notify();
                }));
            if outside.is_none() {
                let geos = self.menu_geometry((f32::from(m.pos.x), f32::from(m.pos.y)), vw, vh);
                for (key, geo) in geos.into_iter().enumerate() {
                    layer = layer.child(self.menu_panel(key, geo, vh, false, cx));
                }
            }
            layer
        });
        let props = self.props.as_ref().map(|p| {
            let mut body = div().flex().flex_col().gap(px(6.0));
            for (label, value) in &p.rows {
                body = body.child(
                    div()
                        .flex()
                        .gap(px(12.0))
                        .child(div().w(px(84.0)).flex_none().text_color(t.text2).child(*label))
                        .child(div().flex_1().min_w(px(0.0)).child(value.clone())),
                );
            }
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000059))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.props = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(420.0))
                        .max_w(gpui::relative(0.92))
                        .p(px(20.0))
                        .flex()
                        .flex_col()
                        .gap(px(14.0))
                        .rounded(px(12.0))
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.line)
                        .shadow_lg()
                        .text_size(px(13.0))
                        .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.0)).truncate().child(crate::trf!("{name} 속성", name = p.title)))
                        .child(body)
                        .child(div().text_size(px(12.0)).text_color(t.text2).child(tr("Enter · Esc 로 닫기"))),
                )
        });
        let rename = self.renaming.as_ref().filter(|r| r.create || !r.batch.is_empty()).map(|r| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000059))
                .child(
                    div()
                        .w(px(380.0))
                        .p(px(18.0))
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .rounded(px(12.0))
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.line)
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(if r.create && r.file {
                            tr("새 파일 만들기").to_string()
                        } else if r.create {
                            tr("새 폴더 만들기").to_string()
                        } else if !r.batch.is_empty() {
                            crate::trf!("{n}개 항목 이름 바꾸기", n = r.batch.len())
                        } else {
                            crate::trf!("'{name}' 이름 바꾸기", name = r.old)
                        }))
                        .child(
                            div()
                                .h(px(28.0))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .rounded(px(6.0))
                                .bg(t.bg_alt)
                                .border_1()
                                .border_color(t.accent)
                                .overflow_hidden()
                                .child({
                                    let (focus, entity) = (self.main_focus.clone(), cx.entity());
                                    edit_line(&r.ed.text, r.ed.anchor, r.ed.cursor, false, None, &t, 14.0, focus, entity)
                                }),
                        )
                        .children((!r.batch.is_empty()).then(|| {
                            // 입력한 기본 이름으로 바뀐 모습을 첫 항목 기준으로 미리 보여 준다.
                            let preview = batch_names(r.ed.text.trim(), &r.batch[..1.min(r.batch.len())]).into_iter().next().unwrap_or_default();
                            div().text_size(px(12.0)).text_color(t.text2).child(crate::trf!("예: {name} … (번호는 선택한 순서, 확장자는 그대로)", name = preview))
                        }))
                        .child(div().text_size(px(12.0)).text_color(t.text2).child(tr("Enter 확인 · Esc 취소"))),
                )
        });
        // 끄는 중인 선택 사각형(목록 좌표를 창 좌표로 되돌려 그린다).
        let marquee_rect = self.marquee.as_ref().and_then(|m| {
            let h = self.scrolls.get(&m.pane)?;
            let state = h.0.borrow();
            let top: f32 = (state.base_handle.bounds().top() + state.base_handle.offset().y).into();
            let (x0, y0) = (m.start.0, m.start.1 + top);
            let (x1, y1): (f32, f32) = (m.cur.x.into(), m.cur.y.into());
            if (x1 - x0).abs() < 3.0 && (y1 - y0).abs() < 3.0 {
                return None;
            }
            Some(
                div()
                    .absolute()
                    .left(px(x0.min(x1)))
                    .top(px(y0.min(y1)))
                    .w(px((x1 - x0).abs()))
                    .h(px((y1 - y0).abs()))
                    .bg(Rgba { a: 0.16, ..t.accent })
                    .border_1()
                    .border_color(t.accent),
            )
        });
        div()
            .id("main")
            .track_focus(&self.main_focus)
            .on_key_down(cx.listener(Self::on_main_key))
            // Shift 를 누르고 떼는 순간 삭제 창의 주 버튼이 바뀌어야 한다.
            .on_modifiers_changed(cx.listener(|this, _, _, cx| {
                if this.confirm_delete.is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(Self::on_main_mouse_move))
            .on_drag_move::<DraggedItems>(cx.listener(|this, e: &gpui::DragMoveEvent<DraggedItems>, window, cx| this.maybe_drag_out(e, window, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                if this.marquee.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| {
                if this.marquee.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    // 목록 안에서 이름을 고치던 중에 다른 곳을 누르면 그대로 확정한다.
                    if this.renaming.as_ref().is_some_and(|r| !r.create) {
                        this.confirm_rename(cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    // 끌기가 끝나면 한 번만 저장한다.
                    if std::mem::take(&mut this.resizing) | this.split_drag.take().is_some() | this.col_drag.take().is_some() {
                        this.persist();
                    }
                }),
            )
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg)
            .text_color(t.text)
            .text_size(px(13.0))
            // 다른 프로그램(탐색기 등)에서 파일을 끌어오는 동안에는 이 창에 실제 마우스 이동이 없다. 직전 입력이 키보드였으면
            // GPUI 가 어떤 요소도 호버되지 않은 것으로 봐서 강조도 놓기도 안 된다. 끌기 이벤트가 만든 이동(왼쪽 버튼 누름 +
            // 진행 중인 끌기)을 한 번 더 보내 입력 방식을 마우스로 되돌린다. 그 뒤로는 조건이 거짓이라 반복되지 않는다.
            .child(
                canvas(
                    |_, _, _| (),
                    |_, _, window, _| {
                        window.on_mouse_event(|event: &MouseMoveEvent, phase, window, cx| {
                            if phase == gpui::DispatchPhase::Capture
                                && event.pressed_button == Some(MouseButton::Left)
                                && cx.has_active_drag()
                                && window.last_input_was_keyboard()
                            {
                                let again = event.clone();
                                window.defer(cx, move |window, cx| {
                                    window.dispatch_event(gpui::PlatformInput::MouseMove(again), cx);
                                });
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
            .child(self.titlebar(window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .when(self.settings.is_none(), |d| d.child(self.sidebar(cx)).child(div().flex_1().min_w(px(0.0)).bg(t.bg).child(root)))
                    .when(self.settings.is_some(), |d| d.child(self.settings_page(cx))),
            )
            .child(
                div()
                    .h(px(26.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .bg(t.toolbar)
                    .border_t_1()
                    .border_color(t.line)
                    .text_size(px(12.0))
                    .text_color(t.text2)
                    .child(
                        div()
                            .id("status")
                            .h_full()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .min_w(px(0.0))
                            .when(busy, |d| {
                                d.cursor_pointer()
                                    .hover(|d| d.text_color(t.text))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.transfer_panel = !this.transfer_panel;
                                        cx.notify();
                                    }))
                            })
                            .children(bar)
                            .child(div().truncate().child(status)),
                    )
                    .children(update_chip),
            )
            .children(dialog)
            .children(confirm)
            .children(confirm_saved)
            .children(overwrite_dialog)
            .children(rename)
            .children(props)
            .children(menu)
            .children(transfer_panel)
            .children(preview)
            .children(palette)
            .children(marquee_rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_plan_waits_before_closing_deeper_submenus() {
        // 열린 길: 최상위 3번 줄 → 그 안의 2번 줄.
        let trail = [3, 2];
        // 펼쳐 둔 줄로 돌아오면 그대로.
        assert_eq!(hover_plan(&trail, 0, 3, true), HoverPlan::Keep);
        assert_eq!(hover_plan(&trail, 1, 2, true), HoverPlan::Keep);
        // 깊은 상자로 가는 길에 다른 줄을 스치면 닫기를 미룬다.
        assert_eq!(hover_plan(&trail, 1, 4, false), HoverPlan::Later);
        assert_eq!(hover_plan(&trail, 0, 5, true), HoverPlan::Later);
        // 같은 번호라도 하위 메뉴가 아닌 줄이면 펼친 줄이 아니다.
        assert_eq!(hover_plan(&trail, 1, 2, false), HoverPlan::Later);
        // 가장 깊은 단계의 다른 줄이나 아무것도 안 열렸을 때는 바로 옮긴다.
        assert_eq!(hover_plan(&trail, 2, 0, true), HoverPlan::Now);
        assert_eq!(hover_plan(&[], 0, 1, true), HoverPlan::Now);
    }

    #[test]
    fn middle_ellipsis_keeps_both_ends() {
        let long = "quarterly-financial-report-final-v2-reviewed.tar.gz";
        let out = middle_ellipsis(long, 220.0);
        assert!(out.contains('…') && out.starts_with("quarterly") && out.ends_with(".tar.gz"), "{out}");
        assert!(out.chars().count() < long.chars().count());
        assert_eq!(middle_ellipsis("a.txt", 220.0), "a.txt");
        assert_eq!(middle_ellipsis(long, 40.0), long);
    }

    fn file(name: &str) -> Entry {
        Entry { name: name.into(), kind: EntryKind::File, size: 1, modified: None, hidden: false }
    }

    #[test]
    fn filter_matches_anywhere_ignoring_case() {
        let list = [file("Report.pdf"), file("notes.txt"), file("REPORT-final.doc")];
        let names: Vec<_> = filter_entries(&list, "report").into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["Report.pdf", "REPORT-final.doc"]);
        assert_eq!(filter_entries(&list, "").len(), 3);
        assert!(filter_entries(&list, "zzz").is_empty());
    }

    #[test]
    fn menu_step_skips_unselectable_and_wraps() {
        let row = Some(NavItem::Row(MenuAction::Open));
        let nav = [row, None, None, row, row, None];
        assert_eq!(menu_step(&nav, None, true), Some(0));
        assert_eq!(menu_step(&nav, None, false), Some(4));
        assert_eq!(menu_step(&nav, Some(0), true), Some(3));
        assert_eq!(menu_step(&nav, Some(4), true), Some(0));
        assert_eq!(menu_step(&nav, Some(0), false), Some(4));
        assert_eq!(menu_step(&nav, Some(3), false), Some(0));
        assert_eq!(menu_step(&[None, None], Some(0), true), None);
        assert_eq!(menu_step(&[], None, true), None);
    }

    #[test]
    fn batch_rename_numbers_and_keeps_extensions() {
        let names = ["a.txt".to_string(), "b.tar.gz".to_string(), "noext".to_string(), ".hidden".to_string()];
        assert_eq!(batch_names("photo", &names), ["photo (1).txt", "photo (2).gz", "photo (3)", "photo (4)"]);
    }

    #[test]
    fn expand_input_handles_home_and_env() {
        let home = Path::new("/home/me");
        unsafe { std::env::set_var("TOPA_T_VAR", "/data") };
        assert_eq!(expand_input("~/x", home), "/home/me/x");
        assert_eq!(expand_input("%TOPA_T_VAR%/y", home), "/data/y");
        assert_eq!(expand_input("%topa_t_var%", home), "/data");
        assert_eq!(expand_input("%NOPE_XYZ%/y", home), "%NOPE_XYZ%/y");
        assert_eq!(expand_input("50%/a", home), "50%/a");
    }

    #[test]
    fn path_suggestions_list_matching_folders() {
        let dir = std::env::temp_dir().join(format!("topa-sugg-{}", std::process::id()));
        for d in ["Alpha", "api", "beta", ".hidden"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(dir.join("afile"), b"x").unwrap();
        let base = dir.display().to_string();
        let sep = std::path::MAIN_SEPARATOR;
        let got = path_suggestions(&format!("{base}{sep}a"), Path::new("/home"));
        assert_eq!(got, [format!("{base}{sep}Alpha{sep}"), format!("{base}{sep}api{sep}")]);
        assert_eq!(path_suggestions(&format!("{base}{sep}"), Path::new("/home")).len(), 3);
        assert!(path_suggestions(&format!("{base}{sep}zzz"), Path::new("/home")).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn marquee_rows() {
        // 행 높이 30, 5행. 내용 기준 y 범위가 걸치는 행만.
        assert_eq!(rows_between(10.0, 95.0, 30.0, 5), Some((0, 3)));
        assert_eq!(rows_between(95.0, 10.0, 30.0, 5), Some((0, 3)));
        assert_eq!(rows_between(-20.0, 40.0, 30.0, 5), Some((0, 1)));
        assert_eq!(rows_between(140.0, 400.0, 30.0, 5), Some((4, 4)));
        assert_eq!(rows_between(200.0, 400.0, 30.0, 5), None);
        assert_eq!(rows_between(-50.0, -10.0, 30.0, 5), None);
        assert_eq!(rows_between(0.0, 10.0, 30.0, 0), None);
    }

    #[test]
    fn type_select_finds_first_prefix_match() {
        let list = [file("alpha"), file("Beta"), file("bravo")];
        assert_eq!(find_prefix(&list, "b"), Some(1));
        assert_eq!(find_prefix(&list, "br"), Some(2));
        assert_eq!(find_prefix(&list, "x"), None);
    }
}
