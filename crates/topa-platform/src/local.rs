//! 로컬 파일 시스템용 `Vfs` 구현.

use std::fs;
use std::io::{Read, Write};

use topa_core::{Entry, EntryKind, FileWriter, Location, Vfs, VfsError};

pub struct LocalVfs;

struct LocalWriter(fs::File);

impl Write for LocalWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl FileWriter for LocalWriter {
    fn finish(mut self: Box<Self>) -> Result<(), VfsError> {
        self.0.flush().map_err(to_vfs_error)
    }
}

/// Windows 의 숨김·시스템 속성 비트.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_hidden_attr(attrs: u32) -> bool {
    attrs & (0x2 | 0x4) != 0
}

/// 기본 목록에서 숨길 항목인가. Windows 는 속성, 그 밖은 점으로 시작하는 이름.
fn is_hidden(name: &str, meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let _ = name;
        is_hidden_attr(meta.file_attributes())
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        topa_core::is_dot_hidden(name)
    }
}

fn to_vfs_error(err: std::io::Error) -> VfsError {
    VfsError::new(err.to_string())
}

impl Vfs for LocalVfs {
    fn scheme(&self) -> &str {
        "local"
    }

    fn list(&self, location: &Location) -> Result<Vec<Entry>, VfsError> {
        let mut out = Vec::new();
        for item in fs::read_dir(location.path()).map_err(to_vfs_error)? {
            let item = item.map_err(to_vfs_error)?;
            let meta = item.metadata().map_err(to_vfs_error)?;
            let name = item.file_name().to_string_lossy().into_owned();
            out.push(Entry {
                hidden: is_hidden(&name, &meta),
                name,
                kind: if meta.is_dir() { EntryKind::Dir } else { EntryKind::File },
                size: meta.len(),
                modified: meta.modified().ok(),
            });
        }
        out.sort_by_key(|e| e.name.to_lowercase());
        Ok(out)
    }

    fn open_read(&self, location: &Location) -> Result<Box<dyn Read + Send>, VfsError> {
        Ok(Box::new(fs::File::open(location.path()).map_err(to_vfs_error)?))
    }

    fn create_write(&self, location: &Location) -> Result<Box<dyn FileWriter>, VfsError> {
        Ok(Box::new(LocalWriter(fs::File::create(location.path()).map_err(to_vfs_error)?)))
    }

    fn make_dir(&self, location: &Location) -> Result<(), VfsError> {
        fs::create_dir(location.path()).map_err(to_vfs_error)
    }

    fn remove_file(&self, location: &Location) -> Result<(), VfsError> {
        fs::remove_file(location.path()).map_err(to_vfs_error)
    }

    fn rename(&self, from: &Location, to: &Location) -> Result<(), VfsError> {
        if std::path::Path::new(to.path()).exists() {
            return Err(VfsError::new("같은 이름이 이미 있습니다"));
        }
        fs::rename(from.path(), to.path()).map_err(to_vfs_error)
    }

    fn remove_dir(&self, location: &Location) -> Result<(), VfsError> {
        fs::remove_dir(location.path()).map_err(to_vfs_error)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hidden_attribute_bits() {
        assert!(super::is_hidden_attr(0x2));
        assert!(super::is_hidden_attr(0x4 | 0x20));
        assert!(!super::is_hidden_attr(0x10));
        assert!(!super::is_hidden_attr(0x20));
    }

    use super::*;

    #[test]
    fn lists_current_crate_dir() {
        // `cargo test` 는 crate 디렉터리에서 실행되므로 Cargo.toml 이 보인다.
        let entries = LocalVfs.list(&Location::local(".")).unwrap();
        assert!(entries.iter().any(|e| e.name == "Cargo.toml" && e.kind == EntryKind::File));
        assert!(entries.iter().any(|e| e.name == "src" && e.kind == EntryKind::Dir));
    }

    #[test]
    fn write_read_mkdir_remove_round_trip() {
        let dir = std::env::temp_dir().join(format!("topa-local-{}", std::process::id()));
        let base = Location::local(&dir.to_string_lossy());
        LocalVfs.make_dir(&base).unwrap();
        let file = base.join("a.txt");
        let mut w = LocalVfs.create_write(&file).unwrap();
        w.write_all("안녕".as_bytes()).unwrap();
        w.finish().unwrap();
        let mut text = String::new();
        LocalVfs.open_read(&file).unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "안녕");
        LocalVfs.remove_file(&file).unwrap();
        assert!(LocalVfs.list(&base).unwrap().is_empty());
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn missing_dir_is_error() {
        assert!(LocalVfs.list(&Location::local("./does-not-exist-topa")).is_err());
    }
}
