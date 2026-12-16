//! Windows 전용 구현: 셸(탐색기) 우클릭 메뉴 호스트.
//!
//! `topa --shell-host` 로 뜬 별도 프로세스에서만 부른다(`shell_menu` 참고). 셸 확장 DLL 이
//! 멈추거나 죽어도 앱 본체는 영향을 받지 않는다. 메뉴는 화면에 띄우지 않고 항목만 읽어
//! 앱이 직접 그리게 하고, 고른 항목은 같은 `IContextMenu` 로 실행한다.

use std::ffi::c_void;
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CMF_EXPLORE, CMF_NORMAL, GCS_VERBW, SEE_MASK_UNICODE, CMINVOKECOMMANDINFOEX, IContextMenu, IContextMenu2, IContextMenu3,
    ILCreateFromPathW, IShellFolder, SHBindToObject, SHBindToParent, SHParseDisplayName,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, DispatchMessageW, EnumWindows, GetMenuItemCount, GetMenuItemInfoW,
    GetWindowThreadProcessId, HMENU, IsWindowVisible, MENUITEMINFOW, MFS_CHECKED, MFS_DISABLED, MFS_GRAYED,
    MFT_SEPARATOR, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU, MSG, PM_REMOVE, PeekMessageW,
    SW_SHOWNORMAL, TranslateMessage, WM_INITMENUPOPUP,
};
use windows::core::{BOOL, Interface, PCSTR, PCWSTR, PSTR, PWSTR};

use crate::shell_menu::{FLAG_CHECKED, FLAG_DISABLED, FLAG_SUBMENU, clean_label, normalize_path};

/// 메뉴 명령 번호의 시작과 끝. 확장들이 이 범위 안에서 번호를 나눠 쓴다.
const ID_FIRST: u32 = 1;
const ID_LAST: u32 = 0x7FFF;

/// 호스트 프로세스의 진입점. 종료 코드를 돌려준다.
pub fn run_shell_host() -> i32 {
    // 확장 쪽에서 패닉이 나도 앱이 이유를 알 수 있게 표준 출력에도 남긴다.
    std::panic::set_hook(Box::new(|info| {
        let msg = clean_label(&format!("호스트 패닉: {info}"));
        println!("ERR\t{msg}");
        eprintln!("{msg}");
    }));
    // SAFETY: 이 스레드를 단일 스레드 아파트(STA)로 한 번 초기화한다. 셸 확장이 요구하는 모델이다.
    if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
        println!("ERR\tCOM 을 초기화하지 못했습니다");
        return 1;
    }
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();

    let mut dir: Option<String> = None;
    let mut paths: Vec<String> = Vec::new();
    for line in lines.by_ref() {
        let Ok(line) = line else { return 1 };
        match line.split_once('\t') {
            Some(("PATH", p)) => paths.push(p.to_string()),
            Some(("DIR", d)) => dir = Some(d.to_string()),
            _ if line == "GO" => break,
            _ => {}
        }
    }

    eprintln!("셸 호스트 입력: dir={dir:?} paths={paths:?}");
    // SAFETY: 아래 함수들은 셸 COM 객체를 다루며, 포인터는 이 호출 안에서만 쓰고 짝을 맞춰 해제한다.
    let query = unsafe { build_menu(dir.as_deref(), &paths) };
    let (cm, hmenu, _pidls) = match query {
        Ok(v) => v,
        Err(e) => {
            println!("ERR\t{}", clean_label(&e));
            return 1;
        }
    };
    let cm2: Option<IContextMenu2> = cm.cast().ok();
    let cm3: Option<IContextMenu3> = cm.cast().ok();
    let mut out = String::new();
    // SAFETY: `hmenu` 는 위에서 만든 살아 있는 메뉴다.
    unsafe { read_menu(hmenu, 0, &cm, cm2.as_ref(), cm3.as_ref(), &mut out) };
    out.push_str("END\n");
    {
        let stdout = std::io::stdout();
        let mut w = stdout.lock();
        if w.write_all(out.as_bytes()).and_then(|_| w.flush()).is_err() {
            return 1;
        }
    }

    // 앱이 고를 때까지 기다린다. 끊기거나 QUIT 이면 아무것도 실행하지 않는다.
    let mut chosen: Option<u32> = None;
    for line in lines.by_ref() {
        let Ok(line) = line else { break };
        if let Some(("INVOKE", id)) = line.split_once('\t') {
            chosen = id.trim().parse().ok();
            break;
        }
        if line == "QUIT" {
            break;
        }
    }
    if let Some(id) = chosen {
        // SAFETY: `cm` 는 메뉴를 만든 바로 그 객체이고, `id` 는 읽어 낸 번호다.
        unsafe { invoke(&cm, id) };
        pump_until_idle();
    }
    // SAFETY: 위에서 만든 메뉴를 한 번만 해제한다.
    unsafe {
        let _ = DestroyMenu(hmenu);
    }
    0
}

/// `SHParseDisplayName` 으로 얻은 PIDL. 떨어질 때 해제한다.
struct Pidl(*mut ITEMIDLIST);

impl Drop for Pidl {
    fn drop(&mut self) {
        // SAFETY: 셸이 할당한 PIDL 이고 한 번만 해제한다.
        unsafe { CoTaskMemFree(Some(self.0 as *const c_void)) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    normalize_path(s).encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn parse(path: &str) -> Result<Pidl, String> {
    let norm = normalize_path(path);
    if norm.is_empty() {
        return Err(format!("경로가 비어 있습니다(원본 {path:?})"));
    }
    let w = wide(path);
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    let mut attrs: u32 = 0;
    // SAFETY: `w` 는 널 종료 문자열이고 `pidl`·`attrs` 는 출력 포인터다. 속성 포인터를 비워 두면
    // 일부 환경에서 E_INVALIDARG 가 나므로 항상 넘긴다.
    let first = unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, Some(&mut attrs)) };
    let Err(first) = first else { return Ok(Pidl(pidl)) };
    // 마지막 수단: 경로 문자열에서 바로 PIDL 을 만든다.
    // SAFETY: `w` 는 널 종료 문자열이다.
    let alt = unsafe { ILCreateFromPathW(PCWSTR(w.as_ptr())) };
    if !alt.is_null() {
        return Ok(Pidl(alt));
    }
    Err(format!("경로를 셸 항목으로 바꾸지 못했습니다(경로 {norm:?}, 원본 {path:?}): {first}"))
}

/// 선택한 항목들(또는 폴더의 빈 곳)의 `IContextMenu` 를 얻어 메뉴를 채운다.
unsafe fn build_menu(dir: Option<&str>, paths: &[String]) -> Result<(IContextMenu, HMENU, Vec<Pidl>), String> {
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
    // SAFETY: 빈 팝업 메뉴를 만들고 확장이 항목을 채우게 한다. 화면에는 띄우지 않는다.
    let hmenu = unsafe { CreatePopupMenu() }.map_err(|e| format!("메뉴를 만들지 못했습니다: {e}"))?;
    let shift = false;
    let flags = CMF_NORMAL | CMF_EXPLORE | if shift { 0x100 } else { 0 };
    unsafe { cm.QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, flags) }
        .ok()
        .map_err(|e| format!("메뉴 항목을 채우지 못했습니다: {e}"))?;
    Ok((cm, hmenu, keep))
}

/// 메뉴 항목을 읽어 한 줄씩 `out` 에 적는다. 하위 메뉴는 열릴 때 채워지므로 먼저 열림 알림을 보낸다.
unsafe fn read_menu(
    hmenu: HMENU,
    depth: usize,
    cm: &IContextMenu,
    cm2: Option<&IContextMenu2>,
    cm3: Option<&IContextMenu3>,
    out: &mut String,
) {
    // SAFETY: `hmenu` 는 살아 있는 메뉴다.
    let count = unsafe { GetMenuItemCount(Some(hmenu)) };
    for pos in 0..count.max(0) {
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
            out.push_str(&format!("S\t{depth}\n"));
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
            // SAFETY: `info.wID` 는 이 메뉴 객체가 방금 알려 준 명령 번호다.
            let verb = unsafe { verb_of(cm, info.wID) };
            out.push_str(&format!("M\t{}\t{depth}\t{flags}\t{}\t{}\n", info.wID, clean_label(&verb), clean_label(&label)));
        } else {
            let init = LPARAM(pos as isize);
            let wp = WPARAM(sub.0 as usize);
            // 보내기·연결 프로그램 같은 메뉴는 이 알림을 받아야 내용을 채운다.
            // SAFETY: 확장이 구현한 `HandleMenuMsg` 를 부른다. 실패해도 무시한다.
            unsafe {
                if let Some(cm3) = cm3 {
                    let mut result = windows::Win32::Foundation::LRESULT(0);
                    let _ = cm3.HandleMenuMsg2(WM_INITMENUPOPUP, wp, init, Some(&mut result));
                } else if let Some(cm2) = cm2 {
                    let _ = cm2.HandleMenuMsg(WM_INITMENUPOPUP, wp, init);
                }
            }
            out.push_str(&format!("M\t0\t{depth}\t{}\t\t{}\n", flags | FLAG_SUBMENU, clean_label(&label)));
            // SAFETY: `sub` 는 부모 메뉴가 소유한 하위 메뉴다.
            unsafe { read_menu(sub, depth + 1, cm, cm2, cm3, out) };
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
    out.trim().to_string()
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
        assert_eq!(menu_label("열기(&O)\tEnter"), "열기(O)");
        assert_eq!(menu_label("A && B"), "A & B");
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
