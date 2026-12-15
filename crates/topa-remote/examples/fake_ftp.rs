//! 가짜 FTP 서버를 직접 띄운다: `cargo run -p topa-remote --example fake_ftp [포트]`
//! 접속 정보: 호스트 127.0.0.1, 계정 demo / demo.

use std::net::TcpListener;

fn main() {
    let port = std::env::args().nth(1).unwrap_or_else(|| "2121".into());
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).expect("포트 바인딩");
    println!("가짜 FTP 서버: 127.0.0.1:{port}  (demo / demo)");
    topa_remote::fake::serve(listener);
}
