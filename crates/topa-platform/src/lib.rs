//! OS 종속 코드를 모아 두는 곳. 상위 crate 는 `topa-core` 의 trait 만 보고 쓴다.
//!
//! Windows 구현(휴지통, 아이콘·썸네일, 드래그앤드롭, 셸 메뉴 등)을 먼저 채우고,
//! 다른 OS 는 같은 인터페이스로 뒤따른다.

pub mod icons;
pub mod local;
pub mod settings;
#[cfg(windows)]
pub mod windows;

pub use local::LocalVfs;
pub use settings::Settings;

/// 현재 빌드 대상 OS 이름.
pub fn os_name() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_name_is_known() {
        assert!(["windows", "macos", "linux"].contains(&os_name()));
    }
}
