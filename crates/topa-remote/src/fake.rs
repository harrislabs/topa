//! 개발·테스트용 가짜 FTP 서버. 목록·다운로드·업로드·폴더 만들기·삭제에 필요한 최소 명령만 구현한다.
//!
//! 계정은 `demo` / `demo` 하나뿐이다. 파일 트리는 코드에 고정되어 있고, 업로드한 것은 메모리에만 남는다.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

/// 업로드로 생긴 파일과 폴더. 서버 하나의 모든 연결이 공유한다.
#[derive(Default)]
struct Store {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
}

type Shared = Arc<Mutex<Store>>;

fn parent_and_name(path: &str) -> (&str, &str) {
    let idx = path.rfind('/').unwrap_or(0);
    (if idx == 0 { "/" } else { &path[..idx] }, &path[idx + 1..])
}

/// 고정 트리에 업로드된 항목을 합친 목록. 폴더가 없으면 `None`.
fn listing(path: &str, store: &Store) -> Option<Vec<(String, bool, u64)>> {
    let fixed = tree(path);
    if fixed.is_none() && !store.dirs.contains(path) {
        return None;
    }
    let mut out: Vec<(String, bool, u64)> = fixed
        .unwrap_or(&[])
        .iter()
        .map(|(n, d, s)| (n.to_string(), *d, *s))
        .collect();
    for d in &store.dirs {
        let (parent, name) = parent_and_name(d);
        if parent == path {
            out.push((name.to_string(), true, 4096));
        }
    }
    for (f, data) in &store.files {
        let (parent, name) = parent_and_name(f);
        if parent == path {
            out.push((name.to_string(), false, data.len() as u64));
        }
    }
    Some(out)
}

/// 다운로드 내용. 업로드된 파일은 그대로, 고정 트리의 파일은 경로를 담은 짧은 글이다.
fn content(path: &str, store: &Store) -> Option<Vec<u8>> {
    if let Some(data) = store.files.get(path) {
        return Some(data.clone());
    }
    let (parent, name) = parent_and_name(path);
    let items = tree(parent)?;
    items
        .iter()
        .any(|(n, d, _)| *n == name && !*d)
        .then(|| format!("fake content of {path}\n").into_bytes())
}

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

fn handle(stream: TcpStream, store: Shared) {
    let Ok(mut w) = stream.try_clone() else { return };
    let mut r = BufReader::new(stream);
    let mut cwd = "/".to_string();
    let mut user = String::new();
    let mut pasv: Option<TcpListener> = None;
    let mut rename_from: Option<String> = None;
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
                if listing(&target, &store.lock().expect("저장소 잠금")).is_some() {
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
                let items = listing(&target, &store.lock().expect("저장소 잠금"));
                match (items, pasv.take()) {
                    (Some(items), Some(listener)) => {
                        reply(&mut w, "150 here comes the listing");
                        if let Ok((mut data, _)) = listener.accept() {
                            for (name, is_dir, size) in &items {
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
            "RETR" => {
                let target = resolve(&cwd, arg);
                let body = content(&target, &store.lock().expect("저장소 잠금"));
                match (body, pasv.take()) {
                    (Some(body), Some(listener)) => {
                        reply(&mut w, "150 opening data connection");
                        if let Ok((mut data, _)) = listener.accept() {
                            let _ = data.write_all(&body);
                        }
                        reply(&mut w, "226 transfer complete");
                    }
                    (None, _) => reply(&mut w, "550 no such file"),
                    (_, None) => reply(&mut w, "425 use PASV first"),
                }
            }
            "STOR" => {
                let target = resolve(&cwd, arg);
                let (parent, _) = parent_and_name(&target);
                let parent_ok = listing(parent, &store.lock().expect("저장소 잠금")).is_some();
                match (parent_ok, pasv.take()) {
                    (true, Some(listener)) => {
                        reply(&mut w, "150 ok to send data");
                        let mut body = Vec::new();
                        if let Ok((mut data, _)) = listener.accept() {
                            let _ = data.read_to_end(&mut body);
                        }
                        store.lock().expect("저장소 잠금").files.insert(target, body);
                        reply(&mut w, "226 transfer complete");
                    }
                    (false, _) => reply(&mut w, "550 no such directory"),
                    (_, None) => reply(&mut w, "425 use PASV first"),
                }
            }
            "MKD" => {
                let target = resolve(&cwd, arg);
                let (parent, _) = parent_and_name(&target);
                let mut st = store.lock().expect("저장소 잠금");
                if listing(parent, &st).is_some() && listing(&target, &st).is_none() {
                    st.dirs.insert(target.clone());
                    reply(&mut w, &format!("257 \"{target}\" created"));
                } else {
                    reply(&mut w, "550 cannot create directory");
                }
            }
            "DELE" => {
                let target = resolve(&cwd, arg);
                if store.lock().expect("저장소 잠금").files.remove(&target).is_some() {
                    reply(&mut w, "250 deleted");
                } else {
                    reply(&mut w, "550 no such file");
                }
            }
            "RNFR" => {
                rename_from = Some(resolve(&cwd, arg));
                reply(&mut w, "350 ready for RNTO");
            }
            "RNTO" => {
                let to = resolve(&cwd, arg);
                let mut st = store.lock().expect("저장소 잠금");
                match rename_from.take() {
                    Some(from) if listing(&to, &st).is_none() && !st.files.contains_key(&to) => {
                        if let Some(body) = st.files.remove(&from) {
                            st.files.insert(to, body);
                            reply(&mut w, "250 renamed");
                        } else if st.dirs.remove(&from) {
                            let prefix = format!("{from}/");
                            let moved: Vec<String> =
                                st.files.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
                            for k in moved {
                                let body = st.files.remove(&k).expect("파일");
                                st.files.insert(format!("{to}/{}", &k[prefix.len()..]), body);
                            }
                            let sub: Vec<String> =
                                st.dirs.iter().filter(|k| k.starts_with(&prefix)).cloned().collect();
                            for k in sub {
                                st.dirs.remove(&k);
                                st.dirs.insert(format!("{to}/{}", &k[prefix.len()..]));
                            }
                            st.dirs.insert(to);
                            reply(&mut w, "250 renamed");
                        } else {
                            reply(&mut w, "550 no such file");
                        }
                    }
                    _ => reply(&mut w, "550 cannot rename"),
                }
            }
            "RMD" => {
                let target = resolve(&cwd, arg);
                let mut st = store.lock().expect("저장소 잠금");
                let empty = listing(&target, &st).is_some_and(|l| l.is_empty());
                if empty && st.dirs.remove(&target) {
                    reply(&mut w, "250 removed");
                } else {
                    reply(&mut w, "550 cannot remove directory");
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
    let store = Shared::default();
    for conn in listener.incoming().flatten() {
        let store = store.clone();
        thread::spawn(move || handle(conn, store));
    }
}

/// 빈 포트에 서버를 띄우고 포트 번호를 돌려준다. 서버 스레드는 프로세스 종료까지 남는다.
pub fn spawn() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("가짜 FTP 서버 바인딩");
    let port = listener.local_addr().expect("로컬 주소").port();
    thread::spawn(move || serve(listener));
    port
}
