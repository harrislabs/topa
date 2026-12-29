//! 화면 문구의 한국어/영어 전환. 소스에는 한국어 문구를 그대로 쓰고,
//! 영어일 때만 아래 표에서 짝을 찾는다(표에 없으면 한국어 그대로 보인다).

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Ko,
    En,
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == 0 { Lang::Ko } else { Lang::En }
}

/// OS 로케일 이름(`ko-KR`, `en_US.UTF-8` …)이 한국어인지. 한국어가 아니면 영어를 쓴다.
pub fn lang_of_locale(locale: &str) -> Lang {
    if locale.trim().to_ascii_lowercase().starts_with("ko") { Lang::Ko } else { Lang::En }
}

/// 설정값(`system` / `ko` / `en`)을 실제 언어로 바꾼다.
pub fn resolve(setting: &str, system_locale: &str) -> Lang {
    match setting {
        "ko" => Lang::Ko,
        "en" => Lang::En,
        _ => lang_of_locale(system_locale),
    }
}

/// 지금 언어로 문구를 돌려준다.
pub fn tr(ko: &'static str) -> &'static str {
    tr_in(current(), ko)
}

/// `{이름}` 자리를 채운 문구. `{Verb}` 처럼 첫 글자를 대문자로 쓴 자리는 값의 첫 글자를 키운다.
pub fn trf(ko: &'static str, args: &[(&str, String)]) -> String {
    let mut out = tr(ko).to_string();
    for (key, value) in args {
        out = out.replace(&format!("{{{key}}}"), value);
        let mut cap = key.chars();
        if let Some(first) = cap.next() {
            let cap_key = format!("{{{}{}}}", first.to_uppercase(), cap.as_str());
            let mut v = value.chars();
            let cap_value = v.next().map(|c| c.to_uppercase().collect::<String>() + v.as_str()).unwrap_or_default();
            out = out.replace(&cap_key, &cap_value);
        }
    }
    out
}

#[macro_export]
macro_rules! trf {
    ($ko:literal $(, $k:ident = $v:expr)* $(,)?) => {
        $crate::i18n::trf($ko, &[$((stringify!($k), ($v).to_string())),*])
    };
}

pub fn tr_in(lang: Lang, ko: &'static str) -> &'static str {
    if lang == Lang::Ko {
        return ko;
    }
    match ko {
        "호스트" => "Host",
        "포트" => "Port",
        "사용자" => "User",
        "비밀번호" => "Password",
        "키 파일" => "Key file",
        "호스트를 입력하세요" => "Enter a host",
        "포트는 1~65535 사이 숫자여야 합니다" => "The port must be a number from 1 to 65535",
        "SFTP 는 사용자를 입력해야 합니다" => "SFTP needs a user name",
        "업데이트하지 못했습니다: {err}" => "Update failed: {err}",
        "지원하지 않는 위치입니다" => "Unsupported location",
        "'{text}' 폴더를 찾을 수 없습니다" => "Folder '{text}' was not found",
        "열기: {name}" => "Opened: {name}",
        "열기 실패: {err}" => "Could not open: {err}",
        "원격 파일은 먼저 로컬로 복사한 뒤 열 수 있습니다" => "Copy remote files locally before opening them",
        "새 폴더" => "New folder",
        "이름을 바꿀 항목을 먼저 선택하세요" => "Select an item to rename first",
        "이름 바꾸기는 항목 하나만 선택했을 때 쓸 수 있습니다" => "Rename works on a single item",
        "이름에는 / 와 \\ 를 쓸 수 없습니다" => "Names cannot contain / or \\",
        "새 폴더: {name}" => "New folder: {name}",
        "새 폴더 만들기 실패: {err}" => "Could not create the folder: {err}",
        "이름 바꿈: {old} → {new}" => "Renamed: {old} → {new}",
        "이름 바꾸기 실패: {err}" => "Could not rename: {err}",
        "삭제할 항목을 먼저 선택하세요" => "Select items to delete first",
        "{verb}할 대상 패널이 없습니다. 레이아웃을 둘 이상으로 나누세요" => {
            "There is no target pane to {verb} to. Split the layout into two or more panes"
        }
        "{verb}할 항목을 먼저 선택하세요" => "Select items to {verb} first",
        "같은 폴더로는 {verb}할 수 없습니다" => "Cannot {verb} into the same folder",
        "대기열에 추가했습니다 (대기 {n}건)" => "Queued ({n} waiting)",
        "{n}개 항목" => "{n} items",
        "{verb} 취소됨: {label}" => "{Verb} cancelled: {label}",
        "{verb} 완료: {label} · {files}개 {verb}, 이미 있어서 {skipped}개 건너뜀" => {
            "{Verb} done: {label} · {files} files, {skipped} skipped (already exist)"
        }
        "{verb} 완료: {label} · {files}개 파일" => "{Verb} done: {label} · {files} files",
        "{verb} 실패: {label} · {err}" => "{Verb} failed: {label} · {err}",
        "비밀번호를 저장하지 못했습니다: {err}" => "Could not save the password: {err}",
        "홈" => "Home",
        "폴더를 우클릭해 추가하세요" => "Right-click a folder to add it",
        "새 연결… (FTP·SFTP)" => "New connection… (FTP·SFTP)",
        "즐겨찾기" => "Favorites",
        "네트워크" => "Network",
        "이름" => "Name",
        "수정한 날짜" => "Date modified",
        "유형" => "Type",
        "크기" => "Size",
        "불러오는 중…" => "Loading…",
        "비어 있음" => "Empty",
        "일치하는 항목 없음" => "No matches",
        "대기: {verb} · {label}" => "Queued: {verb} · {label}",
        "모두 취소" => "Cancel all",
        "실행 취소" => "Undo",
        "기기" => "Devices",
        "빠른 보기" => "Quick Look",
        "원격 항목은 빠른 보기를 지원하지 않습니다" => "Quick Look is not available for remote items",
        "폴더" => "Folder",
        "미리 볼 수 없는 형식 · {size}" => "No preview available · {size}",
        "열 수 없습니다: {err}" => "Cannot open: {err}",
        "Space·Esc 로 닫기 · ↑↓ 다른 항목" => "Space/Esc to close · ↑↓ other item",
        "전송이 끝난 뒤에 되돌릴 수 있습니다" => "You can undo after the transfer finishes",
        "새 파일" => "New file",
        "새 파일.txt" => "New file.txt",
        "새 파일 만들기" => "Create new file",
        "새 파일: {name}" => "New file: {name}",
        "새 파일 만들기 실패: {err}" => "Could not create the file: {err}",
        "이미 '{name}' 이(가) 있습니다" => "'{name}' already exists",
        "이미 '{name}' 이(가) 있어 바꾸지 않았습니다" => "'{name}' already exists, nothing was renamed",
        "{n}개 항목의 이름을 바꿨습니다" => "Renamed {n} items",
        "{n}개 항목 이름 바꾸기" => "Rename {n} items",
        "예: {name} … (번호는 선택한 순서, 확장자는 그대로)" => "e.g. {name} … (numbered in selection order, extensions kept)",
        "속성" => "Properties",
        "{name} 속성" => "{name} properties",
        "종류" => "Type",
        "위치" => "Location",
        "내용" => "Contents",
        "계산 중…" => "Calculating…",
        "만든 날짜" => "Created",
        "읽기 전용" => "Read-only",
        "숨김" => "Hidden",
        "예" => "Yes",
        "아니요" => "No",
        "{size} ({bytes}바이트)" => "{size} ({bytes} bytes)",
        "파일 {files}개, 폴더 {dirs}개" => "{files} files, {dirs} folders",
        "Enter · Esc 로 닫기" => "Enter · Esc to close",
        "복제" => "Duplicate",
        "복제하는 중…" => "Duplicating…",
        "복제할 항목을 먼저 선택하세요" => "Select items to duplicate first",
        "{n}개 항목을 복제했습니다" => "Duplicated {n} items",
        "복제하지 못했습니다: {err}" => "Could not duplicate: {err}",
        "최근 위치" => "Recent locations",
        "확대" => "Zoom in",
        "축소" => "Zoom out",
        "확대 되돌리기" => "Reset zoom",
        "되돌릴 작업이 없습니다" => "Nothing to undo",
        "다시 할 작업이 없습니다" => "Nothing to redo",
        "다시 하는 중: {what}" => "Redoing: {what}",
        "다시 함: {what}" => "Redone: {what}",
        "다시 실행" => "Redo",
        "선택 반전" => "Invert selection",
        "선택 해제" => "Clear selection",
        "되돌리는 중: {what}" => "Undoing: {what}",
        "되돌림: {what}" => "Undone: {what}",
        "되돌리지 못했습니다: {err}" => "Could not undo: {err}",
        "전송 작업 보기/숨기기" => "Show Transfers",
        "현재 폴더를 반대편에도 열기" => "Open Current Folder in Other Pane",
        "패널 맞바꾸기" => "Swap Panes",
        "새 탭" => "New Tab",
        "탭 닫기" => "Close Tab",
        "닫은 탭 다시 열기" => "Reopen Closed Tab",
        "상위 폴더" => "Enclosing Folder",
        "앞으로" => "Forward",
        "새로 고침" => "Refresh",
        "경로 입력" => "Edit Path",
        "숨김 파일 켜기/끄기" => "Toggle Hidden Files",
        "사이드바 접기/펼치기" => "Toggle Sidebar",
        "명령 팔레트" => "Command Palette",
        "단축키 도움말" => "Keyboard Shortcuts",
        "단축키" => "Keyboard Shortcuts",
        "명령 검색…" => "Search commands…",
        "일치하는 명령이 없습니다" => "No matching commands",
        "폴더를 자기 자신 안으로는 옮길 수 없습니다" => "A folder cannot be moved into itself",
        "새 탭에서 열기" => "Open in New Tab",
        "반대편 패널에서 열기" => "Open in Other Pane",
        "현재 폴더 경로 복사" => "Copy Folder Path",
        "휴지통으로 이동" => {
            if cfg!(target_os = "macos") { "Move to Trash" } else { "Move to Recycle Bin" }
        }
        "목록에서 제거…" => "Remove from List…",
        "저장된 연결을 제거할까요?" => "Remove this saved connection?",
        "목록과 이 컴퓨터의 보안 저장소에 저장한 비밀번호가 지워집니다." => {
            "It is removed from the list, and any password saved in this computer's secure storage is deleted."
        }
        "제거" => "Remove",
        "탭 복제" => "Duplicate Tab",
        "반대편 패널로 보내기" => "Send to Other Pane",
        "다른 탭 닫기" => "Close Other Tabs",
        "오른쪽 탭 닫기" => "Close Tabs to the Right",
        "반대편 패널이 없습니다. 레이아웃을 둘 이상으로 나누세요" => "No other pane. Split the layout into two or more",
        "마지막 탭은 보낼 수 없습니다" => "The last tab cannot be sent",
        "경로를 복사했습니다: {text}" => "Path copied: {text}",
        "복사해 두기" => "Copy (for Paste)",
        "잘라 두기" => "Cut (for Paste)",
        "붙여넣기" => "Paste",
        "복사해 둠: {label} · 붙여넣기 {key}" => "Copied: {label} · paste with {key}",
        "잘라 둠: {label} · 붙여넣기 {key}" => "Cut: {label} · paste with {key}",
        "붙여넣을 항목이 없습니다. 먼저 복사하거나 잘라 두세요" => "Nothing to paste. Copy or cut items first",
        "다시 열 탭이 없습니다" => "No closed tab to reopen",
        "이름 필터" => "Filter by name",
        "{shown}/{total}개" => "{shown}/{total}",
        "{shown}/{total}개 항목" => "{shown}/{total} items",
        "{n}개 선택" => "{n} selected",
        "{n}개 선택 ({size})" => "{n} selected ({size})",
        "여유 {size}" => "{size} free",
        "이름으로 거르기" => "Filter by Name",
        "숨김 파일 보기" => "Show Hidden Files",
        "숨김 파일 숨기기" => "Hide Hidden Files",
        "복사 대상" => "Copy target",
        "서버 연결" => "Connect to server",
        "키 파일(비공개 키 경로)을 적으면 키로 로그인하며, 비밀번호 칸은 키의 암호입니다(없으면 비워 두세요)." => {
            "Enter a key file (private key path) to sign in with a key; the password field is then the key's passphrase (leave it empty if none)."
        }
        "비밀번호를 이 컴퓨터의 보안 저장소에 저장 ({key}+S)" => "Save the password in this computer's secure store ({key}+S)",
        "취소" => "Cancel",
        "연결 중…" => "Connecting…",
        "연결" => "Connect",
        "오류" => "Error",
        "불러오는 중" => "Loading",
        "{size} · 파일 {files}개 끝" => "{size} · {files} files done",
        " · 취소하는 중…" => " · Cancelling…",
        " · Esc 로 취소" => " · Esc to cancel",
        " · 대기 {n}건" => " · {n} waiting",
        "{verb} 중: {label} · {amount}{waiting}{cancelling}" => "{Verb}: {label} · {amount}{waiting}{cancelling}",
        "새 버전 {v} · 업데이트" => "New version {v} · Update",
        "{v} 내려받는 중…" => "Downloading {v}…",
        "영구적으로 삭제합니다. 되돌릴 수 없습니다." => "Deletes permanently. This cannot be undone.",
        "휴지통으로 보냅니다. 되돌릴 수 있습니다." => {
            if cfg!(target_os = "macos") {
                "Moves to the Trash. You can restore it from there."
            } else {
                "Moves to the Recycle Bin. You can restore it from there."
            }
        }
        "삭제할까요?" => "Delete this?",
        "⇧ 영구 삭제" => "⇧ Delete permanently",
        "Shift 영구 삭제" => "Shift Delete permanently",
        "영구 삭제" => "Delete permanently",
        "휴지통으로" => {
            if cfg!(target_os = "macos") { "Move to Trash" } else { "Move to Recycle Bin" }
        }
        " 외 {n}개" => " and {n} more",
        "같은 이름이 {n}개 있습니다" => "{n} items with the same name already exist",
        "덮어쓰면 대상의 같은 이름 파일이 새 파일로 바뀝니다. 건너뛰면 그 항목만 그대로 둡니다." => {
            "Overwriting replaces the files with the same name in the destination. Skipping leaves only those items untouched."
        }
        "건너뛰기" => "Skip",
        "덮어쓰기" => "Overwrite",
        "위로 이동" => "Move up",
        "아래로 이동" => "Move down",
        "즐겨찾기에서 제거" => "Remove from favorites",
        "즐겨찾기에 추가" => "Add to favorites",
        "열기" => "Open",
        "복사" => "Copy",
        "이동" => "Move",
        "이름 바꾸기" => "Rename",
        "삭제" => "Delete",
        "모두 선택" => "Select all",
        "뒤로" => "Back",
        "탐색기 메뉴를 불러오는 중…" => "Loading the shell menu…",
        "새 폴더 만들기" => "Create new folder",
        "'{name}' 이름 바꾸기" => "Rename '{name}'",
        "Enter 확인 · Esc 취소" => "Enter to confirm · Esc to cancel",
        "파일 폴더" => "File folder",
        "{ext} 파일" => "{ext} file",
        "파일" => "File",
        "경로 복사" => "Copy path",
        "경로를 복사했습니다" => "Path copied",
        // 설정 화면(전체 페이지)
        "일반" => "General",
        "모양" => "Appearance",
        "파일 목록" => "File list",
        "서버 목록" => "Servers",
        "정보" => "About",
        "언어와 업데이트." => "Language and updates.",
        "목록 크기와 레이아웃." => "List size and layout.",
        "목록에 보이는 항목." => "What the list shows.",
        "FTP·SFTP 서버와 비밀번호." => "FTP/SFTP servers and passwords.",
        "명령과 단축키. 명령 팔레트(Ctrl+Shift+P)에서도 찾을 수 있습니다." => "Commands and shortcuts. Also available from the command palette (Ctrl+Shift+P).",
        "버전과 업데이트." => "Version and updates.",
        "화면 언어" => "Display language",
        "바꾸면 바로 적용됩니다." => "Applied as soon as you change it.",
        "업데이트" => "Updates",
        "목록" => "List",
        "목록 확대" => "List zoom",
        "Ctrl+휠, Ctrl+ +/-/0 과 같은 값입니다 (80%–180%)." => "Same value as Ctrl+wheel and Ctrl +/-/0 (80%–180%).",
        "레이아웃" => "Layout",
        "패널 배치를 바꿉니다. 열어 둔 탭은 최대한 유지됩니다." => "Changes the pane arrangement. Open tabs are kept where possible.",
        "사이드바 접기" => "Collapse sidebar",
        "표시" => "Display",
        "숨김 파일 표시" => "Show hidden files",
        "이름이 . 으로 시작하는 항목입니다." => "Items whose names start with a dot.",
        "숨김·시스템 속성이 있는 항목입니다." => "Items with the hidden or system attribute.",
        "열" => "Columns",
        "열 표시" => "Visible columns",
        "열 머리를 우클릭해 패널마다 따로 고릅니다." => "Right-click a column header to choose per pane.",
        "패널별" => "Per pane",
        "열 너비" => "Column widths",
        "열 머리 경계를 끌어 바꾼 너비입니다." => "Widths set by dragging the header edges.",
        "기본값으로" => "Reset",
        "기본값" => "Default",
        "저장된 연결" => "Saved connections",
        "저장된 연결이 없습니다" => "No saved connections",
        "서버에 접속하면 여기에 남습니다." => "Servers you connect to appear here.",
        "제거…" => "Remove…",
        "보안" => "Security",
        "비밀번호 보관" => "Password storage",
        "접속 창에서 “보안 저장소에 저장”을 켜면 운영체제의 보안 저장소에 넣습니다." => "Turn on “save to secure storage” in the connect window to keep it in the OS secure storage.",
        "명령" => "Commands",
        "버전" => "Version",
        "검색 결과" => "Search results",
        "일치하는 설정이 없습니다" => "No matching settings",
        "설정 검색" => "Search settings",
        "변경은 바로 적용되고 설정 폴더에 저장됩니다." => "Changes apply immediately and are saved in the settings folder.",
        // 설정 화면
        "설정" => "Settings",
        "언어" => "Language",
        "시스템 설정 따름" => "Follow system",
        "시작할 때 새 버전 확인" => "Check for updates at startup",
        "우클릭 메뉴" => "Context menu",
        "탐색기 항목 지난번 목록 먼저 보이기" => "Show last Explorer items first",
        "탐색기 항목을 읽는 동안 지난번에 읽은 같은 종류의 항목을 먼저 보여 줍니다." => "While Explorer items load, shows the ones read last time for the same kind of item.",
        "탐색기 항목 확인 중…" => "Checking Explorer items…",
        "읽지 못했습니다. 다시 우클릭해 보세요." => "Could not read them. Right click again.",
        "탐색기 메뉴 안전 모드" => "Explorer menu safe mode",
        "우클릭에 탐색기 항목 포함" => "Include Explorer items in the right-click menu",
        "탐색기(셸) 확장이 만든 항목을 우클릭 메뉴에 이어 붙입니다. 읽기가 너무 오래 걸리면 자동으로 꺼집니다." => "Adds the items made by Explorer (shell) extensions to the right-click menu. Turned off automatically if reading takes too long.",
        "탐색기 항목이 꺼져 있습니다. 설정에서 켤 수 있습니다" => "Explorer items are off. You can turn them on in Settings",
        "우클릭할 때만 탐색기 항목을 읽습니다. 미리 띄운 호스트·미리 읽기를 끕니다. 메뉴가 멈춘 적이 있으면 자동으로 며칠 켜집니다." => "Reads Explorer items only when you right click. Turns off the spare host and prefetching. Switches on by itself for a few days after a menu hangs.",
        "탐색기 메뉴 미리 읽기" => "Preload Explorer menus",
        "마우스를 올린 항목의 탐색기 메뉴를 미리 읽어 두어 우클릭이 빨라집니다." => "Reads the Explorer menu of the item under the pointer ahead of time so right click opens faster.",
        "폴더 변경을 자동으로 반영" => "Update the list automatically",
        "다른 프로그램에서 파일이 바뀌면 새로 고침 없이 목록을 갱신합니다." => "Refreshes the list when files change elsewhere, without pressing refresh.",
        "메뉴를 앱 창 밖까지 표시" => "Show menus outside the app window",
        "끄면 메뉴가 앱 창 안에서만 그려집니다." => "When off, menus are drawn only inside the app window.",
        "닫기" => "Close",
        "지금 업데이트 확인" => "Check for updates now",
        "지금 업데이트" => "Update now",
        "확인하는 중…" => "Checking…",
        "최신 버전입니다 ({v})" => "You are up to date ({v})",
        "새 버전 {v} 이(가) 있습니다" => "Version {v} is available",
        "확인 실패: {err}" => "Check failed: {err}",
        _ => ko,
    }
}

/// 전환 가능한 동사. 문장 속에서 쓰이므로 영어는 소문자다.
pub fn verb(op: &str) -> &'static str {
    let ko = current() == Lang::Ko;
    match (op, ko) {
        ("copy", true) => "복사",
        ("move", true) => "이동",
        ("delete", true) => "삭제",
        ("copy", false) => "copy",
        ("move", false) => "move",
        _ => "delete",
    }
}

/// 진행 중일 때의 동사(영어는 -ing).
pub fn verb_ing(op: &str) -> &'static str {
    if current() == Lang::Ko {
        return verb(op);
    }
    match op {
        "copy" => "copying",
        "move" => "moving",
        _ => "deleting",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales() {
        assert_eq!(lang_of_locale("ko-KR"), Lang::Ko);
        assert_eq!(lang_of_locale("ko_KR.UTF-8"), Lang::Ko);
        assert_eq!(lang_of_locale("en-US"), Lang::En);
        assert_eq!(lang_of_locale(""), Lang::En);
        assert_eq!(resolve("ko", "en-US"), Lang::Ko);
        assert_eq!(resolve("en", "ko-KR"), Lang::En);
        assert_eq!(resolve("system", "ko-KR"), Lang::Ko);
    }

    #[test]
    fn table_and_fallback() {
        assert_eq!(tr_in(Lang::Ko, "취소"), "취소");
        assert_eq!(tr_in(Lang::En, "취소"), "Cancel");
        assert_eq!(tr_in(Lang::En, "표에 없는 문구"), "표에 없는 문구");
    }
}
