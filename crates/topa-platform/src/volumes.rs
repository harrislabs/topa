//! 연결된 저장 장치(볼륨) 목록. 사이드바의 "기기" 구역에 쓴다.

use std::path::PathBuf;

/// 볼륨 하나: 보여 줄 이름과 마운트 위치.
#[derive(Debug, Clone, PartialEq)]
pub struct Volume {
    pub name: String,
    pub path: PathBuf,
}

/// `dirs` 바로 아래의 폴더들을 볼륨으로 본다(숨김 항목은 건너뜀). 이름순.
pub fn list_in(dirs: &[PathBuf]) -> Vec<Volume> {
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(read) = std::fs::read_dir(dir) else { continue };
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !entry.path().is_dir() {
                continue;
            }
            out.push(Volume { name, path: entry.path() });
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// 지금 연결된 볼륨. macOS 는 `/Volumes`, Linux 는 `/media/<사용자>`·`/run/media/<사용자>`·`/mnt`,
/// Windows 는 쓸 수 있는 드라이브 문자.
pub fn list() -> Vec<Volume> {
    #[cfg(target_os = "macos")]
    {
        list_in(&[PathBuf::from("/Volumes")])
    }
    #[cfg(windows)]
    {
        ('A'..='Z')
            .map(|c| (c, PathBuf::from(format!("{c}:\\"))))
            .filter(|(_, p)| std::path::Path::new(p).exists())
            .map(|(c, path)| Volume { name: format!("{c}:"), path })
            .collect()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let user = std::env::var("USER").unwrap_or_default();
        list_in(&[
            std::path::Path::new("/media").join(&user),
            std::path::Path::new("/run/media").join(&user),
            PathBuf::from("/mnt"),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_visible_folders_sorted() {
        let root = std::env::temp_dir().join(format!("topa-volumes-{}", std::process::id()));
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::create_dir_all(root.join("A")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::write(root.join("file"), "x").unwrap();
        let names: Vec<String> = list_in(&[root.clone(), root.join("missing")]).into_iter().map(|v| v.name).collect();
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(names, ["A", "b"]);
    }
}
