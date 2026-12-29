//! 탐색기(셸) 메뉴의 종류별 "지난번 항목" 저장본과 최근 우클릭한 종류.
//!
//! 셸 확장이 항목을 채우는 데는 수백 ms 에서 수 초(드물게 10초 이상)가 걸린다. 그래서 같은 종류
//! (폴더 빈 곳, 폴더, 파일 확장자)를 지난번에 읽은 최상위 항목을 저장해 두었다가, 우클릭하면 먼저 그것을
//! 보이고 진짜 항목이 오면 바꾼다. 최근 우클릭한 종류는 새 호스트가 그 종류의 확장을 미리 올리는 데 쓴다.
//!
//! 파일: `shell-menus.txt`(종류마다 `K<탭>종류` 줄 뒤에 항목 줄), `shell-kinds.txt`(최신순, 멈춘 종류는 `<탭>stuck`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::shell_menu::{ShellItem, clean_label};

const MENUS_FILE: &str = "shell-menus.txt";
const KINDS_FILE: &str = "shell-kinds.txt";
/// 저장해 두는 종류 수(최근 사용 순).
const MAX_KINDS: usize = 40;
/// 한 종류에서 저장하는 최상위 줄 수.
const MAX_ROWS: usize = 60;
/// 최근 우클릭한 종류를 기억하는 개수.
const RECENT_KINDS: usize = 8;

pub const BACKGROUND_KIND: &str = r"Directory\Background";
pub const FOLDER_KIND: &str = "Directory";
pub const BARE_KIND: &str = "*";

/// 파일을 읽고 쓰는 동안 서로 겹치지 않게 한다.
static LOCK: Mutex<()> = Mutex::new(());

/// 우클릭한 대상의 종류. 항목이 없으면 폴더 빈 곳, 여러 개면 첫 항목이 정한다.
pub fn kind_of(paths: &[PathBuf]) -> String {
    kind_of_with(paths, paths.first().map(|f| fs::metadata(f).is_ok_and(|m| m.is_dir())))
}

/// `kind_of` 인데 첫 항목이 폴더인지 이미 알고 있을 때(목록 정보): 디스크를 건드리지 않는다.
pub fn kind_of_with(paths: &[PathBuf], first_is_dir: Option<bool>) -> String {
    let Some(first) = paths.first() else { return BACKGROUND_KIND.into() };
    if first_is_dir == Some(true) {
        return FOLDER_KIND.into();
    }
    match first.extension().and_then(|e| e.to_str()) {
        Some(ext) if (1..=16).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+')) => {
            format!(".{}", ext.to_ascii_lowercase())
        }
        _ => BARE_KIND.into(),
    }
}

/// 파일을 읽어 둔 메모리 사본. 화면 스레드는 이것만 보고(디스크·긴 잠금을 기다리지 않는다), 파일 읽기·쓰기는 백그라운드에서 한다.
type Cached = Vec<(String, Vec<ShellItem>)>;
static MEMORY: Mutex<Option<Cached>> = Mutex::new(None);

/// 시작할 때 한 번: 저장본을 백그라운드에서 메모리로 올린다.
pub fn init_cache() {
    let _ = std::thread::Builder::new().name("shell-cache-load".into()).spawn(refresh_memory);
}

fn refresh_memory() {
    let Some(dir) = crate::settings::config_dir() else { return };
    let all = read_all(&dir);
    if let Ok(mut m) = MEMORY.lock() {
        *m = Some(all);
    }
}

/// 이 종류의 지난번 최상위 항목(하위 메뉴는 비어 있음). 없으면 `None`.
/// 메모리 사본만 보고, 잠금을 기다리지 않는다(아직 못 올렸거나 잠겨 있으면 `None`).
pub fn load_menu(kind: &str) -> Option<Vec<ShellItem>> {
    let guard = MEMORY.try_lock().ok()?;
    guard.as_ref()?.iter().find(|(k, _)| k == kind).map(|(_, items)| items.clone()).filter(|items| !items.is_empty())
}

/// 이 종류의 항목을 저장한다. 라벨에 `avoid`(선택한 파일 이름들)가 들어간 줄은 빼고, 하위 항목은 저장하지 않는다.
pub fn save_menu(kind: &str, items: &[ShellItem], avoid: &[String]) {
    if let Some(dir) = crate::settings::config_dir() {
        save_menu_to(&dir, kind, items, avoid);
        refresh_memory();
    }
}

/// 우클릭한 종류를 최근 목록 맨 앞에 올린다(멈춤 표시는 지운다).
pub fn record_kind(kind: &str) {
    if let Some(dir) = crate::settings::config_dir() {
        update_kinds(&dir, |list| {
            // 멈춘 표시는 읽기에 성공(`save_menu`)할 때만 풀린다.
            let stuck = list.iter().find(|(k, _)| k == kind).is_some_and(|(_, s)| *s);
            list.retain(|(k, _)| k != kind);
            list.insert(0, (kind.to_string(), stuck));
        });
    }
}

/// 이 종류를 읽다 멈췄다고 표시해, 다음 웜업 대상에서 뺀다.
pub fn mark_stuck(kind: &str) {
    if let Some(dir) = crate::settings::config_dir() {
        update_kinds(&dir, |list| {
            if let Some(e) = list.iter_mut().find(|(k, _)| k == kind) {
                e.1 = true;
            } else {
                list.insert(0, (kind.to_string(), true));
            }
        });
    }
}

/// 웜업할 종류(최근 우클릭한 것 중 멈추지 않은 것, 최신순). 호스트에 보내는 이름으로 돌려준다:
/// 확장자는 `txt`, 폴더는 `@folder`, 폴더 빈 곳은 `@bg`. 어디에도 안 맞는 파일(`*`)은 뺀다.
pub fn warm_kinds() -> Vec<String> {
    let Some(dir) = crate::settings::config_dir() else { return Vec::new() };
    read_kinds(&dir)
        .into_iter()
        .filter(|(_, stuck)| !stuck)
        .filter_map(|(k, _)| match k.as_str() {
            FOLDER_KIND => Some("@folder".to_string()),
            BACKGROUND_KIND => Some("@bg".to_string()),
            BARE_KIND => None,
            _ => k.strip_prefix('.').map(str::to_string),
        })
        .collect()
}

fn read_kinds(dir: &Path) -> Vec<(String, bool)> {
    let Ok(text) = fs::read_to_string(dir.join(KINDS_FILE)) else { return Vec::new() };
    text.lines()
        .filter_map(|l| {
            let mut it = l.split('\t');
            let kind = it.next().filter(|k| !k.is_empty())?;
            Some((kind.to_string(), it.next() == Some("stuck")))
        })
        .take(RECENT_KINDS * 2)
        .collect()
}

fn update_kinds(dir: &Path, change: impl FnOnce(&mut Vec<(String, bool)>)) {
    let Ok(_guard) = LOCK.lock() else { return };
    let mut list = read_kinds(dir);
    change(&mut list);
    list.truncate(RECENT_KINDS);
    let text: String = list.iter().map(|(k, s)| if *s { format!("{k}\tstuck\n") } else { format!("{k}\n") }).collect();
    write_atomic(dir, KINDS_FILE, &text);
}

fn write_atomic(dir: &Path, name: &str, text: &str) {
    let _ = fs::create_dir_all(dir);
    // 프로세스마다 다른 임시 이름을 써서, 앱과 미리 띄운 호스트가 동시에 써도 서로의 반쯤 쓴 파일을 게시하지 않게 한다.
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = dir.join(format!("{name}.{}.{}.tmp", std::process::id(), COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    if fs::write(&tmp, text).is_ok() {
        if fs::rename(&tmp, dir.join(name)).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

/// 파일 전체를 종류별 덩어리로 읽는다(최근 사용 순).
fn read_all(dir: &Path) -> Vec<(String, Vec<ShellItem>)> {
    let Ok(text) = fs::read_to_string(dir.join(MENUS_FILE)) else { return Vec::new() };
    let mut out: Vec<(String, Vec<ShellItem>)> = Vec::new();
    for line in text.lines() {
        let mut it = line.split('\t');
        match it.next() {
            Some("K") => out.push((it.next().unwrap_or_default().to_string(), Vec::new())),
            Some("S") => {
                if let Some((_, items)) = out.last_mut() {
                    items.push(ShellItem {
                        id: 0,
                        verb: String::new(),
                        label: String::new(),
                        disabled: false,
                        checked: false,
                        separator: true,
                        submenu: false,
                        children: Vec::new(),
                    });
                }
            }
            Some("M") => {
                let flags: u32 = it.next().and_then(|f| f.parse().ok()).unwrap_or(0);
                let verb = it.next().unwrap_or_default().to_string();
                let label = it.next().unwrap_or_default().to_string();
                if let Some((_, items)) = out.last_mut() {
                    items.push(ShellItem {
                        id: 0,
                        verb,
                        label,
                        disabled: flags & crate::shell_menu::FLAG_DISABLED != 0,
                        checked: flags & crate::shell_menu::FLAG_CHECKED != 0,
                        separator: false,
                        submenu: flags & crate::shell_menu::FLAG_SUBMENU != 0,
                        children: Vec::new(),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
fn load_menu_from(dir: &Path, kind: &str) -> Option<Vec<ShellItem>> {
    let _guard = LOCK.lock().ok()?;
    read_all(dir).into_iter().find(|(k, _)| k == kind).map(|(_, items)| items).filter(|items| !items.is_empty())
}

fn save_menu_to(dir: &Path, kind: &str, items: &[ShellItem], avoid: &[String]) {
    let avoid: Vec<String> = avoid.iter().map(|a| a.to_lowercase()).filter(|a| a.len() >= 2).collect();
    let mut rows: Vec<&ShellItem> = items
        .iter()
        .filter(|i| i.separator || {
            let l = i.label.to_lowercase();
            !avoid.iter().any(|a| l.contains(a))
        })
        .collect();
    rows.truncate(MAX_ROWS);
    // 앞뒤·연속 구분선을 정리한다.
    let mut tidy: Vec<&ShellItem> = Vec::new();
    for r in rows {
        if r.separator && tidy.last().is_none_or(|p| p.separator) {
            continue;
        }
        tidy.push(r);
    }
    while tidy.last().is_some_and(|r| r.separator) {
        tidy.pop();
    }
    if tidy.is_empty() {
        return;
    }
    let Ok(_guard) = LOCK.lock() else { return };
    let mut all = read_all(dir);
    all.retain(|(k, _)| k != kind);
    let mut text = String::new();
    let mut emit = |k: &str, items: &[&ShellItem]| {
        text.push_str(&format!("K\t{}\n", clean_label(k)));
        for i in items {
            if i.separator {
                text.push_str("S\n");
            } else {
                let mut flags = 0;
                if i.disabled {
                    flags |= crate::shell_menu::FLAG_DISABLED;
                }
                if i.checked {
                    flags |= crate::shell_menu::FLAG_CHECKED;
                }
                if i.submenu {
                    flags |= crate::shell_menu::FLAG_SUBMENU;
                }
                text.push_str(&format!("M\t{flags}\t{}\t{}\n", clean_label(&i.verb), clean_label(&i.label)));
            }
        }
    };
    emit(kind, &tidy);
    for (k, items) in all.iter().take(MAX_KINDS - 1) {
        let refs: Vec<&ShellItem> = items.iter().collect();
        emit(k, &refs);
    }
    write_atomic(dir, MENUS_FILE, &text);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(label: &str) -> ShellItem {
        ShellItem {
            id: 7,
            verb: "v".into(),
            label: label.into(),
            disabled: false,
            checked: false,
            separator: false,
            submenu: false,
            children: Vec::new(),
        }
    }

    fn item(label: &str, submenu: bool) -> ShellItem {
        ShellItem { submenu, children: if submenu { vec![leaf("child")] } else { Vec::new() }, ..leaf(label) }
    }

    fn sep() -> ShellItem {
        ShellItem { separator: true, ..item("", false) }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("topa-cache-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn kinds_of_targets() {
        assert_eq!(kind_of(&[]), BACKGROUND_KIND);
        assert_eq!(kind_of(&[std::env::temp_dir()]), FOLDER_KIND);
        assert_eq!(kind_of(&[PathBuf::from("/x/Readme.MD")]), ".md");
        assert_eq!(kind_of(&[PathBuf::from("/x/Makefile")]), BARE_KIND);
        assert_eq!(kind_of(&[PathBuf::from("/x/a.not an ext")]), BARE_KIND);
    }

    #[test]
    fn saves_top_level_only_and_round_trips() {
        let d = tmp("rt");
        let items = vec![item("7-Zip", true), sep(), item("Share", false)];
        save_menu_to(&d, ".txt", &items, &[]);
        let got = load_menu_from(&d, ".txt").unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].label, "7-Zip");
        assert!(got[0].submenu && got[0].children.is_empty() && got[0].id == 0);
        assert!(got[1].separator);
        assert!(load_menu_from(&d, ".png").is_none());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn drops_rows_naming_the_selected_files_and_tidies_separators() {
        let d = tmp("avoid");
        let items = vec![sep(), item("Extract to \"report\\\"", false), sep(), item("Share", false), sep()];
        save_menu_to(&d, ".zip", &items, &["report".into()]);
        let got = load_menu_from(&d, ".zip").unwrap();
        assert_eq!(got.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["Share"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn keeps_most_recent_kinds_only() {
        let d = tmp("cap");
        for n in 0..(MAX_KINDS + 5) {
            save_menu_to(&d, &format!(".k{n}"), &[item("A", false)], &[]);
        }
        assert!(load_menu_from(&d, ".k0").is_none());
        assert!(load_menu_from(&d, &format!(".k{}", MAX_KINDS + 4)).is_some());
        assert!(read_all(&d).len() <= MAX_KINDS);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn recent_kinds_are_newest_first_and_stuck_ones_are_marked() {
        let d = tmp("kinds");
        update_kinds(&d, |l| l.insert(0, (".a".into(), false)));
        update_kinds(&d, |l| l.insert(0, (".b".into(), false)));
        update_kinds(&d, |l| {
            if let Some(e) = l.iter_mut().find(|(k, _)| k == ".a") {
                e.1 = true;
            }
        });
        let list = read_kinds(&d);
        assert_eq!(list, vec![(".b".to_string(), false), (".a".to_string(), true)]);
        let _ = fs::remove_dir_all(&d);
    }
}
