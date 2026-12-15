//! 원격 저장소 연결. FTP 와 SFTP 를 지원한다.
//!
//! `fake`, `fake_sftp` 는 개발·테스트용 가짜 서버다. 실제 서버 없이 화면과 연결 흐름을 확인할 때 쓴다.

pub mod fake;
pub mod fake_sftp;
pub mod ftp;
pub mod sftp;

pub use ftp::{FtpProfile, FtpVfs};
pub use sftp::{SftpProfile, SftpVfs};
