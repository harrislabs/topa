//! 저장해 둔 원격 접속 정보. 비밀번호는 저장하지 않는다(접속할 때마다 입력).
//!
//! 한 줄에 `프로토콜<탭>호스트<탭>포트<탭>사용자`. 깨진 줄은 무시한다.

use std::fs;
use std::io;
use std::path::Path;

use crate::settings::config_dir;

const MAX_SAVED: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedConnection {
    /// `ftp` 또는 `sftp`.
    pub proto: String,
    pub host: String,
    pub port: u16,
    pub user: String,
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

pub fn parse_list(text: &str) -> Vec<SavedConnection> {
    text.lines()
        .filter_map(|line| {
            let mut it = line.split('\t');
            let (proto, host, port, user) = (it.next()?, it.next()?, it.next()?, it.next()?);
            if !matches!(proto, "ftp" | "sftp") || host.is_empty() {
                return None;
            }
            Some(SavedConnection {
                proto: proto.into(),
                host: host.into(),
                port: port.parse().ok()?,
                user: user.into(),
            })
        })
        .collect()
}

pub fn render_list(list: &[SavedConnection]) -> String {
    list.iter()
        .map(|c| format!("{}\t{}\t{}\t{}\n", c.proto, clean(&c.host), c.port, clean(&c.user)))
        .collect()
}

/// `conn` 을 맨 앞으로 올린다. 같은 서버·사용자가 이미 있으면 합치고, 개수는 제한한다.
pub fn remember(list: &mut Vec<SavedConnection>, conn: SavedConnection) {
    list.retain(|c| *c != conn);
    list.insert(0, conn);
    list.truncate(MAX_SAVED);
}

pub fn load_from(dir: &Path) -> Vec<SavedConnection> {
    fs::read_to_string(dir.join("connections.txt")).map(|t| parse_list(&t)).unwrap_or_default()
}

pub fn save_to(dir: &Path, list: &[SavedConnection]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join("connections.txt.tmp");
    fs::write(&tmp, render_list(list))?;
    fs::rename(&tmp, dir.join("connections.txt"))
}

pub fn load() -> Vec<SavedConnection> {
    config_dir().map(|d| load_from(&d)).unwrap_or_default()
}

pub fn save(list: &[SavedConnection]) -> io::Result<()> {
    match config_dir() {
        Some(dir) => save_to(&dir, list),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(host: &str, user: &str) -> SavedConnection {
        SavedConnection { proto: "sftp".into(), host: host.into(), port: 22, user: user.into() }
    }

    #[test]
    fn round_trip_and_broken_lines() {
        let list = vec![c("a.example", "me"), c("b.example", "you")];
        assert_eq!(parse_list(&render_list(&list)), list);
        assert_eq!(parse_list("x\n\tft\nftp\th\tnotaport\tu\nhttp\th\t1\tu\n"), vec![]);
    }

    #[test]
    fn remember_moves_to_front_without_duplicates() {
        let mut list = vec![c("a", "u"), c("b", "u")];
        remember(&mut list, c("b", "u"));
        assert_eq!(list, vec![c("b", "u"), c("a", "u")]);
        for i in 0..30 {
            remember(&mut list, c(&format!("h{i}"), "u"));
        }
        assert_eq!(list.len(), MAX_SAVED);
        assert_eq!(list[0].host, "h29");
    }

    #[test]
    fn save_and_load_through_a_directory() {
        let dir = std::env::temp_dir().join(format!("topa-saved-{}", std::process::id()));
        let list = vec![c("a.example", "me")];
        save_to(&dir, &list).unwrap();
        assert_eq!(load_from(&dir), list);
        fs::remove_dir_all(&dir).unwrap();
    }
}
