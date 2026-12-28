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
/// 한 종류에서 동시에 띄우는 확장 스레드의 최대 수.
const MAX_THREADS: usize = 24;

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

/// 이 키들에 `shellex\ContextMenuHandlers` 로 등록된 확장의 CLSID(중복 없이, 등록 순서대로).
fn handlers(keys: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for k in keys {
        let base = format!(r"{k}\shellex\ContextMenuHandlers");
        for sub in subkeys(&base) {
            let by_value = value(&format!(r"{base}\{sub}"), "").map(|v| v.trim().to_string()).filter(|v| is_clsid(v));
            let Some(clsid) = by_value.or_else(|| is_clsid(&sub).then(|| sub.clone())) else { continue };
            if seen.insert(clsid.to_ascii_lowercase()) {
                out.push(clsid);
            }
        }
    }
    out
}

/// 확장의 라이브러리 경로(로그용).
fn library_of(clsid: &str) -> String {
    value(&format!(r"CLSID\{clsid}\InprocServer32"), "").filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "라이브러리 모름".into())
}

#[derive(Default)]
struct Steps {
    create: Duration,
    init: Duration,
    query: Duration,
}

/// 확장 하나를 만들고 초기화하고 항목을 채워 본다. 단계별 시간(실패해도 거기까지)을 돌려준다.
fn probe_one(clsid: &str, target: &Target) -> (Steps, Option<String>) {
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
        let init = ext.Initialize(Some(folder_pidl).filter(|p| !p.is_null()), data.as_ref(), None);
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
    let ids = handlers(keys);
    if ids.is_empty() {
        return;
    }
    let started = Instant::now();
    let done = Arc::new(AtomicUsize::new(0));
    let mut total = 0usize;
    let (tx, rx) = mpsc::channel::<()>();
    for clsid in ids.into_iter().take(MAX_THREADS) {
        let (tx, target, done_in, label) = (tx.clone(), target.clone(), done.clone(), label.to_string());
        let spawned = std::thread::Builder::new().name("shell-warm".into()).spawn(move || {
            let begun = Instant::now();
            let outcome = std::panic::catch_unwind(|| probe_one(&clsid, &target));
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
            done_in.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(());
        });
        if spawned.is_ok() {
            total += 1;
        }
    }
    drop(tx);
    let mut finished = 0;
    while finished < total {
        if interrupted() {
            return;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(()) => finished += 1,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if started.elapsed() >= HUNG {
                    crate::append_log(
                        "shell.log",
                        &format!("멈춘 확장 {}개 [{label}]: {}초 넘게 돌아오지 않아 기다리지 않습니다", total - done.load(Ordering::SeqCst).min(total), HUNG.as_secs()),
                    );
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    crate::append_log("shell.log", &format!("확장 {total}개 병렬 웜업 [{label}]: {}ms", started.elapsed().as_millis()));
}
