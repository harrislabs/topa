//! 로컬·원격 저장소를 같은 방식으로 다루기 위한 추상화.
//!
//! 지금은 동기 목록 조회만 정의한다. 비동기 전환, 전송 큐, 쓰기 연산은
//! 원격(SFTP/FTP) 설계를 정한 뒤 확장한다.

use std::fmt;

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

pub trait Vfs {
    /// 이 구현이 처리하는 scheme. 예: `local`, `sftp`.
    fn scheme(&self) -> &str;

    fn list(&self, location: &Location) -> Result<Vec<Entry>, VfsError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_splits_scheme_and_path() {
        let loc = Location::new("sftp://host/home/a");
        assert_eq!(loc.scheme(), "sftp");
        assert_eq!(loc.path(), "host/home/a");
    }

    #[test]
    fn local_location_round_trips() {
        let loc = Location::local("C:\\Users");
        assert_eq!(loc.scheme(), "local");
        assert_eq!(loc.path(), "C:\\Users");
    }
}
