//! 사용자 설정 저장. 설정 폴더 위치는 OS 마다 다르다.
//!
//! 형식은 한 줄에 `키=값` 이다. 모르는 키와 깨진 줄은 무시하고, 없는 키는 기본값을 쓴다.
//! 그래서 새 버전이 키를 추가하거나 옛 파일을 읽어도 안전하다.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 설정 폴더. `TOPA_CONFIG_DIR` 환경 변수가 있으면 그것을 쓴다.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("TOPA_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if cfg!(windows) {
        env("APPDATA").map(|d| d.join("topa"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|d| d.join("Library/Application Support/topa"))
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| env("HOME").map(|d| d.join(".config")))
            .map(|d| d.join("topa"))
    }
}

/// 로그를 줄일 때 남길 부분의 시작 위치: 중간 이후 첫 줄 처음. 한글 같은 여러 바이트 글자 한가운데를 자르지 않는다.
fn log_keep_from(text: &str) -> usize {
    let mut cut = text.len() / 2;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    text[cut..].find('\n').map_or(cut, |i| cut + i + 1)
}

/// 설정 폴더의 로그 파일 끝에 한 줄을 덧붙인다. 너무 커지면(64KB) 앞쪽 절반을 버린다. 실패는 무시한다.
pub fn append_log(file: &str, line: &str) {
    let Some(dir) = config_dir() else { return };
    let _ = fs::create_dir_all(&dir);
    let path = dir.join(file);
    if fs::metadata(&path).is_ok_and(|m| m.len() > 64 * 1024)
        && let Ok(text) = fs::read_to_string(&path)
    {
        let _ = fs::write(&path, &text[log_keep_from(&text)..]);
    }
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
}

/// 패널 하나의 탭. 로컬 폴더만 저장한다(원격은 다시 접속해야 하므로).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneTabs {
    /// `paths` 안에서의 활성 탭 번호.
    pub active: usize,
    pub paths: Vec<String>,
    /// 이 패널에서 감춘 열. `None` 이면 따로 정하지 않은 것(전역 `hidden_columns` 를 따른다).
    pub hidden_columns: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub sidebar_collapsed: bool,
    /// 펼쳤을 때의 사이드바 너비.
    pub sidebar_width: f32,
    /// 마지막으로 쓴 레이아웃 프리셋 이름.
    pub preset: String,
    /// 패널 순서대로 저장한 탭.
    pub panes: Vec<PaneTabs>,
    /// 실행할 때 새 버전이 있는지 확인할지.
    pub check_updates: bool,
    /// 우클릭 메뉴를 앱 창 밖(OS 팝업 창)으로 띄운다.
    pub menu_outside: bool,
    /// 보이는 폴더가 바뀌면 자동으로 다시 읽는다.
    pub auto_refresh: bool,
    /// 우클릭 전에 탐색기 메뉴를 미리 읽어 둔다.
    pub shell_prefetch: bool,
    /// 탐색기 메뉴를 읽기 전에 지난번 항목을 먼저 보인다.
    pub shell_recall: bool,
    /// 탐색기 메뉴 안전 모드: 우클릭할 때 말고는 셸 확장을 부르지 않는다(미리 띄운 호스트·웜업·미리 읽기 끔).
    pub shell_safe: bool,
    /// 우클릭에 탐색기 항목을 넣을지(읽기가 너무 오래 걸리면 자동으로 꺼진다).
    pub shell_items: bool,
    /// 목록에서 감춘 열(`modified`, `kind`, `size`). 이름 열은 항상 보인다.
    pub hidden_columns: Vec<String>,
    /// 화면 언어. `system`(OS 설정을 따름), `ko`, `en` 중 하나.
    pub language: String,
    /// 이름이 `.` 으로 시작하는 숨김 항목을 목록에 보일지.
    pub show_hidden: bool,
    /// 수정한 날짜·유형·크기 열의 너비.
    pub column_widths: [f32; 3],
    /// 목록 확대 배율(1.0 이 기본).
    pub zoom: f32,
    /// 최근 방문한 위치(새것이 앞). 경로 입력 중 F4 로 고른다.
    pub recent: Vec<String>,
}

/// 확대 배율의 범위.
pub const ZOOM_RANGE: (f32, f32) = (0.8, 1.8);

/// 기억하는 최근 위치의 최대 개수.
pub const RECENT_KEPT: usize = 20;

/// 열 너비의 기본값(수정한 날짜, 유형, 크기).
pub const DEFAULT_COLUMN_WIDTHS: [f32; 3] = [140.0, 100.0, 84.0];

impl Default for Settings {
    fn default() -> Self {
        Self {
            sidebar_collapsed: false,
            sidebar_width: 208.0,
            preset: "grid".into(),
            panes: Vec::new(),
            check_updates: true,
            menu_outside: true,
            auto_refresh: true,
            // 검증되지 않은 Windows 동작이라 기본은 꺼 둔다. 설정에서 켠다.
            shell_prefetch: false,
            shell_recall: false,
            shell_safe: false,
            shell_items: true,
            hidden_columns: Vec::new(),
            language: "system".into(),
            show_hidden: false,
            column_widths: DEFAULT_COLUMN_WIDTHS,
            zoom: 1.0,
            recent: Vec::new(),
        }
    }
}

impl Settings {
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let value = value.trim();
            match key.trim() {
                "sidebar_collapsed" => {
                    if let Ok(v) = value.parse() {
                        s.sidebar_collapsed = v;
                    }
                }
                "sidebar_width" => {
                    if let Ok(v) = value.parse::<f32>() {
                        if v.is_finite() {
                            s.sidebar_width = v;
                        }
                    }
                }
                "column_widths" => {
                    let w: Vec<f32> = value.split(',').filter_map(|v| v.trim().parse().ok()).collect();
                    if w.len() == 3 && w.iter().all(|v| v.is_finite() && *v > 0.0) {
                        s.column_widths = [w[0], w[1], w[2]];
                    }
                }
                "zoom" => {
                    if let Ok(v) = value.parse::<f32>()
                        && v.is_finite()
                    {
                        s.zoom = v.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
                    }
                }
                "recent" if !value.is_empty() && s.recent.len() < RECENT_KEPT => s.recent.push(value.to_string()),
                "show_hidden" => {
                    if let Ok(v) = value.parse() {
                        s.show_hidden = v;
                    }
                }
                "check_updates" => {
                    if let Ok(v) = value.parse() {
                        s.check_updates = v;
                    }
                }
                "menu_outside" => {
                    if let Ok(v) = value.parse() {
                        s.menu_outside = v;
                    }
                }
                "auto_refresh" => {
                    if let Ok(v) = value.parse() {
                        s.auto_refresh = v;
                    }
                }
                "shell_prefetch" => {
                    if let Ok(v) = value.parse() {
                        s.shell_prefetch = v;
                    }
                }
                "shell_items" => {
                    if let Ok(v) = value.parse() {
                        s.shell_items = v;
                    }
                }
                "shell_safe" => {
                    if let Ok(v) = value.parse() {
                        s.shell_safe = v;
                    }
                }
                "shell_recall" => {
                    if let Ok(v) = value.parse() {
                        s.shell_recall = v;
                    }
                }
                "hidden_columns" => {
                    s.hidden_columns =
                        value.split(',').map(str::trim).filter(|c| !c.is_empty()).map(String::from).collect();
                }
                "language" if matches!(value, "system" | "ko" | "en") => s.language = value.to_string(),
                "preset" if !value.is_empty() => s.preset = value.to_string(),
                // `pane=활성 번호<탭>경로<탭>경로…`. 줄 순서가 패널 순서다.
                "pane" => {
                    let mut it = value.split('\t');
                    let active = it.next().and_then(|a| a.parse().ok()).unwrap_or(0);
                    let paths: Vec<String> = it.filter(|p| !p.is_empty()).map(String::from).collect();
                    s.panes.push(PaneTabs { active, paths, hidden_columns: None });
                }
                // `pane_hidden=kind,size`. 직전 `pane` 줄의 감춘 열이다.
                "pane_hidden" => {
                    if let Some(p) = s.panes.last_mut() {
                        p.hidden_columns =
                            Some(value.split(',').map(str::trim).filter(|c| !c.is_empty()).map(String::from).collect());
                    }
                }
                _ => {}
            }
        }
        s
    }

    pub fn render(&self) -> String {
        let mut out = format!(
            "sidebar_collapsed={}\nsidebar_width={}\npreset={}\ncheck_updates={}\n",
            self.sidebar_collapsed, self.sidebar_width, self.preset, self.check_updates
        );
        out.push_str(&format!("language={}\n", self.language));
        if self.show_hidden {
            out.push_str("show_hidden=true\n");
        }
        if !self.menu_outside {
            out.push_str("menu_outside=false\n");
        }
        if !self.auto_refresh {
            out.push_str("auto_refresh=false\n");
        }
        if self.shell_prefetch {
            out.push_str("shell_prefetch=true\n");
        }
        if self.shell_recall {
            out.push_str("shell_recall=true\n");
        }
        if self.shell_safe {
            out.push_str("shell_safe=true\n");
        }
        if !self.shell_items {
            out.push_str("shell_items=false\n");
        }
        if (self.zoom - 1.0).abs() > 0.001 {
            out.push_str(&format!("zoom={}\n", self.zoom));
        }
        for r in &self.recent {
            let clean: String = r.chars().filter(|c| !c.is_control()).collect();
            out.push_str(&format!("recent={clean}\n"));
        }
        if self.column_widths != DEFAULT_COLUMN_WIDTHS {
            let w = self.column_widths;
            out.push_str(&format!("column_widths={},{},{}\n", w[0], w[1], w[2]));
        }
        if !self.hidden_columns.is_empty() {
            out.push_str(&format!("hidden_columns={}\n", self.hidden_columns.join(",")));
        }
        for pane in &self.panes {
            out.push_str(&format!("pane={}", pane.active));
            for path in &pane.paths {
                let clean: String = path.chars().filter(|c| !c.is_control()).collect();
                out.push('\t');
                out.push_str(&clean);
            }
            out.push('\n');
            if let Some(h) = &pane.hidden_columns {
                out.push_str(&format!("pane_hidden={}\n", h.join(",")));
            }
        }
        out
    }

    /// 파일이 없거나 읽을 수 없으면 기본값.
    pub fn load_from(dir: &Path) -> Self {
        fs::read_to_string(dir.join("settings.txt")).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    /// 임시 파일에 쓴 뒤 바꿔치기해서, 쓰다 끊겨도 기존 파일이 깨지지 않게 한다.
    pub fn save_to(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let tmp = dir.join("settings.txt.tmp");
        fs::write(&tmp, self.render())?;
        fs::rename(&tmp, dir.join("settings.txt"))
    }

    pub fn load() -> Self {
        config_dir().map(|d| Self::load_from(&d)).unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        match config_dir() {
            Some(dir) => self.save_to(&dir),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shell_items_default_on_and_saved_only_when_off() {
        assert!(Settings::parse("").shell_items);
        assert!(!Settings::parse("shell_items=false\n").shell_items);
        assert!(!Settings::default().render().contains("shell_items"));
    }

    #[test]
    fn log_trim_never_splits_a_korean_char() {
        // 가운데가 3바이트 글자 한가운데에 걸리는 모든 길이에서 패닉하지 않아야 한다.
        for n in 1..40 {
            let text = format!("a{}\n{}", "한".repeat(n), "글".repeat(n));
            let from = log_keep_from(&text);
            assert!(text.is_char_boundary(from));
        }
    }

    use super::*;

    #[test]
    fn round_trip() {
        let s = Settings {
            sidebar_collapsed: true,
            sidebar_width: 301.5,
            preset: "cols3".into(),
            panes: vec![
                PaneTabs { active: 1, paths: vec!["/a b".into(), "/c".into()], hidden_columns: Some(vec!["size".into()]) },
                PaneTabs::default(),
            ],
            check_updates: false,
            menu_outside: false,
            auto_refresh: false,
            shell_prefetch: true,
            shell_recall: true,
            shell_safe: true,
            shell_items: false,
            hidden_columns: vec!["kind".into(), "size".into()],
            language: "en".into(),
            show_hidden: true,
            column_widths: [150.0, 90.0, 70.0],
            zoom: 1.3,
            recent: vec!["/a b".into(), "/c=d".into()],
        };
        assert_eq!(Settings::parse(&s.render()), s);
    }

    #[test]
    fn pane_columns_and_legacy_global() {
        let s = Settings::parse("hidden_columns=kind\npane=0\t/a\npane_hidden=\npane=0\t/b\n");
        assert_eq!(s.hidden_columns, vec!["kind".to_string()]);
        assert_eq!(s.panes[0].hidden_columns, Some(vec![]));
        assert_eq!(s.panes[1].hidden_columns, None);
    }

    #[test]
    fn broken_and_unknown_lines_fall_back_to_defaults() {
        let s = Settings::parse("zzz\nsidebar_width=abc\nfuture_key=1\nsidebar_collapsed=true\n=\npreset=\n");
        assert!(s.sidebar_collapsed);
        assert_eq!(s.sidebar_width, Settings::default().sidebar_width);
        assert_eq!(s.preset, "grid");
        assert_eq!(Settings::parse(""), Settings::default());
    }

    #[test]
    fn save_and_load_through_a_directory() {
        let dir = std::env::temp_dir().join(format!("topa-settings-{}", std::process::id()));
        let s = Settings { sidebar_collapsed: true, sidebar_width: 250.0, preset: "rows2".into(), ..Settings::default() };
        s.save_to(&dir).unwrap();
        assert_eq!(Settings::load_from(&dir), s);
        assert_eq!(Settings::load_from(&dir.join("nope")), Settings::default());
        fs::remove_dir_all(&dir).unwrap();
    }
}
