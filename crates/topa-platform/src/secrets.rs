//! 접속 비밀번호를 OS 보안 저장소에 맡긴다(macOS 키체인, Windows 자격 증명 관리자, Linux 커널 키링).
//! 파일에는 아무것도 남기지 않는다. 지원하지 않는 OS 에서는 저장이 실패하고 읽으면 없음이다.

const SERVICE: &str = "topa";

/// 저장소에서 항목을 찾는 이름. 프로토콜·사용자·호스트·포트가 같으면 같은 항목이다.
pub fn account_key(proto: &str, user: &str, host: &str, port: u16) -> String {
    format!("{proto}://{user}@{host}:{port}")
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod imp {
    use super::SERVICE;

    fn entry(key: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, key).map_err(|e| e.to_string())
    }

    pub fn save(key: &str, password: &str) -> Result<(), String> {
        entry(key)?.set_password(password).map_err(|e| e.to_string())
    }

    pub fn load(key: &str) -> Option<String> {
        entry(key).ok()?.get_password().ok()
    }

    pub fn delete(key: &str) {
        if let Ok(e) = entry(key) {
            let _ = e.delete_credential();
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod imp {
    pub fn save(_: &str, _: &str) -> Result<(), String> {
        Err("이 OS 에서는 비밀번호를 저장할 수 없습니다".into())
    }
    pub fn load(_: &str) -> Option<String> {
        None
    }
    pub fn delete(_: &str) {}
}

pub use imp::{delete, load, save};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_identifies_server_and_user() {
        assert_eq!(account_key("sftp", "me", "a.example", 22), "sftp://me@a.example:22");
    }
}
