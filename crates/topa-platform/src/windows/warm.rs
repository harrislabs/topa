//! 셸 확장을 하나씩, 동시에 올려 두는 웜업.
//!
//! 전체 메뉴 읽기(`QueryContextMenu` 한 번)는 등록된 확장을 차례로 부르므로 시간이 확장들의 합이고,
//! 어느 확장이 느린지도 알 수 없다. 여기서는 종류(폴더 빈 곳·폴더·파일 확장자)에 붙은 확장을 레지스트리에서
//! 찾아 확장마다 스레드를 하나씩 띄워 동시에 만들고 초기화하고 항목을 채워 본다. 그러면 콜드 로드가 합이
//! 아니라 가장 느린 하나만큼으로 줄고, 느린 확장은 이름(CLSID·DLL)과 단계별 시간이 `shell.log` 에 남는다.
//! 결과 메뉴는 버린다. 실제 우클릭 응답은 여전히 전체 메뉴를 한 번에 읽는다.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CLSIDFromString, CoCreateInstance, IDataObject};
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, KEY_READ, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{CMF_EXPLORE, CMF_NORMAL, IContextMenu, IShellExtInit, IShellFolder, SHBindToParent};
use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu};
use windows::core::{Interface, PCWSTR, PWSTR};

use super::{ID_FIRST, ID_LAST, parse};

/// 확장 하나가 이만큼 걸리면 이름과 단계별 시간을 로그에 남긴다.
const SLOW: Duration = Duration::from_millis(200);
/// 이만큼 기다려도 안 돌아오는 확장은 멈춘 것으로 보고 기다리지 않는다(스레드는 그대로 둔다).
const HUNG: Duration = Duration::from_secs(20);
/// 한 종류에서 동시에 일하는 확장 스레드의 최대 수(확장은 이 수만큼씩 차례로 맡는다).
const MAX_THREADS: usize = 4;
/// 한 종류에서 데워 볼 확장의 최대 수.
const MAX_EXTENSIONS: usize = 64;

/// 데울 대상.
#[derive(Clone)]
pub(super) enum Target {
    /// 폴더 빈 곳(폴더 경로).
    Background(String),
    /// 폴더나 파일 하나(경로).
    Item(String),
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: 위에서 연 키를 한 번만 닫는다.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open(path: &str) -> Option<Key> {
    let w = wide(path);
    let mut h = HKEY::default();
    // SAFETY: `w` 는 널 종료 문자열이고 `h` 는 쓸 수 있는 출력이다.
    let r = unsafe { RegOpenKeyExW(HKEY_CLASSES_ROOT, PCWSTR(w.as_ptr()), None, KEY_READ, &mut h) };
    r.is_ok().then_some(Key(h))
}

/// `HKEY_CLASSES_ROOT\path` 의 문자열 값(`name` 이 빈 문자열이면 기본값).
fn value(path: &str, name: &str) -> Option<String> {
    let key = open(path)?;
    let n = wide(name);
    let mut size = 0u32;
    // SAFETY: 크기만 묻는다.
    unsafe { RegQueryValueExW(key.0, PCWSTR(n.as_ptr()), None, None, None, Some(&mut size)) }.is_ok().then_some(())?;
    let mut buf = vec![0u16; size as usize / 2 + 2];
    let mut got = (buf.len() * 2) as u32;
    let mut ty = REG_VALUE_TYPE(0);
    // SAFETY: `buf` 는 `got` 바이트를 쓸 수 있다.
    unsafe {
        RegQueryValueExW(key.0, PCWSTR(n.as_ptr()), None, Some(&mut ty), Some(buf.as_mut_ptr().cast::<u8>()), Some(&mut got))
    }
    .is_ok()
    .then_some(())?;
    if ty != REG_SZ && ty != REG_EXPAND_SZ {
        return None;
    }
    let len = (got as usize / 2).min(buf.len());
    let text = String::from_utf16_lossy(&buf[..len]);
    Some(text.trim_end_matches('\0').to_string())
}

/// `HKEY_CLASSES_ROOT\path` 아래 하위 키 이름들.
fn subkeys(path: &str) -> Vec<String> {
    let Some(key) = open(path) else { return Vec::new() };
    let mut out = Vec::new();
    for i in 0..512u32 {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` 는 `len` 글자를 쓸 수 있다.
        let r = unsafe { RegEnumKeyExW(key.0, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
        if r.is_err() {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    out
}

fn is_clsid(s: &str) -> bool {
    s.len() == 38 && s.starts_with('{') && s.ends_with('}')
}

/// 파일 확장자 하나에 붙는 클래스 키들(탐색기가 읽는 순서).
pub(super) fn keys_for_ext(ext: &str) -> Vec<String> {
    let dot = format!(".{ext}");
    let mut keys: Vec<String> = Vec::new();
    if let Some(prog) = value(&dot, "").map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
        keys.push(prog);
    }
    keys.push(dot.clone());
    keys.push(format!(r"SystemFileAssociations\{dot}"));
    if let Some(kind) = value(&dot, "PerceivedType").map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
        keys.push(format!(r"SystemFileAssociations\{kind}"));
    }
    keys.push("*".into());
    keys.push("AllFilesystemObjects".into());
    keys
}

pub(super) fn keys_for_folder() -> Vec<String> {
    vec!["Directory".into(), "Folder".into(), "AllFilesystemObjects".into()]
}

pub(super) fn keys_for_background() -> Vec<String> {
    vec![r"Directory\Background".into()]
}

/// 이 키들에 `shellex\ContextMenuHandlers` 로 등록된 확장의 (CLSID, 등록된 클래스 키). 중복 없이 등록 순서대로.
fn handlers(keys: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for k in keys {
        let base = format!(r"{k}\shellex\ContextMenuHandlers");
        for sub in subkeys(&base) {
            let by_value = value(&format!(r"{base}\{sub}"), "").map(|v| v.trim().to_string()).filter(|v| is_clsid(v));
            let Some(clsid) = by_value.or_else(|| is_clsid(&sub).then(|| sub.clone())) else { continue };
            if seen.insert(clsid.to_ascii_lowercase()) {
                out.push((clsid, k.clone()));
            }
        }
    }
    out
}

/// 확장의 라이브러리 경로(로그용).
fn library_of(clsid: &str) -> String {
    value(&format!(r"CLSID\{clsid}\InprocServer32"), "").filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "라이브러리 모름".into())
}

// ---- 멈춘 확장을 기억하는 장부 ----
//
// 확장이 접근 위반 같은 오류로 호스트 프로세스를 통째로 죽이면 그 자리에서 기록을 남길 방법이 없다.
// 그래서 확장을 부르기 전에 이름을 `shell-probing-<프로세스 번호>.txt` 에 적고 끝나면 지운다.
// 다음에 호스트가 뜰 때 주인이 이미 없는 파일에 이름이 남아 있으면, 그 확장이 호스트를 죽인 것으로 보고
// `shell-skip.txt` 에 올려 이후 웜업에서 건너뛴다.

static IN_FLIGHT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn config() -> Option<std::path::PathBuf> {
    crate::settings::config_dir()
}

fn probing_file(pid: u32) -> Option<std::path::PathBuf> {
    Some(config()?.join(format!("shell-probing-{pid}.txt")))
}

fn write_in_flight(list: &[String]) {
    let Some(path) = probing_file(std::process::id()) else { return };
    if list.is_empty() {
        let _ = std::fs::remove_file(path);
    } else {
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
        let _ = std::fs::write(path, list.join("\n"));
    }
}

fn begin_probe(clsid: &str) {
    if let Ok(mut l) = IN_FLIGHT.lock() {
        l.push(clsid.to_string());
        write_in_flight(&l);
    }
}

fn end_probe(clsid: &str) {
    if let Ok(mut l) = IN_FLIGHT.lock() {
        if let Some(i) = l.iter().position(|c| c == clsid) {
            l.remove(i);
        }
        write_in_flight(&l);
    }
}

fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: 열린 핸들은 바로 닫는다.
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

fn skip_path() -> Option<std::path::PathBuf> {
    Some(config()?.join("shell-skip.txt"))
}

/// 건너뛸 확장(소문자 CLSID).
fn skip_list() -> HashSet<String> {
    skip_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| t.lines().map(|l| l.trim().to_ascii_lowercase()).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default()
}

/// 호스트가 뜰 때 한 번: 죽은 호스트가 남긴 장부를 읽어 범인 확장을 건너뛸 목록에 올린다.
pub(super) fn recover_crashed() {
    let Some(dir) = config() else { return };
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    let mut skip = skip_list();
    let mut changed = false;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = name.strip_prefix("shell-probing-").and_then(|r| r.strip_suffix(".txt")).and_then(|p| p.parse::<u32>().ok()) else {
            continue;
        };
        if pid == std::process::id() || process_alive(pid) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(e.path()) {
            for clsid in text.lines().map(str::trim).filter(|l| is_clsid(l)) {
                if skip.insert(clsid.to_ascii_lowercase()) {
                    changed = true;
                    crate::append_log("shell.log", &format!("호스트가 죽을 때 부르던 확장 {clsid} {} 은(는) 이제 웜업에서 건너뜁니다", library_of(clsid)));
                }
            }
        }
        let _ = std::fs::remove_file(e.path());
    }
    if changed && let Some(path) = skip_path() {
        let mut lines: Vec<String> = skip.into_iter().collect();
        lines.sort();
        let _ = std::fs::write(path, lines.join("\n"));
    }
}

#[derive(Default)]
struct Steps {
    create: Duration,
    init: Duration,
    query: Duration,
}

/// 확장 하나를 만들고 초기화하고 항목을 채워 본다. 단계별 시간(실패해도 거기까지)을 돌려준다.
fn probe_one(clsid: &str, class_key: &str, target: &Target) -> (Steps, Option<String>) {
    let mut steps = Steps::default();
    // SAFETY: 이 스레드를 STA 로 초기화하고, 만든 COM 객체는 이 함수 안에서만 쓰고 해제한다.
    let err = unsafe {
        let _ = OleInitialize(None);
        let t = Instant::now();
        let w = wide(clsid);
        let guid = match CLSIDFromString(PCWSTR(w.as_ptr())) {
            Ok(g) => g,
            Err(e) => return (steps, Some(format!("CLSID: {e}"))),
        };
        let ext: IShellExtInit = match CoCreateInstance(&guid, None, CLSCTX_INPROC_SERVER) {
            Ok(e) => e,
            Err(e) => {
                steps.create = t.elapsed();
                return (steps, Some(format!("만들기: {e}")));
            }
        };
        steps.create = t.elapsed();

        let t = Instant::now();
        let (pidl_keep, data): (Option<super::Pidl>, Option<IDataObject>) = match target {
            Target::Background(dir) => (parse(dir).ok(), None),
            Target::Item(path) => match parse(path) {
                Ok(pidl) => {
                    let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
                    let data = SHBindToParent::<IShellFolder>(pidl.0, Some(&mut last))
                        .ok()
                        .and_then(|parent| parent.GetUIObjectOf::<IDataObject>(HWND::default(), &[last as *const ITEMIDLIST], None).ok());
                    (Some(pidl), data)
                }
                Err(_) => (None, None),
            },
        };
        let folder_pidl: *const ITEMIDLIST = match (target, &pidl_keep) {
            (Target::Background(_), Some(p)) => p.0 as *const ITEMIDLIST,
            _ => std::ptr::null(),
        };
        // 탐색기처럼 이 확장이 등록된 클래스 키를 열어 함께 넘긴다(없으면 죽는 확장이 있다).
        let progid = open(class_key);
        let init = ext.Initialize(Some(folder_pidl).filter(|p| !p.is_null()), data.as_ref(), progid.as_ref().map(|k| k.0));
        steps.init = t.elapsed();
        if let Err(e) = init {
            return (steps, Some(format!("초기화: {e}")));
        }

        let t = Instant::now();
        let cm: IContextMenu = match ext.cast() {
            Ok(c) => c,
            Err(_) => return (steps, None),
        };
        let result = match CreatePopupMenu() {
            Ok(hmenu) => {
                let r = cm.QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, CMF_NORMAL | CMF_EXPLORE);
                let _ = DestroyMenu(hmenu);
                r.ok().err().map(|e| format!("항목 채우기: {e}"))
            }
            Err(e) => Some(format!("메뉴 만들기: {e}")),
        };
        steps.query = t.elapsed();
        result
    };
    (steps, err)
}

/// `target` 에 붙은 확장들을 동시에 올린다. `interrupted` 가 `true` 를 돌려주면(요청이 왔다는 뜻) 기다리지 않고 돌아온다.
/// 느린 확장은 각 스레드가 스스로 로그에 남긴다.
pub(super) fn warm_target(label: &str, target: &Target, keys: &[String], mut interrupted: impl FnMut() -> bool) {
    // 설정으로 끈 경우(또는 이 호스트가 그렇게 띄워진 경우)는 확장을 따로 부르지 않는다.
    if std::env::var_os("TOPA_NO_PARALLEL_WARM").is_some() {
        return;
    }
    let skip = skip_list();
    let ids: Vec<(String, String)> =
        handlers(keys).into_iter().filter(|(c, _)| !skip.contains(&c.to_ascii_lowercase())).take(MAX_EXTENSIONS).collect();
    if ids.is_empty() {
        return;
    }
    let count = ids.len();
    let started = Instant::now();
    // 확장은 큐에서 하나씩 가져가고, 작업자는 몇 명 안 둔다. 요청이 오거나 너무 오래 걸리면 더 가져가지 않는다.
    let queue = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(ids)));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done = Arc::new(AtomicUsize::new(0));
    let mut workers = 0usize;
    let (tx, rx) = mpsc::channel::<()>();
    for _ in 0..MAX_THREADS.min(count) {
        let (tx, target, queue, stop, done_in, label) =
            (tx.clone(), target.clone(), queue.clone(), stop.clone(), done.clone(), label.to_string());
        let spawned = std::thread::Builder::new().name("shell-warm".into()).spawn(move || {
            loop {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Some((clsid, class_key)) = queue.lock().ok().and_then(|mut q| q.pop_front()) else { break };
                let begun = Instant::now();
                begin_probe(&clsid);
                let outcome = std::panic::catch_unwind(|| probe_one(&clsid, &class_key, &target));
                end_probe(&clsid);
                let took = begun.elapsed();
                match outcome {
                    Ok((steps, err)) => {
                        if took >= SLOW || err.is_some() {
                            crate::append_log(
                                "shell.log",
                                &format!(
                                    "느린 확장 {clsid} {} [{label}]: 만들기 {}ms, 초기화 {}ms, 항목 {}ms{}",
                                    library_of(&clsid),
                                    steps.create.as_millis(),
                                    steps.init.as_millis(),
                                    steps.query.as_millis(),
                                    err.map(|e| format!(" ({e})")).unwrap_or_default()
                                ),
                            );
                        }
                    }
                    Err(_) => crate::append_log("shell.log", &format!("확장 {clsid} {} 에서 패닉 [{label}]", library_of(&clsid))),
                }
            }
            done_in.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(());
        });
        if spawned.is_ok() {
            workers += 1;
        }
    }
    drop(tx);
    let mut finished = 0;
    while finished < workers {
        if interrupted() {
            stop.store(true, Ordering::SeqCst);
            return;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(()) => finished += 1,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if started.elapsed() >= HUNG {
                    stop.store(true, Ordering::SeqCst);
                    crate::append_log(
                        "shell.log",
                        &format!("멈춘 확장 작업자 {}명 [{label}]: {}초 넘게 돌아오지 않아 기다리지 않습니다", workers - done.load(Ordering::SeqCst).min(workers), HUNG.as_secs()),
                    );
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    crate::append_log("shell.log", &format!("확장 {count}개 웜업 [{label}]: {}ms", started.elapsed().as_millis()));
}
