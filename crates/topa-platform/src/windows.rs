//! Windows 전용 구현: 셸(탐색기) 우클릭 메뉴 호스트.
//!
//! `topa --shell-host` 로 뜬 별도 프로세스에서만 부른다(`shell_menu` 참고). 셸 확장 DLL 이
//! 멈추거나 죽어도 앱 본체는 영향을 받지 않는다. 메뉴는 화면에 띄우지 않고 항목만 읽어
//! 앱이 직접 그리게 하고, 고른 항목은 같은 `IContextMenu` 로 실행한다.

use std::ffi::c_void;
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{GlobalFree, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HWND, LPARAM, S_OK, WPARAM};
use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, IDropSource, IDropSource_Impl};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL};
use windows::Win32::System::Com::{STGMEDIUM, STGMEDIUM_0};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_HDROP;
use windows::core::IUnknown;
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::Storage::FileSystem::GetShortPathNameW;
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx};
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
use windows::Win32::UI::Shell::{
    CMF_EXPLORE, CMF_NORMAL, GCS_VERBW, SEE_MASK_UNICODE, CMINVOKECOMMANDINFOEX, IContextMenu, IContextMenu2, IContextMenu3,
    ILCombine, ILCreateFromPathW, IShellFolder, IShellItem, SHBindToObject, SHBindToParent, SHCreateItemFromParsingName,
    SHGDN_FORPARSING, SHGDN_INFOLDER, SHGDNF, SHCreateDataObject, SHGetDesktopFolder, SHGetIDListFromObject, SHParseDisplayName, SHCONTF_FOLDERS,
    SHCONTF_INCLUDEHIDDEN, SHCONTF_NONFOLDERS, StrRetToBufW, IEnumIDList, ILFindLastID, IPersistFolder2, SHCreateThreadRef,
    SHDoDragDrop, SHGetThreadRef, SHSetThreadRef,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, DispatchMessageW, EnumWindows, GetMenuItemCount, GetMenuItemInfoW,
    GetWindowThreadProcessId, HMENU, IsWindowVisible, MENUITEMINFOW, MFS_CHECKED, MFS_DISABLED, MFS_GRAYED,
    MFT_SEPARATOR, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU, MSG, PM_REMOVE, PeekMessageW,
    SW_SHOWNORMAL, TranslateMessage, WM_INITMENUPOPUP, WM_QUIT,
};
use windows::core::{BOOL, HRESULT, Interface, PCSTR, PCWSTR, PSTR, PWSTR};

use crate::shell_menu::{FLAG_CHECKED, FLAG_DISABLED, FLAG_SUBMENU, clean_label, double_nul_path, normalize_path};

/// 메뉴 명령 번호의 시작과 끝. 확장들이 이 범위 안에서 번호를 나눠 쓴다.
const ID_FIRST: u32 = 1;
const ID_LAST: u32 = 0x7FFF;

/// 사용자가 정한 하위 메뉴 지연(ms). 읽지 못하거나 터무니없으면 기본값.
pub fn menu_show_delay_ms() -> u64 {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETMENUSHOWDELAY, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
    let mut v: u32 = 0;
    // SAFETY: `SPI_GETMENUSHOWDELAY` 는 `u32` 하나를 쓴다.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETMENUSHOWDELAY, 0, Some(&mut v as *mut u32 as *mut c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
    }
    .is_ok();
    if ok && v <= 4000 { u64::from(v) } else { crate::DEFAULT_MENU_SHOW_DELAY_MS }
}

/// 호스트 프로세스의 진입점. 종료 코드를 돌려준다.
/// 호스트의 표준 출력에 한 줄을 쓴다. 앱이 이미 파이프를 닫았어도 패닉하지 않는다.
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

pub fn run_shell_host() -> i32 {
    // 확장이 죽어도 "응답하지 않음"·오류 창이 뜨지 않게 한다(앱이 그 창을 기다리며 멈춘 것처럼 보이지 않도록).
    // SAFETY: 프로세스 오류 모드만 바꾼다.
    unsafe {
        use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode};
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    }
    start_watchdog();
    // 입력은 별도 스레드가 줄 단위로 받는다. 데우는 도중에 요청이 오면 바로 알아채 데우기를 멈추려는 것이다.
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    // 데우는 중에 먼저 도착한 줄(요청 등). 아래 요청 처리에서 맨 앞에 되돌려 준다.
    let mut pending: Vec<String> = Vec::new();
    let mut warmed: std::collections::HashSet<String> = std::collections::HashSet::new();
    // 미리 띄운 호스트(`--warm`)는 요청이 오기 전에 COM 만 켜 둔다. 확장은 부르지 않는다.
    // 앱이 힌트(`WARM`)를 보내면 그 종류(사용자가 실제로 우클릭한 것)만 한 종류씩 차례로 메뉴를 만들어 확장 DLL 을 올려 둔다.
    // 힌트와 힌트 사이에 요청이 오면 거기서 멈추고 요청부터 처리한다.
    let mut ole_ready = false;
    if std::env::args().any(|a| a == "--warm") {
        // 미리 띄운 호스트는 요청이 올 때까지 아무것도 켜지 않는다. 메시지를 처리하지 않는 스레드가 OLE 를 켜 둔 채
        // 오래 기다리면(STA 는 창 메시지를 처리해야 한다) 시스템의 다른 프로그램이 그 스레드를 기다리며 막힐 수 있다.
        // 힌트를 받을 때만(설정에서 미리 읽기를 켠 경우) OLE 를 켜고 데운다.
        while let Some(line) = recv_pumping(&rx) {
            match line.split_once('\t') {
                Some(("WARM", ext)) => {
                    if !ole_ready {
                        // SAFETY: 이 스레드를 STA 로 한 번 초기화한다. 이후 요청도 같은 스레드에서 처리한다.
                        ole_ready = unsafe { OleInitialize(None) }.is_ok();
                    }
                    if ole_ready && warmed.insert(ext.to_ascii_lowercase()) {
                        warm_probe(ext);
                    }
                    if !drain_pending(&rx, &mut pending, &mut warmed, ole_ready) {
                        break;
                    }
                }
                _ => {
                    pending.push(line);
                    break;
                }
            }
        }
    }
    // 확장 쪽에서 패닉이 나도 앱이 이유를 알 수 있게 표준 출력에도 남긴다.
    std::panic::set_hook(Box::new(|info| {
        let msg = clean_label(&format!("호스트 패닉: {info}"));
        crate::append_log("crash.log", &msg);
        // 데우기(`warm_probe`) 안의 패닉은 삼켜지므로, 앱이 응답으로 오해하지 않게 표준 출력에는 쓰지 않는다.
        if !IN_PROBE.with(std::cell::Cell::get) {
            say(&format!("ERR\t{msg}"));
        }
        let _ = writeln!(std::io::stderr(), "{msg}");
    }));
    let mut lines = pending.into_iter().chain(std::iter::from_fn(|| recv_pumping(&rx))).map(Ok::<String, std::io::Error>);

    // 메뉴를 고르지 않고 닫으면(`CLOSE`) 같은 프로세스가 다음 요청을 받는다. 확장 DLL 이 이미 올라 있어 두 번째부터 빠르다.
    {
    // 미리 띄워 둔 호스트는 요청을 기다리다가 앱이 끝나면 `GO` 없이 입력이 닫힌다. 그때는 조용히 끝낸다.
    let mut dir: Option<String> = None;
    let mut paths: Vec<String> = Vec::new();
    let mut got_go = false;
    for line in lines.by_ref() {
        let Ok(line) = line else { return 0 };
        match line.split_once('\t') {
            Some(("PATH", p)) => paths.push(p.to_string()),
            Some(("DIR", d)) => dir = Some(d.to_string()),
            Some(("WARM", ext)) => {
                // 앱이 보내는 힌트: 보이는 폴더에 많은 파일 종류의 확장을 미리 올려 둔다.
                if ole_ready && warmed.insert(ext.to_ascii_lowercase()) {
                    warm_probe(ext);
                }
            }
            _ if line == "GO" => {
                got_go = true;
                break;
            }
            _ if line == "QUIT" => return 0,
            _ => {}
        }
    }
    if !got_go {
        return 0;
    }
    // 미리 띄운 호스트는 위에서 이미 켰다. 그렇지 않으면 요청을 받은 뒤에 켠다.
    // `CoInitializeEx` 가 아니라 `OleInitialize` 를 쓴다: 폴더에 붙은 셸 확장(네임스페이스 확장 등)이
    // OLE 를 요구하면 경로 해석이 E_INVALIDARG 로 실패하기 때문이다. 복사·잘라내기 명령도 OLE 클립보드를 쓴다.
    // SAFETY: 이 스레드를 단일 스레드 아파트(STA)로 한 번 초기화한다. 셸 확장이 요구하는 모델이다.
    if !ole_ready && unsafe { OleInitialize(None) }.is_err() {
        say("ERR\tCOM 을 초기화하지 못했습니다");
        return 1;
    }

    let t0 = Instant::now();
    busy_begin(QUERY_BUDGET);
    // SAFETY: 아래 함수들은 셸 COM 객체를 다루며, 포인터는 이 호출 안에서만 쓰고 짝을 맞춰 해제한다.
    let mut steps: Vec<(&'static str, u128)> = Vec::new();
    let query = unsafe { build_menu(dir.as_deref(), &paths, &mut steps) };
    let (cm, hmenu, _pidls) = match query {
        Ok(v) => v,
        Err(e) => {
            busy_end();
            say(&format!("ERR\t{}", clean_label(&e)));
            return 1;
        }
    };
    let t_query = t0.elapsed();
    let cm2: Option<IContextMenu2> = cm.cast().ok();
    let cm3: Option<IContextMenu3> = cm.cast().ok();
    // 하위 메뉴는 처음에 펼치지 않는다. 앱이 열 때(`EXPAND`) 그 메뉴만 채운다.
    let mut subs: Vec<(HMENU, i32)> = Vec::new();
    let mut out = String::new();
    // SAFETY: `hmenu` 는 위에서 만든 살아 있는 메뉴다.
    unsafe { read_menu(hmenu, &cm, &mut subs, &mut out) };
    let t_read = t0.elapsed() - t_query;
    out.push_str(&format!("T\t메뉴 만들기(확장 로드 포함)\t{}\n", t_query.as_millis()));
    for (name, ms) in &steps {
        out.push_str(&format!("T\t  └ {name}\t{ms}\n"));
    }
    out.push_str(&format!("T\t최상위 항목 읽기\t{}\n", t_read.as_millis()));
    out.push_str("END\n");
    busy_end();
    {
        let stdout = std::io::stdout();
        let mut w = stdout.lock();
        if w.write_all(out.as_bytes()).and_then(|_| w.flush()).is_err() {
            return 1;
        }
    }

    // 앱이 고를 때까지 기다린다. 끊기거나 QUIT 이면 아무것도 실행하지 않는다.
    let mut chosen: Option<u32> = None;
    let mut closed = false;
    for line in lines.by_ref() {
        let Ok(line) = line else { break };
        match line.split_once('\t') {
            Some(("INVOKE", id)) => {
                chosen = id.trim().parse().ok();
                break;
            }
            Some(("EXPAND", token)) => {
                busy_begin(QUERY_BUDGET);
                set_phase(format!("하위 메뉴 펼치기 {}", token.trim()));
                let started = Instant::now();
                let mut out = String::new();
                if let Some(&(sub, pos)) = token.trim().parse::<usize>().ok().and_then(|t| subs.get(t)) {
                    // 보내기·연결 프로그램 같은 메뉴는 이 알림을 받아야 내용을 채운다.
                    // SAFETY: 확장이 구현한 `HandleMenuMsg` 를 부른다. 실패해도 무시한다. `sub` 는 부모 메뉴가 소유한다.
                    unsafe {
                        let wp = WPARAM(sub.0 as usize);
                        let init = LPARAM(pos as isize);
                        if let Some(cm3) = cm3.as_ref() {
                            let mut result = windows::Win32::Foundation::LRESULT(0);
                            let _ = cm3.HandleMenuMsg2(WM_INITMENUPOPUP, wp, init, Some(&mut result));
                        } else if let Some(cm2) = cm2.as_ref() {
                            let _ = cm2.HandleMenuMsg(WM_INITMENUPOPUP, wp, init);
                        }
                        read_menu(sub, &cm, &mut subs, &mut out);
                    }
                }
                out.push_str(&format!("T\t하위 메뉴 {token} 펼치기\t{}\n", started.elapsed().as_millis()));
                out.push_str("END\n");
                busy_end();
                let stdout = std::io::stdout();
                let mut w = stdout.lock();
                if w.write_all(out.as_bytes()).and_then(|_| w.flush()).is_err() {
                    break;
                }
            }
            _ if line == "CLOSE" => {
                closed = true;
                break;
            }
            _ if line == "QUIT" => break,
            _ => {}
        }
    }
    if let Some(id) = chosen {
        // SAFETY: `cm` 는 메뉴를 만든 바로 그 객체이고, `id` 는 읽어 낸 번호다.
        unsafe { invoke(&cm, id) };
        pump_until_idle();
        // SAFETY: 위에서 만든 메뉴를 한 번만 해제한다.
        unsafe {
            let _ = DestroyMenu(hmenu);
        }
        return 0;
    }
    // SAFETY: 위에서 만든 메뉴를 한 번만 해제한다.
    unsafe {
        let _ = DestroyMenu(hmenu);
    }
    // 메뉴를 닫았으면(`CLOSE`) 이 호스트는 여기서 끝난다. 쉬는 동안 OLE 를 켠 채 메시지를 처리하지 않고 남아 있지 않게 한다.
    let _ = closed;
    0
    }
}

thread_local! {
    static IN_PROBE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 종류 하나의 메뉴를 만들어 확장 DLL 이 미리 올라오게 한다. 결과는 버린다.
/// `ext` 는 확장자(`txt`), 폴더(`@folder`), 폴더 빈 곳(`@bg`). 메뉴는 탐색기와 같은 경로(`build_menu`)로만 만든다.
fn warm_probe(ext: &str) {
    let temp = normalize_path(&std::env::temp_dir().to_string_lossy());
    let (label, dir, paths): (String, Option<String>, Vec<String>) = match ext {
        "@bg" => ("폴더 빈 곳".into(), Some(temp), Vec::new()),
        "@folder" => ("폴더".into(), None, vec![temp]),
        _ => {
            let ext: String = ext.chars().filter(char::is_ascii_alphanumeric).take(10).collect();
            if ext.is_empty() {
                return;
            }
            let dir = std::env::temp_dir().join("topa-warm");
            let _ = std::fs::create_dir_all(&dir);
            let file = dir.join(format!("probe.{ext}"));
            if !file.exists() {
                let _ = std::fs::write(&file, b"");
            }
            (format!(".{ext}"), None, vec![normalize_path(&file.to_string_lossy())])
        }
    };
    let t = Instant::now();
    busy_begin(WARM_BUDGET);
    IN_PROBE.with(|f| f.set(true));
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: 만든 메뉴는 바로 해제한다.
        unsafe {
            if let Ok((_cm, hmenu, _pidls)) = build_menu(dir.as_deref(), &paths, &mut Vec::new()) {
                let _ = DestroyMenu(hmenu);
            }
        }
    });
    IN_PROBE.with(|f| f.set(false));
    busy_end();
    crate::append_log("shell.log", &format!("미리 데우기 {label}: {}ms", t.elapsed().as_millis()));
}

// ---- 감시자와 작업 묶음 ----

/// 메뉴 한 번을 만드는 데 줄 수 있는 시간. 앱 쪽 제한(10초)보다 조금 짧게, 앱이 없어도 호스트가 스스로 끝나게 한다.
const QUERY_BUDGET: Duration = crate::shell_menu::HOST_BUDGET;
/// 데우기 한 번에 줄 수 있는 시간.
const WARM_BUDGET: Duration = crate::shell_menu::HOST_BUDGET;

static HOST_START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
/// 지금 하는 일을 시작한 때(호스트가 뜬 뒤 ms). 0 이면 쉬는 중.
static BUSY_SINCE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn host_ms() -> u64 {
    HOST_START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// 지금 부르고 있는 호출의 이름(멈췄을 때 로그에 남긴다).
static PHASE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn set_phase(text: impl Into<String>) {
    if let Ok(mut p) = PHASE.lock() {
        *p = text.into();
    }
}

fn current_phase() -> String {
    PHASE.try_lock().map_or_else(|_| "알 수 없음".to_string(), |p| p.clone())
}

fn busy_begin(_budget: Duration) {
    BUSY_SINCE_MS.store(host_ms().max(1), std::sync::atomic::Ordering::SeqCst);
}

fn busy_end() {
    BUSY_SINCE_MS.store(0, std::sync::atomic::Ordering::SeqCst);
}

/// 일하는 스레드가 5초 넘게 한 호출 안에 머물면 3초마다 그 스레드의 호출 스택에 있는 모듈 이름을 로그에 남긴다.
/// 프로세스는 끝내지 않는다: 확장이 호출 도중에 호출자가 사라지면 확장·서비스가 막힌 채 남을 수 있어서다.
/// 호출이 스스로 끝나거나(응답) 앱이 입력을 닫으면(`QUIT`/끊김) 호스트는 알아서 끝난다.
fn start_watchdog() {
    use windows::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_GET_CONTEXT, THREAD_SUSPEND_RESUME};
    let _ = host_ms();
    // SAFETY: 이 스레드의 핸들을 얻을 뿐이다. 호스트가 끝날 때까지 열어 둔다.
    let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT, false, GetCurrentThreadId()) }.ok().map(|h| h.0 as usize);
    let _ = std::thread::Builder::new().name("shell-watchdog".into()).spawn(move || {
        let mut last_sample = 0u64;
        let mut samples = 0u32;
        let mut over_logged = false;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let since = BUSY_SINCE_MS.load(std::sync::atomic::Ordering::SeqCst);
            if since == 0 {
                last_sample = 0;
                samples = 0;
                over_logged = false;
                continue;
            }
            let now = host_ms();
            let busy = now.saturating_sub(since);
            // 처음 세 번은 3초 간격, 그 뒤로는 60초마다만 남겨 로그가 커지지 않게 한다.
            let gap = if samples < 3 { 3000 } else { 60_000 };
            if busy >= 5000 && now.saturating_sub(last_sample) >= gap {
                last_sample = now;
                samples += 1;
                let phase = current_phase();
                let stack = thread.map_or_else(|| "모름".to_string(), sample_stack_modules);
                crate::append_log("shell.log", &format!("호스트가 {}초째 한 호출 안에 있음. 단계: {phase}. 호출 스택의 모듈: {stack}", busy / 1000));
            }
            if !over_logged && busy > crate::shell_menu::HOST_BUDGET.as_millis() as u64 {
                over_logged = true;
                crate::append_log("shell.log", &format!("호스트가 마감을 넘겼지만 끝내지 않고 둡니다. 올라 있는 외부 모듈: {}", loaded_third_party_modules()));
            }
        }
    });
}

/// 다른 스레드를 잠깐 세워 레지스터와 스택 위쪽 4KB 를 복사해 오고 바로 푼 다음, 복사본에서 모듈 안을 가리키는 주소를 찾아
/// 모듈 이름을 안쪽부터 늘어놓는다(호출 스택을 푸는 함수는 쓰지 않는다: 세워 둔 스레드가 쥔 잠금을 건드릴 수 있어서다).
/// 정확한 호출 순서는 아니지만 어느 확장 DLL 이 스택에 올라와 있는지는 나온다. 세워 둔 동안에는 고정 배열만 쓴다.
#[cfg(target_arch = "x86_64")]
fn sample_stack_modules(thread: usize) -> String {
    use windows::Win32::Foundation::{HANDLE, HMODULE};
    use windows::Win32::System::Diagnostics::Debug::{CONTEXT, CONTEXT_FULL_AMD64, GetThreadContext, ReadProcessMemory};
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, ResumeThread, SuspendThread};
    let handle = HANDLE(thread as *mut c_void);
    let mut stack = [0u64; 512];
    let mut got_words = 0usize;
    let mut rip = 0u64;
    let mut ctx_error: Option<i32> = None;
    // SAFETY: 스레드를 세우고 컨텍스트와 스택 일부를 복사한 뒤 반드시 푼다. 세워 둔 동안은 고정 배열에만 쓴다.
    let resumed = unsafe {
        if SuspendThread(handle) == u32::MAX {
            return "스레드를 세우지 못함".into();
        }
        let mut ctx: CONTEXT = std::mem::zeroed();
        ctx.ContextFlags = CONTEXT_FULL_AMD64;
        match GetThreadContext(handle, &mut ctx) {
            Ok(()) => {
                rip = ctx.Rip;
                let mut read = 0usize;
                let ok = ReadProcessMemory(
                    GetCurrentProcess(),
                    ctx.Rsp as *const c_void,
                    stack.as_mut_ptr().cast::<c_void>(),
                    std::mem::size_of_val(&stack),
                    Some(&mut read),
                );
                // 일부만 읽혀도(스택 끝) 읽은 만큼은 쓴다.
                let _ = ok;
                got_words = read / 8;
            }
            Err(e) => ctx_error = Some(e.code().0),
        }
        ResumeThread(handle)
    };
    if resumed == u32::MAX {
        return "스레드를 다시 돌리지 못함".into();
    }
    if let Some(code) = ctx_error {
        return format!("스레드 컨텍스트를 읽지 못함(오류 0x{:08x})", code as u32);
    }
    let mut names: Vec<String> = Vec::new();
    let candidates = std::iter::once(rip).chain(stack[..got_words].iter().copied());
    for pc in candidates {
        if pc < 0x1_0000 {
            continue;
        }
        let mut module = HMODULE::default();
        // SAFETY: 주소가 어떤 모듈에 속하는지만 묻는다(속하지 않으면 실패한다). 참조 수는 늘리지 않는다.
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(pc as usize as *const u16),
                &mut module,
            )
        }
        .is_ok();
        if !ok {
            continue;
        }
        let mut buf = [0u16; 520];
        // SAFETY: 버퍼 크기를 넘기지 않는다.
        let len = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
        let path = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
        let name = path.rsplit(['\\', '/']).next().unwrap_or("").to_string();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
        if names.len() >= 12 {
            break;
        }
    }
    if names.is_empty() { format!("모듈 없음(스택 {got_words}칸 읽음)") } else { names.join(" ← ") }
}

#[cfg(not(target_arch = "x86_64"))]
fn sample_stack_modules(_thread: usize) -> String {
    "이 CPU 에서는 지원하지 않음".into()
}

/// 이 프로세스에 올라와 있는 Windows 밖(시스템 폴더 아님)의 DLL 이름들. 멈춘 확장을 좁히는 단서다.
fn loaded_third_party_modules() -> String {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::ProcessStatus::{EnumProcessModules, GetModuleFileNameExW};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()).to_ascii_lowercase();
    // SAFETY: 모듈 목록과 이름을 읽기만 한다. 버퍼는 크기를 넘기지 않는다.
    unsafe {
        let process = GetCurrentProcess();
        let mut mods = vec![HMODULE::default(); 1024];
        let mut needed = 0u32;
        if EnumProcessModules(process, mods.as_mut_ptr(), (mods.len() * std::mem::size_of::<HMODULE>()) as u32, &mut needed).is_err() {
            return "모름".into();
        }
        let count = (needed as usize / std::mem::size_of::<HMODULE>()).min(mods.len());
        let mut names: Vec<String> = Vec::new();
        for m in &mods[..count] {
            let mut buf = [0u16; 520];
            let n = GetModuleFileNameExW(Some(process), Some(*m), &mut buf) as usize;
            let path = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
            if !path.is_empty() && !path.to_ascii_lowercase().starts_with(&sys) {
                names.push(path);
            }
        }
        if names.is_empty() { "없음".into() } else { names.join(", ") }
    }
}

/// 앱이 띄운 호스트를 앱과 한 작업 묶음에 넣는다. 앱이 어떻게 끝나든(강제 종료·크래시 포함) 묶음이 닫히며 호스트도 같이 끝난다.
/// 성공하면 `true`.
pub fn tie_to_app(child: &std::process::Child) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    static JOB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let job = *JOB.get_or_init(|| {
        // SAFETY: 새 작업 묶음을 만들고 닫힐 때 프로세스를 끝내도록 설정한다. 핸들은 앱이 끝날 때까지 열어 둔다(닫히면 호스트가 끝난다).
        unsafe {
            let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) else { return 0 };
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            // 호스트가 실행한 프로그램(열기·압축 풀기 등)은 묶음에서 빠져, 앱이 끝나도 계속 돈다.
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast::<c_void>(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .is_ok();
            if ok { job.0 as usize } else { 0 }
        }
    });
    if job == 0 {
        return false;
    }
    // SAFETY: `child` 의 핸들은 살아 있고, `job` 은 위에서 만든 핸들이다.
    unsafe { AssignProcessToJobObject(HANDLE(job as *mut c_void), HANDLE(child.as_raw_handle())).is_ok() }
}

/// 데우는 사이에 들어온 줄을 처리한다: 힌트(`WARM`)는 바로 데우고, 요청 줄은 `pending` 에 모아 둔다.
/// 요청이 왔으면 `false`(데우기를 멈추고 요청부터 처리한다).
/// 다음 줄을 기다리되, 기다리는 동안 이 스레드의 창 메시지를 계속 처리한다.
/// OLE 를 켠 스레드가 메시지를 처리하지 않고 오래 막혀 있으면 그 스레드(와 확장이 만든 창)를 기다리는 다른 프로그램이 같이 멈출 수 있다.
fn recv_pumping(rx: &std::sync::mpsc::Receiver<String>) -> Option<String> {
    use std::sync::mpsc::RecvTimeoutError;
    let mut msg = MSG::default();
    loop {
        // 한 번에 처리하는 개수에 상한을 둔다(메시지가 계속 쏟아져도 요청 줄을 받으러 돌아오게).
        for _ in 0..64 {
            // SAFETY: 이 스레드의 메시지 큐에서 하나를 꺼낸다.
            if !unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                break;
            }
            if msg.message == WM_QUIT {
                return None;
            }
            // SAFETY: 방금 받은 메시지를 그대로 전달한다.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(line) => return Some(line),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}

fn drain_pending(
    rx: &std::sync::mpsc::Receiver<String>,
    pending: &mut Vec<String>,
    warmed: &mut std::collections::HashSet<String>,
    ole_ready: bool,
) -> bool {
    while let Ok(line) = rx.try_recv() {
        match line.split_once('\t') {
            Some(("WARM", ext)) => {
                if ole_ready && warmed.insert(ext.to_ascii_lowercase()) {
                    // 이 안에서 또 요청이 오는지 보지는 않는다(힌트는 한가할 때만 오고 한 종류만 데운다).
                    warm_probe(ext);
                }
            }
            _ => {
                pending.push(line);
                return false;
            }
        }
    }
    true
}

/// `SHParseDisplayName` 으로 얻은 PIDL. 떨어질 때 해제한다.
struct Pidl(*mut ITEMIDLIST);

impl Drop for Pidl {
    fn drop(&mut self) {
        // SAFETY: 셸이 할당한 PIDL 이고 한 번만 해제한다.
        unsafe { CoTaskMemFree(Some(self.0 as *const c_void)) };
    }
}

/// 폴더 경로가 이 글자 수를 넘으면 셸이 그대로는 해석하지 못한다(`MAX_PATH` 에서 8.3 이름 자리를 뺀 값).
const SHELL_PATH_LIMIT: usize = 247;

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// 8.3 짧은 이름 형태. 존재하지 않거나 짧은 이름이 꺼진 볼륨이면 `None`.
fn short_form(path: &str) -> Option<String> {
    let verbatim = match path.strip_prefix("\\\\") {
        Some(unc) => format!("\\\\?\\UNC\\{unc}"),
        None => format!("\\\\?\\{path}"),
    };
    let w: Vec<u16> = verbatim.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 32_768];
    // SAFETY: `w` 는 널 종료 문자열이고 버퍼는 쓸 수 있는 크기다.
    let len = unsafe { GetShortPathNameW(PCWSTR(w.as_ptr()), Some(&mut buf)) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let short = normalize_path(&String::from_utf16_lossy(&buf[..len]));
    (utf16_len(&short) < utf16_len(path)).then_some(short)
}

/// 셸에 넘길 경로. 길이가 한도 안이면 그대로이고, 넘으면 상위 폴더만 8.3 형태로(이름은 그대로) 줄이고,
/// 그래도 길면 통째로 8.3 형태로 줄인다. 줄일 수 없으면 그대로 둔다.
fn shell_form(norm: &str) -> String {
    if utf16_len(norm) <= SHELL_PATH_LIMIT {
        return norm.to_string();
    }
    if let Some((parent, name)) = norm.rsplit_once('\\')
        && let Some(short) = short_form(parent)
    {
        let joined = format!("{short}\\{name}");
        if utf16_len(&joined) <= SHELL_PATH_LIMIT {
            return joined;
        }
    }
    match short_form(norm) {
        Some(short) if utf16_len(&short) <= SHELL_PATH_LIMIT => short,
        _ => norm.to_string(),
    }
}

unsafe fn parse(path: &str) -> Result<Pidl, String> {
    let original = normalize_path(path);
    if original.is_empty() {
        return Err(format!("경로가 비어 있습니다(원본 {path:?})"));
    }
    // 먼저 받은 그대로(앞뒤 공백만 뺀 것) 속성 포인터 없이 해석해 본다. 가공이 오히려 걸림돌인 경우를 거른다.
    {
        let raw: Vec<u16> = path.trim().encode_utf16().chain(std::iter::once(0)).collect();
        let mut p0: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: `raw` 는 널 종료 문자열이고 `p0` 는 출력 포인터다.
        if unsafe { SHParseDisplayName(PCWSTR(raw.as_ptr()), None, &mut p0, 0, None) }.is_ok() && !p0.is_null() {
            return Ok(Pidl(p0));
        }
    }
    let norm = shell_form(&original);
    let w: Vec<u16> = norm.encode_utf16().chain(std::iter::once(0)).collect();
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    let mut attrs: u32 = 0;
    // SAFETY: `w` 는 널 종료 문자열이고 `pidl`·`attrs` 는 출력 포인터다. 속성 포인터를 비워 두면
    // 일부 환경에서 E_INVALIDARG 가 나므로 항상 넘긴다.
    let first = unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, Some(&mut attrs)) };
    let Err(first) = first else { return Ok(Pidl(pidl)) };
    // 다른 경로로 한 번씩 더 시도한다. 마지막에 실패 사유를 모두 모아 알려 준다.
    let mut why = vec![format!("SHParseDisplayName {first}")];
    // SAFETY: `w` 는 널 종료 문자열이다.
    match unsafe { SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(w.as_ptr()), None::<&IBindCtx>) }
        .and_then(|item| unsafe { SHGetIDListFromObject(&item) })
    {
        Ok(p) => return Ok(Pidl(p)),
        Err(e) => why.push(format!("SHCreateItemFromParsingName {e}")),
    }
    // 바탕 화면 폴더에게 직접 해석을 맡긴다.
    let mut pidl2: *mut ITEMIDLIST = std::ptr::null_mut();
    let mut attrs2: u32 = 0;
    match unsafe { SHGetDesktopFolder() }.and_then(|desktop| unsafe {
        desktop.ParseDisplayName(HWND::default(), None::<&IBindCtx>, PCWSTR(w.as_ptr()), None, &mut pidl2, &mut attrs2)
    }) {
        Ok(()) if !pidl2.is_null() => return Ok(Pidl(pidl2)),
        Ok(()) => why.push("IShellFolder::ParseDisplayName 결과 없음".into()),
        Err(e) => why.push(format!("IShellFolder::ParseDisplayName {e}")),
    }
    // 상위 폴더 중 해석되는 가장 깊은 곳을 찾고, 그 아래는 이름 하나씩 폴더에 물어 이어 붙인다(탐색기 방식).
    if let Some(p) = unsafe { parse_by_walking(&norm) } {
        return Ok(p);
    }
    // SAFETY: `w` 는 널 종료 문자열이다.
    let alt = unsafe { ILCreateFromPathW(PCWSTR(w.as_ptr())) };
    if !alt.is_null() {
        return Ok(Pidl(alt));
    }
    why.push("ILCreateFromPathW null".into());
    // 어느 구간에서 처음 막히는지, 파일이 실제로 있는지 알아 둔다.
    why.push(match std::fs::symlink_metadata(&norm) {
        Ok(m) => format!("파일 시스템에는 있음(링크 {}, 폴더 {})", m.file_type().is_symlink(), m.is_dir()),
        Err(e) => format!("파일 시스템 조회 실패: {e}"),
    });
    let mut acc = String::new();
    for (i, part) in norm.split('\\').enumerate() {
        if i > 0 {
            acc.push('\\');
        }
        acc.push_str(part);
        let probe = if i == 0 { format!("{acc}\\") } else { acc.clone() };
        let wp: Vec<u16> = probe.encode_utf16().chain(std::iter::once(0)).collect();
        let mut pp: *mut ITEMIDLIST = std::ptr::null_mut();
        let mut at: u32 = 0;
        // SAFETY: `wp` 는 널 종료 문자열이고 나머지는 출력 포인터다.
        match unsafe { SHParseDisplayName(PCWSTR(wp.as_ptr()), None, &mut pp, 0, Some(&mut at)) } {
            Ok(()) => {
                drop(Pidl(pp));
            }
            Err(e) => {
                why.push(format!("처음 막힌 구간 {probe:?}: {e}"));
                break;
            }
        }
    }
    let units: Vec<String> = norm.encode_utf16().map(|u| format!("{u:04x}")).collect();
    Err(format!(
        "경로를 셸 항목으로 바꾸지 못했습니다(경로 {norm:?}, 원본 {path:?}, 길이 {}자{}, UTF-16 {}): {}",
        utf16_len(&original),
        if norm == original { "" } else { ", 8.3 짧은 이름으로 줄여 시도함" },
        units.join(" "),
        why.join("; ")
    ))
}

/// 경로 전체를 한 번에 해석하지 못할 때: 해석되는 가장 깊은 상위 폴더를 구하고, 그 아래 이름을 하나씩 붙인다.
unsafe fn parse_by_walking(norm: &str) -> Option<Pidl> {
    let parts: Vec<&str> = norm.split('\\').collect();
    // 가장 긴 접두부터 줄여 가며 해석되는 곳을 찾는다.
    let mut start: Option<(usize, Pidl)> = None;
    for n in (1..parts.len()).rev() {
        let prefix = if n == 1 { format!("{}\\", parts[0]) } else { parts[..n].join("\\") };
        let wp: Vec<u16> = prefix.encode_utf16().chain(std::iter::once(0)).collect();
        let mut pp: *mut ITEMIDLIST = std::ptr::null_mut();
        let mut at: u32 = 0;
        // SAFETY: `wp` 는 널 종료 문자열이고 나머지는 출력 포인터다.
        if unsafe { SHParseDisplayName(PCWSTR(wp.as_ptr()), None, &mut pp, 0, Some(&mut at)) }.is_ok() {
            start = Some((n, Pidl(pp)));
            break;
        }
    }
    let (n, mut item) = start?;
    // SAFETY: 인자 없음. COM 은 호출한 쪽에서 켜 두었다.
    let desktop = unsafe { SHGetDesktopFolder() }.ok()?;
    // SAFETY: 바탕 화면 폴더는 절대 ID 목록을 묶을 수 있고, `item` 은 호출 동안 살아 있다.
    let mut folder: IShellFolder = unsafe { desktop.BindToObject(item.0, None::<&IBindCtx>) }.ok()?;
    for (ix, name) in parts[n..].iter().enumerate() {
        let wn: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
        let mut at: u32 = 0;
        // SAFETY: `wn` 는 널 종료 문자열이고 `child`·`at` 는 출력 포인터다.
        let parsed = unsafe {
            folder.ParseDisplayName(HWND::default(), None::<&IBindCtx>, PCWSTR(wn.as_ptr()), None, &mut child, &mut at)
        };
        // 이름 해석이 거부되는 드라이브·폴더가 있어, 그때는 자식을 나열해 이름이 같은 항목을 찾는다.
        let child = match parsed {
            Ok(()) if !child.is_null() => Pidl(child),
            _ => unsafe { find_child_by_enum(&folder, name) }?,
        };
        // SAFETY: 두 목록 모두 유효하고, 결과는 새로 할당된 목록이다.
        let combined = unsafe { ILCombine(Some(item.0), Some(child.0)) };
        if combined.is_null() {
            return None;
        }
        item = Pidl(combined);
        if ix + 1 < parts[n..].len() {
            // SAFETY: `child` 는 `folder` 안의 상대 ID 목록이다.
            folder = unsafe { folder.BindToObject(child.0, None::<&IBindCtx>) }.ok()?;
        }
    }
    Some(item)
}

/// 폴더의 자식을 나열해 이름(대소문자 무시)이 같은 항목의 상대 ID 목록을 복제해 돌려준다.
unsafe fn find_child_by_enum(folder: &IShellFolder, name: &str) -> Option<Pidl> {
    let mut en: Option<IEnumIDList> = None;
    let flags = (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0 | SHCONTF_INCLUDEHIDDEN.0) as u32;
    // SAFETY: `en` 은 출력 포인터다.
    unsafe { folder.EnumObjects(HWND::default(), flags, &mut en) }.ok().ok()?;
    let en = en?;
    let want = name.to_lowercase();
    loop {
        let mut item = [std::ptr::null_mut::<ITEMIDLIST>()];
        let mut got = 0u32;
        // SAFETY: 배열과 개수는 출력 인자다.
        if unsafe { en.Next(&mut item, Some(&mut got)) }.0 != 0 || got == 0 {
            return None;
        }
        let child = Pidl(item[0]);
        for kind in [SHGDNF(SHGDN_INFOLDER.0 | SHGDN_FORPARSING.0), SHGDN_INFOLDER] {
            // SAFETY: `child` 는 `folder` 안의 상대 ID 목록이다.
            let mut sr = STRRET::default();
            if unsafe { folder.GetDisplayNameOf(child.0, kind, &mut sr) }.is_err() {
                continue;
            }
            let mut buf = [0u16; 520];
            // SAFETY: `sr` 는 방금 받은 값이고 버퍼는 충분하다.
            if unsafe { StrRetToBufW(&mut sr, Some(child.0), &mut buf) }.is_err() {
                continue;
            }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            if String::from_utf16_lossy(&buf[..len]).to_lowercase() == want {
                // SAFETY: 목록을 복제해 열거자가 사라져도 유지한다.
                let dup = unsafe { windows::Win32::UI::Shell::ILClone(child.0) };
                return (!dup.is_null()).then_some(Pidl(dup));
            }
        }
    }
}

/// 선택한 항목들(또는 폴더의 빈 곳)의 `IContextMenu` 를 얻어 메뉴를 채운다.
unsafe fn build_menu(
    dir: Option<&str>,
    paths: &[String],
    steps: &mut Vec<(&'static str, u128)>,
) -> Result<(IContextMenu, HMENU, Vec<Pidl>), String> {
    let t = Instant::now();
    set_phase("경로 해석·셸 객체 얻기");
    let mut keep: Vec<Pidl> = Vec::new();
    let cm: IContextMenu = if paths.is_empty() {
        let dir = dir.ok_or("폴더가 지정되지 않았습니다")?;
        // SAFETY: PIDL 은 `keep` 이 살려 둔다.
        let pidl = unsafe { parse(dir)? };
        let folder: IShellFolder =
            unsafe { SHBindToObject(None, pidl.0, None) }.map_err(|e| format!("폴더를 열지 못했습니다: {e}"))?;
        keep.push(pidl);
        unsafe { folder.CreateViewObject(HWND::default()) }
            .map_err(|e| format!("폴더 메뉴를 만들지 못했습니다: {e}"))?
    } else {
        let mut full: Vec<Pidl> = Vec::new();
        for p in paths {
            // SAFETY: 위와 같다.
            full.push(unsafe { parse(p)? });
        }
        let mut parent: Option<IShellFolder> = None;
        let mut children: Vec<*const ITEMIDLIST> = Vec::new();
        for pidl in &full {
            let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
            // SAFETY: `last` 는 `pidl` 안쪽을 가리키므로 `full` 이 살아 있는 동안 유효하다.
            let folder: IShellFolder =
                unsafe { SHBindToParent(pidl.0, Some(&mut last)) }.map_err(|e| format!("상위 폴더를 열지 못했습니다: {e}"))?;
            if parent.is_none() {
                parent = Some(folder);
            }
            children.push(last as *const ITEMIDLIST);
        }
        let parent = parent.ok_or("항목이 없습니다")?;
        // SAFETY: `children` 은 같은 부모 폴더의 자식 PIDL 이다.
        let cm = unsafe { parent.GetUIObjectOf::<IContextMenu>(HWND::default(), &children, None) }
            .map_err(|e| format!("항목 메뉴를 만들지 못했습니다: {e}"))?;
        keep = full;
        cm
    };
    steps.push(("경로 해석·셸 객체 얻기", t.elapsed().as_millis()));
    let t = Instant::now();
    // SAFETY: 빈 팝업 메뉴를 만들고 확장이 항목을 채우게 한다. 화면에는 띄우지 않는다.
    let hmenu = unsafe { CreatePopupMenu() }.map_err(|e| format!("메뉴를 만들지 못했습니다: {e}"))?;
    set_phase("QueryContextMenu(확장이 항목을 채움)");
    let shift = false;
    let flags = CMF_NORMAL | CMF_EXPLORE | if shift { 0x100 } else { 0 };
    unsafe { cm.QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, flags) }
        .ok()
        .map_err(|e| format!("메뉴 항목을 채우지 못했습니다: {e}"))?;
    steps.push(("항목 채우기(QueryContextMenu)", t.elapsed().as_millis()));
    Ok((cm, hmenu, keep))
}

/// 메뉴 항목을 읽어 한 줄씩 `out` 에 적는다(깊이는 늘 0). 하위 메뉴 줄은 내용을 펼치지 않고,
/// `subs` 에 등록한 번호를 id 자리에 적는다. 앱이 `EXPAND<탭>번호` 로 열 때 채운다.
unsafe fn read_menu(hmenu: HMENU, cm: &IContextMenu, subs: &mut Vec<(HMENU, i32)>, out: &mut String) {
    // SAFETY: `hmenu` 는 살아 있는 메뉴다.
    let count = unsafe { GetMenuItemCount(Some(hmenu)) };
    let mut verb_ms: u128 = 0;
    for pos in 0..count.max(0) {
        set_phase(format!("메뉴 항목 읽기 pos={pos}"));
        let mut info = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_STATE | MIIM_SUBMENU | MIIM_FTYPE | MIIM_STRING,
            ..Default::default()
        };
        // 첫 호출은 글자 길이만 얻는다.
        // SAFETY: `info` 는 크기를 채운 올바른 구조체다.
        if unsafe { GetMenuItemInfoW(hmenu, pos as u32, true, &mut info) }.is_err() {
            continue;
        }
        if info.fType.0 & MFT_SEPARATOR.0 != 0 {
            out.push_str("S\t0\n");
            continue;
        }
        let mut buf = vec![0u16; info.cch as usize + 1];
        info.dwTypeData = PWSTR(buf.as_mut_ptr());
        info.cch += 1;
        // SAFETY: `buf` 는 `cch` 만큼의 쓰기 가능한 공간이다.
        if unsafe { GetMenuItemInfoW(hmenu, pos as u32, true, &mut info) }.is_err() {
            continue;
        }
        let text = String::from_utf16_lossy(&buf[..info.cch as usize]);
        let label = menu_label(&text);
        if label.is_empty() {
            // 직접 그리는(owner-draw) 항목은 글자를 알 수 없어 건너뛴다.
            continue;
        }
        let mut flags = 0;
        if info.fState.0 & (MFS_DISABLED.0 | MFS_GRAYED.0) != 0 {
            flags |= FLAG_DISABLED;
        }
        if info.fState.0 & MFS_CHECKED.0 != 0 {
            flags |= FLAG_CHECKED;
        }
        let sub = info.hSubMenu;
        if sub.0.is_null() {
            // 동사 조회는 항목마다 확장에 추가 호출을 보낸다. 느린 확장이 있으면 합계가 2초를 넘는 순간부터는 건너뛴다.
            let verb = if verb_ms > 2000 || !crate::shell_menu::should_look_up_verb(info.wID.wrapping_sub(ID_FIRST), &label) {
                String::new()
            } else {
                set_phase(format!("동사 조회 \"{label}\" id={}", info.wID));
                let t = Instant::now();
                // SAFETY: `info.wID` 는 이 메뉴 객체가 방금 알려 준 명령 번호다.
                let v = unsafe { verb_of(cm, info.wID) };
                let took = t.elapsed().as_millis();
                verb_ms += took;
                if took >= 300 {
                    crate::append_log("shell.log", &format!("느린 항목(동사 조회) \"{label}\": {took}ms"));
                }
                v
            };
            out.push_str(&format!("M\t{}\t0\t{flags}\t{}\t{}\n", info.wID, clean_label(&verb), clean_label(&label)));
        } else {
            let token = subs.len();
            subs.push((sub, pos));
            out.push_str(&format!("M\t{token}\t0\t{}\t\t{}\n", flags | FLAG_SUBMENU, clean_label(&label)));
        }
    }
}

/// 명령의 동사 이름(`open`, `copy` …). 알려 주지 않는 항목은 빈 문자열.
unsafe fn verb_of(cm: &IContextMenu, id: u32) -> String {
    if !(ID_FIRST..=ID_LAST).contains(&id) {
        return String::new();
    }
    let mut buf = [0u16; 128];
    // SAFETY: `GCS_VERBW` 는 넓은 글자 버퍼를 기대하며, 버퍼 크기를 글자 수로 알려 준다.
    let ok = unsafe {
        cm.GetCommandString((id - ID_FIRST) as usize, GCS_VERBW, None, PSTR(buf.as_mut_ptr() as *mut u8), buf.len() as u32)
    };
    if ok.is_err() {
        return String::new();
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// 단축 글자 표시(`&`)와 탭 뒤의 단축키 안내를 지운다.
fn menu_label(text: &str) -> String {
    let text = text.split('\t').next().unwrap_or("");
    // "열기(&O)" 처럼 원문 끝에 괄호 안 단축키 표기가 있었는지(그냥 "Rotate (1)" 은 건드리지 않는다).
    let had_tail = {
        let t = text.trim_end();
        t.ends_with(')') && t.len() >= 4 && t[..t.len() - 1].rsplit_once("(&").is_some_and(|(_, k)| k.chars().count() == 1)
    };
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                out.push('&');
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    // 한글 등 메뉴는 "복사(&C)" 처럼 끝에 단축키 글자를 붙인다. 앱 메뉴와 맞추려고 그 꼬리를 뗀다.
    let t = out.trim();
    if had_tail
        && let Some(head) = t.strip_suffix(')')
        && let Some(open) = head.rfind('(')
        && head[open + 1..].chars().count() == 1
        && head[open + 1..].chars().all(|c| c.is_ascii_alphanumeric())
        && open > 0
    {
        return head[..open].trim_end().to_string();
    }
    t.to_string()
}

unsafe fn invoke(cm: &IContextMenu, id: u32) {
    let verb = (id.saturating_sub(ID_FIRST)) as usize;
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: SEE_MASK_UNICODE, // 값이 같은 CMIC_MASK_UNICODE
        hwnd: HWND::default(),
        // 번호로 부를 때는 포인터 자리에 번호를 그대로 넣는다(MAKEINTRESOURCE).
        lpVerb: PCSTR(verb as *const u8),
        lpVerbW: PCWSTR(verb as *const u16),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `CMINVOKECOMMANDINFOEX` 는 `CMINVOKECOMMANDINFO` 로 읽을 수 있는 확장 구조체다.
    let _ = unsafe { cm.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const _) };
}

/// 일부 확장은 명령을 받은 뒤에도 메시지 처리가 필요하고(대화 상자 등), 창이 떠 있는 동안은
/// 프로세스가 살아 있어야 한다. 처음 몇 초는 무조건, 이후에는 우리 프로세스의 창이 남아 있는 동안만 돈다.
fn pump_until_idle() {
    let start = Instant::now();
    let mut msg = MSG::default();
    loop {
        // SAFETY: 이 스레드의 메시지 큐를 비운다.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: 받은 메시지를 그대로 전달한다.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let elapsed = start.elapsed();
        if elapsed > Duration::from_secs(3) && !has_visible_window() {
            return;
        }
        if elapsed > Duration::from_secs(600) {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn has_visible_window() -> bool {
    unsafe extern "system" fn visit(hwnd: HWND, found: LPARAM) -> BOOL {
        let mut pid = 0u32;
        // SAFETY: `hwnd` 는 열거 중인 창이고 `pid` 는 출력 변수다.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        // SAFETY: 위와 같다.
        if pid == unsafe { GetCurrentProcessId() } && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            // SAFETY: `found` 는 아래에서 넘긴 `bool` 의 주소다.
            unsafe { *(found.0 as *mut bool) = true };
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut found = false;
    // SAFETY: 콜백은 호출이 끝나기 전에만 `found` 를 쓴다.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut found as *mut bool as isize)) };
    found
}

#[cfg(test)]
mod tests {
    use super::menu_label;

    #[test]
    fn labels_drop_mnemonics_and_shortcut_hints() {
        assert_eq!(menu_label("열기(&O)\tEnter"), "열기");
        assert_eq!(menu_label("A && B"), "A & B");
        assert_eq!(menu_label("Rotate (1)"), "Rotate (1)");
        assert_eq!(menu_label("복사(&C)"), "복사");
        assert_eq!(menu_label("  "), "");
    }
}

/// 작업 표시줄이 이 프로세스를 하나의 앱으로 묶고(설치 프로그램의 바로 가기와 같은 ID) 같은 아이콘을 쓰게 한다.
pub fn set_app_id() {
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    // SAFETY: 널 종료 문자열 리터럴이다.
    let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(windows::core::w!("Topa")) };
}

/// 창의 큰 아이콘과 작은 아이콘을 실행 파일에 든 1번 아이콘으로 직접 지정한다.
/// 창 클래스에 걸린 아이콘만으로는 작업 표시줄이 옛 크기·옛 그림을 쓰는 경우가 있다.
pub fn set_window_icons(hwnd: isize) {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON,
        SM_CYICON, SM_CYSMICON, SendMessageW, WM_SETICON,
    };
    // SAFETY: 모듈 핸들과 리소스 번호(1)로 아이콘을 읽고, 살아 있는 창에 메시지를 보낸다.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let load = |w: i32, h: i32| {
            LoadImageW(Some(module.into()), PCWSTR(1 as _), IMAGE_ICON, w, h, LR_DEFAULTCOLOR).ok()
        };
        let hwnd = HWND(hwnd as *mut c_void);
        if let Some(big) = load(GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON)) {
            SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(big.0 as isize)));
        }
        if let Some(small) = load(GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) {
            SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(small.0 as isize)));
        }
    }
}

/// 다른 프로그램에 파일을 끌어 주는 일의 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutEffect {
    Copy,
    Move,
    Link,
}

/// OLE 끌기 원본. 왼쪽 버튼을 떼면 놓고 Esc 면 취소하며, 커서는 시스템 기본을 쓴다.
#[windows::core::implement(IDropSource)]
struct FileDropSource;

#[allow(non_snake_case)]
impl IDropSource_Impl for FileDropSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if !grfkeystate.contains(MK_LBUTTON) {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn drag_log(msg: &str) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    eprintln!("끌어내기: {msg}");
    crate::append_log("drag-out.log", &format!("{secs} {msg}"));
}

/// 빈 ID 목록(바탕 화면): 널 종결자만.
static DESKTOP_PIDL: [u16; 1] = [0];

/// 경로들로 셸 데이터 개체를 만든다. 같은 폴더의 항목이면 부모 폴더 ID + 자식 ID 로(탐색기가 내놓는 모양),
/// 아니면 바탕 화면을 부모로 두고 전체 ID 로 만든다. 어느 단계든 실패하면 빈 개체를 돌려주고, 이유는 `why` 에 남긴다.
fn shell_data_object(paths: &[String], why: &mut Vec<String>) -> Option<IDataObject> {
    let plain = || -> Option<IDataObject> {
        // SAFETY: 항목 없는 빈 셸 데이터 개체.
        unsafe { SHCreateDataObject::<_, IDataObject>(None, None, None::<&IDataObject>) }.ok()
    };
    let mut keep: Vec<Pidl> = Vec::new();
    for p in paths {
        // SAFETY: PIDL 은 `keep` 이 이 함수가 끝날 때까지 살려 둔다.
        match unsafe { parse(p) } {
            Ok(pidl) => keep.push(pidl),
            Err(e) => {
                why.push(format!("PIDL 실패({p}): {e}"));
                return plain();
            }
        }
    }
    let norm: Vec<String> = paths.iter().map(|p| normalize_path(p)).collect();
    let parent_of = |p: &String| p.rsplit_once('\\').map(|(d, _)| d.to_lowercase());
    let same = norm.iter().all(|p| parent_of(p).is_some() && parent_of(p) == parent_of(&norm[0]));
    let mut folder: Option<Pidl> = None;
    if same {
        // SAFETY: 첫 항목의 PIDL 은 `keep` 이 살려 둔다.
        let parent = unsafe { SHBindToParent::<IPersistFolder2>(keep[0].0 as *const ITEMIDLIST, None) };
        // SAFETY: 폴더 자신의 ID 사본은 CoTaskMemAlloc 이고 `Pidl` 이 해제한다.
        folder = parent.and_then(|f| unsafe { f.GetCurFolder() }).ok().map(Pidl);
    }
    let (folder_ptr, list): (*const ITEMIDLIST, Vec<*const ITEMIDLIST>) = match &folder {
        // SAFETY: 모두 `keep` 이 살려 둔 유효한 ID 목록이다.
        Some(f) => (f.0 as *const ITEMIDLIST, keep.iter().map(|p| unsafe { ILFindLastID(p.0 as *const ITEMIDLIST) } as *const ITEMIDLIST).collect()),
        None => (DESKTOP_PIDL.as_ptr().cast::<ITEMIDLIST>(), keep.iter().map(|p| p.0 as *const ITEMIDLIST).collect()),
    };
    // SAFETY: 폴더·항목 ID 는 호출 동안 살아 있고 데이터 개체가 자기 사본을 둔다.
    match unsafe { SHCreateDataObject::<_, IDataObject>(Some(folder_ptr), Some(&list), None::<&IDataObject>) } {
        Ok(d) => Some(d),
        Err(e) => {
            why.push(format!("SHCreateDataObject {e}"));
            plain()
        }
    }
}

/// `CF_HDROP`(파일 목록)를 데이터 개체에 얹는다. 브라우저·메신저 등 대부분의 받는 쪽이 이 형식만 읽는다.
fn add_hdrop(data: &IDataObject, paths: &[String]) -> Result<(), String> {
    let bytes = crate::shell_menu::hdrop_bytes(paths);
    // SAFETY: 움직일 수 있는 전역 메모리를 잡아 내용을 복사한다. SetData 가 성공하면 소유권이 개체로 넘어간다.
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| format!("GlobalAlloc {e}"))?;
        let ptr = GlobalLock(h).cast::<u8>();
        if ptr.is_null() {
            let _ = GlobalFree(Some(h));
            return Err("GlobalLock 실패".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(h);
        let format = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let medium = STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: h },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        };
        match data.SetData(&format, &medium, true) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = GlobalFree(Some(h));
                Err(format!("SetData {e}"))
            }
        }
    }
}

/// 끌기 동안 이 스레드에 스레드 참조를 두어, 받는 탐색기가 복사를 놓는 호출 안에서 하지 않고 백그라운드로 하게 한다.
/// 끝나면 이전 값으로 되돌린다.
struct BackgroundDrop(Option<IUnknown>);

impl BackgroundDrop {
    fn allow() -> Self {
        thread_local! {
            static REFERENCE: std::cell::OnceCell<Option<IUnknown>> = const { std::cell::OnceCell::new() };
        }
        // SAFETY: 이 스레드의 스레드 참조를 묻는 호출. 없으면 실패한다.
        let before = unsafe { SHGetThreadRef() }.ok();
        REFERENCE.with(|r| {
            let r = r.get_or_init(|| {
                let count: &'static mut i32 = Box::leak(Box::new(0));
                let mut made: Option<IUnknown> = None;
                // SAFETY: 카운터는 해제하지 않으므로 참조보다 오래 산다.
                unsafe { SHCreateThreadRef(count, &mut made) }.ok()?;
                made
            });
            // SAFETY: 이 스레드가 쥐고 있는 유효한 참조. 실패해도 끌기는 된다(복사가 백그라운드가 아닐 뿐).
            let _ = unsafe { SHSetThreadRef(r.as_ref()) };
        });
        Self(before)
    }
}

impl Drop for BackgroundDrop {
    fn drop(&mut self) {
        // SAFETY: 끌기 전에 이 스레드가 가졌던 참조(없으면 없음)로 되돌린다.
        let _ = unsafe { SHSetThreadRef(self.0.as_ref()) };
    }
}

/// 파일을 창 밖으로 끌어내 다른 프로그램(탐색기·메신저 등)에 건넨다. 시스템의 끌기 루프를 돌리므로
/// 사용자가 놓거나 취소할 때까지 돌아오지 않는다. 앱의 이벤트 처리 한가운데가 아니라 바깥에서 불러야 한다
/// (루프 안에서 창 메시지가 처리되기 때문). 놓은 곳이 받았으면 받은 방식을, 취소·실패면 `None`.
/// 데이터 개체는 셸 ID 목록(탐색기용)과 `CF_HDROP`(그 밖의 프로그램용)을 함께 내놓는다. 과정은 `drag-out.log` 에 남긴다.
pub fn drag_files_out(paths: &[String]) -> Option<DragOutEffect> {
    if paths.is_empty() {
        return None;
    }
    let mut why = Vec::new();
    let Some(data) = shell_data_object(paths, &mut why) else {
        drag_log(&format!("데이터 개체를 만들지 못했습니다: {}", why.join("; ")));
        return None;
    };
    if let Err(e) = add_hdrop(&data, paths) {
        why.push(format!("CF_HDROP: {e}"));
    }
    let source: IDropSource = FileDropSource.into();
    let _background = BackgroundDrop::allow();
    // SAFETY: 마우스 캡처는 창이 쥐고 있으므로 놓아 줘야 OLE 가 끌기를 이어받는다. 이 스레드는 OLE 가 초기화되어 있다.
    let result = unsafe {
        let _ = ReleaseCapture();
        SHDoDragDrop(None, &data, &source, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK)
    };
    let issues = if why.is_empty() { String::new() } else { format!(" (문제: {})", why.join("; ")) };
    match result {
        Ok(effect) => {
            drag_log(&format!("항목 {}개, 효과 {:#x}{issues}", paths.len(), effect.0));
            if effect == DROPEFFECT_MOVE {
                Some(DragOutEffect::Move)
            } else if effect == DROPEFFECT_COPY {
                Some(DragOutEffect::Copy)
            } else if effect == DROPEFFECT_LINK {
                Some(DragOutEffect::Link)
            } else {
                None
            }
        }
        Err(e) => {
            drag_log(&format!("끌기 실패 {e}{issues}"));
            None
        }
    }
}

/// 파일·폴더를 휴지통으로 보낸다(탐색기와 같은 셸 API). 프로세스를 띄우지 않아 창이 번쩍이지 않고 빠르다.
pub fn move_to_trash(path: &std::path::Path) -> Result<(), String> {
    use windows::Win32::UI::Shell::{FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW, SHFileOperationW};
    let from = double_nul_path(&path.to_string_lossy());
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 {
        return Err(format!("휴지통으로 옮기지 못했습니다(코드 {code:#x})"));
    }
    if op.fAnyOperationsAborted.as_bool() {
        return Err("휴지통으로 옮기기가 취소되었습니다".into());
    }
    Ok(())
}
