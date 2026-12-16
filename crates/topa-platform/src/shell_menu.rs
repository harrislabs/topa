//! Windows 탐색기의 우클릭 메뉴(셸 확장이 더하는 항목 포함)를 읽어 오고 실행한다.
//!
//! 셸 확장 DLL 은 제3자 코드라 멈추거나 죽을 수 있다. 그래서 앱 프로세스가 아니라
//! 별도 프로세스(`topa --shell-host`)에서만 부르고, 앱과는 줄 단위 텍스트로 대화한다.
//!
//! 앱 → 호스트(표준 입력): `PATH<탭>경로` 를 항목마다 한 줄(없으면 `DIR<탭>폴더` 한 줄:
//! 폴더 빈 곳의 메뉴), `GO`, 그 뒤 `INVOKE<탭>번호` 또는 `QUIT`.
//! 호스트 → 앱(표준 출력): 항목마다 `M<탭>번호<탭>깊이<탭>플래그<탭>동사<탭>이름` 또는 `S<탭>깊이`,
//! 끝은 `END`, 실패는 `ERR<탭>이유`. 하위 메뉴의 항목은 부모 바로 뒤에 깊이를 하나 늘려 나온다.
//! 플래그: 1 흐림, 2 체크, 4 하위 메뉴 있음.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// 메뉴를 읽는 데 기다리는 최대 시간. 넘으면 호스트를 죽이고 포기한다.
const QUERY_TIMEOUT: Duration = Duration::from_secs(10);

pub const FLAG_DISABLED: u32 = 1;
pub const FLAG_CHECKED: u32 = 2;
pub const FLAG_SUBMENU: u32 = 4;

/// 셸 메뉴의 항목 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellItem {
    /// 실행할 때 호스트에 넘기는 번호. 하위 메뉴를 가진 항목이나 구분선은 0.
    pub id: u32,
    /// 셸이 아는 명령 이름(`open`, `copy`, `properties` …). 모르면 빈 문자열.
    pub verb: String,
    pub label: String,
    pub disabled: bool,
    pub checked: bool,
    pub separator: bool,
    pub children: Vec<ShellItem>,
}

/// 한 줄 한 줄 읽은 호스트의 출력을 트리로 모은다.
pub fn parse_menu(lines: impl IntoIterator<Item = String>) -> Result<Vec<ShellItem>, String> {
    // 깊이별로 열려 있는 부모의 자식 목록. 맨 아래가 가장 깊은 곳.
    let mut stack: Vec<Vec<ShellItem>> = vec![Vec::new()];
    fn close_to(stack: &mut Vec<Vec<ShellItem>>, depth: usize) {
        // 깊이는 직전 항목보다 한 칸 넘게 깊어지지 않는다(안 맞는 입력은 가장 깊은 곳으로 본다).
        while stack.len() > depth + 1 {
            let done = stack.pop().unwrap_or_default();
            if let Some(parent) = stack.last_mut().and_then(|v| v.last_mut()) {
                parent.children = done;
            }
        }
    }
    for line in lines {
        let mut it = line.split('\t');
        match it.next() {
            Some("M") => {
                let id = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                let depth: usize = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                let flags: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                let verb = it.next().unwrap_or("").to_string();
                let label = it.next().unwrap_or("").to_string();
                close_to(&mut stack, depth);
                let item = ShellItem {
                    id,
                    verb,
                    label,
                    disabled: flags & FLAG_DISABLED != 0,
                    checked: flags & FLAG_CHECKED != 0,
                    separator: false,
                    children: Vec::new(),
                };
                if let Some(v) = stack.last_mut() {
                    v.push(item);
                }
                if flags & FLAG_SUBMENU != 0 {
                    stack.push(Vec::new());
                }
            }
            Some("S") => {
                let depth: usize = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                close_to(&mut stack, depth);
                if let Some(v) = stack.last_mut() {
                    v.push(ShellItem {
                        id: 0,
                        verb: String::new(),
                        label: String::new(),
                        disabled: true,
                        checked: false,
                        separator: true,
                        children: Vec::new(),
                    });
                }
            }
            Some("END") => {
                close_to(&mut stack, 0);
                return Ok(stack.pop().unwrap_or_default());
            }
            Some("ERR") => return Err(it.next().unwrap_or("셸 메뉴를 읽지 못했습니다").to_string()),
            _ => {}
        }
    }
    Err("셸 메뉴 호스트가 응답 없이 끝났습니다".into())
}

/// 앱 자신의 메뉴와 겹치는 항목(`hide` 에 든 동사)을 빼고, 남은 구분선의 중복·앞뒤를 정리한다.
pub fn prune(items: &[ShellItem], hide: &[&str]) -> Vec<ShellItem> {
    let mut out: Vec<ShellItem> = Vec::new();
    for item in items {
        if !item.separator && hide.iter().any(|h| item.verb.eq_ignore_ascii_case(h)) {
            continue;
        }
        let mut item = item.clone();
        if !item.children.is_empty() {
            item.children = prune(&item.children, hide);
        }
        if item.separator && out.last().is_none_or(|l| l.separator) {
            continue;
        }
        out.push(item);
    }
    while out.last().is_some_and(|l| l.separator) {
        out.pop();
    }
    out
}

/// 호스트가 한 줄에 쓸 수 있게 탭·줄바꿈을 지운다.
pub fn clean_label(label: &str) -> String {
    label.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// 셸이 받는 형태로 경로를 정리한다: `/` 를 `\` 로 바꾸고, `\\?\` 접두와 `\C:\…` 앞의 군더더기를 걷어 내며,
/// 드라이브만 있는 `C:` 는 `C:\` 로, 끝의 공백·점·`\`(루트 제외)는 지운다. UNC(`\\서버\공유`)는 그대로 둔다.
pub fn normalize_path(path: &str) -> String {
    let mut p = path.trim().replace('/', "\\");
    if let Some(rest) = p.strip_prefix("\\\\?\\UNC\\") {
        p = format!("\\\\{rest}");
    } else if let Some(rest) = p.strip_prefix("\\\\?\\") {
        p = rest.to_string();
    }
    let b = p.as_bytes();
    if b.len() >= 3 && b[0] == b'\\' && b[2] == b':' {
        p.remove(0);
    }
    let is_drive = |s: &str| s.len() == 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic();
    if is_drive(&p) {
        p.push('\\');
        return p;
    }
    // 루트(`C:\`)가 아니면 끝의 구분자·공백·점을 지운다.
    while p.len() > 3 && p.ends_with(['\\', ' ', '.']) {
        p.pop();
    }
    p
}

/// 이 OS 에서 셸 메뉴를 쓸 수 있는지.
pub fn supported() -> bool {
    cfg!(windows) || fake_host()
}

/// 개발용: Windows 가 아닌 곳에서 메뉴 그리기를 시험하려고 가짜 호스트를 쓴다(디버그 빌드만).
fn fake_host() -> bool {
    cfg!(debug_assertions) && std::env::var_os("TOPA_FAKE_SHELL").is_some()
}

/// 읽어 둔 셸 메뉴. 호스트 프로세스가 같은 메뉴 객체를 쥐고 기다리므로, 항목을 고르거나 버릴 때까지 산다.
pub struct ShellMenu {
    pub items: Vec<ShellItem>,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
}

impl ShellMenu {
    /// 호스트를 띄워 `paths` 의 메뉴를 읽는다. `paths` 가 비면 `dir` 폴더의 빈 곳 메뉴.
    /// 블로킹이므로 백그라운드에서 부른다.
    pub fn open(dir: &str, paths: &[PathBuf]) -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(exe);
        cmd.arg("--shell-host").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("셸 메뉴 호스트를 시작하지 못했습니다: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("호스트 입력을 열지 못했습니다")?;
        let stdout = child.stdout.take().ok_or("호스트 출력을 열지 못했습니다")?;
        // 호스트가 죽으면서 남긴 말(패닉 메시지 등)을 오류에 덧붙이려고 따로 읽어 둔다.
        let stderr = child.stderr.take();
        let (err_tx, err_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut e) = stderr {
                let _ = std::io::Read::read_to_string(&mut e, &mut text);
            }
            let _ = err_tx.send(text);
        });

        let mut request = String::new();
        if paths.is_empty() {
            request.push_str(&format!("DIR\t{}\n", clean_label(dir)));
        }
        for p in paths {
            request.push_str(&format!("PATH\t{}\n", clean_label(&p.to_string_lossy())));
        }
        request.push_str("GO\n");
        if stdin.write_all(request.as_bytes()).and_then(|_| stdin.flush()).is_err() {
            let _ = child.kill();
            return Err("셸 메뉴 호스트에 요청을 보내지 못했습니다".into());
        }

        // 확장이 멈추면 읽기가 영영 끝나지 않으므로 다른 스레드에서 읽고 시간을 잰다.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut lines = Vec::new();
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let end = line == "END" || line.starts_with("ERR");
                lines.push(line);
                if end {
                    break;
                }
            }
            let _ = tx.send(lines);
        });
        match rx.recv_timeout(QUERY_TIMEOUT) {
            Ok(lines) => match parse_menu(lines) {
                Ok(items) => Ok(Self { items, child: Some(child), stdin: Some(stdin) }),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let detail = err_rx.recv_timeout(Duration::from_millis(500)).unwrap_or_default();
                    let detail = detail.trim();
                    if detail.is_empty() { Err(e) } else { Err(format!("{e} ({})", clean_label(detail))) }
                }
            },
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                Err("셸 메뉴가 10초 안에 준비되지 않아 취소했습니다".into())
            }
        }
    }

    /// 항목을 실행한다. 호스트는 명령이 끝날 때까지 스스로 살아 있다가 끝난다.
    pub fn invoke(mut self, id: u32) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = writeln!(stdin, "INVOKE\t{id}");
            let _ = stdin.flush();
        }
        if let Some(mut child) = self.child.take() {
            // 종료 상태만 거둔다. 확장이 오래 걸려도 앱은 기다리지 않는다.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

impl Drop for ShellMenu {
    fn drop(&mut self) {
        // 고르지 않고 닫은 경우: 호스트에게 그만두라고 하고 거둔다.
        if let Some(mut stdin) = self.stdin.take() {
            let _ = writeln!(stdin, "QUIT");
            let _ = stdin.flush();
        }
        if let Some(mut child) = self.child.take() {
            std::thread::spawn(move || {
                // 말을 안 듣는 호스트는 잠깐 뒤 죽인다.
                std::thread::sleep(Duration::from_secs(2));
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }
}

/// `topa --shell-host` 로 들어온 프로세스의 본체. 종료 코드를 돌려준다.
pub fn run_host() -> i32 {
    #[cfg(windows)]
    {
        crate::windows::run_shell_host()
    }
    #[cfg(not(windows))]
    {
        if fake_host() {
            return run_fake_host();
        }
        eprintln!("이 OS 에는 셸 메뉴가 없습니다");
        1
    }
}

/// 개발용 가짜 호스트: 정해진 메뉴를 내보내고 `INVOKE` 를 받으면 번호를 파일에 남긴다.
#[cfg(not(windows))]
fn run_fake_host() -> i32 {
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    for line in lines.by_ref() {
        if line.is_ok_and(|l| l == "GO") {
            break;
        }
    }
    let menu = "M\t1\t0\t0\topen\t열기\nM\t2\t0\t0\topenas\t연결 프로그램 선택…\nS\t0\nM\t13\t0\t0\tcut\t잘라내기\nM\t14\t0\t0\tcopy\t복사\nS\t0\nM\t0\t0\t4\t\t보내기\nM\t10\t1\t0\t\t바탕 화면(바로 가기 만들기)\nM\t11\t1\t1\t\t압축(zip) 폴더\nS\t1\nM\t12\t1\t0\t\t메일 받는 사람\nM\t3\t0\t0\t\t압축 풀기\nM\t4\t0\t2\t\t항상 이 앱으로 열기\nS\t0\nM\t15\t0\t0\tdelete\t삭제\nM\t9\t0\t0\tproperties\t속성\nEND\n";
    // 항목이 아주 많을 때의 모양을 시험하려고 늘릴 수 있다.
    let extra: usize = std::env::var("TOPA_FAKE_SHELL_ITEMS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let menu = if extra == 0 {
        menu.to_string()
    } else {
        let more: String = (0..extra).map(|i| format!("M\t{}\t0\t0\t\t확장 항목 {i}\n", 100 + i)).collect();
        menu.replacen("END\n", &format!("{more}END\n"), 1)
    };
    print!("{menu}");
    let _ = std::io::stdout().flush();
    for line in lines.map_while(Result::ok) {
        if let Some(("INVOKE", id)) = line.split_once('\t') {
            if let Some(path) = std::env::var_os("TOPA_FAKE_SHELL_LOG") {
                let _ = std::fs::write(path, id);
            }
            break;
        }
        if line == "QUIT" {
            break;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_paths() {
        assert_eq!(normalize_path("C:/Users/a"), "C:\\Users\\a");
        assert_eq!(normalize_path("\\\\?\\C:\\Users"), "C:\\Users");
        assert_eq!(normalize_path("\\\\?\\UNC\\srv\\share\\x"), "\\\\srv\\share\\x");
        assert_eq!(normalize_path("\\C:\\Users"), "C:\\Users");
        assert_eq!(normalize_path("C:"), "C:\\");
        assert_eq!(normalize_path("C:\\"), "C:\\");
        assert_eq!(normalize_path("C:\\Users\\ "), "C:\\Users");
        assert_eq!(normalize_path("\\\\srv\\share"), "\\\\srv\\share");
    }

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(String::from).collect()
    }

    #[test]
    fn builds_a_tree_with_submenus_and_separators() {
        let out = "M\t1\t0\t0\topen\t열기\nS\t0\nM\t0\t0\t4\t\t보내기\nM\t5\t1\t0\t\t바탕 화면\nM\t6\t1\t1\t\t압축 폴더\nS\t1\nM\t7\t1\t0\t\t기타\nM\t9\t0\t2\tproperties\t속성\nEND\n";
        let items = parse_menu(lines(out)).unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].label, "열기");
        assert!(items[1].separator);
        let send = &items[2];
        assert_eq!(send.label, "보내기");
        assert_eq!(send.children.len(), 4);
        assert!(send.children[1].disabled);
        assert!(send.children[2].separator);
        assert_eq!(items[3].id, 9);
        assert!(items[3].checked);
    }

    #[test]
    fn nested_submenus_close_back_to_the_right_level() {
        let out = "M\t0\t0\t4\t\tA\nM\t0\t1\t4\t\tB\nM\t3\t2\t0\t\tC\nM\t4\t1\t0\t\tD\nM\t5\t0\t0\t\tE\nEND";
        let items = parse_menu(lines(out)).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].children.len(), 2);
        assert_eq!(items[0].children[0].children[0].label, "C");
        assert_eq!(items[0].children[1].label, "D");
        assert_eq!(items[1].label, "E");
    }

    #[test]
    fn error_and_truncated_output_are_failures() {
        assert_eq!(parse_menu(lines("ERR\t실패")).unwrap_err(), "실패");
        assert!(parse_menu(lines("M\t1\t0\t0\t\ta")).is_err());
    }

    #[test]
    fn prune_hides_duplicates_and_tidies_separators() {
        let out = "M\t1\t0\t0\topen\t열기\nS\t0\nM\t2\t0\t0\tcopy\t복사\nS\t0\nM\t3\t0\t0\t\t7-Zip\nS\t0\nM\t4\t0\t0\tdelete\t삭제\nEND";
        let items = parse_menu(lines(out)).unwrap();
        let kept = prune(&items, &["open", "copy", "delete"]);
        let labels: Vec<&str> = kept.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["7-Zip"]);
        assert!(!kept.iter().any(|i| i.separator));
    }

    #[test]
    fn paths_are_normalized_for_the_shell() {
        assert_eq!(normalize_path("C:/Users/a b/x.txt"), "C:\\Users\\a b\\x.txt");
        assert_eq!(normalize_path("\\\\?\\C:\\x"), "C:\\x");
        assert_eq!(normalize_path("/C:/x"), "C:\\x");
        assert_eq!(normalize_path("\\\\server\\share"), "\\\\server\\share");
    }

    #[test]
    fn labels_lose_control_characters() {
        assert_eq!(clean_label("a\tb\nc"), "a b c");
    }
}
