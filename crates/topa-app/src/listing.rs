//! 파일 목록의 정렬 기준과 열에 보여 줄 글자.

use std::time::SystemTime;

use topa_core::{Entry, EntryKind};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Kind,
    Size,
}

/// 폴더가 먼저 오고, 같은 종류끼리는 `key` 로 정렬한다. 값이 같으면 이름순.
pub fn sort_entries(list: &mut [Entry], key: SortKey, ascending: bool) {
    list.sort_by_cached_key(|e| {
        let folder_first = e.kind != EntryKind::Dir;
        let name = e.name.to_lowercase();
        // 정렬 키는 (폴더 여부, 기준 값, 이름) 이고, 내림차순은 기준 값만 뒤집는다.
        let flip = |v: u64| if ascending { v } else { u64::MAX - v };
        let primary: (u64, String) = match key {
            SortKey::Name => (0, if ascending { name.clone() } else { invert(&name) }),
            SortKey::Modified => (flip(secs(e.modified)), String::new()),
            SortKey::Size => (flip(e.size), String::new()),
            SortKey::Kind => {
                let label = type_label(e);
                (0, if ascending { label } else { invert(&label) })
            }
        };
        (folder_first, primary, name)
    });
}

/// 문자열의 순서를 뒤집는 키(바이트를 반전). 내림차순 이름·유형 정렬에 쓴다.
fn invert(s: &str) -> String {
    s.chars().map(|c| char::from_u32(0x10FFFF - c as u32).unwrap_or(c)).collect()
}

fn secs(t: Option<SystemTime>) -> u64 {
    t.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

/// "유형" 열에 보여 줄 글자.
pub fn type_label(e: &Entry) -> String {
    if e.kind == EntryKind::Dir {
        return crate::i18n::tr("파일 폴더").into();
    }
    match e.name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => crate::trf!("{ext} 파일", ext = ext.to_uppercase()),
        _ => crate::i18n::tr("파일").into(),
    }
}

/// "수정한 날짜" 열에 보여 줄 글자. 모르면 "—".
pub fn format_modified(t: Option<SystemTime>) -> String {
    match t {
        Some(t) => chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string(),
        None => "—".into(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn file(name: &str, size: u64, mtime: u64) -> Entry {
        Entry {
            name: name.into(),
            kind: EntryKind::File,
            size,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(mtime)),
            hidden: false,
        }
    }

    fn dir(name: &str, mtime: u64) -> Entry {
        Entry { kind: EntryKind::Dir, ..file(name, 0, mtime) }
    }

    fn names(list: &[Entry]) -> Vec<&str> {
        list.iter().map(|e| e.name.as_str()).collect()
    }

    fn sample() -> Vec<Entry> {
        vec![file("b.txt", 30, 200), dir("Zeta", 100), file("a.rs", 10, 300), dir("alpha", 400), file("c", 20, 100)]
    }

    #[test]
    fn name_sort_keeps_folders_first_in_both_directions() {
        let mut l = sample();
        sort_entries(&mut l, SortKey::Name, true);
        assert_eq!(names(&l), ["alpha", "Zeta", "a.rs", "b.txt", "c"]);
        sort_entries(&mut l, SortKey::Name, false);
        assert_eq!(names(&l), ["Zeta", "alpha", "c", "b.txt", "a.rs"]);
    }

    #[test]
    fn size_and_modified_sorts() {
        let mut l = sample();
        sort_entries(&mut l, SortKey::Size, true);
        assert_eq!(names(&l), ["alpha", "Zeta", "a.rs", "c", "b.txt"]);
        sort_entries(&mut l, SortKey::Size, false);
        assert_eq!(names(&l), ["alpha", "Zeta", "b.txt", "c", "a.rs"]);
        sort_entries(&mut l, SortKey::Modified, true);
        assert_eq!(names(&l), ["Zeta", "alpha", "c", "b.txt", "a.rs"]);
        sort_entries(&mut l, SortKey::Modified, false);
        assert_eq!(names(&l), ["alpha", "Zeta", "a.rs", "b.txt", "c"]);
    }

    #[test]
    fn kind_sort_groups_by_label_then_name() {
        let mut l = vec![file("x.txt", 1, 1), file("y.rs", 1, 1), file("w.rs", 1, 1), file("noext", 1, 1)];
        sort_entries(&mut l, SortKey::Kind, true);
        assert_eq!(names(&l), ["w.rs", "y.rs", "x.txt", "noext"]);
    }

    #[test]
    fn type_labels() {
        assert_eq!(type_label(&dir("d", 0)), "파일 폴더");
        assert_eq!(type_label(&file("a.tar.gz", 0, 0)), "GZ 파일");
        assert_eq!(type_label(&file(".gitignore", 0, 0)), "파일");
        assert_eq!(type_label(&file("README", 0, 0)), "파일");
        assert_eq!(type_label(&file("end.", 0, 0)), "파일");
    }

    #[test]
    fn modified_text_has_a_fixed_shape() {
        let text = format_modified(Some(SystemTime::UNIX_EPOCH + Duration::from_secs(86_400 * 400)));
        let b = text.as_bytes();
        assert_eq!(text.len(), 16, "{text}");
        assert!(b[4] == b'-' && b[7] == b'-' && b[10] == b' ' && b[13] == b':', "{text}");
        assert_eq!(format_modified(None), "—");
    }
}
