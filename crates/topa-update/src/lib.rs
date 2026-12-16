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

/// 릴리즈 피드. API 가 아니라 웹 주소라 호출 횟수 제한(403)에 덜 걸리고, 사내망에서도 대개 통한다.
const FEED_URL: &str = "https://github.com/harrislabs/topa/releases.atom";
const DOWNLOAD_BASE: &str = "https://github.com/harrislabs/topa/releases/download";
/// 피드가 막혔을 때 쓰는 릴리즈 목록 API.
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

/// `platform` 이 참이면 OS 인증서 저장소(회사 프록시가 심은 인증서도 믿음), 아니면 내장 루트를 쓴다.
fn agent(platform: bool) -> Result<ureq::Agent, String> {
    // 앱 전체가 ring 을 쓰므로 같은 것으로 맞춘다(양자내성 키 교환은 필요 없다).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let roots = if platform { ureq::tls::RootCerts::PlatformVerifier } else { ureq::tls::RootCerts::WebPki };
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(provider)
        .root_certs(roots)
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .user_agent("topa-update")
        .timeout_global(Some(Duration::from_secs(600)))
        .timeout_connect(Some(Duration::from_secs(15)))
        .build();
    Ok(config.into())
}

/// OS 인증서 저장소로 먼저 시도하고, 실패하면 내장 루트로 다시 시도한다.
/// 둘 다 실패하면 두 원인을 함께 돌려줘 사용자가 무엇이 막혔는지 알 수 있게 한다.
fn with_agent<T>(mut op: impl FnMut(&ureq::Agent) -> Result<T, String>) -> Result<T, String> {
    let first = agent(true).and_then(|a| op(&a));
    match first {
        Ok(v) => Ok(v),
        Err(e1) => match agent(false).and_then(|a| op(&a)) {
            Ok(v) => Ok(v),
            Err(e2) => Err(if e1 == e2 { e2 } else { format!("{e2} (OS 인증서로도 실패: {e1})") }),
        },
    }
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

/// 피드에서 `current` 보다 높은 가장 새 버전을 고른다. 서명 파일(`signed(주소)`)이 아직 없는 릴리즈는 건너뛴다.
pub fn newest_from_feed(
    feed: &str,
    current: &Version,
    suffix: &str,
    signed: &mut dyn FnMut(&str) -> bool,
) -> Option<Update> {
    let mut found: Vec<(Version, String)> = Vec::new();
    for part in feed.split("/releases/tag/").skip(1) {
        let tag: String = part.chars().take_while(|c| !matches!(c, '"' | '\'' | '<' | '&' | ' ')).collect();
        if let Some(v) = Version::parse(&tag)
            && v > *current
            && !found.iter().any(|(f, _)| *f == v)
        {
            found.push((v, tag));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    for (version, tag) in found {
        let file_name = format!("topa-{version}-{suffix}");
        let file_url = format!("{DOWNLOAD_BASE}/{tag}/{file_name}");
        let sig_url = format!("{file_url}.minisig");
        if signed(&sig_url) {
            return Some(Update {
                version,
                page_url: format!("https://github.com/harrislabs/topa/releases/tag/{tag}"),
                file_name,
                file_url,
                file_size: 0,
                sig_url,
            });
        }
    }
    None
}

fn get_text(url: &str, accept: &str) -> Result<String, String> {
    with_agent(|agent| {
        let mut body = agent
            .get(url)
            .header("Accept", accept)
            .call()
            .map_err(|e| format!("업데이트 확인 실패: {e}"))?
            .into_body();
        body.read_to_string().map_err(|e| format!("업데이트 확인 실패: {e}"))
    })
}

/// 새 버전이 있는지 확인한다. 이 플랫폼용 파일이 없으면 `None`.
///
/// 먼저 릴리즈 피드(웹 주소)를 보고, 안 되면 GitHub API 로 다시 시도한다.
pub fn check(current: &str) -> Result<Option<Update>, String> {
    let Some(suffix) = platform_suffix() else { return Ok(None) };
    let current = Version::parse(current).ok_or("현재 버전을 해석할 수 없음")?;
    if let Some(url) = override_var("TOPA_UPDATE_URL") {
        return newest(&get_text(&url, "application/vnd.github+json")?, &current, suffix);
    }
    let feed_error = match get_text(FEED_URL, "application/atom+xml") {
        Ok(feed) => {
            let mut signed = |url: &str| get_text(url, "*/*").is_ok();
            return Ok(newest_from_feed(&feed, &current, suffix, &mut signed));
        }
        Err(e) => e,
    };
    match get_text(RELEASES_URL, "application/vnd.github+json") {
        Ok(json) => newest(&json, &current, suffix),
        Err(api_error) => Err(format!("{feed_error} / API: {api_error}")),
    }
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
    // 서명과 본문 요청 모두 같은 인증서 방식으로 보낸다(먼저 되는 쪽을 고른다).
    let (sig, response) = with_agent(|agent| {
        let sig = agent
            .get(&update.sig_url)
            .call()
            .map_err(|e| format!("서명 받기 실패: {e}"))?
            .into_body()
            .read_to_string()
            .map_err(|e| format!("서명 받기 실패: {e}"))?;
        let response = agent.get(&update.file_url).call().map_err(|e| format!("내려받기 실패: {e}"))?;
        Ok((sig, response))
    })?;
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
