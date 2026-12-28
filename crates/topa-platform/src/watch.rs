//! 폴더 변경 감시. 보이는 로컬 폴더가 다른 프로그램에서 바뀌면 그 경로를 알려 준다.
//! 감시에 실패한 폴더는 조용히 건너뛴다(수동 새로 고침은 그대로 된다).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

pub struct DirWatcher {
    inner: RecommendedWatcher,
    watched: HashSet<PathBuf>,
}

impl DirWatcher {
    /// 감시자와, 바뀐 경로(폴더 자신 또는 그 안의 항목)를 받는 수신기를 만든다.
    pub fn new() -> Option<(Self, Receiver<PathBuf>)> {
        let (tx, rx): (Sender<PathBuf>, _) = channel();
        let inner = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(ev) = res else { return };
            // 읽기·열기 같은 접근 이벤트는 목록을 바꾸지 않는다.
            if matches!(ev.kind, EventKind::Access(_)) {
                return;
            }
            for p in ev.paths {
                let _ = tx.send(p);
            }
        })
        .ok()?;
        Some((Self { inner, watched: HashSet::new() }, rx))
    }

    /// 감시 대상을 `paths` 로 맞춘다. 빠진 것은 풀고, 새 것만 건다.
    pub fn set(&mut self, paths: &[PathBuf]) {
        let want: HashSet<PathBuf> = paths.iter().cloned().collect();
        for gone in self.watched.difference(&want).cloned().collect::<Vec<_>>() {
            let _ = self.inner.unwatch(&gone);
            self.watched.remove(&gone);
        }
        for new in want.difference(&self.watched).cloned().collect::<Vec<_>>() {
            if self.inner.watch(&new, RecursiveMode::NonRecursive).is_ok() {
                self.watched.insert(new);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn reports_new_file() {
        let dir = std::env::temp_dir().join(format!("topa-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut w, rx) = DirWatcher::new().unwrap();
        w.set(std::slice::from_ref(&dir));
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let got = rx.recv_timeout(Duration::from_secs(5)).expect("event");
        assert!(got.starts_with(dir.canonicalize().unwrap_or(dir.clone())) || got.starts_with(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
