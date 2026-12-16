use topa_core::{EntryKind, Vfs};
use topa_remote::{SftpProfile, SftpVfs, fake_sftp};

fn profile(port: u16, password: &str) -> SftpProfile {
    SftpProfile {
        host: "127.0.0.1".into(),
        port,
        user: "demo".into(),
        password: password.into(),
        key_path: None,
    }
}

#[test]
fn connect_starts_in_home_and_navigates() {
    let port = fake_sftp::spawn();
    let sftp = SftpVfs::new();
    let home = sftp.connect(profile(port, "demo")).unwrap();
    assert_eq!(home.remote_path(), "/home/demo");

    let mut entries = sftp.list(&home).unwrap();
    entries.sort_by_key(|e| e.name.clone());
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["notes.txt", "projects", "회의록.md"]);
    let projects = entries.iter().find(|e| e.name == "projects").unwrap();
    assert_eq!(projects.kind, EntryKind::Dir);
    let notes = entries.iter().find(|e| e.name == "notes.txt").unwrap();
    assert_eq!((notes.kind, notes.size), (EntryKind::File, 1_204));

    let topa = home.join("projects").join("topa");
    assert_eq!(sftp.list(&topa).unwrap().len(), 1);

    // 위로 올라가 서버 루트까지 간다.
    let root = home.parent().unwrap().parent().unwrap();
    assert_eq!(root.remote_path(), "/");
    assert!(sftp.list(&root).unwrap().iter().any(|e| e.name == "etc"));
    assert_eq!(sftp.connections().len(), 1);
}

#[test]
fn wrong_password_is_rejected() {
    let port = fake_sftp::spawn();
    let err = SftpVfs::new().connect(profile(port, "nope")).unwrap_err();
    assert!(err.to_string().contains("로그인 실패"), "{err}");
}

#[test]
fn missing_dir_and_unknown_server_are_errors() {
    let port = fake_sftp::spawn();
    let sftp = SftpVfs::new();
    let home = sftp.connect(profile(port, "demo")).unwrap();
    assert!(sftp.list(&home.join("없는폴더")).is_err());
    // 오류 뒤에도 같은 연결로 계속 쓸 수 있다.
    assert_eq!(sftp.list(&home).unwrap().len(), 3);

    let other = topa_core::Location::new("sftp://x@nowhere:22/");
    assert!(sftp.list(&other).is_err());
}

#[test]
fn unreachable_server_fails_to_connect() {
    // 열려 있지 않은 포트.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let err = SftpVfs::new().connect(profile(port, "demo")).unwrap_err();
    assert!(err.to_string().contains("연결 실패"), "{err}");
}

#[test]
fn host_key_is_remembered_and_a_changed_key_is_refused() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    let port = fake_sftp::spawn();
    let seen: Arc<Mutex<HashMap<String, String>>> = Arc::default();
    let sink = seen.clone();
    let first = SftpVfs::with_known_hosts(HashMap::new(), move |host, fp| {
        sink.lock().unwrap().insert(host.into(), fp.into());
    });
    first.connect(profile(port, "demo")).unwrap();
    let known = seen.lock().unwrap().clone();
    assert_eq!(known.len(), 1);

    // 같은 지문을 믿고 있으면 새 호스트로 알리지 않고 접속된다.
    let again = SftpVfs::with_known_hosts(known.clone(), |_, _| panic!("이미 아는 호스트"));
    again.connect(profile(port, "demo")).unwrap();

    // 저장된 지문과 다르면 접속을 거부하고 이유를 알려 준다.
    let wrong: HashMap<_, _> = known.keys().map(|k| (k.clone(), "SHA256:other".to_string())).collect();
    let err = SftpVfs::with_known_hosts(wrong, |_, _| {}).connect(profile(port, "demo")).unwrap_err();
    assert!(err.to_string().contains("known_hosts"), "{err}");
}

#[test]
fn key_file_login_works_and_a_missing_key_is_reported() {
    use russh::keys::ssh_key::LineEnding;
    use russh::keys::{Algorithm, PrivateKey};

    let port = fake_sftp::spawn();
    let dir = std::env::temp_dir().join(format!("topa-key-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let path = dir.join("id_test");
    std::fs::write(&path, key.to_openssh(LineEnding::LF).unwrap()).unwrap();

    let mut p = profile(port, "");
    p.key_path = Some(path.to_string_lossy().into_owned());
    let home = SftpVfs::new().connect(p.clone()).unwrap();
    assert_eq!(home.remote_path(), "/home/demo");

    p.key_path = Some(dir.join("없는-키").to_string_lossy().into_owned());
    let err = SftpVfs::new().connect(p).unwrap_err();
    assert!(err.to_string().contains("키 파일"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}
