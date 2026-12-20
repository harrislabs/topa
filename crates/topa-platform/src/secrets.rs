//! 접속 비밀번호를 OS 보안 저장소에 맡긴다(macOS 키체인, Windows 자격 증명 관리자, Linux 커널 키링).
//! 파일에는 아무것도 남기지 않는다. 지원하지 않는 OS 에서는 저장이 실패하고 읽으면 없음이다.

const SERVICE: &str = "topa";

/// 저장소에서 항목을 찾는 이름. 프로토콜·사용자·호스트·포트가 같으면 같은 항목이다.
pub fn account_key(proto: &str, user: &str, host: &str, port: u16) -> String {
    format!("{proto}://{user}@{host}:{port}")
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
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

/// 저장소 대상 이름. 예전 방식과 같아서 이미 저장된 항목도 그대로 읽힌다.
pub fn target_name(key: &str) -> String {
    format!("{key}.{SERVICE}")
}

/// 비밀번호를 저장소에 넣는 바이트(UTF-16 리틀엔디언). 한도는 2560바이트.
pub fn password_blob(password: &str) -> Result<Vec<u8>, String> {
    let blob: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
    if blob.len() > 2560 {
        return Err("비밀번호가 너무 깁니다(최대 1280자)".into());
    }
    Ok(blob)
}

#[cfg(windows)]
mod imp {
    use super::{password_blob, target_name};
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::Security::Credentials::{
        CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
    };
    use windows::core::PWSTR;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn last_error(what: &str) -> String {
        let err = unsafe { GetLastError() };
        let msg = windows::core::Error::from(err.to_hresult()).message();
        format!("{what} 실패(코드 {}): {}", err.0, msg.trim())
    }

    /// 이 컴퓨터에만 남는 일반 자격 증명으로 쓴다(도메인·로밍 세션이 없어도 된다).
    pub fn save(key: &str, password: &str) -> Result<(), String> {
        let mut blob = password_blob(password)?;
        let mut target = wide(&target_name(key));
        let mut user = wide(key);
        let credential = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        let result = unsafe { CredWriteW(&credential, 0) }.map_err(|_| last_error("CredWrite"));
        blob.fill(0);
        result
    }

    pub fn load(key: &str) -> Option<String> {
        let target = wide(&target_name(key));
        let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
        unsafe { CredReadW(windows::core::PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut ptr) }.ok()?;
        let text = unsafe {
            let c = &*ptr;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            String::from_utf16(&units).ok()
        };
        unsafe { CredFree(ptr as *const _) };
        text
    }

    pub fn delete(key: &str) {
        let target = wide(&target_name(key));
        let _ = unsafe { CredDeleteW(windows::core::PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) };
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

/// 저장. 실패하면 이유를 `secrets.log` 에 남긴다(비밀번호는 쓰지 않는다).
pub fn save(key: &str, password: &str) -> Result<(), String> {
    let result = imp::save(key, password);
    if let Err(err) = &result {
        crate::append_log("secrets.log", &format!("저장 실패 {key}: {err}"));
    }
    result
}

pub use imp::{delete, load};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_identifies_server_and_user() {
        assert_eq!(account_key("sftp", "me", "a.example", 22), "sftp://me@a.example:22");
    }

    #[test]
    fn target_and_blob() {
        assert_eq!(target_name("sftp://me@h:22"), "sftp://me@h:22.topa");
        assert_eq!(password_blob("aé").unwrap(), vec![b'a', 0, 0xe9, 0]);
        assert!(password_blob(&"x".repeat(1280)).is_ok());
        assert!(password_blob(&"x".repeat(1281)).is_err());
    }
}
