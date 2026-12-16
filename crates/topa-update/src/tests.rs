use std::io::Cursor;

use super::*;

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

#[test]
fn versions_parse_and_order() {
    assert_eq!(v("v0.2.0").to_string(), "0.2.0");
    assert!(v("0.1.0") < v("0.1.1"));
    assert!(v("0.9.0") < v("0.10.0"));
    assert!(v("1.0.0-rc1") < v("1.0.0"));
    assert!(v("1.0.0") > v("0.99.99"));
    assert!(Version::parse("1.2").is_none());
    assert!(Version::parse("1.2.3.4").is_none());
    assert!(Version::parse("nightly").is_none());
}

fn release(tag: &str, draft: bool, assets: &[&str]) -> String {
    let assets: Vec<String> = assets
        .iter()
        .map(|n| format!(r#"{{"name":"{n}","size":10,"browser_download_url":"https://example.invalid/{tag}/{n}"}}"#))
        .collect();
    format!(
        r#"{{"tag_name":"{tag}","draft":{draft},"html_url":"https://example.invalid/{tag}","assets":[{}]}}"#,
        assets.join(",")
    )
}

fn list(releases: &[String]) -> String {
    format!("[{}]", releases.join(","))
}

#[test]
fn newest_picks_the_highest_signed_release() {
    let json = list(&[
        release("v0.3.0", false, &["topa-0.3.0-macos-arm64.dmg"]), // 서명 없음
        release("v0.2.0", false, &["topa-0.2.0-macos-arm64.dmg", "topa-0.2.0-macos-arm64.dmg.minisig"]),
        release("v0.4.0", true, &["topa-0.4.0-macos-arm64.dmg", "topa-0.4.0-macos-arm64.dmg.minisig"]),
        release("v0.1.0", false, &["topa-0.1.0-macos-arm64.dmg", "topa-0.1.0-macos-arm64.dmg.minisig"]),
    ]);
    let found = newest(&json, &v("0.1.0"), "macos-arm64.dmg").unwrap().unwrap();
    assert_eq!(found.version, v("0.2.0"));
    assert_eq!(found.file_name, "topa-0.2.0-macos-arm64.dmg");
    assert!(found.sig_url.ends_with("topa-0.2.0-macos-arm64.dmg.minisig"));
    assert_eq!(found.page_url, "https://example.invalid/v0.2.0");
}

#[test]
fn newest_is_none_when_up_to_date_or_no_file_for_this_platform() {
    let json = list(&[release(
        "v0.2.0",
        false,
        &["topa-0.2.0-windows-x64-setup.exe", "topa-0.2.0-windows-x64-setup.exe.minisig"],
    )]);
    assert!(newest(&json, &v("0.2.0"), "windows-x64-setup.exe").unwrap().is_none());
    assert!(newest(&json, &v("0.1.0"), "macos-arm64.dmg").unwrap().is_none());
    assert!(newest("not json", &v("0.1.0"), "macos-arm64.dmg").is_err());
}

fn sign(data: &[u8]) -> (String, String) {
    let pair = minisign::KeyPair::generate_encrypted_keypair(Some(String::new())).unwrap();
    let sig = minisign::sign(None, &pair.sk, Cursor::new(data), Some("file:x"), None).unwrap();
    (sig.to_string(), pair.pk.to_box().unwrap().to_string())
}

#[test]
fn verify_accepts_only_the_signed_bytes_and_key() {
    let (sig, key) = sign(b"release bytes");
    assert!(verify(b"release bytes", &sig, &key).is_ok());
    assert!(verify(b"release bytez", &sig, &key).is_err());
    let (_, other_key) = sign(b"release bytes");
    assert!(verify(b"release bytes", &sig, &other_key).is_err());
    assert!(verify(b"release bytes", "garbage", &key).is_err());
}

#[test]
fn embedded_public_key_is_valid() {
    assert!(PublicKey::decode(PUBLIC_KEY).is_ok());
}

#[test]
fn feed_picks_the_newest_release_that_has_a_signature() {
    let feed = r#"<feed>
      <entry><link rel="alternate" href="https://github.com/o/r/releases/tag/v0.4.3"/></entry>
      <entry><link rel="alternate" href="https://github.com/o/r/releases/tag/v0.4.2"/></entry>
      <entry><link rel="alternate" href="https://github.com/o/r/releases/tag/v0.1.0"/></entry>
      <entry><link rel="alternate" href="https://github.com/o/r/releases/tag/not-a-version"/></entry>
    </feed>"#;
    // 0.4.3 은 서명이 아직 없다 → 0.4.2.
    let mut signed = |url: &str| !url.contains("v0.4.3");
    let u = newest_from_feed(feed, &v("0.3.0"), "windows-x64-setup.exe", &mut signed).unwrap();
    assert_eq!(u.version.to_string(), "0.4.2");
    assert!(u.file_url.ends_with("/v0.4.2/topa-0.4.2-windows-x64-setup.exe"));
    assert!(u.sig_url.ends_with(".minisig"));
    // 이미 최신이면 없음.
    let mut any = |_: &str| true;
    assert!(newest_from_feed(feed, &v("0.4.3"), "windows-x64-setup.exe", &mut any).is_none());
}
