use topa_core::{EntryKind, Vfs};
use topa_remote::{FtpProfile, FtpVfs, fake};

fn profile(port: u16, password: &str) -> FtpProfile {
    FtpProfile {
        host: "127.0.0.1".into(),
        port,
        user: "demo".into(),
        password: password.into(),
    }
}

#[test]
fn connect_list_and_navigate() {
    let port = fake::spawn();
    let ftp = FtpVfs::new();
    let root = ftp.connect(profile(port, "demo")).unwrap();

    let mut entries = ftp.list(&root).unwrap();
    entries.sort_by_key(|e| e.name.clone());
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["backup.zip", "docs", "pub", "readme.txt"]);
    let docs = entries.iter().find(|e| e.name == "docs").unwrap();
    assert_eq!(docs.kind, EntryKind::Dir);
    let backup = entries.iter().find(|e| e.name == "backup.zip").unwrap();
    assert_eq!((backup.kind, backup.size), (EntryKind::File, 52_428_800));

    let releases = root.join("pub").join("releases");
    assert_eq!(ftp.list(&releases).unwrap().len(), 2);
    assert_eq!(releases.parent().unwrap().parent().unwrap(), root);

    let korean = ftp.list(&root.join("docs")).unwrap();
    assert!(korean.iter().any(|e| e.name == "회의록.md"));
}

#[test]
fn wrong_password_is_rejected() {
    let port = fake::spawn();
    let err = FtpVfs::new().connect(profile(port, "nope")).unwrap_err();
    assert!(err.to_string().contains("로그인 실패"), "{err}");
}

#[test]
fn missing_dir_and_unknown_server_are_errors() {
    let port = fake::spawn();
    let ftp = FtpVfs::new();
    let root = ftp.connect(profile(port, "demo")).unwrap();
    assert!(ftp.list(&root.join("nothing")).is_err());

    let other = topa_core::Location::new("ftp://x@host:21/");
    assert!(ftp.list(&other).is_err());
}

#[test]
fn session_survives_a_failed_listing() {
    let port = fake::spawn();
    let ftp = FtpVfs::new();
    let root = ftp.connect(profile(port, "demo")).unwrap();
    assert_eq!(ftp.connections().len(), 1);
    // 없는 경로 조회가 실패해도 같은 세션으로 이어서 조회할 수 있다.
    let _ = ftp.list(&root.join("nothing"));
    assert!(ftp.list(&root).is_ok());
}
