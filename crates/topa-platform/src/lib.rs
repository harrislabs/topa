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

/// 파일이나 폴더를 OS 기본 앱으로 연다. 앱이 끝나길 기다리지 않는다.
pub fn open_with_default(path: &std::path::Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("explorer");
        c.arg(path);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(path);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd.spawn().map(|mut child| {
        // 종료 상태만 거두어 좀비 프로세스를 남기지 않는다.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    })
}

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
