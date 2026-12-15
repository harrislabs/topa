//! 원격 저장소 연결. 현재는 FTP 만 지원한다.
//!
//! `fake` 는 개발·테스트용 가짜 FTP 서버다. 실제 서버 없이 화면과 연결 흐름을 확인할 때 쓴다.

pub mod fake;
pub mod ftp;

pub use ftp::{FtpProfile, FtpVfs};
