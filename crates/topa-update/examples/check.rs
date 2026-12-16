//! 실제 GitHub 릴리즈를 대상으로 확인·내려받기·서명 검증을 해 본다(설치는 하지 않는다).
//!
//! `cargo run -p topa-update --example check -- 0.3.0 [download]`

fn main() {
    let mut args = std::env::args().skip(1);
    let current = args.next().unwrap_or_else(|| "0.0.0".into());
    let download = args.next().as_deref() == Some("download");
    match topa_update::check(&current) {
        Ok(None) => println!("{current}: 새 버전 없음"),
        Ok(Some(update)) => {
            println!("{current}: 새 버전 {} ({}, {} 바이트)", update.version, update.file_name, update.file_size);
            if download {
                let dir = std::env::temp_dir().join("topa-update-check");
                match topa_update::download(&update, &dir, &mut |_, _| {}) {
                    Ok(path) => println!("서명 검증 통과: {}", path.display()),
                    Err(err) => {
                        eprintln!("내려받기·검증 실패: {err}");
                        std::process::exit(1);
                    }
                }
            }
        }
        Err(err) => {
            eprintln!("확인 실패: {err}");
            std::process::exit(1);
        }
    }
}
