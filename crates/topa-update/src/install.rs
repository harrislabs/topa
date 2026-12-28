//! 내려받아 검증한 파일로 앱을 교체하고 다시 켠다.

use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::process::Command;

/// 내려받은 `file` 로 이 앱을 교체한다. 끝나면 호출한 쪽이 `relaunch` 후 종료해야 한다.
pub fn install(file: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return macos(file);
    #[cfg(windows)]
    return windows(file);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = file;
        Err("이 운영체제에서는 자동 업데이트를 지원하지 않습니다".into())
    }
}

/// 교체한 앱을 새 프로세스로 다시 켠다. 이 프로세스가 끝난 뒤에 뜨도록 잠깐 기다린다.
pub fn relaunch() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let bundle = current_bundle()?;
        Command::new("sh")
            .args(["-c", "sleep 1; exec open \"$0\""])
            .arg(&bundle)
            .spawn()
            .map_err(|e| format!("다시 시작하지 못함: {e}"))?;
    }
    // Windows 는 설치 프로그램이 설치를 마친 뒤 직접 다시 켠다.
    Ok(())
}

/// 지금 실행 중인 `.app` 묶음의 경로.
#[cfg(target_os = "macos")]
fn current_bundle() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("실행 파일 위치를 알 수 없음: {e}"))?;
    let bundle = exe
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or("앱 묶음(.app)으로 실행 중이 아니라 자동 교체를 할 수 없습니다")?;
    Ok(bundle.to_path_buf())
}

fn run(cmd: &mut Command, what: &str) -> Result<String, String> {
    let out = cmd.output().map_err(|e| format!("{what} 실패: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{what} 실패: {}", err.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(target_os = "macos")]
fn macos(dmg: &Path) -> Result<(), String> {
    install_to(dmg, &current_bundle()?)
}

/// 디스크 이미지 안의 `Topa.app` 으로 `bundle` 을 교체한다.
#[cfg(target_os = "macos")]
pub fn install_to(dmg: &Path, bundle: &Path) -> Result<(), String> {
    let parent = bundle.parent().ok_or("앱 위치를 알 수 없음")?;
    let tmp = dmg.parent().unwrap_or(Path::new("/tmp")).join("mnt");
    std::fs::create_dir_all(&tmp).map_err(|e| format!("임시 폴더 만들기 실패: {e}"))?;

    run(
        Command::new("hdiutil")
            .args(["attach", "-nobrowse", "-readonly", "-noverify", "-mountpoint"])
            .arg(&tmp)
            .arg(dmg),
        "디스크 이미지 열기",
    )?;
    let result = swap(&tmp.join("Topa.app"), bundle, parent);
    let _ = Command::new("hdiutil").args(["detach", "-force"]).arg(&tmp).output();
    result
}

/// `new` 를 `bundle` 자리에 옮겨 놓는다. 같은 볼륨에서 이름만 바꾸므로 중간에 실패해도
/// 이전 앱이 남는다.
#[cfg(target_os = "macos")]
fn swap(new: &Path, bundle: &Path, parent: &Path) -> Result<(), String> {
    if !new.exists() {
        return Err("디스크 이미지에 Topa.app 이 없습니다".into());
    }
    let staged = parent.join(".Topa.update.app");
    let old = parent.join(".Topa.old.app");
    let _ = std::fs::remove_dir_all(&staged);
    let _ = std::fs::remove_dir_all(&old);

    run(Command::new("ditto").arg(new).arg(&staged), "새 앱 복사")
        .map_err(|e| format!("{e} (폴더에 쓸 권한이 있는지 확인하세요: {})", parent.display()))?;
    run(Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(&staged), "새 앱 서명 확인")
        .inspect_err(|_| {
            let _ = std::fs::remove_dir_all(&staged);
        })?;
    std::fs::rename(bundle, &old).map_err(|e| format!("이전 앱 치우기 실패: {e}"))?;
    if let Err(e) = std::fs::rename(&staged, bundle) {
        let _ = std::fs::rename(&old, bundle);
        return Err(format!("새 앱 넣기 실패: {e}"));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

#[cfg(windows)]
fn windows(setup: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // 메뉴 호스트(앱과 같은 실행 파일)가 남아 있으면 설치 프로그램이 파일을 바꾸지 못한다. 이 프로세스만 빼고 정리한다.
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "topa.exe", "/FI"])
        .arg(format!("PID ne {}", std::process::id()))
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let log = std::env::temp_dir().join("topa-update-setup.log");
    let _ = std::fs::remove_file(&log);
    // 설치 프로그램이 앱을 닫고 교체한 뒤 다시 켠다. 호출한 쪽은 곧바로 종료해야 한다.
    let mut child = Command::new(setup)
        .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS", "/FORCECLOSEAPPLICATIONS"])
        // 설치가 실패해도 이유를 볼 수 있게 설치 프로그램의 기록을 남긴다.
        .arg(format!("/LOG={}", log.display()))
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|e| format!("설치 프로그램을 실행하지 못함: {e}"))?;
    // 곧바로 실패로 끝나면(권한·잠긴 파일 등) 앱을 닫지 않고 이유를 알린다. 정상이면 설치 프로그램이 이 앱을 닫는다.
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if let Ok(Some(status)) = child.try_wait() {
            if status.success() {
                return Ok(());
            }
            return Err(format!("설치 프로그램이 종료 코드 {}(으)로 끝났습니다. {}", status.code().unwrap_or(-1), log_tail(&log)));
        }
    }
    Ok(())
}

/// 설치 프로그램 기록의 마지막 몇 줄(오류 이유가 보통 거기에 있다).
#[cfg(windows)]
fn log_tail(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let from = lines.len().saturating_sub(4);
    lines[from..].join(" / ")
}
