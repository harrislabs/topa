//! 로컬 ↔ FTP ↔ SFTP 사이의 실제 복사를 가짜 서버로 확인한다.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use topa_core::{EntryKind, Location, Progress, VfsRegistry, copy_into, delete_tree, move_into};
use topa_platform::LocalVfs;
use topa_remote::{FtpProfile, FtpVfs, SftpProfile, SftpVfs, fake, fake_sftp};

struct Env {
    registry: VfsRegistry,
    ftp_root: Location,
    sftp_home: Location,
    tmp: PathBuf,
}

fn setup(name: &str) -> Env {
    let ftp = Arc::new(FtpVfs::new());
    let ftp_root = ftp
        .connect(FtpProfile {
            host: "127.0.0.1".into(),
            port: fake::spawn(),
            user: "demo".into(),
            password: "demo".into(),
        })
        .unwrap();
    let sftp = Arc::new(SftpVfs::new());
    let sftp_home = sftp
        .connect(SftpProfile {
            host: "127.0.0.1".into(),
            port: fake_sftp::spawn(),
            user: "demo".into(),
            password: "demo".into(),
            key_path: None,
        })
        .unwrap();
    let mut registry = VfsRegistry::new();
    registry.register(Arc::new(LocalVfs));
    registry.register(ftp);
    registry.register(sftp);
    let tmp = std::env::temp_dir().join(format!("topa-xfer-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    Env { registry, ftp_root, sftp_home, tmp }
}

fn local(path: &std::path::Path) -> Location {
    Location::local(&path.to_string_lossy())
}

fn names(reg: &VfsRegistry, loc: &Location) -> Vec<String> {
    let mut v: Vec<_> =
        reg.get(loc).unwrap().list(loc).unwrap().into_iter().map(|e| e.name).collect();
    v.sort();
    v
}

#[test]
fn upload_and_download_through_ftp() {
    let env = setup("ftp");
    let src = env.tmp.join("보고서.txt");
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    fs::write(&src, &data).unwrap();

    // 로컬 → FTP
    let up = Progress::default();
    let dst = env.ftp_root.join("docs");
    copy_into(&env.registry, &local(&src), EntryKind::File, &dst, &up).unwrap();
    assert_eq!(up.bytes.load(Ordering::Relaxed), 300_000);
    assert!(names(&env.registry, &dst).contains(&"보고서.txt".to_string()));

    // FTP → 로컬 (되돌려 받아 내용 비교)
    let back = env.tmp.join("back");
    fs::create_dir(&back).unwrap();
    let down = Progress::default();
    copy_into(&env.registry, &dst.join("보고서.txt"), EntryKind::File, &local(&back), &down)
        .unwrap();
    assert_eq!(fs::read(back.join("보고서.txt")).unwrap(), data);
    fs::remove_dir_all(&env.tmp).unwrap();
}

#[test]
fn upload_and_download_through_sftp() {
    let env = setup("sftp");
    let src = env.tmp.join("data.bin");
    let data: Vec<u8> = (0..400_000u32).map(|i| (i % 253) as u8).collect();
    fs::write(&src, &data).unwrap();

    let up = Progress::default();
    copy_into(&env.registry, &local(&src), EntryKind::File, &env.sftp_home, &up).unwrap();
    assert_eq!(up.bytes.load(Ordering::Relaxed), 400_000);

    let back = env.tmp.join("back");
    fs::create_dir(&back).unwrap();
    copy_into(
        &env.registry,
        &env.sftp_home.join("data.bin"),
        EntryKind::File,
        &local(&back),
        &Progress::default(),
    )
    .unwrap();
    assert_eq!(fs::read(back.join("data.bin")).unwrap(), data);
    fs::remove_dir_all(&env.tmp).unwrap();
}

#[test]
fn folder_tree_goes_local_to_sftp_and_then_sftp_to_ftp() {
    let env = setup("tree");
    let tree = env.tmp.join("proj");
    fs::create_dir_all(tree.join("src/inner")).unwrap();
    fs::write(tree.join("a.txt"), "a").unwrap();
    fs::write(tree.join("src/b.txt"), "bb").unwrap();
    fs::write(tree.join("src/inner/c.txt"), "ccc").unwrap();

    let p = Progress::default();
    copy_into(&env.registry, &local(&tree), EntryKind::Dir, &env.sftp_home, &p).unwrap();
    assert_eq!(p.files.load(Ordering::Relaxed), 3);
    assert_eq!(names(&env.registry, &env.sftp_home.join("proj")), ["a.txt", "src"]);

    // 서버에서 서버로: 읽기와 쓰기가 서로 다른 프로토콜이어도 된다.
    let p2 = Progress::default();
    copy_into(
        &env.registry,
        &env.sftp_home.join("proj"),
        EntryKind::Dir,
        &env.ftp_root.join("pub"),
        &p2,
    )
    .unwrap();
    assert_eq!(p2.files.load(Ordering::Relaxed), 3);
    assert_eq!(names(&env.registry, &env.ftp_root.join("pub").join("proj").join("src")), [
        "b.txt", "inner"
    ]);

    // 같은 곳에 다시 복사하면 전부 건너뛴다.
    let p3 = Progress::default();
    copy_into(&env.registry, &local(&tree), EntryKind::Dir, &env.sftp_home, &p3).unwrap();
    assert_eq!((p3.files.load(Ordering::Relaxed), p3.skipped.load(Ordering::Relaxed)), (0, 3));
    fs::remove_dir_all(&env.tmp).unwrap();
}

#[test]
fn move_local_folder_to_sftp_then_delete_on_ftp() {
    let env = setup("move");
    let tree = env.tmp.join("proj");
    fs::create_dir_all(tree.join("sub")).unwrap();
    fs::write(tree.join("a.txt"), "a").unwrap();
    fs::write(tree.join("sub/b.txt"), "bb").unwrap();

    // 이동: 로컬 폴더가 SFTP 로 가고 원본은 사라진다.
    move_into(&env.registry, &local(&tree), EntryKind::Dir, &env.sftp_home, &Progress::default())
        .unwrap();
    assert!(!tree.exists());
    assert_eq!(names(&env.registry, &env.sftp_home.join("proj")), ["a.txt", "sub"]);

    // 서버에서 서버로 이동한 뒤 FTP 쪽 폴더를 통째로 지운다.
    let pub_dir = env.ftp_root.join("pub");
    move_into(
        &env.registry,
        &env.sftp_home.join("proj"),
        EntryKind::Dir,
        &pub_dir,
        &Progress::default(),
    )
    .unwrap();
    assert!(!names(&env.registry, &env.sftp_home).contains(&"proj".to_string()));
    let moved = pub_dir.join("proj");
    assert_eq!(names(&env.registry, &moved), ["a.txt", "sub"]);
    delete_tree(&env.registry, &moved, EntryKind::Dir, &Progress::default()).unwrap();
    assert!(!names(&env.registry, &pub_dir).contains(&"proj".to_string()));
    fs::remove_dir_all(&env.tmp).unwrap();
}

#[test]
fn rename_works_on_local_ftp_and_sftp_and_refuses_existing_names() {
    let env = setup("rename");
    let reg = &env.registry;

    for (label, base) in [("ftp", env.ftp_root.join("pub")), ("sftp", env.sftp_home.clone())] {
        let dir = base.join(&format!("r-{label}"));
        reg.get(&base).unwrap().make_dir(&dir).unwrap();
        let vfs = reg.get(&dir).unwrap();
        let w = vfs.create_write(&dir.join("old.txt")).unwrap();
        w.finish().unwrap();
        vfs.make_dir(&dir.join("folder")).unwrap();

        vfs.rename(&dir.join("old.txt"), &dir.join("새이름.txt")).unwrap();
        vfs.rename(&dir.join("folder"), &dir.join("renamed")).unwrap();
        assert_eq!(names(reg, &dir), ["renamed", "새이름.txt"], "{label}");
        assert!(vfs.rename(&dir.join("renamed"), &dir.join("새이름.txt")).is_err(), "{label}");
    }

    let f = env.tmp.join("a.txt");
    fs::write(&f, "a").unwrap();
    fs::write(env.tmp.join("b.txt"), "b").unwrap();
    let vfs = reg.get(&local(&f)).unwrap();
    vfs.rename(&local(&f), &local(&env.tmp.join("c.txt"))).unwrap();
    assert!(vfs.rename(&local(&env.tmp.join("c.txt")), &local(&env.tmp.join("b.txt"))).is_err());
    assert_eq!(fs::read_to_string(env.tmp.join("b.txt")).unwrap(), "b");
    fs::remove_dir_all(&env.tmp).unwrap();
}
