//! OS 종속 코드를 모아 두는 곳. 상위 crate 는 `topa-core` 의 trait 만 보고 쓴다.
//!
//! Windows 구현(휴지통, 아이콘·썸네일, 드래그앤드롭, 셸 메뉴 등)을 먼저 채우고,
//! 다른 OS 는 같은 인터페이스로 뒤따른다.

pub mod favorites;
pub mod icons;
pub mod local;
pub mod locale;
pub mod known_hosts;
pub mod saved;
pub mod secrets;
pub mod settings;
pub mod shell_menu;
#[cfg(windows)]
pub mod windows;

pub use local::LocalVfs;
pub use saved::SavedConnection;
pub use settings::{PaneTabs, Settings, append_log};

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

/// 파일이나 폴더를 OS 휴지통으로 보낸다. 되돌릴 수 있는 삭제.
///
/// macOS 는 시스템 API, Windows 는 PowerShell 의 휴지통 삭제, 그 밖에는 `gio trash` 를 쓴다.
pub fn move_to_trash(path: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSFileManager, NSString, NSURL};
        let path = path.to_str().ok_or("경로를 문자열로 바꿀 수 없습니다")?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|e| e.localizedDescription().to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        use std::process::Command;
        let output = if cfg!(windows) {
            let p = path.to_string_lossy().replace('\'', "''");
            let method = if path.is_dir() { "DeleteDirectory" } else { "DeleteFile" };
            let script = format!(
                "Add-Type -AssemblyName Microsoft.VisualBasic; \
                 [Microsoft.VisualBasic.FileIO.FileSystem]::{method}('{p}', 'OnlyErrorDialogs', 'SendToRecycleBin')"
            );
            Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).output()
        } else {
            Command::new("gio").arg("trash").arg(path).output()
        };
        match output {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
            Err(e) => Err(e.to_string()),
        }
    }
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
