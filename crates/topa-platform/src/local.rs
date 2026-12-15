//! 로컬 파일 시스템용 `Vfs` 구현.

use std::fs;

use topa_core::{Entry, EntryKind, Location, Vfs, VfsError};

pub struct LocalVfs;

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
            out.push(Entry {
                name: item.file_name().to_string_lossy().into_owned(),
                kind: if meta.is_dir() { EntryKind::Dir } else { EntryKind::File },
                size: meta.len(),
            });
        }
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_current_crate_dir() {
        // `cargo test` 는 crate 디렉터리에서 실행되므로 Cargo.toml 이 보인다.
        let entries = LocalVfs.list(&Location::local(".")).unwrap();
        assert!(entries.iter().any(|e| e.name == "Cargo.toml" && e.kind == EntryKind::File));
        assert!(entries.iter().any(|e| e.name == "src" && e.kind == EntryKind::Dir));
    }

    #[test]
    fn missing_dir_is_error() {
        assert!(LocalVfs.list(&Location::local("./does-not-exist-topa")).is_err());
    }
}
