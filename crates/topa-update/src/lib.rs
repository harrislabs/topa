//! 새 버전 확인, 내려받기, 서명 검증, 교체.
//!
//! 릴리즈는 GitHub Releases 에 올라가고, 파일마다 minisign 서명(`.minisig`)이 붙는다.
//! 앱에 박힌 공개키로 검증이 통과한 파일만 설치한다.

mod install;
mod version;

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use minisign_verify::{PublicKey, Signature};

pub use install::{install, relaunch};
#[cfg(target_os = "macos")]
pub use install::install_to;
pub use version::Version;

/// 릴리즈 목록을 받아 올 주소.
const RELEASES_URL: &str = "https://api.github.com/repos/harrislabs/topa/releases?per_page=10";
/// 릴리즈 파일 서명을 검증하는 공개키(minisign 형식).
const PUBLIC_KEY: &str = include_str!("../minisign.pub");
/// 이보다 큰 파일은 받지 않는다.
const MAX_DOWNLOAD: u64 = 300 * 1024 * 1024;

/// 올릴 수 있는 새 버전.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: Version,
    /// 릴리즈 페이지.
    pub page_url: String,
    pub file_name: String,
    pub file_url: String,
    pub file_size: u64,
    pub sig_url: String,
}

/// 이 플랫폼용 설치 파일의 이름 끝부분. 지원하지 않는 플랫폼이면 `None`.
pub fn platform_suffix() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("macos-arm64.dmg")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("windows-x64-setup.exe")
    } else {
        None
    }
}

/// 디버그 빌드에서만 시험용으로 주소와 공개키를 환경 변수로 바꿀 수 있다.
fn override_var(name: &str) -> Option<String> {
    if cfg!(debug_assertions) { std::env::var(name).ok() } else { None }
}

fn agent() -> Result<ureq::Agent, String> {
    // 앱 전체가 ring 을 쓰므로 같은 것으로 맞춘다(양자내성 키 교환은 필요 없다).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(provider)
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .user_agent("topa-update")
        .timeout_global(Some(Duration::from_secs(600)))
        .timeout_connect(Some(Duration::from_secs(15)))
        .build();
    Ok(config.into())
}

/// 릴리즈 목록 JSON 에서 `current` 보다 높은 가장 새 버전을 고른다. 서명 파일이 아직
/// 올라오지 않은 릴리즈와 초안은 건너뛴다.
pub fn newest(json: &str, current: &Version, suffix: &str) -> Result<Option<Update>, String> {
    let list: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("릴리즈 목록 해석 실패: {e}"))?;
    let releases = list.as_array().ok_or("릴리즈 목록 형식이 올바르지 않음")?;
    let mut best: Option<Update> = None;
    for release in releases {
        if release["draft"].as_bool() == Some(true) {
            continue;
        }
        let Some(tag) = release["tag_name"].as_str() else { continue };
        let Some(version) = Version::parse(tag) else { continue };
        if version <= *current || best.as_ref().is_some_and(|b| b.version >= version) {
            continue;
        }
        let want = format!("topa-{}-{suffix}", version);
        let find = |name: &str| {
            release["assets"].as_array()?.iter().find(|a| a["name"].as_str() == Some(name))
        };
        let (Some(file), Some(sig)) = (find(&want), find(&format!("{want}.minisig"))) else {
            continue;
        };
        let (Some(file_url), Some(sig_url)) = (
            file["browser_download_url"].as_str(),
            sig["browser_download_url"].as_str(),
        ) else {
            continue;
        };
        best = Some(Update {
            version,
            page_url: release["html_url"].as_str().unwrap_or_default().to_string(),
            file_name: want,
            file_url: file_url.to_string(),
            file_size: file["size"].as_u64().unwrap_or(0),
            sig_url: sig_url.to_string(),
        });
    }
    Ok(best)
}

/// 새 버전이 있는지 확인한다. 이 플랫폼용 파일이 없으면 `None`.
pub fn check(current: &str) -> Result<Option<Update>, String> {
    let Some(suffix) = platform_suffix() else { return Ok(None) };
    let current = Version::parse(current).ok_or("현재 버전을 해석할 수 없음")?;
    let url = override_var("TOPA_UPDATE_URL").unwrap_or_else(|| RELEASES_URL.to_string());
    let mut body = agent()?
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("업데이트 확인 실패: {e}"))?
        .into_body();
    let text = body.read_to_string().map_err(|e| format!("업데이트 확인 실패: {e}"))?;
    newest(&text, &current, suffix)
}

/// 파일 내용이 서명과 맞는지 확인한다.
pub fn verify(data: &[u8], signature: &str, public_key: &str) -> Result<(), String> {
    let key = PublicKey::decode(public_key).map_err(|e| format!("공개키 오류: {e}"))?;
    let sig = Signature::decode(signature).map_err(|e| format!("서명 형식 오류: {e}"))?;
    key.verify(data, &sig, false).map_err(|_| "서명이 맞지 않아 설치하지 않았습니다".to_string())
}

/// 업데이트 파일을 `dir` 에 내려받아 서명을 검증한다. `progress(받은 바이트, 전체)`.
pub fn download(
    update: &Update,
    dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("임시 폴더 만들기 실패: {e}"))?;
    let agent = agent()?;

    let sig = agent
        .get(&update.sig_url)
        .call()
        .map_err(|e| format!("서명 받기 실패: {e}"))?
        .into_body()
        .read_to_string()
        .map_err(|e| format!("서명 받기 실패: {e}"))?;

    let response = agent.get(&update.file_url).call().map_err(|e| format!("내려받기 실패: {e}"))?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
        .unwrap_or(update.file_size);
    if total > MAX_DOWNLOAD {
        return Err("파일이 너무 커서 받지 않았습니다".into());
    }
    let mut reader = response.into_body().into_reader();
    let mut data = Vec::with_capacity(total as usize);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("내려받기 실패: {e}"))?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
        if data.len() as u64 > MAX_DOWNLOAD {
            return Err("파일이 너무 커서 받지 않았습니다".into());
        }
        progress(data.len() as u64, total);
    }

    let key = override_var("TOPA_UPDATE_PUBKEY").unwrap_or_else(|| PUBLIC_KEY.to_string());
    verify(&data, &sig, &key)?;

    let path = dir.join(&update.file_name);
    let mut file = fs::File::create(&path).map_err(|e| format!("파일 쓰기 실패: {e}"))?;
    file.write_all(&data).map_err(|e| format!("파일 쓰기 실패: {e}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests;
