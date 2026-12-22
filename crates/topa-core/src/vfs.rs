//! 로컬·원격 저장소를 같은 방식으로 다루기 위한 추상화.
//!
//! 동기 방식으로 목록 조회, 읽기·쓰기 스트림, 폴더 만들기, 파일·빈 폴더 삭제를 정의한다.
//! 비동기 전환과 전송 큐는
//! 원격(SFTP/FTP) 설계를 정한 뒤 확장한다.

use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

/// 저장소 위치. `scheme://path` 형태의 문자열로 표현한다. 예: `local://C:\Users`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Location {
    uri: String,
}

impl Location {
    pub fn new(uri: impl Into<String>) -> Self {
        Self { uri: uri.into() }
    }

    pub fn local(path: &str) -> Self {
        // `D:` 나 `D:이름` 은 그 드라이브의 "현재 폴더" 기준이라 하위 경로가 `D:이름` 으로 이어 붙고 셸이 거부한다.
        // 앱은 늘 절대 경로를 쓰므로 `D:\` 형태로 바로잡는다.
        let b = path.as_bytes();
        if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() && b.get(2).is_none_or(|c| *c != b'\\' && *c != b'/') {
            return Self::new(format!("local://{}:\\{}", &path[..1], &path[2..]));
        }
        Self::new(format!("local://{path}"))
    }

    pub fn as_str(&self) -> &str {
        &self.uri
    }

    /// `scheme://` 앞부분. 구분자가 없으면 `local` 로 본다.
    pub fn scheme(&self) -> &str {
        self.uri.split_once("://").map_or("local", |(scheme, _)| scheme)
    }

    /// `scheme://` 뒤의 경로 부분.
    pub fn path(&self) -> &str {
        self.uri.split_once("://").map_or(self.uri.as_str(), |(_, path)| path)
    }

    /// 원격 위치의 `user@host:port` 부분. 로컬이면 빈 문자열.
    pub fn authority(&self) -> &str {
        if self.scheme() == "local" {
            return "";
        }
        self.path().split_once('/').map_or(self.path(), |(auth, _)| auth)
    }

    /// 서버 칩에 보일 `user@host[:port]`. 그 프로토콜의 기본 포트는 생략한다. 로컬이면 빈 문자열.
    pub fn server_label(&self) -> String {
        let auth = self.authority();
        let default = match self.scheme() {
            "ftp" => "21",
            "sftp" => "22",
            _ => return auth.to_string(),
        };
        match auth.rsplit_once(':') {
            Some((head, port)) if port == default => head.to_string(),
            _ => auth.to_string(),
        }
    }

    /// 원격 위치의 `/` 로 시작하는 경로 부분. 로컬이면 `path()` 와 같다.
    pub fn remote_path(&self) -> &str {
        if self.scheme() == "local" {
            return self.path();
        }
        self.path().find('/').map_or("/", |i| &self.path()[i..])
    }

    /// 위치 바로 아래의 항목.
    pub fn join(&self, name: &str) -> Self {
        if self.scheme() == "local" {
            let joined = Path::new(self.path()).join(name);
            return Self::local(&joined.to_string_lossy());
        }
        let base = self.remote_path().trim_end_matches('/');
        Self::new(format!("{}://{}{}/{}", self.scheme(), self.authority(), base, name))
    }

    /// 상위 위치. 더 올라갈 곳이 없으면 `None`.
    pub fn parent(&self) -> Option<Self> {
        if self.scheme() == "local" {
            return Path::new(self.path())
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| Self::local(&p.to_string_lossy()));
        }
        let path = self.remote_path().trim_end_matches('/');
        let idx = path.rfind('/')?;
        let parent = &path[..idx.max(1)];
        Some(Self::new(format!("{}://{}{}", self.scheme(), self.authority(), parent)))
    }

    /// 화면에 표시할 마지막 이름. 루트이면 호스트 또는 경로 전체.
    pub fn display_name(&self) -> String {
        let path = if self.scheme() == "local" { self.path() } else { self.remote_path() };
        let name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("");
        if name.is_empty() && self.scheme() != "local" {
            return self.authority().rsplit('@').next().unwrap_or("/").to_string();
        }
        if name.is_empty() { "/".to_string() } else { name.to_string() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    /// 마지막으로 고친 시각. 알 수 없으면 `None`.
    pub modified: Option<std::time::SystemTime>,
    /// 기본 목록에서 숨길 항목인지. 규칙은 `Vfs` 마다 다르다(점 이름, Windows 는 속성).
    pub hidden: bool,
}

/// 이름이 `.` 으로 시작하면 숨김인 관례(macOS·Linux·원격 서버).
pub fn is_dot_hidden(name: &str) -> bool {
    name.starts_with('.')
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VfsError {
    message: String,
}

impl VfsError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl fmt::Display for VfsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for VfsError {}

/// scheme 별 `Vfs` 구현을 모아 위치에 맞는 것을 찾아 준다.
#[derive(Default, Clone)]
pub struct VfsRegistry {
    map: HashMap<String, Arc<dyn Vfs>>,
}

impl VfsRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, vfs: Arc<dyn Vfs>) {
        self.map.insert(vfs.scheme().to_string(), vfs);
    }

    pub fn get(&self, location: &Location) -> Option<Arc<dyn Vfs>> {
        self.map.get(location.scheme()).cloned()
    }
}

/// 파일에 쓰는 쪽. `finish` 로 끝을 알려야 원격 전송이 정상 종료된다.
pub trait FileWriter: Write + Send {
    fn finish(self: Box<Self>) -> Result<(), VfsError>;
}

fn unsupported<T>() -> Result<T, VfsError> {
    Err(VfsError::new("이 위치에서는 지원하지 않는 작업입니다"))
}

pub trait Vfs: Send + Sync {
    /// 이 구현이 처리하는 scheme. 예: `local`, `sftp`.
    fn scheme(&self) -> &str;

    fn list(&self, location: &Location) -> Result<Vec<Entry>, VfsError>;

    /// 파일 내용을 읽는 스트림.
    fn open_read(&self, _location: &Location) -> Result<Box<dyn Read + Send>, VfsError> {
        unsupported()
    }

    /// 새 파일을 만들어 쓰는 스트림. 이미 있으면 덮어쓴다(덮어쓸지는 호출하는 쪽이 정한다).
    fn create_write(&self, _location: &Location) -> Result<Box<dyn FileWriter>, VfsError> {
        unsupported()
    }

    fn make_dir(&self, _location: &Location) -> Result<(), VfsError> {
        unsupported()
    }

    fn remove_file(&self, _location: &Location) -> Result<(), VfsError> {
        unsupported()
    }

    /// 같은 저장소 안에서 이름(또는 위치)을 바꾼다. 대상이 이미 있으면 실패해야 한다.
    fn rename(&self, _from: &Location, _to: &Location) -> Result<(), VfsError> {
        unsupported()
    }

    /// 비어 있는 폴더를 지운다.
    fn remove_dir(&self, _location: &Location) -> Result<(), VfsError> {
        unsupported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_drive_letter_becomes_root() {
        assert_eq!(Location::local("D:").path(), "D:\\");
        assert_eq!(Location::local("d:").path(), "d:\\");
        assert_eq!(Location::local("D:\\x").path(), "D:\\x");
        assert_eq!(Location::local("D:03_Dev\\07").path(), "D:\\03_Dev\\07");
        assert_eq!(Location::local("C:/x").path(), "C:/x");
        assert_eq!(Location::local("/tmp").path(), "/tmp");
    }

    #[test]
    fn location_splits_scheme_and_path() {
        let loc = Location::new("sftp://host/home/a");
        assert_eq!(loc.scheme(), "sftp");
        assert_eq!(loc.path(), "host/home/a");
    }

    #[test]
    fn server_label_drops_default_port() {
        assert_eq!(Location::new("ftp://demo@host:21/a").server_label(), "demo@host");
        assert_eq!(Location::new("sftp://demo@host:22/").server_label(), "demo@host");
        assert_eq!(Location::new("ftp://demo@host:2121/").server_label(), "demo@host:2121");
        assert_eq!(Location::new("sftp://demo@host:21/").server_label(), "demo@host:21");
        assert_eq!(Location::local("/tmp").server_label(), "");
    }

    #[test]
    fn remote_join_parent_and_names() {
        let root = Location::new("ftp://demo@host:21/");
        assert_eq!(root.authority(), "demo@host:21");
        assert_eq!(root.remote_path(), "/");
        assert_eq!(root.parent(), None);
        assert_eq!(root.display_name(), "host:21");

        let pub_dir = root.join("pub");
        assert_eq!(pub_dir.as_str(), "ftp://demo@host:21/pub");
        let rel = pub_dir.join("releases");
        assert_eq!(rel.as_str(), "ftp://demo@host:21/pub/releases");
        assert_eq!(rel.display_name(), "releases");
        assert_eq!(rel.parent().unwrap(), pub_dir);
        assert_eq!(pub_dir.parent().unwrap(), root);
    }

    #[test]
    #[cfg(unix)]
    fn local_join_and_parent() {
        let loc = Location::local("/Users/a");
        assert_eq!(loc.join("b").path(), "/Users/a/b");
        assert_eq!(loc.parent().unwrap().path(), "/Users");
        assert_eq!(Location::local("/").parent(), None);
        assert_eq!(loc.display_name(), "a");
    }

    #[test]
    #[cfg(windows)]
    fn local_join_and_parent() {
        let loc = Location::local("C:\\Users\\a");
        assert_eq!(loc.join("b").path(), "C:\\Users\\a\\b");
        assert_eq!(loc.parent().unwrap().path(), "C:\\Users");
        assert_eq!(Location::local("C:\\").parent(), None);
        assert_eq!(loc.display_name(), "a");
    }

    #[test]
    fn local_location_round_trips() {
        let loc = Location::local("C:\\Users");
        assert_eq!(loc.scheme(), "local");
        assert_eq!(loc.path(), "C:\\Users");
    }
}
