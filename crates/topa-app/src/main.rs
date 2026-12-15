//! topa 실행 파일. GUI(GPUI) 연결 전까지는 모델이 동작하는지 확인하는 최소 진입점이다.

use topa_core::{Layout, Location, Vfs};
use topa_platform::{LocalVfs, os_name};

fn main() {
    let layout = Layout::columns(2, Location::local("."));
    println!("topa on {os} — 패널 {n}개", os = os_name(), n = layout.pane_count());

    match LocalVfs.list(&Location::local(".")) {
        Ok(entries) => println!("현재 폴더 항목 {}개", entries.len()),
        Err(err) => eprintln!("목록 조회 실패: {err}"),
    }
}
