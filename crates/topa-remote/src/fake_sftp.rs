//! 개발·테스트용 가짜 SFTP 서버. 목록 조회에 필요한 최소한만 구현한다.
//!
//! 계정은 `demo` / `demo`, 시작 폴더는 `/home/demo`. 메모리에 고정된 폴더 트리만 보여 준다.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use russh::keys::{Algorithm, PrivateKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, Server as _, Session};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    File, FileAttributes, FileMode, Handle, Name, SftpHandle, SftpString, Status, StatusCode,
    Version,
};
use tokio::sync::Mutex;

const HOME: &str = "/home/demo";

/// (경로, 폴더 여부, 크기)
const TREE: &[(&str, bool, u64)] = &[
    ("/home", true, 0),
    ("/home/demo", true, 0),
    ("/home/demo/notes.txt", false, 1_204),
    ("/home/demo/회의록.md", false, 3_072),
    ("/home/demo/projects", true, 0),
    ("/home/demo/projects/topa", true, 0),
    ("/home/demo/projects/topa/README.md", false, 512),
    ("/etc", true, 0),
    ("/etc/hostname", false, 9),
];

fn attrs(is_dir: bool, size: u64) -> FileAttributes {
    let mut a = FileAttributes::dummy();
    a.size = Some(size);
    a.set_type(if is_dir { FileMode::DIR } else { FileMode::REG });
    a
}

fn children(dir: &str) -> Vec<File> {
    let prefix = if dir == "/" { "/".to_string() } else { format!("{dir}/") };
    TREE.iter()
        .filter_map(|(path, is_dir, size)| {
            let name = path.strip_prefix(&prefix)?;
            (!name.is_empty() && !name.contains('/')).then(|| File::new(name, attrs(*is_dir, *size)))
        })
        .collect()
}

fn exists_dir(path: &str) -> bool {
    path == "/" || TREE.iter().any(|(p, d, _)| *d && *p == path)
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".into(),
        language_tag: "en-US".into(),
    }
}

#[derive(Clone)]
struct Server;

impl russh::server::Server for Server {
    type Handler = Ssh;

    fn new_client(&mut self, _: Option<SocketAddr>) -> Ssh {
        Ssh { channels: Arc::default() }
    }
}

struct Ssh {
    channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
}

impl russh::server::Handler for Ssh {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user == "demo" && password == "demo" {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::Reject { proceed_with_methods: None, partial_success: false })
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.lock().await.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name == "sftp" {
            let channel = self.channels.lock().await.remove(&channel_id);
            if let Some(channel) = channel {
                session.channel_success(channel_id)?;
                russh_sftp::server::run(channel.into_stream(), Files::default()).await;
                return Ok(());
            }
        }
        session.channel_failure(channel_id)?;
        Ok(())
    }
}

#[derive(Default)]
struct Files {
    /// readdir 로 이미 내용을 보낸 핸들.
    done: HashSet<Vec<u8>>,
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, StatusCode> {
        let resolved = if path == "." || path.is_empty() { HOME.to_string() } else { path };
        Ok(Name { id, files: vec![File::dummy(resolved)] })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
        let p = path.trim_end_matches('/').to_string();
        let p = if p.is_empty() { "/".to_string() } else { p };
        if !exists_dir(&p) {
            return Err(StatusCode::NoSuchFile);
        }
        self.done.remove(p.as_bytes());
        Ok(Handle { id, handle: p.into() })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
        let key = handle.as_bytes().to_vec();
        if !self.done.insert(key) {
            return Err(StatusCode::Eof);
        }
        let dir = String::from_utf8_lossy(handle.as_bytes()).into_owned();
        Ok(Name { id, files: children(&dir) })
    }

    async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, StatusCode> {
        Ok(ok(id))
    }
}

/// 서버를 만든다. 호출한 스레드의 tokio 런타임에서 `serve` 를 돌리면 된다.
pub async fn serve(listener: tokio::net::TcpListener) -> std::io::Result<()> {
    let config = russh::server::Config {
        auth_rejection_time: Duration::from_millis(50),
        auth_rejection_time_initial: Some(Duration::from_millis(0)),
        keys: vec![PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).expect("키 생성")],
        ..Default::default()
    };
    let mut server = Server;
    server.run_on_socket(Arc::new(config), &listener).await
}

/// 빈 포트에 서버를 띄우고 포트 번호를 돌려준다. 전용 스레드와 런타임에서 계속 돈다.
pub fn spawn() -> u16 {
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("포트 열기");
    std_listener.set_nonblocking(true).expect("논블로킹");
    let port = std_listener.local_addr().expect("주소").port();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("런타임");
        rt.block_on(async {
            let listener = tokio::net::TcpListener::from_std(std_listener).expect("리스너");
            let _ = serve(listener).await;
        });
    });
    port
}
