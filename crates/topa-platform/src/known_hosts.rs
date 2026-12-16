//! 믿는 SFTP 서버의 호스트 키 지문. 한 줄에 `호스트:포트<탭>지문`.
//! 처음 접속할 때 한 번 남기고, 이후 접속에서 지문이 다르면 접속을 거부하는 데 쓴다.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use crate::settings::config_dir;

const FILE: &str = "known_hosts.txt";

pub fn parse(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (host, fp) = line.split_once('\t')?;
            (!host.is_empty() && !fp.is_empty()).then(|| (host.to_string(), fp.trim().to_string()))
        })
        .collect()
}

pub fn load_from(dir: &Path) -> HashMap<String, String> {
    fs::read_to_string(dir.join(FILE)).map(|t| parse(&t)).unwrap_or_default()
}

pub fn append_to(dir: &Path, host: &str, fingerprint: &str) -> io::Result<()> {
    let clean = |s: &str| -> String { s.chars().filter(|c| !c.is_control()).collect() };
    fs::create_dir_all(dir)?;
    let mut f = OpenOptions::new().create(true).append(true).open(dir.join(FILE))?;
    writeln!(f, "{}\t{}", clean(host), clean(fingerprint))
}

pub fn load() -> HashMap<String, String> {
    config_dir().map(|d| load_from(&d)).unwrap_or_default()
}

pub fn append(host: &str, fingerprint: &str) -> io::Result<()> {
    match config_dir() {
        Some(dir) => append_to(&dir, host, fingerprint),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_then_load() {
        let dir = std::env::temp_dir().join(format!("topa-kh-{}", std::process::id()));
        append_to(&dir, "a.example:22", "SHA256:abc").unwrap();
        append_to(&dir, "b.example:2222", "SHA256:def").unwrap();
        let m = load_from(&dir);
        assert_eq!(m["a.example:22"], "SHA256:abc");
        assert_eq!(m.len(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_lines_are_ignored() {
        assert!(parse("nofingerprint\n\tx\nh:1\t\n").is_empty());
    }
}
