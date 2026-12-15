//! FTP 용 `Vfs` 구현.
//!
//! 위치는 `ftp://user@host:port/path` 형태다. 비밀번호는 위치(URI)에 넣지 않고
//! 연결을 만든 `FtpProfile` 로만 들고 있으며, 지금은 메모리에만 보관한다.

use std::collections::HashMap;
use std::net::ToSocketAddrs;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use suppaftp::FtpStream;
use suppaftp::list::File;
use topa_core::{Entry, EntryKind, Location, Vfs, VfsError};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtpProfile {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

impl FtpProfile {
    /// `user@host:port`. 위치의 authority 와 같은 값이다.
    pub fn authority(&self) -> String {
        format!("{}@{}:{}", self.user, self.host, self.port)
    }

    pub fn root(&self) -> Location {
        Location::new(format!("ftp://{}/", self.authority()))
    }
}

struct Session {
    profile: FtpProfile,
    stream: Option<FtpStream>,
}

impl Session {
    fn open(profile: &FtpProfile) -> Result<FtpStream, VfsError> {
        let addr = (profile.host.as_str(), profile.port)
            .to_socket_addrs()
            .map_err(|e| VfsError::new(format!("주소를 찾지 못했습니다: {e}")))?
            .next()
            .ok_or_else(|| VfsError::new("주소를 찾지 못했습니다"))?;
        let mut stream = FtpStream::connect_timeout(addr, CONNECT_TIMEOUT)
            .map_err(|e| VfsError::new(format!("연결 실패: {e}")))?;
        stream
            .login(profile.user.as_str(), profile.password.as_str())
            .map_err(|e| VfsError::new(format!("로그인 실패: {e}")))?;
        Ok(stream)
    }

    fn list(&mut self, path: &str) -> Result<Vec<String>, VfsError> {
        // 끊긴 연결이면 한 번 다시 연결해서 재시도한다.
        for attempt in 0..2 {
            if self.stream.is_none() {
                self.stream = Some(Self::open(&self.profile)?);
            }
            let stream = self.stream.as_mut().expect("방금 연결함");
            match stream.list(Some(path)) {
                Ok(lines) => return Ok(lines),
                Err(e) if attempt == 1 => return Err(VfsError::new(format!("목록 조회 실패: {e}"))),
                Err(_) => self.stream = None,
            }
        }
        unreachable!("두 번째 시도에서 반환한다")
    }
}

#[derive(Default)]
pub struct FtpVfs {
    sessions: Mutex<HashMap<String, Arc<Mutex<Session>>>>,
}

impl FtpVfs {
    pub fn new() -> Self {
        Self::default()
    }

    /// 접속해 로그인까지 확인하고, 이후 `list` 가 쓸 세션으로 등록한다.
    /// 성공하면 서버 루트 위치를 돌려준다.
    pub fn connect(&self, profile: FtpProfile) -> Result<Location, VfsError> {
        let stream = Session::open(&profile)?;
        let root = profile.root();
        let session = Session { profile: profile.clone(), stream: Some(stream) };
        self.sessions
            .lock()
            .expect("세션 목록 잠금")
            .insert(profile.authority(), Arc::new(Mutex::new(session)));
        Ok(root)
    }

    /// 등록된 접속(authority, 루트 위치) 목록.
    pub fn connections(&self) -> Vec<(String, Location)> {
        let sessions = self.sessions.lock().expect("세션 목록 잠금");
        let mut out: Vec<_> = sessions
            .values()
            .map(|s| {
                let p = &s.lock().expect("세션 잠금").profile;
                (p.authority(), p.root())
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

impl Vfs for FtpVfs {
    fn scheme(&self) -> &str {
        "ftp"
    }

    fn list(&self, location: &Location) -> Result<Vec<Entry>, VfsError> {
        let session = self
            .sessions
            .lock()
            .expect("세션 목록 잠금")
            .get(location.authority())
            .cloned()
            .ok_or_else(|| VfsError::new("연결되지 않은 서버입니다"))?;
        let lines = session.lock().expect("세션 잠금").list(location.remote_path())?;

        let mut out = Vec::new();
        for line in lines {
            let Ok(file) = File::try_from(line.as_str()) else { continue };
            let name = file.name();
            if name == "." || name == ".." {
                continue;
            }
            out.push(Entry {
                name: name.to_string(),
                kind: if file.is_directory() { EntryKind::Dir } else { EntryKind::File },
                size: file.size() as u64,
            });
        }
        Ok(out)
    }
}
