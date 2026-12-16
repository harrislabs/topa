//! 릴리즈 서명 도구.
//!
//!   cargo run -p topa-update --example sign -- keygen <폴더>
//!   cargo run -p topa-update --example sign -- sign <비밀키> <파일>...
//!
//! `keygen` 은 `<폴더>/minisign.key`(비밀키)와 `minisign.pub`(공개키)를 만든다.
//! 비밀키는 저장소 밖에 보관한다. `sign` 은 파일마다 옆에 `.minisig` 를 쓴다.
use std::fs;
use std::io::Cursor;
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("keygen") => {
            let dir = Path::new(args.get(1).ok_or("폴더를 지정하세요")?);
            fs::create_dir_all(dir)?;
            let pair = minisign::KeyPair::generate_encrypted_keypair(Some(String::new()))?;
            let secret = pair.sk.to_box(None)?.to_string();
            let public = pair.pk.to_box()?.to_string();
            let key_path = dir.join("minisign.key");
            fs::write(&key_path, secret)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600))?;
            }
            fs::write(dir.join("minisign.pub"), public)?;
            println!("만들었습니다: {}", dir.display());
        }
        Some("sign") => {
            let key = minisign::SecretKeyBox::from_string(&fs::read_to_string(args.get(1).ok_or("비밀키를 지정하세요")?)?)?
                .into_secret_key(Some(String::new()))?;
            for file in &args[2..] {
                let data = fs::read(file)?;
                let name = Path::new(file).file_name().and_then(|n| n.to_str()).unwrap_or("");
                let sig = minisign::sign(None, &key, Cursor::new(data), Some(&format!("file:{name}")), None)?;
                fs::write(format!("{file}.minisig"), sig.to_string())?;
                println!("서명: {file}.minisig");
            }
        }
        _ => return Err("사용법: sign keygen <폴더> | sign sign <비밀키> <파일>...".into()),
    }
    Ok(())
}
