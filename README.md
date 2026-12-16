# topa

**톺아보기** 를 영문으로 옮긴 이름. 샅샅이 살펴본다는 뜻처럼, 여러 폴더를 한 화면에서 훑어보는 파일 관리자.

Windows 에서 쓰는 것을 우선으로 만들고, 크로스 플랫폼을 염두에 둔다. Rust 로 core 와 GUI(GPUI)를 만든다.

## 목표 기능

- 화면 분할: 자유 분할 트리, 패널마다 탭
- 네트워크 연결: SFTP, FTP 를 로컬과 같은 방식으로 탐색
- 복사·이동은 직전에 포커스했던 패널로

## 구성

| crate | 역할 |
|---|---|
| `topa-core` | 레이아웃 모델, `Vfs` trait. 외부 의존성 없는 순수 로직 |
| `topa-platform` | OS 종속 코드, 로컬 `Vfs` 구현 |
| `topa-remote` | 원격 저장소(FTP·SFTP) |
| `topa-app` | 실행 파일(`topa`) |

## 빌드 (Windows)

Rust 툴체인(`rustup`)이 필요하다.

```bash
cargo test --workspace
cargo run -p topa-app
```

창이 열리고 로컬 폴더를 분할 패널로 탐색할 수 있다. 툴바의 레이아웃 아이콘으로 1분할, 2열, 3열, 2행, 2×2 등을 전환한다. `TOPA_THEME=dark` 로 다크 테마. 사이드바의 "새 FTP 연결…"로 FTP 서버에 접속하고, 폴더는 더블클릭으로 열고 툴바 ↑ 로 올라간다.
