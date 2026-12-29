//! Windows 탐색기의 우클릭 메뉴(셸 확장이 더하는 항목 포함)를 읽어 오고 실행한다.
//!
//! 셸 확장 DLL 은 제3자 코드라 멈추거나 죽을 수 있다. 그래서 앱 프로세스가 아니라
//! 별도 프로세스(`topa --shell-host`)에서만 부르고, 앱과는 줄 단위 텍스트로 대화한다.
//!
//! 앱 → 호스트(표준 입력): `PATH<탭>경로` 를 항목마다 한 줄(없으면 `DIR<탭>폴더` 한 줄:
//! 폴더 빈 곳의 메뉴), `GO`, 그 뒤 `EXPAND<탭>번호`(하위 메뉴 펼치기, 여러 번 가능)와
//! `INVOKE<탭>번호` 또는 `QUIT`. `GO` 전에 입력이 닫히면 호스트는 아무 일 없이 끝난다(미리 띄운 호스트).
//! 호스트 → 앱(표준 출력): 항목마다 `M<탭>번호<탭>깊이<탭>플래그<탭>동사<탭>이름` 또는 `S<탭>깊이`,
//! 소요 시간 기록 `T<탭>이름<탭>밀리초`, 끝은 `END`, 실패는 `ERR<탭>이유`.
//! 하위 메뉴 줄의 번호는 `EXPAND` 에 쓰는 번호이고, 내용은 `EXPAND` 의 응답(깊이 0 부터)으로 온다.
//! 하위 메뉴의 항목이 부모 바로 뒤에 깊이를 하나 늘려 나오는 형태도 파서가 받는다.
//! 플래그: 1 흐림, 2 체크, 4 하위 메뉴 있음.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

/// 메뉴를 읽는 데 기다리는 최대 시간. 넘으면 호스트를 죽이고 포기한다.
const QUERY_TIMEOUT: Duration = Duration::from_secs(25);
/// 호스트가 한 번의 읽기에 쓸 수 있는 시간의 상한(감시자). 앱의 응답 대기(`QUERY_TIMEOUT`)보다 길어야
/// 멈춤 판정은 앱 한 곳에서만 하고, 읽는 도중 호스트가 스스로 죽는 일이 없다.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const HOST_BUDGET: Duration = Duration::from_secs(30);

/// 메뉴 읽기가 시간 안에 끝나지 않았을 때의 오류 문장.
pub const TIMEOUT_MSG: &str = "셸 메뉴가 25초 안에 준비되지 않아 취소했습니다. 탐색기 항목은 꺼 두었습니다(설정에서 켤 수 있음)";

// ---- 안전 모드 ----
//
// 셸 확장은 우리가 고칠 수 없는 남의 코드다. 호스트가 한 번이라도 멈추거나 죽으면 그 뒤로는
// 보이지 않는 곳에서 확장을 부르는 일(미리 띄운 호스트, 웜업, 미리 읽기)을 모두 멈추고
// 우클릭할 때만 읽는다. 자동으로 걸린 안전 모드는 파일에 시각을 남겨 며칠 이어 간다.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtOrd};

/// 설정에서 사용자가 켠 안전 모드.
static MANUAL_SAFE: AtomicBool = AtomicBool::new(false);
/// 탐색기 항목을 우클릭에 넣는지(설정). 읽기가 너무 오래 걸리면 자동으로 꺼진다.
static ITEMS_ON: AtomicBool = AtomicBool::new(true);

static AUTO_OFF: AtomicBool = AtomicBool::new(false);

/// 설정 파일에 저장할 값: 읽기가 오래 걸려 자동으로 꺼진 것은 사용자가 끈 것이 아니므로 켜진 채로 둔다.
pub fn items_user_pref() -> bool {
    items_enabled() || AUTO_OFF.load(AtOrd::SeqCst)
}

const ITEMS_OFF_FILE: &str = "shell-items-off.txt";

fn items_off_marker() -> Option<std::path::PathBuf> {
    crate::settings::config_dir().map(|d| d.join(ITEMS_OFF_FILE))
}

/// 시작할 때: 설정이 켜져 있어도, 읽기가 너무 오래 걸려 자동으로 꺼진 표지가 남아 있으면 꺼 둔다.
pub fn init_items(on: bool) {
    let auto_off = items_off_marker().is_some_and(|p| p.exists());
    ITEMS_ON.store(on && !auto_off, AtOrd::SeqCst);
    AUTO_OFF.store(on && auto_off, AtOrd::SeqCst);
}

pub fn items_enabled() -> bool {
    ITEMS_ON.load(AtOrd::SeqCst)
}

/// 사용자가 설정에서 바꿨을 때. 끄면 준비해 둔 호스트도 거둔다.
pub fn set_shell_items_user(on: bool) {
    ITEMS_ON.store(on, AtOrd::SeqCst);
    AUTO_OFF.store(false, AtOrd::SeqCst);
    if on && let Some(path) = items_off_marker() {
        let _ = std::fs::remove_file(path);
    }
    if !on {
        discard_prefetch();
        drop(WARM.lock().ok().and_then(|mut w| w.take()));
    }
}

/// 읽기가 너무 오래 걸렸다: 탐색기 항목을 끄고 설정 파일에도 남긴다(다음 실행에도 꺼져 있다).
fn disable_items(reason: &str) {
    if ITEMS_ON.swap(false, AtOrd::SeqCst) {
        AUTO_OFF.store(true, AtOrd::SeqCst);
        crate::append_log("shell.log", &format!("탐색기 항목을 껐습니다({reason}). 설정에서 다시 켤 수 있습니다"));
        // 설정 파일은 화면 쪽이 저장하므로 여기서는 건드리지 않고, 작은 표지 파일만 남긴다(동시에 쓰다 설정이 깨지지 않게).
        if let Some(path) = items_off_marker() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(path, "1");
        }
    }
    discard_prefetch();
    drop(WARM.lock().ok().and_then(|mut w| w.take()));
}

/// 놓아준(끝내지 않고 둔) 호스트 프로세스들. 막힌 확장 안에서 프로세스를 강제로 끝내지 않으려는 것이다.
/// `true` 는 첫 읽기가 시간 초과로 놓아준 것(이게 살아 있는 동안은 새 호스트를 띄우지 않는다).
static ABANDONED: Mutex<Vec<Abandoned>> = Mutex::new(Vec::new());

struct Abandoned {
    child: Child,
    blocks: bool,
    since: Instant,
}

/// 놓아준 호스트가 이만큼 지나도 끝나지 않으면 더는 기다리지 않고 정리한다(앱을 다시 켜야만 풀리는 일이 없게).
const ABANDON_REAP: Duration = Duration::from_secs(10 * 60);

/// 남은 시간(0 이면 정리할 때).
fn reap_remaining(since: Instant, now: Instant, limit: Duration) -> Duration {
    limit.saturating_sub(now.saturating_duration_since(since))
}

/// 막혀 있을 때 사용자에게 보여 줄 문구.
fn blocked_message(remaining: Duration) -> String {
    let mins = remaining.as_secs().div_ceil(60).max(1);
    format!("탐색기 항목 읽기가 아직 끝나지 않았습니다(확장 하나가 응답하지 않는 것 같습니다). 약 {mins}분 뒤 자동으로 정리하고 다시 시도합니다")
}

/// 놓아준 호스트 중 막은 채 살아 있는 것이 있으면 정리까지 남은 시간. 너무 오래된 것은 여기서 정리한다.
/// 잠금 안에서는 상태만 보고, 프로세스를 끝내는 일과 로그는 잠금을 푼 뒤에 한다(끝나지 않는 프로세스가 잠금을 붙들지 않게).
fn blocked_by_abandoned() -> Option<Duration> {
    let now = Instant::now();
    let (left, due) = {
        let Ok(mut list) = ABANDONED.lock() else { return None };
        list.retain_mut(|a| matches!(a.child.try_wait(), Ok(None)));
        let mut due: Vec<Child> = Vec::new();
        let mut i = 0;
        while i < list.len() {
            if reap_remaining(list[i].since, now, ABANDON_REAP).is_zero() {
                due.push(list.remove(i).child);
            } else {
                i += 1;
            }
        }
        (list.iter().filter(|a| a.blocks).map(|a| reap_remaining(a.since, now, ABANDON_REAP)).min(), due)
    };
    for mut child in due {
        crate::append_log("shell.log", &format!("{}분째 응답 없는 호스트를 정리함 pid={}", ABANDON_REAP.as_secs() / 60, child.id()));
        let _ = child.kill();
        // 끝났는지 기다리지 않는다(끝나지 않아도 다른 일을 막지 않게). 프로세스 핸들은 별도 스레드가 거둔다.
        let _ = std::thread::Builder::new().name("shell-reap".into()).spawn(move || {
            let _ = child.wait();
        });
    }
    left
}

/// 끝내지 않고 둔 호스트를 목록에 올린다(10분 뒤 정리 대상, `blocks` 면 그동안 새 호스트를 막는다).
fn park_abandoned(child: Child, blocks: bool) {
    if let Ok(mut list) = ABANDONED.lock() {
        list.push(Abandoned { child, blocks, since: Instant::now() });
    }
}

/// 확장에 동사를 물어볼 항목인지. 우리 메뉴와 겹치는 표준 항목(열기·복사·삭제 …)은 기본 메뉴가 맨 앞 번호대에 넣고 라벨이 짧다.
/// 그 밖의 항목(긴 이름의 확장 항목)은 물어보면 그 확장에 추가 호출이 가므로 묻지 않는다.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn should_look_up_verb(offset: u32, label: &str) -> bool {
    // 표준 항목 이름이면 번호가 멀어도 묻는다(확장이 많아 번호가 밀리거나 이름이 긴 현지화 문구여도 우리 메뉴와 겹치지 않게).
    const STANDARD: [&str; 14] =
        ["열기", "잘라내기", "복사", "붙여넣기", "삭제", "이름 바꾸기", "탐색", "open", "cut", "copy", "paste", "delete", "rename", "explore"];
    let l = label.trim().to_lowercase();
    if STANDARD.contains(&l.as_str()) {
        return true;
    }
    offset < 64 && label.chars().count() <= 24
}

/// 이번 실행에서 호스트가 멈추거나 죽어 자동으로 걸린 안전 모드.
static TRIPPED: AtomicBool = AtomicBool::new(false);
/// 자동 안전 모드가 이어지는 기간.
const SAFE_DAYS: u64 = 7;
const SAFE_FILE: &str = "shell-safe.txt";

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// 설정의 수동 안전 모드를 반영하고, 지난 실행이 남긴 자동 안전 모드가 아직 유효하면 켠다. 시작할 때 한 번 부른다.
pub fn init_safe_mode(manual: bool) {
    MANUAL_SAFE.store(manual, AtOrd::SeqCst);
    let until = crate::settings::config_dir()
        .and_then(|d| std::fs::read_to_string(d.join(SAFE_FILE)).ok())
        .and_then(|t| t.trim().parse::<u64>().ok())
        .unwrap_or(0);
    if until > now_secs() {
        TRIPPED.store(true, AtOrd::SeqCst);
    }
}

/// 사용자가 설정에서 바꿨을 때.
pub fn set_manual_safe(on: bool) {
    MANUAL_SAFE.store(on, AtOrd::SeqCst);
    if on {
        discard_prefetch();
        drop(WARM.lock().ok().and_then(|mut w| w.take()));
    }
}

/// 보이지 않는 곳에서 확장을 부르면 안 되는 상태인지.
pub fn safe_mode() -> bool {
    MANUAL_SAFE.load(AtOrd::SeqCst) || TRIPPED.load(AtOrd::SeqCst)
}

/// 호스트가 멈추거나 죽었다: 안전 모드를 걸고 며칠 이어지게 기록한다.
fn trip_safe(reason: &str) {
    if !TRIPPED.swap(true, AtOrd::SeqCst) {
        crate::append_log("shell.log", &format!("안전 모드 시작({reason}): 미리 띄운 호스트·웜업·미리 읽기를 {SAFE_DAYS}일 동안 멈춥니다"));
    }
    if let Some(dir) = crate::settings::config_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(SAFE_FILE), (now_secs() + SAFE_DAYS * 86400).to_string());
    }
    discard_prefetch();
    drop(WARM.lock().ok().and_then(|mut w| w.take()));
}

thread_local! {
    /// 지금 스레드가 미리 읽기(사용자가 시키지 않은 읽기)를 하는 중인지.
    static IN_SPECULATIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 사용자가 설정에서 미리 읽기(웜업 힌트·호버 미리 읽기)를 켰는지. 꺼져 있으면 힌트도 보내지 않는다.
static SPECULATIVE: AtomicBool = AtomicBool::new(false);

pub fn set_speculative(on: bool) {
    SPECULATIVE.store(on, AtOrd::SeqCst);
    if !on {
        discard_prefetch();
    }
}

/// 지금 진행 중인 실제 요청(우클릭) 수. 미리 읽기는 이게 0 일 때만 시작한다.
static REAL_BUSY: AtomicUsize = AtomicUsize::new(0);
/// 미리 읽기는 한 번에 하나만 한다.
static SPEC_BUSY: AtomicBool = AtomicBool::new(false);
/// 시작할 때의 웜업 힌트는 이번 실행의 첫 호스트에만 보낸다.
static HINTS_SENT: AtomicBool = AtomicBool::new(false);

struct RealGuard;

impl RealGuard {
    fn new() -> Self {
        REAL_BUSY.fetch_add(1, AtOrd::SeqCst);
        RealGuard
    }
}

impl Drop for RealGuard {
    fn drop(&mut self) {
        REAL_BUSY.fetch_sub(1, AtOrd::SeqCst);
    }
}

pub const FLAG_DISABLED: u32 = 1;
pub const FLAG_CHECKED: u32 = 2;
pub const FLAG_SUBMENU: u32 = 4;

/// 셸 메뉴의 항목 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellItem {
    /// 실행할 때 호스트에 넘기는 번호. 하위 메뉴를 가진 항목이나 구분선은 0.
    pub id: u32,
    /// 셸이 아는 명령 이름(`open`, `copy`, `properties` …). 모르면 빈 문자열.
    pub verb: String,
    pub label: String,
    pub disabled: bool,
    pub checked: bool,
    pub separator: bool,
    /// 하위 메뉴가 있는 항목. `children` 은 펼치기 전에는 비어 있고, 이때 `id` 가 `expand` 에 쓰는 번호다.
    pub submenu: bool,
    pub children: Vec<ShellItem>,
}

/// 한 줄 한 줄 읽은 호스트의 출력을 트리로 모은다.
pub fn parse_menu(lines: impl IntoIterator<Item = String>) -> Result<Vec<ShellItem>, String> {
    // 깊이별로 열려 있는 부모의 자식 목록. 맨 아래가 가장 깊은 곳.
    let mut stack: Vec<Vec<ShellItem>> = vec![Vec::new()];
    fn close_to(stack: &mut Vec<Vec<ShellItem>>, depth: usize) {
        // 깊이는 직전 항목보다 한 칸 넘게 깊어지지 않는다(안 맞는 입력은 가장 깊은 곳으로 본다).
        while stack.len() > depth + 1 {
            let done = stack.pop().unwrap_or_default();
            if let Some(parent) = stack.last_mut().and_then(|v| v.last_mut()) {
                parent.children = done;
            }
        }
    }
    for line in lines {
        let mut it = line.split('\t');
        match it.next() {
            Some("M") => {
                // 숫자가 깨진 줄은 건너뛴다(실행할 수 있는 0번 항목으로 둔갑하지 않게).
                let (Some(id), Some(depth)) = (it.next().and_then(|v| v.parse().ok()), it.next().and_then(|v| v.parse::<usize>().ok())) else { continue };
                let flags: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                let verb: String = it.next().unwrap_or("").chars().take(64).collect();
                let label: String = it.next().unwrap_or("").chars().take(200).collect();
                close_to(&mut stack, depth);
                let item = ShellItem {
                    id,
                    verb,
                    label,
                    disabled: flags & FLAG_DISABLED != 0,
                    checked: flags & FLAG_CHECKED != 0,
                    separator: false,
                    submenu: flags & FLAG_SUBMENU != 0,
                    children: Vec::new(),
                };
                if let Some(v) = stack.last_mut() {
                    v.push(item);
                }
                if flags & FLAG_SUBMENU != 0 {
                    stack.push(Vec::new());
                }
            }
            Some("S") => {
                let depth: usize = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                close_to(&mut stack, depth);
                if let Some(v) = stack.last_mut() {
                    v.push(ShellItem {
                        id: 0,
                        verb: String::new(),
                        label: String::new(),
                        disabled: true,
                        checked: false,
                        separator: true,
                        submenu: false,
                        children: Vec::new(),
                    });
                }
            }
            Some("END") => {
                close_to(&mut stack, 0);
                return Ok(stack.pop().unwrap_or_default());
            }
            Some("ERR") => return Err(it.next().unwrap_or("셸 메뉴를 읽지 못했습니다").to_string()),
            _ => {}
        }
    }
    Err("셸 메뉴 호스트가 응답 없이 끝났습니다".into())
}

/// 앱 자신의 메뉴와 겹치는 항목(`hide` 에 든 동사)을 빼고, 남은 구분선의 중복·앞뒤를 정리한다.
pub fn prune(items: &[ShellItem], hide: &[&str]) -> Vec<ShellItem> {
    let mut out: Vec<ShellItem> = Vec::new();
    for item in items {
        if !item.separator && hide.iter().any(|h| item.verb.eq_ignore_ascii_case(h)) {
            continue;
        }
        let mut item = item.clone();
        if !item.children.is_empty() {
            item.children = prune(&item.children, hide);
        }
        if item.separator && out.last().is_none_or(|l| l.separator) {
            continue;
        }
        out.push(item);
    }
    while out.last().is_some_and(|l| l.separator) {
        out.pop();
    }
    out
}

/// 호스트가 한 줄에 쓸 수 있게 탭·줄바꿈을 지운다.
pub fn clean_label(label: &str) -> String {
    label.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// 파일 목록을 끌기·클립보드에 실을 `CF_HDROP` 내용: `DROPFILES` 머리(20바이트, 와이드) + 널로 끝나는 경로들 + 마지막 널.
/// 대부분의 프로그램(브라우저·메신저·메일 등)은 셸 ID 목록이 아니라 이 형식만 읽는다.
pub fn hdrop_bytes(paths: &[String]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(20 + paths.iter().map(|p| p.len() * 2 + 2).sum::<usize>() + 2);
    bytes.extend_from_slice(&20u32.to_le_bytes()); // pFiles: 목록이 시작하는 위치
    bytes.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    bytes.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    bytes.extend_from_slice(&0u32.to_le_bytes()); // fNC
    bytes.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for p in paths {
        for u in normalize_path(p).encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

/// `SHFileOperationW` 가 받는 경로 목록: 정리한 경로의 UTF-16 뒤에 NUL 두 개.
pub fn double_nul_path(path: &str) -> Vec<u16> {
    let mut v: Vec<u16> = normalize_path(path).encode_utf16().collect();
    v.extend([0, 0]);
    v
}

/// 셸이 받는 형태로 경로를 정리한다: `/` 를 `\` 로 바꾸고, `\\?\` 접두와 `\C:\…` 앞의 군더더기를 걷어 내며,
/// 드라이브만 있는 `C:` 는 `C:\` 로, 끝의 공백·점·`\`(루트 제외)는 지운다. UNC(`\\서버\공유`)는 그대로 둔다.
pub fn normalize_path(path: &str) -> String {
    let mut p = path.trim().replace('/', "\\");
    if let Some(rest) = p.strip_prefix("\\\\?\\UNC\\") {
        p = format!("\\\\{rest}");
    } else if let Some(rest) = p.strip_prefix("\\\\?\\") {
        p = rest.to_string();
    }
    let b = p.as_bytes();
    if b.len() >= 3 && b[0] == b'\\' && b[2] == b':' {
        p.remove(0);
    }
    // `D:이름` 은 드라이브의 현재 폴더 기준이라 셸이 거부한다. 앱의 경로는 늘 절대 경로이므로 `D:\이름` 으로 본다.
    let b = p.as_bytes();
    if b.len() > 2 && b[1] == b':' && b[0].is_ascii_alphabetic() && b[2] != b'\\' {
        p.insert(2, '\\');
    }
    let is_drive = |s: &str| s.len() == 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic();
    if is_drive(&p) {
        p.push('\\');
        return p;
    }
    // 루트(`C:\`)가 아니면 끝의 구분자·공백·점을 지운다.
    while p.len() > 3 && p.ends_with(['\\', ' ', '.']) {
        p.pop();
    }
    p
}

/// 이 OS 에서 셸 메뉴를 쓸 수 있는지.
pub fn supported() -> bool {
    cfg!(windows) || fake_host()
}

/// 개발용: Windows 가 아닌 곳에서 메뉴 그리기를 시험하려고 가짜 호스트를 쓴다(디버그 빌드만).
fn fake_host() -> bool {
    cfg!(debug_assertions) && std::env::var_os("TOPA_FAKE_SHELL").is_some()
}

/// 호스트 프로세스 하나. 입력은 줄 단위로 보내고, 출력은 읽기 스레드가 줄마다 채널에 넣는다.
struct Host {
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    /// 응답 한 건을 읽는 동안 잡고 있어, 요청이 서로 섞이지 않는다.
    lines: Mutex<mpsc::Receiver<String>>,
    stderr: Mutex<mpsc::Receiver<String>>,
    /// 메뉴를 닫아 호스트를 재활용할 때마다 올라간다. 지난 메뉴의 손잡이가 새 메뉴에 요청을 보내지 못하게 한다.
    epoch: std::sync::atomic::AtomicU64,
    /// 이 호스트에 미리 데우라고 알린 파일 종류(확장자).
    warmed: Mutex<std::collections::HashSet<String>>,
    /// 호스트를 띄운 시각과 마지막 요청을 마친 시각(느린 읽기가 유휴 뒤 첫 요청인지 가리려는 진단용).
    born: Instant,
    last_done: Mutex<Option<Instant>>,
}

impl Host {
    fn spawn(warm: bool) -> Result<Arc<Self>, String> {
        if !items_enabled() {
            return Err("탐색기 항목이 꺼져 있습니다".into());
        }
        if let Some(left) = blocked_by_abandoned() {
            return Err(blocked_message(left));
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(exe);
        cmd.arg("--shell-host");
        if warm {
            cmd.arg("--warm");
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("셸 메뉴 호스트를 시작하지 못했습니다: {e}"))?;
        // 앱이 강제로 끝나도 호스트(와 그 안에서 멈춘 확장)가 남지 않게 앱과 같은 작업 묶음에 넣는다.
        #[cfg(windows)]
        let in_job = crate::windows::tie_to_app(&child);
        #[cfg(not(windows))]
        let in_job = true;
        crate::append_log("shell.log", &format!("호스트 시작 pid={}{}{}", child.id(), if warm { " (미리 띄움)" } else { "" }, if in_job { "" } else { " [작업 묶음 없음]" }));
        let stdin = child.stdin.take().ok_or("호스트 입력을 열지 못했습니다")?;
        let stdout = child.stdout.take().ok_or("호스트 출력을 열지 못했습니다")?;
        // 호스트가 죽으면서 남긴 말(패닉 메시지 등)을 오류에 덧붙이려고 따로 읽어 둔다.
        let stderr = child.stderr.take();
        let (err_tx, err_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut e) = stderr {
                let _ = std::io::Read::read_to_string(&mut e, &mut text);
            }
            let _ = err_tx.send(text);
        });
        // 확장이 멈추면 읽기가 영영 끝나지 않으므로, 읽는 일은 다른 스레드에서 하고 기다리는 쪽이 시간을 잰다.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Arc::new(Self {
            child: Mutex::new(Some(child)),
            stdin: Mutex::new(Some(stdin)),
            lines: Mutex::new(rx),
            stderr: Mutex::new(err_rx),
            epoch: std::sync::atomic::AtomicU64::new(0),
            warmed: Mutex::new(std::collections::HashSet::new()),
            born: Instant::now(),
            last_done: Mutex::new(None),
        }))
    }

    fn alive(&self) -> bool {
        self.child.lock().ok().and_then(|mut c| c.as_mut().map(|c| matches!(c.try_wait(), Ok(None)))).unwrap_or(false)
    }

    fn send(&self, text: &str) -> Result<(), String> {
        let mut guard = self.stdin.lock().map_err(|_| "호스트 입력이 잠겼습니다")?;
        let stdin = guard.as_mut().ok_or("호스트가 이미 끝났습니다")?;
        stdin.write_all(text.as_bytes()).and_then(|_| stdin.flush()).map_err(|_| "셸 메뉴 호스트에 요청을 보내지 못했습니다".to_string())
    }

    fn kill(&self) {
        if let Some(mut child) = self.child.lock().ok().and_then(|mut c| c.take()) {
            crate::append_log("shell.log", &format!("호스트 종료시킴 pid={} (나이 {}초)", child.id(), self.born.elapsed().as_secs()));
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// 막힌 호스트를 강제로 끝내지 않고 놓아준다: `QUIT` 을 보내고 입력을 닫아, 호출이 스스로 끝나면 알아서 종료하게 둔다.
    /// 확장·서비스가 호출 도중 호출자가 사라지면 막힌 상태가 남을 수 있어서다.
    fn abandon(&self, blocks: bool) {
        let _ = self.send("QUIT\n");
        drop(self.stdin.lock().ok().and_then(|mut s| s.take()));
        if let Some(child) = self.child.lock().ok().and_then(|mut c| c.take()) {
            crate::append_log("shell.log", &format!("호스트를 놓아줌 pid={} (나이 {}초, 끝나기를 기다리지 않고 둠)", child.id(), self.born.elapsed().as_secs()));
            park_abandoned(child, blocks);
        }
    }

    /// `request` 를 보내고 `END`/`ERR` 까지의 응답 줄을 모아 트리로 만든다. 소요 시간 줄(`T`)은 로그에 남긴다.
    fn query(&self, request: &str, what: &str) -> Result<Vec<ShellItem>, String> {
        self.query_timed(request, what, QUERY_TIMEOUT, true)
    }

    /// `timeout` 안에 응답이 없으면 호스트를 끝내고 시간 초과 오류를 낸다. `trip` 이면 안전 모드도 켠다.
    fn query_timed(&self, request: &str, what: &str, timeout: Duration, trip: bool) -> Result<Vec<ShellItem>, String> {
        let rx = self.lines.lock().map_err(|_| "호스트 출력이 잠겼습니다")?;
        let started = std::time::Instant::now();
        self.send(request)?;
        let mut lines = Vec::new();
        loop {
            let left = timeout.saturating_sub(started.elapsed());
            match rx.recv_timeout(left) {
                Ok(line) => {
                    if let Some(rest) = line.strip_prefix("T\t") {
                        crate::append_log("shell.log", &format!("{what}: {}", rest.replace('\t', " ")));
                        continue;
                    }
                    let end = line == "END" || line.starts_with("ERR");
                    lines.push(line);
                    if end {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    drop(rx);
                    self.abandon(trip);
                    // 사용자가 우클릭하지 않은 미리 읽기가 느렸다고 탐색기 항목을 끄거나 안전 모드로 돌리지는 않는다(호스트는 그래도 놓아준다).
                    if trip && !IN_SPECULATIVE.with(std::cell::Cell::get) {
                        trip_safe("시간 초과");
                        disable_items("읽기가 시간 안에 끝나지 않음");
                    }
                    return Err(TIMEOUT_MSG.into());
                }
            }
        }
        crate::crash::crumb("호스트 응답 END");
        let idle = self.last_done.lock().ok().and_then(|l| *l).map(|t| format!("직전 요청 후 {}초", started.saturating_duration_since(t).as_secs()));
        crate::append_log(
            "shell.log",
            &format!(
                "{what}: 전체 {}ms (호스트 나이 {}초, {})",
                started.elapsed().as_millis(),
                started.saturating_duration_since(self.born).as_secs(),
                idle.unwrap_or_else(|| "이 호스트의 첫 요청".into())
            ),
        );
        if let Ok(mut l) = self.last_done.lock() {
            *l = Some(Instant::now());
        }
        crate::crash::crumb("파싱 시작");
        match parse_menu(lines) {
            Ok(items) => {
                crate::crash::crumb("파싱 끝");
                Ok(items)
            }
            Err(e) => {
                drop(rx);
                self.kill();
                trip_safe("호스트 오류");
                let detail = self.stderr.lock().ok().and_then(|r| r.recv_timeout(Duration::from_millis(500)).ok()).unwrap_or_default();
                let detail = detail.trim();
                if detail.is_empty() { Err(e) } else { Err(format!("{e} ({})", clean_label(detail))) }
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // 고르지 않고 닫은 경우: 호스트에게 그만두라고 하고 거둔다.
        let stdin = self.stdin.get_mut().ok().and_then(|s| s.take());
        let child = self.child.get_mut().ok().and_then(|c| c.take());
        if let Some(mut stdin) = stdin {
            let _ = writeln!(stdin, "QUIT");
            let _ = stdin.flush();
        }
        if let Some(mut child) = child {
            std::thread::spawn(move || {
                // 확장 호출 안에서 끝내지 않으려고 죽이지 않는다. 잠깐 기다려 끝났으면 거두고, 아니면 놓아준 호스트로 올려 10분 뒤 정리한다.
                for _ in 0..50 {
                    if !matches!(child.try_wait(), Ok(None)) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                park_abandoned(child, false);
            });
        }
    }
}

/// 요청을 기다리며 미리 띄워 둔 호스트. 우클릭 때 프로세스를 띄우는 시간을 없애려는 것이다.
static WARM: Mutex<Option<Arc<Host>>> = Mutex::new(None);

/// 호스트를 하나 미리 띄워 둔다(이미 있으면 그대로). 셸 메뉴를 못 쓰는 곳에서는 아무 일도 하지 않는다.
/// 프로세스를 띄우는 동안 막히지 않게 별도 스레드에서 한다.
pub fn prewarm() {
    if !supported() || safe_mode() {
        return;
    }
    std::thread::spawn(|| {
        // 프로세스를 띄우는 동안 락을 잡고 있으면 그사이 우클릭이 막히므로, 확인과 보관만 락 안에서 한다.
        // 동시에 둘이 떠도 나중 것은 버려진다(떨어지면서 `QUIT`).
        if WARM.lock().ok().is_some_and(|w| w.as_ref().is_some_and(|h| h.alive())) {
            return;
        }
        let Ok(host) = Host::spawn(true) else { return };
        let stored = WARM.lock().is_ok_and(|mut warm| {
            let free = !warm.as_ref().is_some_and(|h| h.alive());
            if free {
                *warm = Some(host);
            }
            free
        });
        // 이번 실행의 첫 호스트만, 사용자가 최근 우클릭한 종류를 한 종류씩 차례로 데운다.
        // 쓰고 난 뒤 새로 뜨는 호스트는 데우지 않는다(같은 확장을 반복해서 부르지 않으려는 것이다).
        if stored && !HINTS_SENT.swap(true, AtOrd::SeqCst) {
            warm_hint(&crate::shell_cache::warm_kinds());
        }
    });
}

/// 보이는 폴더에 많은 파일 종류(확장자)를 쉬고 있는 호스트에 알려, 그 종류의 셸 확장을 미리 올려 두게 한다.
/// 종류마다 붙는 확장이 달라서, 처음 보는 종류의 첫 우클릭이 느린 것을 줄이려는 것이다. 이미 알린 종류는 건너뛴다.
pub fn warm_hint(exts: &[String]) {
    if !supported() || safe_mode() || !SPECULATIVE.load(AtOrd::SeqCst) || exts.is_empty() {
        return;
    }
    let Some(host) = WARM.lock().ok().and_then(|w| w.clone()).filter(|h| h.alive()) else { return };
    let Ok(mut seen) = host.warmed.lock() else { return };
    for e in exts {
        let e = e.to_ascii_lowercase();
        if seen.insert(e.clone()) {
            let _ = host.send(&format!("WARM\t{e}\n"));
        }
    }
}

/// 앱을 끝낼 때: 미리 띄운 호스트를 거둔다(떨어지면서 `QUIT` 을 보낸다).
pub fn shutdown() {
    discard_prefetch();
    if let Ok(mut warm) = WARM.lock() {
        *warm = None;
    }
}

/// 업데이트 설치 직전: 쉬고 있는 호스트를 기다리지 않고 바로 죽인다.
/// 호스트는 앱과 같은 실행 파일이라, 남아 있으면 설치 프로그램이 파일을 바꾸지 못한다.
pub fn shutdown_hosts() {
    discard_prefetch();
    let warm = WARM.lock().ok().and_then(|mut w| w.take());
    if let Some(host) = warm {
        host.kill();
    }
    // 놓아준 호스트도 설치를 막으므로 끝낸다(업데이트는 앱을 끝내기로 정한 뒤라 이 경우에는 강제로 끝내도 된다).
    if let Ok(mut list) = ABANDONED.lock() {
        for a in list.iter_mut() {
            let _ = a.child.kill();
        }
    }
}

/// 미리 띄워 둔 호스트(있고 살아 있으면)를 꺼낸다. 하나 쓰면 다음 것을 미리 준비한다.
fn take_warm() -> Option<Arc<Host>> {
    let warm = WARM.lock().ok().and_then(|mut w| w.take()).filter(|h| h.alive());
    prewarm();
    warm
}

/// 미리 읽은 메뉴를 얼마나 믿을지. 확장이 만든 항목은 시간이 지나면 낡을 수 있다.
const PREFETCH_TTL: Duration = Duration::from_secs(20);

type PrefetchSlot = Arc<(Mutex<Option<Result<ShellMenu, String>>>, Condvar)>;

struct PrefetchEntry {
    key: String,
    at: Instant,
    slot: PrefetchSlot,
}

/// 우클릭 전에 미리 읽어 둔 메뉴 하나. 떨어지면(`ShellMenu::drop`) 호스트를 돌려놓는다.
static PREFETCH: Mutex<Option<PrefetchEntry>> = Mutex::new(None);

/// 대상(폴더 빈 곳 또는 항목 목록)을 가리키는 키. 항목 순서는 상관없다.
fn prefetch_key(dir: &str, paths: &[PathBuf]) -> String {
    if paths.is_empty() {
        return format!("D\t{}", clean_label(dir));
    }
    let mut all: Vec<String> = paths.iter().map(|p| clean_label(&p.to_string_lossy())).collect();
    all.sort();
    format!("P\t{}", all.join("\t"))
}

/// 같은 키의 신선한 미리 읽기가 있으면 그 칸을 꺼낸다. 다른 것이거나 낡았으면 버린다.
fn claim_prefetch(key: &str) -> Option<PrefetchSlot> {
    let entry = PREFETCH.lock().ok()?.take()?;
    (entry.key == key && entry.at.elapsed() <= PREFETCH_TTL).then_some(entry.slot)
}

/// 미리 읽은 메뉴를 버린다(폴더 내용이 바뀌었을 때, 앱을 끝낼 때).
pub fn discard_prefetch() {
    let old = PREFETCH.lock().ok().and_then(|mut g| g.take());
    drop(old);
}

/// 읽어 둔 셸 메뉴. 호스트 프로세스가 같은 메뉴 객체를 쥐고 기다리므로, 항목을 고르거나 버릴 때까지 산다.
pub struct ShellMenu {
    pub items: Vec<ShellItem>,
    host: Arc<Host>,
    epoch: u64,
}

impl Drop for ShellMenu {
    /// 항목을 고르지 않고 닫았으면 호스트를 끝낸다. 쉬는 호스트를 남겨 두면 OLE 를 켠 채 메시지를 처리하지 않는 스레드가
    /// 오래 남기 때문에 돌려 쓰지 않는다(다음 우클릭은 미리 띄워 둔 새 호스트를 쓴다).
    /// 호출한 쪽(대개 화면 스레드)이 파이프를 기다리지 않도록 보내는 일은 다른 스레드에서 한다.
    fn drop(&mut self) {
        if !self.host.alive() {
            return; // 항목을 실행해 호스트가 스스로 끝나는 중
        }
        self.host.epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let host = self.host.clone();
        let _ = std::thread::Builder::new().name("shell-close".into()).spawn(move || {
            let _ = host.send("CLOSE\n");
            drop(host.stdin.lock().ok().and_then(|mut s| s.take()));
            if let Some(mut child) = host.child.lock().ok().and_then(|mut c| c.take()) {
                // 정리가 끝나기를 잠깐만 기다린다. 확장이 정리 중에 멈추면 놓아준 호스트로 올려 두어, 10분 뒤 정리 대상이 되게 한다.
                for _ in 0..50 {
                    if !matches!(child.try_wait(), Ok(None)) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                crate::append_log("shell.log", &format!("닫은 호스트가 5초 안에 끝나지 않아 놓아줌 pid={}", child.id()));
                park_abandoned(child, false);
            }
        });
    }
}

/// 하위 메뉴를 백그라운드에서 펼치려고 `ShellMenu` 의 호스트를 빌려 쓰는 손잡이.
#[derive(Clone)]
pub struct ShellHandle(Arc<Host>, u64);

impl ShellHandle {
    /// 하위 메뉴 줄의 번호(`ShellItem::id`)로 그 하위 메뉴의 항목을 읽는다. 블로킹이므로 백그라운드에서 부른다.
    pub fn expand(&self, token: u32) -> Result<Vec<ShellItem>, String> {
        if self.0.epoch.load(std::sync::atomic::Ordering::SeqCst) != self.1 {
            return Err("메뉴가 이미 닫혔습니다".into());
        }
        self.0.query(&format!("EXPAND\t{token}\n"), &format!("하위 메뉴 {token}"))
    }
}

impl ShellMenu {
    /// 호스트에 `paths` 의 메뉴를 묻는다(최상위 항목만, 하위 메뉴는 `expand` 로).
    /// `paths` 가 비면 `dir` 폴더의 빈 곳 메뉴. 블로킹이므로 백그라운드에서 부른다.
    pub fn open(dir: &str, paths: &[PathBuf]) -> Result<Self, String> {
        // 읽는 도중 패닉이 나도 결과를 기다리는 화면까지 같이 죽지 않게 오류로 바꾼다.
        guard_panic(|| Self::open_inner(dir, paths))
    }

    fn open_inner(dir: &str, paths: &[PathBuf]) -> Result<Self, String> {
        let _busy = RealGuard::new();
        let key = prefetch_key(dir, paths);
        if let Some(slot) = claim_prefetch(&key) {
            let started = Instant::now();
            // 진행 중이면 끝날 때까지 기다린다(처음부터 새로 읽는 것보다 빠르다).
            let (lock, cv) = &*slot;
            let mut guard = lock.lock().map_err(|_| "미리 읽기 상태가 잠겼습니다")?;
            while guard.is_none() {
                let left = QUERY_TIMEOUT.saturating_sub(started.elapsed());
                if left.is_zero() {
                    break;
                }
                guard = cv.wait_timeout(guard, left).map_err(|_| "미리 읽기 상태가 잠겼습니다")?.0;
            }
            match guard.take() {
                Some(Ok(menu)) => {
                    crate::append_log("shell.log", &format!("미리 읽은 메뉴 사용(기다린 시간 {}ms)", started.elapsed().as_millis()));
                    return Ok(menu);
                }
                Some(Err(e)) => crate::append_log("shell.log", &format!("미리 읽기 실패, 새로 시도: {e}")),
                None => crate::append_log("shell.log", "미리 읽기가 끝나지 않아 새로 시도"),
            }
        }
        Self::open_uncached(dir, paths)
    }

    /// 기다리지 않고, 이미 다 읽어 둔 같은 대상의 메뉴가 있으면 꺼낸다(우클릭 순간 화면 스레드에서 쓴다).
    pub fn take_prefetched(dir: &str, paths: &[PathBuf]) -> Option<Self> {
        let key = prefetch_key(dir, paths);
        let mut guard = PREFETCH.lock().ok()?;
        let entry = guard.as_ref()?;
        if entry.key != key || entry.at.elapsed() > PREFETCH_TTL {
            return None;
        }
        let ready = {
            let mut slot = entry.slot.0.lock().ok()?;
            match slot.take() {
                Some(Ok(menu)) => Some(menu),
                other => {
                    *slot = other;
                    None
                }
            }
        };
        let age = entry.at.elapsed().as_millis();
        if ready.is_some() {
            *guard = None;
            crate::append_log("shell.log", &format!("미리 읽은 메뉴 사용({age}ms 전에 읽음)"));
        }
        ready
    }

    /// 우클릭 전에 미리 읽어 둔다. 같은 대상이 이미 있으면 그대로 두고, 여유 호스트가 없으면 건너뛴다.
    pub fn prefetch(dir: &str, paths: &[PathBuf]) {
        if !supported() || safe_mode() || !SPECULATIVE.load(AtOrd::SeqCst) || REAL_BUSY.load(AtOrd::SeqCst) > 0 {
            return;
        }
        let key = prefetch_key(dir, paths);
        let old = {
            let Ok(mut guard) = PREFETCH.lock() else { return };
            if guard.as_ref().is_some_and(|e| e.key == key && e.at.elapsed() <= PREFETCH_TTL) {
                return;
            }
            guard.take()
        };
        // 낡거나 다른 대상의 것은 버린다(떨어지면서 호스트를 돌려놓아 아래에서 다시 쓸 수 있다).
        drop(old);
        // 우클릭 경로를 방해하지 않도록, 지금 쉬고 있는 호스트가 있을 때만 한다.
        if !WARM.lock().ok().is_some_and(|w| w.as_ref().is_some_and(|h| h.alive())) {
            return;
        }
        // 미리 읽기는 한 번에 하나만 한다.
        if SPEC_BUSY.swap(true, AtOrd::SeqCst) {
            return;
        }
        let slot: PrefetchSlot = Arc::new((Mutex::new(None), Condvar::new()));
        let Ok(mut guard) = PREFETCH.lock() else {
            SPEC_BUSY.store(false, AtOrd::SeqCst);
            return;
        };
        *guard = Some(PrefetchEntry { key, at: Instant::now(), slot: slot.clone() });
        drop(guard);
        let (dir, paths) = (dir.to_string(), paths.to_vec());
        std::thread::spawn(move || {
            IN_SPECULATIVE.with(|f| f.set(true));
            let result = guard_panic(|| Self::open_uncached(&dir, &paths));
            IN_SPECULATIVE.with(|f| f.set(false));
            let (lock, cv) = &*slot;
            if let Ok(mut s) = lock.lock() {
                *s = Some(result);
            }
            cv.notify_all();
            SPEC_BUSY.store(false, AtOrd::SeqCst);
        });
    }

    /// 호스트에서 읽고, 결과를 종류별 저장본에 남긴다(다음 우클릭에서 먼저 보이려고). 시간 초과는 그 종류를 멈춤으로 표시한다.
    fn open_uncached(dir: &str, paths: &[PathBuf]) -> Result<Self, String> {
        let result = Self::open_read(dir, paths);
        let kind = crate::shell_cache::kind_of(paths);
        match &result {
            // 여러 개를 고른 메뉴는 한 종류의 저장본으로 삼지 않는다(다음에 하나만 우클릭할 때 "N개 …" 같은 항목이 먼저 보이는 것을 막는다).
            Ok(_) if paths.len() > 1 => {}
            Ok(menu) => {
                let mut avoid: Vec<String> = Vec::new();
                for p in paths {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        avoid.push(name.to_string());
                        if let Some(stem) = p.file_stem().and_then(|n| n.to_str()) {
                            avoid.push(stem.to_string());
                        }
                    }
                }
                crate::crash::crumb("저장 시작");
                let items = menu.items.clone();
                let k = kind.clone();
                // 저장이 실패(패닉)해도 메뉴 표시는 막지 않는다.
                let _ = std::panic::catch_unwind(move || crate::shell_cache::save_menu(&k, &items, &avoid));
                crate::crash::crumb("저장 끝");
            }
            Err(e) if e == TIMEOUT_MSG => crate::shell_cache::mark_stuck(&kind),
            Err(_) => {}
        }
        result
    }

    fn open_read(dir: &str, paths: &[PathBuf]) -> Result<Self, String> {
        let mut request = String::new();
        if paths.is_empty() {
            request.push_str(&format!("DIR\t{}\n", clean_label(dir)));
        }
        for p in paths {
            request.push_str(&format!("PATH\t{}\n", clean_label(&p.to_string_lossy())));
        }
        request.push_str("GO\n");
        // 미리 띄운 호스트가 실패하면(응답 없음 제외) 새 호스트로 한 번 더 시도한다.
        if let Some(warm) = take_warm() {
            match warm.query(&request, "메뉴 열기(미리 띄운 호스트)") {
                Ok(items) => {
                    let epoch = warm.epoch.load(std::sync::atomic::Ordering::SeqCst);
                    return Ok(Self { items, host: warm, epoch });
                }
                // 시간 초과는 다시 시도해도 같은 확장에서 또 멈추므로 바로 포기한다.
                Err(e) if e == TIMEOUT_MSG => return Err(e),
                Err(e) => crate::append_log("shell.log", &format!("미리 띄운 호스트 실패, 새로 시도: {e}")),
            }
        }
        let host = Host::spawn(false)?;
        let items = host.query(&request, "메뉴 열기")?;
        Ok(Self { items, host, epoch: 0 })
    }

    pub fn handle(&self) -> ShellHandle {
        ShellHandle(self.host.clone(), self.epoch)
    }

    /// 항목을 실행한다. 호스트는 명령이 끝날 때까지 스스로 살아 있다가 끝난다.
    pub fn invoke(self, id: u32) {
        let _ = self.host.send(&format!("INVOKE\t{id}\n"));
        let stdin = self.host.stdin.lock().ok().and_then(|mut s| s.take());
        let child = self.host.child.lock().ok().and_then(|mut c| c.take());
        drop(stdin);
        if let Some(mut child) = child {
            // 종료 상태만 거둔다. 확장이 오래 걸려도 앱은 기다리지 않는다.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// 읽기 작업 중 패닉을 오류로 바꾼다(기록은 `crash.log`).
fn guard_panic<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) => {
            crate::append_log("crash.log", &format!("탐색기 메뉴 읽기 중 패닉(오류로 바꿈) | 직전: {}", crate::crash::recent()));
            Err("탐색기 메뉴를 읽다 오류가 났습니다. 다시 우클릭해 보세요.".into())
        }
    }
}

/// `topa --shell-host` 로 들어온 프로세스의 본체. 종료 코드를 돌려준다.
pub fn run_host() -> i32 {
    #[cfg(windows)]
    {
        crate::windows::run_shell_host()
    }
    #[cfg(not(windows))]
    {
        if fake_host() {
            return run_fake_host();
        }
        eprintln!("이 OS 에는 셸 메뉴가 없습니다");
        1
    }
}

/// 개발용 가짜 호스트: 정해진 메뉴를 내보내고 `EXPAND` 에 하위 메뉴를 주며 `INVOKE` 를 받으면 번호를 파일에 남긴다.
#[cfg(not(windows))]
fn run_fake_host() -> i32 {
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
    let mut got_go = false;
    for line in lines.by_ref() {
        match line {
            Ok(l) if l == "GO" => {
                got_go = true;
                break;
            }
            Ok(l) if l == "QUIT" => return 0,
            Ok(_) => {}
            Err(_) => return 0,
        }
    }
    if !got_go {
        return 0;
    }
    // 느린 확장을 흉내 내려고 응답 전에 기다릴 수 있다.
    if let Some(ms) = std::env::var("TOPA_FAKE_SHELL_DELAY_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    let menu = "M\t1\t0\t0\topen\t열기\nM\t2\t0\t0\topenas\t연결 프로그램 선택…\nS\t0\nM\t13\t0\t0\tcut\t잘라내기\nM\t14\t0\t0\tcopy\t복사\nS\t0\nM\t0\t0\t4\t\t보내기\nM\t3\t0\t0\t\t압축 풀기\nM\t4\t0\t2\t\t항상 이 앱으로 열기\nS\t0\nM\t15\t0\t0\tdelete\t삭제\nM\t9\t0\t0\tproperties\t속성\nEND\n";
    // 항목이 아주 많을 때의 모양을 시험하려고 늘릴 수 있다.
    let extra: usize = std::env::var("TOPA_FAKE_SHELL_ITEMS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let menu = if extra == 0 {
        menu.to_string()
    } else {
        let more: String = (0..extra).map(|i| format!("M\t{}\t0\t0\t\t확장 항목 {i}\n", 100 + i)).collect();
        menu.replacen("END\n", &format!("{more}END\n"), 1)
    };
    print!("{menu}");
    let _ = std::io::stdout().flush();
    let mut again = false;
    for line in lines.by_ref().map_while(Result::ok) {
        match line.split_once('\t') {
            Some(("INVOKE", id)) => {
                if let Some(path) = std::env::var_os("TOPA_FAKE_SHELL_LOG") {
                    let _ = std::fs::write(path, id);
                }
                break;
            }
            Some(("EXPAND", token)) => {
                std::thread::sleep(Duration::from_millis(300));
                // 보내기(0) 안에 하위 메뉴 줄 둘(번호 50·60)을, 그 안에 또 하위 메뉴 줄(번호 70)을 둔다(단계가 깊은 메뉴 시험용).
                let reply = match token.trim() {
                    "50" | "60" => "M\t20\t0\t0\t\t안쪽 항목 하나\nM\t70\t0\t4\t\t더 안쪽 메뉴\nM\t21\t0\t0\t\t안쪽 항목 둘\nEND\n",
                    "70" => "M\t30\t0\t0\t\t가장 안쪽 하나\nM\t31\t0\t0\t\t가장 안쪽 둘\nEND\n",
                    _ => "M\t10\t0\t0\t\t바탕 화면(바로 가기 만들기)\nM\t50\t0\t4\t\t문서 폴더\nM\t11\t0\t1\t\t압축(zip) 폴더\nM\t60\t0\t4\t\t다른 곳으로\nS\t0\nM\t12\t0\t0\t\t메일 받는 사람\nEND\n",
                };
                print!("{reply}");
                let _ = std::io::stdout().flush();
            }
            _ if line == "CLOSE" => {
                again = true;
                break;
            }
            _ if line == "QUIT" => break,
            _ => {}
        }
    }
    if !again {
        return 0;
    }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn timeout_text_matches_the_timeout() {
        assert!(TIMEOUT_MSG.contains(&format!("{}초", QUERY_TIMEOUT.as_secs())));
    }

    #[test]
    fn broken_menu_lines_are_skipped() {
        let items = parse_menu(["M	x	0	0		깨짐".to_string(), "M	5	0	0		열기".to_string(), "END".to_string()]).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, 5);
    }

    #[test]
    fn abandoned_hosts_are_reaped_after_the_limit() {
        let t0 = Instant::now();
        assert_eq!(reap_remaining(t0, t0, ABANDON_REAP), ABANDON_REAP);
        assert!(reap_remaining(t0, t0 + ABANDON_REAP, ABANDON_REAP).is_zero());
        assert!(blocked_message(Duration::from_secs(61)).contains("2분"));
        assert!(blocked_message(Duration::from_secs(0)).contains("1분"));
    }

    #[test]
    fn verbs_are_only_asked_for_default_looking_items() {
        assert!(should_look_up_verb(3, "복사"));
        assert!(should_look_up_verb(80, "복사"));
        assert!(!should_look_up_verb(80, "압축 풀기"));
        assert!(should_look_up_verb(63, "x"));
        assert!(!should_look_up_verb(64, "x"));
        assert!(!should_look_up_verb(3, "Open with some very long extension item"));
    }

    #[test]
    fn host_budget_outlasts_the_app_timeout() {
        assert!(HOST_BUDGET > QUERY_TIMEOUT);
    }

    #[test]
    fn a_panic_while_reading_becomes_an_error() {
        let r: Result<u8, String> = guard_panic(|| panic!("boom"));
        assert!(r.is_err());
        let ok: Result<u8, String> = guard_panic(|| Ok(3));
        assert_eq!(ok, Ok(3));
    }

    /// 셸 확장은 탐색기가 부르는 경로(`IShellFolder`/`IContextMenu`)로만 부른다. 확장을 직접 만들거나 등록 정보를
    /// 뒤져 부르는 코드는 v0.9.19 에서 서드파티 확장을 망가뜨린 일이 있어 다시 들이지 않는다.
    #[test]
    fn host_never_calls_extensions_directly() {
        let source = include_str!("windows.rs");
        for forbidden in ["CoCreateInstance", "IShellExtInit", "RegEnumKey", "RegOpenKey", "ContextMenuHandlers", "CLSIDFromString"] {
            assert!(!source.contains(forbidden), "windows.rs must not use {forbidden}");
        }
    }

    #[test]
    fn double_nul_path_ends_with_two_nuls() {
        let v = super::double_nul_path("C:/a b/한글.txt");
        assert_eq!(&v[v.len() - 2..], &[0, 0]);
        assert_eq!(String::from_utf16(&v[..v.len() - 2]).unwrap(), "C:\\a b\\한글.txt");
    }

    #[test]
    fn hdrop_layout() {
        let b = hdrop_bytes(&["C:/a/b.txt".to_string(), "C:\\c.txt".to_string()]);
        assert_eq!(&b[..4], &20u32.to_le_bytes());
        assert_eq!(&b[16..20], &1u32.to_le_bytes());
        let u: Vec<u16> = b[20..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let text = String::from_utf16(&u).unwrap();
        assert_eq!(text, "C:\\a\\b.txt\0C:\\c.txt\0\0");
    }

    use super::*;

    #[test]
    fn normalizes_paths() {
        assert_eq!(normalize_path("C:/Users/a"), "C:\\Users\\a");
        assert_eq!(normalize_path("\\\\?\\C:\\Users"), "C:\\Users");
        assert_eq!(normalize_path("\\\\?\\UNC\\srv\\share\\x"), "\\\\srv\\share\\x");
        assert_eq!(normalize_path("\\C:\\Users"), "C:\\Users");
        assert_eq!(normalize_path("C:"), "C:\\");
        assert_eq!(normalize_path("D:03_Dev\\07"), "D:\\03_Dev\\07");
        assert_eq!(normalize_path("C:\\"), "C:\\");
        assert_eq!(normalize_path("C:\\Users\\ "), "C:\\Users");
        assert_eq!(normalize_path("\\\\srv\\share"), "\\\\srv\\share");
    }

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(String::from).collect()
    }

    #[test]
    fn builds_a_tree_with_submenus_and_separators() {
        let out = "M\t1\t0\t0\topen\t열기\nS\t0\nM\t0\t0\t4\t\t보내기\nM\t5\t1\t0\t\t바탕 화면\nM\t6\t1\t1\t\t압축 폴더\nS\t1\nM\t7\t1\t0\t\t기타\nM\t9\t0\t2\tproperties\t속성\nEND\n";
        let items = parse_menu(lines(out)).unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].label, "열기");
        assert!(items[1].separator);
        let send = &items[2];
        assert_eq!(send.label, "보내기");
        assert_eq!(send.children.len(), 4);
        assert!(send.children[1].disabled);
        assert!(send.children[2].separator);
        assert_eq!(items[3].id, 9);
        assert!(items[3].checked);
    }

    #[test]
    fn lazy_submenu_rows_stay_empty_but_marked() {
        let out = "M\t1\t0\t0\topen\t열기\nM\t0\t0\t4\t\t보내기\nM\t1\t0\t4\t\t연결\nM\t9\t0\t0\t\t속성\nEND";
        let items = parse_menu(lines(out)).unwrap();
        assert_eq!(items.len(), 4);
        assert!(items[1].submenu && items[1].children.is_empty());
        assert!(items[2].submenu && items[2].id == 1);
        assert_eq!(items[3].label, "속성");
        assert!(!items[3].submenu);
    }

    #[test]
    fn nested_submenus_close_back_to_the_right_level() {
        let out = "M\t0\t0\t4\t\tA\nM\t0\t1\t4\t\tB\nM\t3\t2\t0\t\tC\nM\t4\t1\t0\t\tD\nM\t5\t0\t0\t\tE\nEND";
        let items = parse_menu(lines(out)).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].children.len(), 2);
        assert_eq!(items[0].children[0].children[0].label, "C");
        assert_eq!(items[0].children[1].label, "D");
        assert_eq!(items[1].label, "E");
    }

    #[test]
    fn error_and_truncated_output_are_failures() {
        assert_eq!(parse_menu(lines("ERR\t실패")).unwrap_err(), "실패");
        assert!(parse_menu(lines("M\t1\t0\t0\t\ta")).is_err());
    }

    #[test]
    fn prune_hides_duplicates_and_tidies_separators() {
        let out = "M\t1\t0\t0\topen\t열기\nS\t0\nM\t2\t0\t0\tcopy\t복사\nS\t0\nM\t3\t0\t0\t\t7-Zip\nS\t0\nM\t4\t0\t0\tdelete\t삭제\nEND";
        let items = parse_menu(lines(out)).unwrap();
        let kept = prune(&items, &["open", "copy", "delete"]);
        let labels: Vec<&str> = kept.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["7-Zip"]);
        assert!(!kept.iter().any(|i| i.separator));
    }

    #[test]
    fn paths_are_normalized_for_the_shell() {
        assert_eq!(normalize_path("C:/Users/a b/x.txt"), "C:\\Users\\a b\\x.txt");
        assert_eq!(normalize_path("\\\\?\\C:\\x"), "C:\\x");
        assert_eq!(normalize_path("/C:/x"), "C:\\x");
        assert_eq!(normalize_path("\\\\server\\share"), "\\\\server\\share");
    }

    #[test]
    fn prefetch_key_ignores_order_and_separates_kinds() {
        use std::path::PathBuf;
        let a = [PathBuf::from("/x/a"), PathBuf::from("/x/b")];
        let b = [PathBuf::from("/x/b"), PathBuf::from("/x/a")];
        assert_eq!(super::prefetch_key("/x", &a), super::prefetch_key("/x", &b));
        assert_ne!(super::prefetch_key("/x", &[]), super::prefetch_key("/x", &a));
        assert_ne!(super::prefetch_key("/x", &[]), super::prefetch_key("/y", &[]));
    }

    #[test]
    fn labels_lose_control_characters() {
        assert_eq!(clean_label("a\tb\nc"), "a b c");
    }
}
