//! SFTP(SSH) 용 `Vfs` 구현.
//!
//! 위치는 `sftp://user@host:port/path` 형태다. 비밀번호는 위치에 넣지 않고 `SftpProfile` 로만
//! 들고 있으며, 지금은 메모리에만 보관한다.
//!
//! `Vfs` 는 동기 trait 이라, 내부에 작은 tokio 런타임을 두고 `block_on` 으로 호출한다.
//! 호출하는 쪽(UI 의 백그라운드 스레드)은 그냥 블로킹 함수로 보면 된다.
//!
//! 호스트 키: 처음 본 지문을 믿고 기억해 두며(처음 접속 때 한 번), 이후 접속에서 지문이 달라지면
//! 거부한다. 지문을 파일에 남기는 일은 호출하는 쪽이 `SftpVfs::with_known_hosts` 의 콜백으로 맡는다.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use russh::client;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh_sftp::client::SftpSession;
use russh_sftp::client::fs::File as RemoteFile;
use russh_sftp::protocol::FileType;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::Mutex;
use tokio::time::timeout;
use topa_core::{Entry, EntryKind, FileWriter, Location, Vfs, VfsError};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, PartialEq, Eq)]
pub struct SftpProfile {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// 비밀번호 로그인이면 비밀번호, 키 파일 로그인이면 키의 암호(없으면 빈 문자열).
    pub password: String,
    /// 비공개 키 파일 경로. 있으면 키로 로그인한다.
    pub key_path: Option<String>,
}

// 비밀번호가 로그에 찍히지 않게 직접 구현한다.
impl std::fmt::Debug for SftpProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SftpProfile")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &"***")
            .field("key_path", &self.key_path)
            .finish()
    }
}

impl SftpProfile {
    /// `user@host:port`. 위치의 authority 와 같은 값이다.
    pub fn authority(&self) -> String {
        format!("{}@{}:{}", self.user, self.host, self.port)
    }

    fn host_id(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// 새 호스트의 지문을 알리는 콜백(`호스트:포트`, 지문).
type NewHostFn = Box<dyn Fn(&str, &str) + Send + Sync>;

/// 믿고 있는 호스트 키 지문 목록.
struct HostKeys {
    known: StdMutex<HashMap<String, String>>,
    on_new: Option<NewHostFn>,
}

/// 서버가 보여 준 호스트 키 지문을 확인하는 핸들러.
struct Client {
    host_id: String,
    pins: Arc<HostKeys>,
    /// 저장된 지문과 달라서 거부했으면 켠다.
    changed: Arc<AtomicBool>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        let mut known = self.pins.known.lock().expect("지문 목록 잠금");
        match known.get(&self.host_id) {
            Some(saved) if *saved == fingerprint => Ok(true),
            Some(_) => {
                self.changed.store(true, Ordering::SeqCst);
                Ok(false)
            }
            None => {
                if let Some(on_new) = &self.pins.on_new {
                    on_new(&self.host_id, &fingerprint);
                }
                known.insert(self.host_id.clone(), fingerprint);
                Ok(true)
            }
        }
    }
}

/// 살아 있는 접속. `handle` 은 연결을 붙들고 있으려고 들고만 있다.
struct Conn {
    _handle: client::Handle<Client>,
    sftp: Arc<SftpSession>,
}

struct Session {
    profile: SftpProfile,
    pins: Arc<HostKeys>,
    conn: Mutex<Option<Conn>>,
}

impl Session {
    async fn open(&self) -> Result<Conn, VfsError> {
        let p = &self.profile;
        let config = Arc::new(client::Config {
            keepalive_interval: Some(Duration::from_secs(30)),
            keepalive_max: 3,
            ..Default::default()
        });
        let changed = Arc::new(AtomicBool::new(false));
        let handler = Client { host_id: p.host_id(), pins: self.pins.clone(), changed: changed.clone() };

        let mut handle = timeout(
            CONNECT_TIMEOUT,
            client::connect(config, (p.host.as_str(), p.port), handler),
        )
        .await
        .map_err(|_| VfsError::new("연결 시간이 초과되었습니다"))?
        .map_err(|e| {
            if changed.load(Ordering::SeqCst) {
                VfsError::new(
                    "서버의 호스트 키가 이전에 저장한 것과 다릅니다. 서버를 바꾼 것이 맞다면 설정 폴더의 known_hosts.txt 에서 그 서버 줄을 지우세요",
                )
            } else {
                VfsError::new(format!("연결 실패: {e}"))
            }
        })?;

        let login = async {
            match &p.key_path {
                None => handle.authenticate_password(p.user.clone(), p.password.clone()).await,
                Some(path) => {
                    let passphrase = (!p.password.is_empty()).then_some(p.password.as_str());
                    let key = russh::keys::load_secret_key(path, passphrase)
                        .map_err(|e| russh::Error::from(std::io::Error::other(format!("키 파일을 읽지 못했습니다: {e}"))))?;
                    // RSA 키는 서버가 받는 해시 방식을 물어보고, 그 밖의 키는 해시를 쓰지 않는다.
                    let hash = if key.algorithm().is_rsa() {
                        handle.best_supported_rsa_hash().await?.flatten()
                    } else {
                        None
                    };
                    handle
                        .authenticate_publickey(p.user.clone(), PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                        .await
                }
            }
        };
        let auth = timeout(HANDSHAKE_TIMEOUT, login)
            .await
            .map_err(|_| VfsError::new("로그인 시간이 초과되었습니다"))?
            .map_err(|e| VfsError::new(format!("로그인 실패: {e}")))?;
        if !auth.success() {
            return Err(VfsError::new(if p.key_path.is_some() {
                "로그인 실패: 서버가 이 키를 받아 주지 않습니다"
            } else {
                "로그인 실패: 사용자 또는 비밀번호가 맞지 않습니다"
            }));
        }

        let channel = handle
            .channel_open_session()
            .await
            .map_err(|e| VfsError::new(format!("채널을 열지 못했습니다: {e}")))?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|e| VfsError::new(format!("SFTP 를 시작하지 못했습니다: {e}")))?;
        let sftp = SftpSession::new(channel.into_stream())
            .await
            .map_err(|e| VfsError::new(format!("SFTP 를 시작하지 못했습니다: {e}")))?;
        sftp.set_timeout(REQUEST_TIMEOUT.as_secs());
        Ok(Conn { _handle: handle, sftp: Arc::new(sftp) })
    }

    /// 쓸 수 있는 SFTP 채널. 없으면 새로 연결한다.
    async fn sftp(&self) -> Result<Arc<SftpSession>, VfsError> {
        let mut slot = self.conn.lock().await;
        if slot.is_none() {
            *slot = Some(self.open().await?);
        }
        Ok(slot.as_ref().expect("방금 연결함").sftp.clone())
    }

    /// 실패한 채널을 버린다. 그 사이 다른 호출이 새로 연결했다면 건드리지 않는다.
    async fn discard(&self, failed: &Arc<SftpSession>) {
        let mut slot = self.conn.lock().await;
        if slot.as_ref().is_some_and(|c| Arc::ptr_eq(&c.sftp, failed)) {
            *slot = None;
        }
    }

    async fn list(&self, path: &str) -> Result<Vec<Entry>, VfsError> {
        // 끊긴 연결이면 한 번 다시 연결해서 재시도한다.
        for attempt in 0..2 {
            let sftp = self.sftp().await?;
            match list_dir(&sftp, path).await {
                Ok(entries) => return Ok(entries),
                Err(ListError::Server(msg)) => return Err(VfsError::new(msg)),
                Err(ListError::Connection(msg)) => {
                    self.discard(&sftp).await;
                    if attempt == 1 {
                        return Err(VfsError::new(msg));
                    }
                }
            }
        }
        unreachable!("두 번째 시도에서 반환한다")
    }
}

enum ListError {
    /// 서버가 요청을 거절함(폴더 없음, 권한 없음 등). 다시 연결해도 같다.
    Server(String),
    /// 연결이 끊김. 다시 연결해 볼 만하다.
    Connection(String),
}

fn classify(err: russh_sftp::client::error::Error) -> ListError {
    use russh_sftp::client::error::Error;
    match err {
        Error::Status(status) => ListError::Server(format!("목록 조회 실패: {}", status.error_message)),
        other => ListError::Connection(format!("목록 조회 실패: {other}")),
    }
}

async fn list_dir(sftp: &SftpSession, path: &str) -> Result<Vec<Entry>, ListError> {
    let mut out = Vec::new();
    for item in sftp.read_dir(path).await.map_err(classify)? {
        let name = item.file_name();
        if name == "." || name == ".." {
            continue;
        }
        let meta = item.metadata();
        let (is_dir, size) = match item.file_type() {
            FileType::Dir => (true, 0),
            // 심볼릭 링크는 가리키는 대상을 따라가 폴더인지 본다. 깨진 링크는 파일로 둔다.
            FileType::Symlink => match sftp.metadata(item.path()).await {
                Ok(target) => (target.is_dir(), target.len()),
                Err(_) => (false, 0),
            },
            _ => (false, meta.len()),
        };
        out.push(Entry {
            hidden: topa_core::is_dot_hidden(&name),
            name,
            kind: if is_dir { EntryKind::Dir } else { EntryKind::File },
            size,
            modified: meta.modified().ok(),
        });
    }
    Ok(out)
}

pub struct SftpVfs {
    runtime: Runtime,
    pins: Arc<HostKeys>,
    sessions: StdMutex<HashMap<String, Arc<Session>>>,
}

impl Default for SftpVfs {
    fn default() -> Self {
        Self::new()
    }
}

impl SftpVfs {
    pub fn new() -> Self {
        Self::with_known_hosts(HashMap::new(), |_, _| {})
    }

    /// 믿는 호스트 키 지문(`호스트:포트` → 지문)을 미리 넣어 만든다.
    /// 처음 보는 호스트의 지문은 `on_new` 로 알려 주므로, 호출하는 쪽이 파일에 남기면 된다.
    pub fn with_known_hosts(
        known: HashMap<String, String>,
        on_new: impl Fn(&str, &str) + Send + Sync + 'static,
    ) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("topa-sftp")
            .enable_all()
            .build()
            .expect("tokio 런타임 생성");
        Self {
            runtime,
            pins: Arc::new(HostKeys { known: StdMutex::new(known), on_new: Some(Box::new(on_new)) }),
            sessions: StdMutex::default(),
        }
    }

    /// 접속해 로그인까지 확인하고, 이후 `list` 가 쓸 세션으로 등록한다.
    /// 성공하면 서버의 시작 폴더(홈) 위치를 돌려준다.
    pub fn connect(&self, profile: SftpProfile) -> Result<Location, VfsError> {
        let authority = profile.authority();
        let session = Arc::new(Session {
            profile,
            pins: self.pins.clone(),
            conn: Mutex::new(None),
        });
        let home = self.runtime.block_on(async {
            let sftp = session.sftp().await?;
            sftp.canonicalize(".")
                .await
                
                .map_err(|e| VfsError::new(format!("시작 폴더를 확인하지 못했습니다: {e}")))
        })?;
        let home = if home.starts_with('/') { home } else { format!("/{home}") };
        self.sessions.lock().expect("세션 목록 잠금").insert(authority.clone(), session);
        Ok(Location::new(format!("sftp://{authority}{home}")))
    }

    /// 등록된 접속(authority, 위치) 목록. 위치는 접속 당시의 시작 폴더가 아니라 서버 루트다.
    pub fn connections(&self) -> Vec<(String, Location)> {
        let sessions = self.sessions.lock().expect("세션 목록 잠금");
        let mut out: Vec<_> = sessions
            .keys()
            .map(|a| (a.clone(), Location::new(format!("sftp://{a}/"))))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

impl Vfs for SftpVfs {
    fn scheme(&self) -> &str {
        "sftp"
    }

    fn list(&self, location: &Location) -> Result<Vec<Entry>, VfsError> {
        let session = self
            .sessions
            .lock()
            .expect("세션 목록 잠금")
            .get(location.authority())
            .cloned()
            .ok_or_else(|| VfsError::new("연결되지 않은 서버입니다"))?;
        self.runtime.block_on(session.list(location.remote_path()))
    }

    fn open_read(&self, location: &Location) -> Result<Box<dyn Read + Send>, VfsError> {
        let session = self.session_for(location)?;
        let file = self.runtime.block_on(async {
            let sftp = session.sftp().await?;
            sftp.open(location.remote_path())
                .await
                .map_err(|e| VfsError::new(format!("다운로드 실패: {e}")))
        })?;
        Ok(Box::new(SftpFile { rt: self.runtime.handle().clone(), file }))
    }

    fn create_write(&self, location: &Location) -> Result<Box<dyn FileWriter>, VfsError> {
        let session = self.session_for(location)?;
        let file = self.runtime.block_on(async {
            let sftp = session.sftp().await?;
            sftp.create(location.remote_path())
                .await
                .map_err(|e| VfsError::new(format!("업로드 실패: {e}")))
        })?;
        Ok(Box::new(SftpFile { rt: self.runtime.handle().clone(), file }))
    }

    fn make_dir(&self, location: &Location) -> Result<(), VfsError> {
        let session = self.session_for(location)?;
        self.runtime.block_on(async {
            let sftp = session.sftp().await?;
            sftp.create_dir(location.remote_path())
                .await
                .map_err(|e| VfsError::new(format!("폴더를 만들지 못했습니다: {e}")))
        })
    }

    fn remove_file(&self, location: &Location) -> Result<(), VfsError> {
        let session = self.session_for(location)?;
        self.runtime.block_on(async {
            let sftp = session.sftp().await?;
            sftp.remove_file(location.remote_path())
                .await
                .map_err(|e| VfsError::new(format!("삭제하지 못했습니다: {e}")))
        })
    }

    fn rename(&self, from: &Location, to: &Location) -> Result<(), VfsError> {
        let session = self.session_for(from)?;
        self.runtime.block_on(async {
            let sftp = session.sftp().await?;
            sftp.rename(from.remote_path(), to.remote_path())
                .await
                .map_err(|e| VfsError::new(format!("이름을 바꾸지 못했습니다: {e}")))
        })
    }

    fn remove_dir(&self, location: &Location) -> Result<(), VfsError> {
        let session = self.session_for(location)?;
        self.runtime.block_on(async {
            let sftp = session.sftp().await?;
            sftp.remove_dir(location.remote_path())
                .await
                .map_err(|e| VfsError::new(format!("폴더를 지우지 못했습니다: {e}")))
        })
    }
}

/// 비동기 파일을 동기 `Read`/`Write` 로 보이게 하는 어댑터. 호출 스레드는 런타임 밖이어야 한다.
struct SftpFile {
    rt: Handle,
    file: RemoteFile,
}

impl Read for SftpFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.rt.block_on(self.file.read(buf))
    }
}

impl Write for SftpFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.rt.block_on(self.file.write(buf))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.rt.block_on(self.file.flush())
    }
}

impl FileWriter for SftpFile {
    fn finish(mut self: Box<Self>) -> Result<(), VfsError> {
        let rt = self.rt.clone();
        rt.block_on(self.file.shutdown())
            .map_err(|e| VfsError::new(format!("업로드 실패: {e}")))
    }
}

impl SftpVfs {
    fn session_for(&self, location: &Location) -> Result<Arc<Session>, VfsError> {
        self.sessions
            .lock()
            .expect("세션 목록 잠금")
            .get(location.authority())
            .cloned()
            .ok_or_else(|| VfsError::new("연결되지 않은 서버입니다"))
    }
}
