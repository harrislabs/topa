//! 사이드바 즐겨찾기 폴더. 설정 폴더의 `favorites.txt` 에 한 줄에 경로 하나씩 둔다.
//!
//! 파일이 없으면 "아직 정하지 않음"(`None`)이고, 있으면 비어 있어도 사용자가 정한 목록이다.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::settings::config_dir;

const FILE: &str = "favorites.txt";

pub fn parse(text: &str) -> Vec<PathBuf> {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect()
}

pub fn render(list: &[PathBuf]) -> String {
    let mut out = String::new();
    for p in list {
        // 줄바꿈이 든 이름은 한 줄에 담을 수 없으므로 건너뛴다.
        let s = p.to_string_lossy();
        if s.chars().any(|c| c.is_control()) {
            continue;
        }
        out.push_str(&s);
        out.push('\n');
    }
    out
}

/// 파일이 없거나 읽을 수 없으면 `None`.
pub fn load_from(dir: &Path) -> Option<Vec<PathBuf>> {
    fs::read_to_string(dir.join(FILE)).ok().map(|t| parse(&t))
}

pub fn save_to(dir: &Path, list: &[PathBuf]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{FILE}.tmp"));
    fs::write(&tmp, render(list))?;
    fs::rename(&tmp, dir.join(FILE))
}

pub fn load() -> Option<Vec<PathBuf>> {
    config_dir().and_then(|d| load_from(&d))
}

pub fn save(list: &[PathBuf]) -> io::Result<()> {
    match config_dir() {
        Some(dir) => save_to(&dir, list),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_order_and_spaces() {
        let list = vec![PathBuf::from("/a b/c"), PathBuf::from("/d")];
        assert_eq!(parse(&render(&list)), list);
    }

    #[test]
    fn blank_lines_are_ignored_and_empty_list_is_a_list() {
        assert_eq!(parse("\n  \n/x\n"), vec![PathBuf::from("/x")]);
        let dir = std::env::temp_dir().join(format!("topa-fav-{}", std::process::id()));
        assert_eq!(load_from(&dir), None);
        save_to(&dir, &[]).unwrap();
        assert_eq!(load_from(&dir), Some(Vec::new()));
        let _ = fs::remove_dir_all(&dir);
    }
}
