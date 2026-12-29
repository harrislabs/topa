//! 앱이 죽거나 멈췄을 때 이유를 파일에 남기는 장치.
//!
//! - 패닉: 메시지·위치·직전 이동 기록을 먼저 `crash.log` 에 쓰고 나서야 백트레이스를 시도한다(최대 1.5초만 기다린다).
//!   백트레이스의 심볼 해석은 큰 실행 파일에서 수 초가 걸릴 수 있어, 화면 스레드가 멈춘 채 강제 종료되던 일을 막는다.
//! - Windows 네이티브 예외(접근 위반 등): 예외 코드·주소·모듈을 적고 설정 폴더에 미니덤프(`crash-*.dmp`)를 남긴다.
//! - 화면 멈춤: 화면 스레드가 5초 넘게 `beat` 를 안 부르면 그때의 이동 기록을 적고 미니덤프를 한 번 남긴다.
//! - 이동 기록(`crumb`): 우클릭처럼 위험한 경로의 단계를 짧게 남겨 두는 고리 버퍼.
//! - 우클릭 도중 죽었는지 알리는 표지 파일(`menu-open.txt`).

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const CRUMBS: usize = 24;
static TRAIL: Mutex<VecDeque<(u64, &'static str)>> = Mutex::new(VecDeque::new());
static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
static LAST_BEAT: AtomicU64 = AtomicU64::new(0);
static BEATING: AtomicBool = AtomicBool::new(false);

fn ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// 단계 하나를 기록한다. 막히지 않는다(자리가 안 나면 그냥 건너뛴다).
pub fn crumb(what: &'static str) {
    if let Ok(mut t) = TRAIL.try_lock() {
        if t.len() >= CRUMBS {
            t.pop_front();
        }
        t.push_back((ms(), what));
    }
}

/// 최근 이동 기록(오래된 것부터, `+ms 단계`).
pub fn recent() -> String {
    let Ok(t) = TRAIL.try_lock() else { return "(기록을 읽지 못함)".into() };
    t.iter().map(|(at, what)| format!("+{at}ms {what}")).collect::<Vec<_>>().join(" | ")
}

/// 화면 스레드가 살아 있다는 신호. 150ms 틱이 부른다.
pub fn beat() {
    LAST_BEAT.store(ms().max(1), Ordering::SeqCst);
    BEATING.store(true, Ordering::SeqCst);
}

fn log(text: &str) {
    crate::append_log("crash.log", text);
}

/// 패닉 훅·예외 필터·멈춤 감시를 건다. 한 번만 부른다.
pub fn install(version: &'static str) {
    let _ = START.get_or_init(Instant::now);
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        // 먼저, 빨리, 짧게: 이유부터 파일에 남긴다.
        log(&format!("앱 패닉 v{version} [{}]: {info} | 직전: {}", thread.name().unwrap_or("이름 없음"), recent()));
        // 백트레이스는 이 스레드에서 잡되(싸다), 글자로 만드는 일(심볼 해석)은 다른 스레드에 맡기고 잠깐만 기다린다.
        let trace = std::backtrace::Backtrace::force_capture();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            let _ = tx.send(format!("{trace}"));
        });
        match rx.recv_timeout(Duration::from_millis(1500)) {
            Ok(text) => log(&format!("백트레이스:\n{text}")),
            Err(_) => log("백트레이스를 1.5초 안에 만들지 못해 생략합니다"),
        }
        default_hook(info);
    }));
    #[cfg(windows)]
    windows_impl::install_exception_filter(version);
    start_stall_watch(version);
}

fn start_stall_watch(version: &'static str) {
    let _ = std::thread::Builder::new().name("stall-watch".into()).spawn(move || {
        let mut reported = false;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if !BEATING.load(Ordering::SeqCst) {
                continue;
            }
            let stalled = ms().saturating_sub(LAST_BEAT.load(Ordering::SeqCst));
            if stalled >= 5000 {
                if !reported {
                    reported = true;
                    log(&format!("화면 멈춤 v{version}: {}ms 동안 응답 없음 | 직전: {}", stalled, recent()));
                    #[cfg(windows)]
                    windows_impl::write_dump("hang", None);
                }
            } else {
                reported = false;
            }
        }
    });
}

// ---- 우클릭 도중 죽었는지 알리는 표지 ----

const MENU_FILE: &str = "menu-open.txt";
static MENU_PENDING: AtomicBool = AtomicBool::new(false);

/// 표지에 대한 요청 번호(번호가 가장 앞선 요청만 파일에 반영한다). 화면 스레드는 이 숫자만 만지고 잠금을 잡지 않는다.
static MENU_SEQ: AtomicU64 = AtomicU64::new(0);
/// 표지 파일을 쓰고 지우는 스레드들끼리만 쓰는 잠금(화면 스레드는 잡지 않는다).
static MENU_IO: Mutex<()> = Mutex::new(());

/// 읽기를 시작했다: 표지를 남긴다(디스크 쓰기는 다른 스레드에서).
pub fn menu_open_begin() {
    MENU_PENDING.store(true, Ordering::SeqCst);
    let mine = MENU_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let Some(dir) = crate::settings::config_dir() else { return };
        let _io = MENU_IO.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if MENU_SEQ.load(Ordering::SeqCst) == mine {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join(MENU_FILE), format!("pid={}\n{}", std::process::id(), recent()));
        }
    });
}

/// 메뉴가 무사히 그려졌거나 닫혔다: 표지를 지운다.
pub fn menu_open_done() {
    if MENU_PENDING.swap(false, Ordering::SeqCst) {
        let mine = MENU_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        std::thread::spawn(move || {
            if let Some(dir) = crate::settings::config_dir() {
                let _io = MENU_IO.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                // 그 사이 새 읽기가 시작됐으면(번호가 올라갔으면) 새 표지를 지우지 않는다.
                if MENU_SEQ.load(Ordering::SeqCst) == mine {
                    let _ = std::fs::remove_file(dir.join(MENU_FILE));
                }
            }
        });
    }
}

/// 시작할 때: 지난 실행이 우클릭 도중 죽었으면(표지가 남아 있으면) 그 기록을 돌려주고 표지를 지운다.
pub fn take_menu_crash() -> Option<String> {
    let dir = crate::settings::config_dir()?;
    let path = dir.join(MENU_FILE);
    let text = std::fs::read_to_string(&path).ok()?;
    // 다른 topa 가 지금 읽는 중이라 남은 표지라면 건드리지 않는다.
    if let Some(pid) = text.lines().next().and_then(|l| l.strip_prefix("pid=")).and_then(|v| v.parse::<u32>().ok())
        && pid != std::process::id()
        && process_alive(pid)
    {
        return None;
    }
    let _ = std::fs::remove_file(&path);
    Some(text)
}

/// 그 번호의 프로세스가 살아 있는지(모르면 죽은 것으로 본다).
fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        windows_impl::alive(pid)
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("kill").args(["-0", &pid.to_string()]).output().is_ok_and(|o| o.status.success())
    }
}

#[cfg(windows)]
mod windows_impl {
    pub fn alive(pid: u32) -> bool {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        // SAFETY: 조회만 하고 핸들은 바로 닫는다.
        unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(h) => {
                    let _ = CloseHandle(h);
                    true
                }
                Err(_) => false,
            }
        }
    }

    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::HANDLE;
    use windows::core::BOOL;
    use windows::Win32::System::Diagnostics::Debug::{
        EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION, MiniDumpNormal, MiniDumpWithThreadInfo, MiniDumpWriteDump,
        SetUnhandledExceptionFilter,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId};

    static VERSION: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

    pub fn install_exception_filter(version: &'static str) {
        let _ = VERSION.set(version);
        // SAFETY: 필터 함수는 프로세스가 사는 동안 유효하다.
        unsafe {
            SetUnhandledExceptionFilter(Some(filter));
        }
    }

    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: 운영체제가 넘긴 예외 정보다.
        let (code, addr) = unsafe {
            info.as_ref()
                .and_then(|i| i.ExceptionRecord.as_ref())
                .map_or((0u32, 0usize), |r| (r.ExceptionCode.0 as u32, r.ExceptionAddress as usize))
        };
        super::log(&format!(
            "네이티브 예외 v{} 코드=0x{code:08x} 주소=0x{addr:x} | 직전: {}",
            VERSION.get().copied().unwrap_or("?"),
            super::recent()
        ));
        write_dump("crash", Some(info));
        0 // EXCEPTION_CONTINUE_SEARCH: 기본 처리(종료)로 넘긴다
    }

    /// 설정 폴더에 `crash-<이름>-<시각>.dmp` 를 쓴다. 최근 3개만 남긴다.
    pub fn write_dump(tag: &str, info: Option<*const EXCEPTION_POINTERS>) {
        let Some(dir) = crate::settings::config_dir() else { return };
        let _ = std::fs::create_dir_all(&dir);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let path = dir.join(format!("crash-{tag}-{stamp}.dmp"));
        let Ok(file) = std::fs::File::create(&path) else { return };
        let mut exc = info.map(|p| MINIDUMP_EXCEPTION_INFORMATION {
            // SAFETY: 현재 스레드 번호를 읽을 뿐이다.
            ThreadId: unsafe { GetCurrentThreadId() },
            ExceptionPointers: p.cast_mut(),
            ClientPointers: BOOL(0),
        });
        // SAFETY: 파일 핸들은 이 함수가 끝날 때까지 살아 있고, 예외 정보는 호출 동안만 쓴다.
        let result = unsafe {
            MiniDumpWriteDump(
                GetCurrentProcess(),
                GetCurrentProcessId(),
                HANDLE(file.as_raw_handle()),
                MiniDumpNormal | MiniDumpWithThreadInfo,
                exc.as_mut().map(|e| std::ptr::from_ref(e)),
                None,
                None,
            )
        };
        drop(file);
        super::log(&format!("덤프 {}: {}", path.display(), if result.is_ok() { "저장함" } else { "실패" }));
        prune_dumps(&dir);
    }

    fn prune_dumps(dir: &std::path::Path) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut dumps: Vec<_> = rd
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("crash-") && e.file_name().to_string_lossy().ends_with(".dmp"))
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        dumps.sort();
        while dumps.len() > 3 {
            let (_, p) = dumps.remove(0);
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crumbs_keep_the_latest_in_order() {
        for _ in 0..40 {
            crumb("가");
        }
        crumb("마지막");
        let text = recent();
        assert!(text.ends_with("마지막"));
        assert!(text.matches('|').count() < CRUMBS);
    }
}
