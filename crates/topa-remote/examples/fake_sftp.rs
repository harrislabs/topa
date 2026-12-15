//! 가짜 SFTP 서버를 직접 띄운다: `cargo run -p topa-remote --example fake_sftp [포트]`
//! 접속 정보: 호스트 127.0.0.1, 계정 demo / demo.

#[tokio::main]
async fn main() {
    let port = std::env::args().nth(1).unwrap_or_else(|| "2222".into());
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}"))
        .await
        .expect("포트 바인딩");
    println!("가짜 SFTP 서버: 127.0.0.1:{port}  (demo / demo)");
    topa_remote::fake_sftp::serve(listener).await.expect("서버 실행");
}
