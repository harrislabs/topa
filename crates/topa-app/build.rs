fn main() {
    // Windows 실행 파일에 앱 아이콘을 넣는다(탐색기·작업 표시줄·창 모서리).
    // GPUI 는 리소스 번호 1 의 아이콘을 창 아이콘으로 쓴다.
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=topa.rc");
        println!("cargo:rerun-if-changed=../../assets/icon/topa.ico");
        embed_resource::compile("topa.rc", embed_resource::NONE).manifest_optional().unwrap();
    }
}
