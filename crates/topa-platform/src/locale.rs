//! OS 의 화면 언어. `ko-KR` 같은 로케일 이름을 돌려준다(모르면 빈 문자열).

/// 사용자가 OS 에서 고른 언어의 로케일 이름.
pub fn system_locale() -> String {
    #[cfg(windows)]
    {
        use windows::Win32::Globalization::GetUserDefaultLocaleName;
        let mut buf = [0u16; 85];
        // SAFETY: 버퍼는 LOCALE_NAME_MAX_LENGTH(85) 이상이다.
        let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
        if n > 1 {
            return String::from_utf16_lossy(&buf[..(n as usize - 1)]);
        }
        String::new()
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("defaults").args(["read", "-g", "AppleLanguages"]).output();
        out.ok().and_then(|o| first_language(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
            .unwrap_or_default()
    }
}

/// `defaults read -g AppleLanguages` 출력(`("ko-KR", "en-US")` 꼴)에서 첫 언어를 꺼낸다.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn first_language(text: &str) -> Option<String> {
    text.lines()
        .map(|l| l.trim().trim_matches(|c| matches!(c, '(' | ')' | ',' | '"' | ' ')))
        .find(|l| !l.is_empty())
        .map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_apple_languages() {
        assert_eq!(first_language("(\n    \"ko-KR\",\n    \"en-US\"\n)\n").as_deref(), Some("ko-KR"));
        assert_eq!(first_language("(\n    en\n)").as_deref(), Some("en"));
        assert_eq!(first_language("()"), None);
    }
}
