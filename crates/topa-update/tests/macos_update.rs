//! 가짜 릴리즈 서버로 확인 → 내려받기 → 서명 검증 → 앱 교체까지 한 번에 돈다.
#![cfg(target_os = "macos")]

use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

fn run(cmd: &mut Command) {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn make_app(dir: &Path, version: &str) {
    let macos = dir.join("Topa.app/Contents/MacOS");
    fs::create_dir_all(&macos).unwrap();
    fs::write(macos.join("topa"), "#!/bin/sh\nexit 0\n").unwrap();
    run(Command::new("chmod").arg("+x").arg(macos.join("topa")));
    fs::write(
        dir.join("Topa.app/Contents/Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleExecutable</key><string>topa</string><key>CFBundleIdentifier</key><string>test.topa</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"#
        ),
    )
    .unwrap();
    run(Command::new("codesign").args(["--force", "--deep", "--sign", "-"]).arg(dir.join("Topa.app")));
}

fn version_of(app: &Path) -> String {
    let out = Command::new("plutil")
        .args(["-extract", "CFBundleShortVersionString", "raw"])
        .arg(app.join("Contents/Info.plist"))
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn update_from_a_signed_release() {
    let root = std::env::temp_dir().join(format!("topa-update-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    // 새 버전 디스크 이미지와 서명.
    let stage = root.join("stage");
    make_app(&stage, "0.2.0");
    let dmg = root.join("topa-0.2.0-macos-arm64.dmg");
    run(Command::new("hdiutil").args(["create", "-quiet", "-volname", "Topa", "-srcfolder"]).arg(&stage).arg(&dmg));
    let bytes = fs::read(&dmg).unwrap();
    let pair = minisign::KeyPair::generate_encrypted_keypair(Some(String::new())).unwrap();
    let sig = minisign::sign(None, &pair.sk, Cursor::new(&bytes), Some("file:x"), None).unwrap().to_string();
    let public_key = pair.pk.to_box().unwrap().to_string();

    // 파일을 내주는 작은 서버. `tamper` 가 켜지면 디스크 이미지 내용을 바꿔서 내준다.
    let tamper = Arc::new(Mutex::new(false));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let releases = format!(
        r#"[{{"tag_name":"v0.2.0","draft":false,"html_url":"{base}/rel","assets":[
        {{"name":"topa-0.2.0-macos-arm64.dmg","size":{},"browser_download_url":"{base}/dmg"}},
        {{"name":"topa-0.2.0-macos-arm64.dmg.minisig","size":{},"browser_download_url":"{base}/sig"}}]}}]"#,
        bytes.len(),
        sig.len()
    );
    {
        let (bytes, sig, tamper) = (bytes.clone(), sig.clone(), tamper.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap();
                let request = String::from_utf8_lossy(&buf[..n]);
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body: Vec<u8> = match path.as_str() {
                    "/releases" => releases.clone().into_bytes(),
                    "/sig" => sig.clone().into_bytes(),
                    "/dmg" if *tamper.lock().unwrap() => {
                        let mut b = bytes.clone();
                        let last = b.len() - 1;
                        b[last] ^= 0xff;
                        b
                    }
                    "/dmg" => bytes.clone(),
                    _ => Vec::new(),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
    }
    // SAFETY: 이 파일의 시험은 하나뿐이라 다른 스레드가 환경 변수를 읽는 동안 바꾸지 않는다.
    unsafe {
        std::env::set_var("TOPA_UPDATE_URL", format!("{base}/releases"));
        std::env::set_var("TOPA_UPDATE_PUBKEY", &public_key);
    }

    // 확인.
    assert!(topa_update::check("0.2.0").unwrap().is_none());
    let update = topa_update::check("0.1.0").unwrap().expect("새 버전을 찾아야 함");
    assert_eq!(update.version.to_string(), "0.2.0");

    // 바뀐 파일은 거부한다.
    *tamper.lock().unwrap() = true;
    let err = topa_update::download(&update, &root.join("dl-bad"), &mut |_, _| {}).unwrap_err();
    assert!(err.contains("서명"), "{err}");
    assert!(!root.join("dl-bad").join(&update.file_name).exists());

    // 올바른 파일은 받아서 검증하고 교체한다.
    *tamper.lock().unwrap() = false;
    let mut last = (0, 0);
    let file = topa_update::download(&update, &root.join("dl"), &mut |done, total| last = (done, total)).unwrap();
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert_eq!(last.0, bytes.len() as u64);

    let apps = root.join("apps");
    make_app(&apps, "0.1.0");
    let bundle = apps.join("Topa.app");
    assert_eq!(version_of(&bundle), "0.1.0");
    topa_update::install_to(&file, &bundle).unwrap();
    assert_eq!(version_of(&bundle), "0.2.0");
    let leftovers: Vec<_> = fs::read_dir(&apps).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(leftovers, vec![std::ffi::OsString::from("Topa.app")]);

    let _ = fs::remove_dir_all(&root);
}
