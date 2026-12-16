# Windows 빌드·점검 목록

개발은 macOS 에서 했고 Windows 에서는 아직 한 번도 빌드·실행하지 못했다. 처음 Windows 에서 돌릴 때 이 순서로 확인한다.

## 지금까지 확인한 것 (macOS 에서의 교차 검사)

`cargo check -p topa-core -p topa-platform --all-targets --target x86_64-pc-windows-msvc` 가 통과한다.
즉 `topa-platform` 의 `cfg(windows)` 코드(설정 폴더 `%APPDATA%`, `explorer` 로 열기, PowerShell 휴지통, `keyring` 의 자격 증명 관리자)는 컴파일된다.
`topa-remote`(ring 의 C 코드)와 `topa-app`(GPUI 의 리소스 컴파일러 `llvm-rc`)은 macOS 에서 Windows 용으로 검사할 수 없어 아직 컴파일 여부를 모른다.

## 준비

1. Rust stable (`rustup`), Visual Studio Build Tools(C++ 도구와 Windows SDK).
2. GPUI 가 쓰는 `llvm-rc` 가 PATH 에 있어야 한다(LLVM 설치).
3. `cargo test --workspace`, `cargo clippy --workspace --all-targets`.

## 화면에서 볼 것

- `cargo run -p topa-app` 으로 창이 뜨고, 글자(한글 포함)가 그려지는지.
- 타이틀바: Windows 는 오른쪽에 최소화·최대화·닫기 버튼을 직접 그린다. 세 버튼이 동작하고 창을 끌어 옮길 수 있는지.
- 단축키: 사이드바 접기는 Ctrl+B, 전체 선택은 Ctrl+A, 붙여넣기는 Ctrl+V.
- 경로: 사이드바 즐겨찾기(홈·문서·다운로드·바탕 화면)와 드라이브 루트 표시, 경로 구분자 `\`.
- 아이콘: Windows 는 OS 아이콘을 아직 가져오지 않아 글자 아이콘으로 대체된다(정상).
- 열기: 더블클릭하면 `explorer` 로 기본 앱이 열리는지(한글·공백 경로 포함).
- 삭제: 기본이 휴지통(PowerShell). 휴지통에 들어가는지, 첫 호출이 느리지 않은지, Shift+Enter 는 영구 삭제인지.
- 한글 입력: 이름 바꾸기·새 폴더·접속 창에서 IME 조합과 커서 이동, 조합 중 Backspace.
- 접속 정보: 비밀번호 저장이 자격 증명 관리자에 들어가고, 저장된 연결을 열면 채워지는지.
- SFTP 키 로그인 경로(`C:\Users\...\.ssh\id_ed25519`).

## 알려진 위험

- 휴지통 삭제는 PowerShell 프로세스를 띄운다. 실행 정책이나 백신에 막히면 실패 메시지가 뜬다.
- 긴 경로(260자 초과)와 예약 이름(`CON` 등)은 따로 다루지 않았다.
- 아이콘·휴지통·IME 는 Windows 에서 처음 돌려 보는 코드다.
