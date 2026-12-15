//! 개발·테스트용 가짜 FTP 서버. 목록 조회에 필요한 최소 명령만 구현한다.
//!
//! 계정은 `demo` / `demo` 하나뿐이고, 파일 트리는 코드에 고정되어 있다.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

/// (이름, 디렉터리 여부, 크기)
type Item = (&'static str, bool, u64);

fn tree(path: &str) -> Option<&'static [Item]> {
    Some(match path {
        "/" => &[
            ("pub", true, 4096),
            ("docs", true, 4096),
            ("readme.txt", false, 1234),
            ("backup.zip", false, 52_428_800),
        ],
        "/pub" => &[
            ("releases", true, 4096),
            ("app-1.4.2.tar.gz", false, 54_525_952),
            ("deploy.sh", false, 2048),
        ],
        "/pub/releases" => &[
            ("v1.4.1.tar.gz", false, 53_000_000),
            ("v1.4.2.tar.gz", false, 54_525_952),
        ],
        "/docs" => &[("guide.md", false, 4096), ("회의록.md", false, 8192)],
        _ => return None,
    })
}

fn resolve(cwd: &str, arg: &str) -> String {
    let joined = if arg.starts_with('/') { arg.to_string() } else { format!("{cwd}/{arg}") };
    let mut parts: Vec<&str> = Vec::new();
    for p in joined.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if p == ".." {
            parts.pop();
        } else {
            parts.push(p);
        }
    }
    format!("/{}", parts.join("/"))
}

fn reply(w: &mut TcpStream, line: &str) {
    let _ = write!(w, "{line}\r\n");
}

fn handle(stream: TcpStream) {
    let Ok(mut w) = stream.try_clone() else { return };
    let mut r = BufReader::new(stream);
    let mut cwd = "/".to_string();
    let mut user = String::new();
    let mut pasv: Option<TcpListener> = None;
    reply(&mut w, "220 topa fake ftp");

    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let text = line.trim_end();
        let (cmd, arg) = text.split_once(' ').unwrap_or((text, ""));
        match cmd.to_ascii_uppercase().as_str() {
            "USER" => {
                user = arg.to_string();
                reply(&mut w, "331 password required");
            }
            "PASS" => {
                if user == "demo" && arg == "demo" {
                    reply(&mut w, "230 logged in");
                } else {
                    reply(&mut w, "530 login incorrect");
                }
            }
            "SYST" => reply(&mut w, "215 UNIX Type: L8"),
            "FEAT" => reply(&mut w, "211 no features"),
            "OPTS" | "TYPE" | "NOOP" => reply(&mut w, "200 ok"),
            "PWD" => reply(&mut w, &format!("257 \"{cwd}\" is current directory")),
            "CWD" => {
                let target = resolve(&cwd, arg);
                if tree(&target).is_some() {
                    cwd = target;
                    reply(&mut w, "250 ok");
                } else {
                    reply(&mut w, "550 no such directory");
                }
            }
            "PASV" => match TcpListener::bind("127.0.0.1:0") {
                Ok(l) => {
                    let port = l.local_addr().map(|a| a.port()).unwrap_or(0);
                    pasv = Some(l);
                    reply(
                        &mut w,
                        &format!("227 Entering Passive Mode (127,0,0,1,{},{})", port / 256, port % 256),
                    );
                }
                Err(_) => reply(&mut w, "425 cannot open passive port"),
            },
            "LIST" => {
                let path_arg = arg.split_whitespace().find(|a| !a.starts_with('-')).unwrap_or("");
                let target = resolve(&cwd, path_arg);
                match (tree(&target), pasv.take()) {
                    (Some(items), Some(listener)) => {
                        reply(&mut w, "150 here comes the listing");
                        if let Ok((mut data, _)) = listener.accept() {
                            for (name, is_dir, size) in items {
                                let kind = if *is_dir { "drwxr-xr-x" } else { "-rw-r--r--" };
                                let _ = write!(
                                    data,
                                    "{kind}   1 ftp ftp {size:>12} Dec 15 09:12 {name}\r\n"
                                );
                            }
                        }
                        reply(&mut w, "226 done");
                    }
                    (None, _) => reply(&mut w, "550 no such directory"),
                    (_, None) => reply(&mut w, "425 use PASV first"),
                }
            }
            "QUIT" => {
                reply(&mut w, "221 bye");
                return;
            }
            _ => reply(&mut w, "502 not implemented"),
        }
    }
}

/// 주어진 리스너에서 연결을 받아 처리한다. 반환하지 않는다.
pub fn serve(listener: TcpListener) {
    for conn in listener.incoming().flatten() {
        thread::spawn(move || handle(conn));
    }
}

/// 빈 포트에 서버를 띄우고 포트 번호를 돌려준다. 서버 스레드는 프로세스 종료까지 남는다.
pub fn spawn() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("가짜 FTP 서버 바인딩");
    let port = listener.local_addr().expect("로컬 주소").port();
    thread::spawn(move || serve(listener));
    port
}
