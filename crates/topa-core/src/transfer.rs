//! 위치 사이의 복사. 로컬·FTP·SFTP 를 가리지 않고 `Vfs` 의 읽기·쓰기 스트림만으로 동작한다.
//!
//! 정책: 대상에 같은 이름이 있으면 기본은 건너뛴다(폴더는 안으로 들어가 합친다).
//! `Progress::overwrite` 를 켜면 같은 이름의 파일을 지우고 새로 쓴다.
//! 복사 도중 실패하거나 취소되면 쓰던 파일은 지운다.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::vfs::{EntryKind, Location, VfsError, VfsRegistry};

const CHUNK: usize = 64 * 1024;

/// 진행 상황. 복사하는 스레드가 갱신하고 화면이 읽는다.
#[derive(Default)]
pub struct Progress {
    pub bytes: AtomicU64,
    pub files: AtomicU64,
    pub skipped: AtomicU64,
    pub cancel: AtomicBool,
    /// 켜면 대상에 이미 있는 파일을 덮어쓴다. 복사를 시작하기 전에 정한다.
    pub overwrite: AtomicBool,
    /// 지금 복사 중인 파일 이름.
    pub current: Mutex<String>,
}

impl Progress {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// `src`(파일 또는 폴더)를 `dst_dir` 아래에 같은 이름으로 복사한다.
pub fn copy_into(
    registry: &VfsRegistry,
    src: &Location,
    kind: EntryKind,
    dst_dir: &Location,
    progress: &Progress,
) -> Result<(), VfsError> {
    let name = src.display_name();
    let dst_vfs = registry.get(dst_dir).ok_or_else(|| VfsError::new("지원하지 않는 위치입니다"))?;
    let existing: HashSet<String> =
        dst_vfs.list(dst_dir)?.into_iter().map(|e| e.name).collect();
    copy_item(registry, src, kind, &dst_dir.join(&name), existing.contains(&name), progress)
}

/// `src` 를 `dst`(전체 경로)라는 이름으로 복사한다. 같은 폴더 안 복제처럼 이름을 바꿔 복사할 때 쓴다.
pub fn copy_as(
    registry: &VfsRegistry,
    src: &Location,
    kind: EntryKind,
    dst: &Location,
    progress: &Progress,
) -> Result<(), VfsError> {
    let parent = dst.parent().ok_or_else(|| VfsError::new("위치를 찾을 수 없습니다"))?;
    let vfs = registry.get(&parent).ok_or_else(|| VfsError::new("지원하지 않는 위치입니다"))?;
    let name = dst.display_name();
    let exists = vfs.list(&parent)?.iter().any(|e| e.name == name);
    copy_item(registry, src, kind, dst, exists, progress)
}

/// 폴더 안에서 `name` 을 복제할 때의 새 이름: `이름 - 복사본.확장자`, 있으면 `이름 - 복사본 (2).확장자` …
pub fn duplicate_name(name: &str, kind: EntryKind, taken: &HashSet<String>) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 && kind == EntryKind::File => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    };
    let first = format!("{stem} - 복사본{ext}");
    if !taken.contains(&first) {
        return first;
    }
    (2..).map(|n| format!("{stem} - 복사본 ({n}){ext}")).find(|c| !taken.contains(c)).expect("끝없는 후보")
}

fn copy_item(
    registry: &VfsRegistry,
    src: &Location,
    kind: EntryKind,
    dst: &Location,
    dst_exists: bool,
    progress: &Progress,
) -> Result<(), VfsError> {
    if progress.cancelled() {
        return Err(VfsError::new("취소되었습니다"));
    }
    let src_vfs = registry.get(src).ok_or_else(|| VfsError::new("지원하지 않는 위치입니다"))?;
    let dst_vfs = registry.get(dst).ok_or_else(|| VfsError::new("지원하지 않는 위치입니다"))?;
    match kind {
        EntryKind::File => {
            if dst_exists {
                if progress.overwrite.load(Ordering::Relaxed) {
                    dst_vfs.remove_file(dst)?;
                } else {
                    progress.skipped.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
            }
            *progress.current.lock().expect("진행 이름 잠금") = src.display_name();
            let mut reader = src_vfs.open_read(src)?;
            let mut writer = dst_vfs.create_write(dst)?;
            let result = pump(&mut *reader, &mut *writer, progress);
            match result {
                Ok(()) => writer.finish()?,
                Err(err) => {
                    drop(writer);
                    // 쓰다 만 파일은 남기지 않는다. 지우지 못해도 원래 오류를 우선한다.
                    let _ = dst_vfs.remove_file(dst);
                    return Err(err);
                }
            }
            progress.files.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        EntryKind::Dir => {
            let existing: HashSet<String> = if dst_exists {
                dst_vfs.list(dst)?.into_iter().map(|e| e.name).collect()
            } else {
                dst_vfs.make_dir(dst)?;
                HashSet::new()
            };
            for entry in src_vfs.list(src)? {
                let exists = existing.contains(&entry.name);
                copy_item(
                    registry,
                    &src.join(&entry.name),
                    entry.kind,
                    &dst.join(&entry.name),
                    exists,
                    progress,
                )?;
            }
            Ok(())
        }
    }
}

/// `src` 를 `dst_dir` 로 옮긴다: 복사한 뒤 원본을 지운다.
///
/// 건너뛴 항목이 하나라도 있으면 원본은 지우지 않고 오류로 알린다(데이터를 잃지 않기 위해).
pub fn move_into(
    registry: &VfsRegistry,
    src: &Location,
    kind: EntryKind,
    dst_dir: &Location,
    progress: &Progress,
) -> Result<(), VfsError> {
    let before = progress.skipped.load(Ordering::Relaxed);
    copy_into(registry, src, kind, dst_dir, progress)?;
    let skipped = progress.skipped.load(Ordering::Relaxed) - before;
    if skipped > 0 {
        return Err(VfsError::new(format!(
            "이미 있는 항목 {skipped}개를 건너뛰어 원본은 지우지 않았습니다"
        )));
    }
    delete_tree(registry, src, kind, progress)
}

/// 파일 또는 폴더(안쪽까지)를 지운다. 되돌릴 수 없다.
pub fn delete_tree(
    registry: &VfsRegistry,
    loc: &Location,
    kind: EntryKind,
    progress: &Progress,
) -> Result<(), VfsError> {
    if progress.cancelled() {
        return Err(VfsError::new("취소되었습니다"));
    }
    let vfs = registry.get(loc).ok_or_else(|| VfsError::new("지원하지 않는 위치입니다"))?;
    match kind {
        EntryKind::File => {
            *progress.current.lock().expect("진행 이름 잠금") = loc.display_name();
            vfs.remove_file(loc)?;
            progress.files.fetch_add(1, Ordering::Relaxed);
        }
        EntryKind::Dir => {
            for entry in vfs.list(loc)? {
                delete_tree(registry, &loc.join(&entry.name), entry.kind, progress)?;
            }
            vfs.remove_dir(loc)?;
        }
    }
    Ok(())
}

fn pump(
    reader: &mut dyn std::io::Read,
    writer: &mut dyn std::io::Write,
    progress: &Progress,
) -> Result<(), VfsError> {
    let mut buf = vec![0u8; CHUNK];
    loop {
        if progress.cancelled() {
            return Err(VfsError::new("취소되었습니다"));
        }
        let n = reader.read(&mut buf).map_err(|e| VfsError::new(format!("읽기 실패: {e}")))?;
        if n == 0 {
            return Ok(());
        }
        writer.write_all(&buf[..n]).map_err(|e| VfsError::new(format!("쓰기 실패: {e}")))?;
        progress.bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::{Cursor, Read, Write};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::vfs::{Entry, FileWriter, Vfs};

    /// 메모리 위의 가짜 저장소. 키는 `mem://` 뒤의 경로, 폴더는 `None`.
    #[derive(Default)]
    struct Mem {
        nodes: Mutex<BTreeMap<String, Option<Vec<u8>>>>,
    }

    impl Mem {
        fn put(&self, path: &str, data: Option<&[u8]>) {
            self.nodes.lock().unwrap().insert(path.into(), data.map(|d| d.to_vec()));
        }
        fn get(&self, path: &str) -> Option<Vec<u8>> {
            self.nodes.lock().unwrap().get(path).cloned().flatten()
        }
        fn has(&self, path: &str) -> bool {
            self.nodes.lock().unwrap().contains_key(path)
        }
    }

    struct MemWriter {
        fs: Arc<Mem>,
        path: String,
        data: Vec<u8>,
        fail_after: Option<usize>,
    }

    impl Write for MemWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.fail_after.is_some_and(|n| self.data.len() >= n) {
                return Err(std::io::Error::other("디스크가 가득 찼습니다"));
            }
            self.data.extend_from_slice(buf);
            // 쓰는 중간에도 파일이 보이게 해서 "쓰다 만 파일 삭제"를 시험한다.
            self.fs.put(&self.path, Some(&self.data));
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl FileWriter for MemWriter {
        fn finish(self: Box<Self>) -> Result<(), VfsError> {
            Ok(())
        }
    }

    struct MemVfs {
        fs: Arc<Mem>,
        fail_after: Option<usize>,
    }

    impl Vfs for MemVfs {
        fn scheme(&self) -> &str {
            "mem"
        }
        fn list(&self, loc: &Location) -> Result<Vec<Entry>, VfsError> {
            let dir = loc.remote_path().trim_end_matches('/').to_string();
            let prefix = format!("{dir}/");
            let nodes = self.fs.nodes.lock().unwrap();
            Ok(nodes
                .iter()
                .filter_map(|(p, d)| {
                    let name = p.strip_prefix(&prefix)?;
                    (!name.contains('/')).then(|| Entry {
                        name: name.into(),
                        kind: if d.is_some() { EntryKind::File } else { EntryKind::Dir },
                        size: d.as_ref().map_or(0, |d| d.len() as u64),
                        modified: None,
                        hidden: false,
                    })
                })
                .collect())
        }
        fn open_read(&self, loc: &Location) -> Result<Box<dyn Read + Send>, VfsError> {
            let data = self.fs.get(loc.remote_path()).ok_or_else(|| VfsError::new("없음"))?;
            Ok(Box::new(Cursor::new(data)))
        }
        fn create_write(&self, loc: &Location) -> Result<Box<dyn FileWriter>, VfsError> {
            self.fs.put(loc.remote_path(), Some(&[]));
            Ok(Box::new(MemWriter {
                fs: self.fs.clone(),
                path: loc.remote_path().into(),
                data: Vec::new(),
                fail_after: self.fail_after,
            }))
        }
        fn make_dir(&self, loc: &Location) -> Result<(), VfsError> {
            self.fs.put(loc.remote_path(), None);
            Ok(())
        }
        fn remove_file(&self, loc: &Location) -> Result<(), VfsError> {
            self.fs.nodes.lock().unwrap().remove(loc.remote_path());
            Ok(())
        }
        fn remove_dir(&self, loc: &Location) -> Result<(), VfsError> {
            self.fs.nodes.lock().unwrap().remove(loc.remote_path());
            Ok(())
        }
    }

    fn setup(fail_after: Option<usize>) -> (Arc<Mem>, Arc<Mem>, VfsRegistry) {
        let (a, b) = (Arc::new(Mem::default()), Arc::new(Mem::default()));
        // 같은 scheme 이면 하나만 등록되므로, 서로 다른 authority 를 한 구현이 나눠 쓴다.
        struct Two(Arc<Mem>, Arc<Mem>, Option<usize>);
        impl Two {
            fn pick(&self, loc: &Location) -> MemVfs {
                let fs = if loc.authority() == "a" { self.0.clone() } else { self.1.clone() };
                MemVfs { fs, fail_after: self.2 }
            }
        }
        impl Vfs for Two {
            fn scheme(&self) -> &str {
                "mem"
            }
            fn list(&self, l: &Location) -> Result<Vec<Entry>, VfsError> {
                self.pick(l).list(l)
            }
            fn open_read(&self, l: &Location) -> Result<Box<dyn Read + Send>, VfsError> {
                self.pick(l).open_read(l)
            }
            fn create_write(&self, l: &Location) -> Result<Box<dyn FileWriter>, VfsError> {
                self.pick(l).create_write(l)
            }
            fn make_dir(&self, l: &Location) -> Result<(), VfsError> {
                self.pick(l).make_dir(l)
            }
            fn remove_file(&self, l: &Location) -> Result<(), VfsError> {
                self.pick(l).remove_file(l)
            }
            fn remove_dir(&self, l: &Location) -> Result<(), VfsError> {
                self.pick(l).remove_dir(l)
            }
        }
        let mut reg = VfsRegistry::new();
        reg.register(Arc::new(Two(a.clone(), b.clone(), fail_after)));
        (a, b, reg)
    }

    fn loc(side: &str, path: &str) -> Location {
        Location::new(format!("mem://{side}{path}"))
    }

    #[test]
    fn copies_a_file_and_counts_bytes() {
        let (a, b, reg) = setup(None);
        let data = vec![7u8; 200_000];
        a.put("/src", None);
        a.put("/src/big.bin", Some(&data));
        b.put("/dst", None);
        let p = Progress::default();
        copy_into(&reg, &loc("a", "/src/big.bin"), EntryKind::File, &loc("b", "/dst"), &p).unwrap();
        assert_eq!(b.get("/dst/big.bin").unwrap(), data);
        assert_eq!(p.bytes.load(Ordering::Relaxed), 200_000);
        assert_eq!(p.files.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn copies_a_folder_tree_and_skips_existing_files() {
        let (a, b, reg) = setup(None);
        a.put("/t", None);
        a.put("/t/x.txt", Some(b"new"));
        a.put("/t/sub", None);
        a.put("/t/sub/y.txt", Some(b"y"));
        b.put("/d", None);
        b.put("/d/t", None);
        b.put("/d/t/x.txt", Some(b"old"));
        let p = Progress::default();
        copy_into(&reg, &loc("a", "/t"), EntryKind::Dir, &loc("b", "/d"), &p).unwrap();
        assert_eq!(b.get("/d/t/x.txt").unwrap(), b"old", "기존 파일은 덮어쓰지 않는다");
        assert_eq!(b.get("/d/t/sub/y.txt").unwrap(), b"y");
        assert_eq!(p.skipped.load(Ordering::Relaxed), 1);
        assert_eq!(p.files.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn overwrite_replaces_existing_files_and_moves_the_source() {
        let (a, b, reg) = setup(None);
        a.put("/t", None);
        a.put("/t/x.txt", Some(b"new"));
        b.put("/d", None);
        b.put("/d/t", None);
        b.put("/d/t/x.txt", Some(b"old"));
        let p = Progress::default();
        p.overwrite.store(true, Ordering::Relaxed);
        move_into(&reg, &loc("a", "/t"), EntryKind::Dir, &loc("b", "/d"), &p).unwrap();
        assert_eq!(b.get("/d/t/x.txt").unwrap(), b"new");
        assert_eq!(p.skipped.load(Ordering::Relaxed), 0);
        assert!(!a.has("/t"), "덮어쓴 뒤에는 원본을 지운다");
    }

    #[test]
    fn cancel_stops_and_leaves_no_partial_file() {
        let (a, b, reg) = setup(None);
        a.put("/f", Some(&vec![1u8; 500_000]));
        b.put("/d", None);
        let p = Progress::default();
        p.request_cancel();
        assert!(copy_into(&reg, &loc("a", "/f"), EntryKind::File, &loc("b", "/d"), &p).is_err());
        assert!(!b.has("/d/f"));
    }

    #[test]
    fn write_failure_removes_the_partial_file() {
        let (a, b, reg) = setup(Some(100_000));
        a.put("/f", Some(&vec![1u8; 500_000]));
        b.put("/d", None);
        let p = Progress::default();
        let err = copy_into(&reg, &loc("a", "/f"), EntryKind::File, &loc("b", "/d"), &p).unwrap_err();
        assert!(err.to_string().contains("쓰기 실패"), "{err}");
        assert!(!b.has("/d/f"));
    }

    #[test]
    fn move_copies_then_deletes_the_source_tree() {
        let (a, b, reg) = setup(None);
        a.put("/t", None);
        a.put("/t/x.txt", Some(b"x"));
        a.put("/t/sub", None);
        a.put("/t/sub/y.txt", Some(b"y"));
        b.put("/d", None);
        let p = Progress::default();
        move_into(&reg, &loc("a", "/t"), EntryKind::Dir, &loc("b", "/d"), &p).unwrap();
        assert_eq!(b.get("/d/t/sub/y.txt").unwrap(), b"y");
        assert!(!a.has("/t") && !a.has("/t/x.txt") && !a.has("/t/sub/y.txt"));
    }

    #[test]
    fn move_keeps_the_source_when_something_was_skipped() {
        let (a, b, reg) = setup(None);
        a.put("/f", Some(b"new"));
        b.put("/d", None);
        b.put("/d/f", Some(b"old"));
        let p = Progress::default();
        let err = move_into(&reg, &loc("a", "/f"), EntryKind::File, &loc("b", "/d"), &p).unwrap_err();
        assert!(err.to_string().contains("지우지 않았습니다"), "{err}");
        assert_eq!(a.get("/f").unwrap(), b"new");
    }

    #[test]
    fn delete_removes_files_and_folders() {
        let (a, _b, reg) = setup(None);
        a.put("/t", None);
        a.put("/t/x.txt", Some(b"x"));
        let p = Progress::default();
        delete_tree(&reg, &loc("a", "/t"), EntryKind::Dir, &p).unwrap();
        assert!(!a.has("/t") && !a.has("/t/x.txt"));
        assert_eq!(p.files.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_skip_in_one_move_does_not_block_the_next_move() {
        let (a, b, reg) = setup(None);
        a.put("/f", Some(b"1"));
        a.put("/g", Some(b"2"));
        b.put("/d", None);
        b.put("/d/f", Some(b"old"));
        let p = Progress::default();
        assert!(move_into(&reg, &loc("a", "/f"), EntryKind::File, &loc("b", "/d"), &p).is_err());
        move_into(&reg, &loc("a", "/g"), EntryKind::File, &loc("b", "/d"), &p).unwrap();
        assert!(a.has("/f") && !a.has("/g"));
    }

    #[test]
    fn copy_as_writes_under_the_new_name() {
        let (a, _b, reg) = setup(None);
        a.put("/f.txt", Some(b"data"));
        let p = Progress::default();
        copy_as(&reg, &loc("a", "/f.txt"), EntryKind::File, &loc("a", "/f - 복사본.txt"), &p).unwrap();
        assert_eq!(a.get("/f - 복사본.txt").unwrap(), b"data");
        assert_eq!(a.get("/f.txt").unwrap(), b"data");
    }

    #[test]
    fn duplicate_names_keep_extensions_and_avoid_clashes() {
        let mut taken: HashSet<String> = HashSet::new();
        assert_eq!(duplicate_name("a.txt", EntryKind::File, &taken), "a - 복사본.txt");
        taken.insert("a - 복사본.txt".into());
        assert_eq!(duplicate_name("a.txt", EntryKind::File, &taken), "a - 복사본 (2).txt");
        assert_eq!(duplicate_name("docs", EntryKind::Dir, &taken), "docs - 복사본");
        assert_eq!(duplicate_name("v1.2", EntryKind::Dir, &taken), "v1.2 - 복사본");
        assert_eq!(duplicate_name(".env", EntryKind::File, &taken), ".env - 복사본");
    }
}
