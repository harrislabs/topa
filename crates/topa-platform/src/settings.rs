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

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub sidebar_collapsed: bool,
    /// 펼쳤을 때의 사이드바 너비.
    pub sidebar_width: f32,
    /// 마지막으로 쓴 레이아웃 프리셋 이름.
    pub preset: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { sidebar_collapsed: false, sidebar_width: 208.0, preset: "grid".into() }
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
                "preset" if !value.is_empty() => s.preset = value.to_string(),
                _ => {}
            }
        }
        s
    }

    pub fn render(&self) -> String {
        format!(
            "sidebar_collapsed={}\nsidebar_width={}\npreset={}\n",
            self.sidebar_collapsed, self.sidebar_width, self.preset
        )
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
    use super::*;

    #[test]
    fn round_trip() {
        let s = Settings { sidebar_collapsed: true, sidebar_width: 301.5, preset: "cols3".into() };
        assert_eq!(Settings::parse(&s.render()), s);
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
        let s = Settings { sidebar_collapsed: true, sidebar_width: 250.0, preset: "rows2".into() };
        s.save_to(&dir).unwrap();
        assert_eq!(Settings::load_from(&dir), s);
        assert_eq!(Settings::load_from(&dir.join("nope")), Settings::default());
        fs::remove_dir_all(&dir).unwrap();
    }
}
