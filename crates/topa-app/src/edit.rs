//! 한 줄 입력 칸의 편집 상태. 글자·커서·선택·입력기 조합 범위·되돌리기를 들고 있고,
//! 화면과는 상관없이 키 처리만 한다. 위치는 모두 UTF-16 단위로, OS 입력기가 쓰는 단위와 같다.

use std::ops::Range;

/// 되돌리기로 남겨 두는 개수.
const UNDO_KEPT: usize = 20;

#[derive(Clone, Default)]
struct Snap {
    text: String,
    cursor: usize,
    anchor: usize,
}

#[derive(Default)]
pub struct Edit {
    pub text: String,
    /// 글자를 넣고 지우는 쪽 끝.
    pub cursor: usize,
    /// 선택의 반대쪽 끝. `cursor` 와 같으면 선택이 없다.
    pub anchor: usize,
    /// 입력기가 조합 중인 글자의 범위. 한글처럼 글자를 조합해 쓰는 입력기용.
    pub marked: Option<Range<usize>>,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    /// 방금까지 이어서 글자를 치고 있었는가(한 번에 되돌리려고 묶는다).
    typing: bool,
}

impl Edit {
    /// `select_all` 이면 처음부터 전체가 선택되어, 첫 입력이 기본값을 대체한다.
    pub fn new(text: &str, select_all: bool) -> Self {
        let end = text.encode_utf16().count();
        Self { text: text.into(), cursor: end, anchor: if select_all { 0 } else { end }, ..Self::default() }
    }

    /// 처음 열릴 때 `range`(UTF-16)만 선택한 상태. 이름 바꾸기가 확장자를 빼고 고르는 데 쓴다.
    pub fn with_selection(text: &str, range: Range<usize>) -> Self {
        let mut e = Self::new(text, false);
        e.anchor = range.start.min(e.units16());
        e.cursor = range.end.min(e.units16());
        e
    }

    fn units16(&self) -> usize {
        self.text.encode_utf16().count()
    }

    /// 선택한 범위(작은 쪽부터). 선택이 없으면 커서 자리의 빈 범위.
    pub fn selection(&self) -> Range<usize> {
        let (a, b) = (self.anchor.min(self.units16()), self.cursor.min(self.units16()));
        a.min(b)..a.max(b)
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    pub fn selected_text(&self) -> Option<&str> {
        let r = self.selection();
        (!r.is_empty()).then(|| &self.text[utf16_to_byte(&self.text, r.start)..utf16_to_byte(&self.text, r.end)])
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.units16();
        self.typing = false;
    }

    /// 마우스로 `at` 에 커서를 둔다. `extend` 면 선택을 그 자리까지 넓힌다.
    pub fn place(&mut self, at: usize, extend: bool) {
        self.cursor = at.min(self.units16());
        if !extend {
            self.anchor = self.cursor;
        }
        self.typing = false;
    }

    /// `at` 이 걸린 단어(같은 종류의 글자가 이어진 구간)를 선택한다.
    pub fn select_word_at(&mut self, at: usize) {
        let r = word_at(&self.text, at.min(self.units16()));
        self.anchor = r.start;
        self.cursor = r.end;
        self.typing = false;
    }

    fn snapshot(&mut self, typing: bool) {
        if typing && self.typing {
            return;
        }
        self.undo.push(Snap { text: self.text.clone(), cursor: self.cursor, anchor: self.anchor });
        if self.undo.len() > UNDO_KEPT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.typing = typing;
    }

    fn replace(&mut self, range: Range<usize>, with: &str) {
        let (s, e) = (utf16_to_byte(&self.text, range.start), utf16_to_byte(&self.text, range.end));
        self.text.replace_range(s..e, with);
        self.cursor = range.start + with.encode_utf16().count();
        self.anchor = self.cursor;
    }

    /// `range`(없으면 조합 중인 글자, 그것도 없으면 선택, 그것도 없으면 커서 자리)를 `text` 로 바꾼다.
    /// 바꾼 자리의 UTF-16 범위를 돌려준다.
    pub fn insert(&mut self, text: &str, range: Option<Range<usize>>) -> Range<usize> {
        let total = self.units16();
        let range = range.map(|r| r.start.min(total)..r.end.min(total));
        let range = range.or_else(|| self.marked.clone()).unwrap_or_else(|| self.selection());
        if self.marked.is_none() {
            self.snapshot(range.is_empty() && !text.is_empty());
        }
        let first = range.start.min(total);
        self.replace(range, text);
        first..self.cursor
    }

    /// 선택을 지우고 그 글자를 돌려준다(잘라내기). 선택이 없으면 `None`.
    pub fn cut(&mut self) -> Option<String> {
        let text = self.selected_text()?.to_string();
        self.snapshot(false);
        let r = self.selection();
        self.replace(r, "");
        Some(text)
    }

    /// Backspace·Delete·←·→·Home·End. 처리했으면 true, 조합 중이라 입력기에 맡겨야 하면 false.
    /// `shift` 는 선택 넓히기, `word` 는 한 글자가 아니라 한 단어씩.
    pub fn edit_key(&mut self, key: &str, shift: bool, word: bool) -> bool {
        if self.marked.is_some() {
            return false;
        }
        let total = self.units16();
        match key {
            "backspace" | "delete" => {
                let r = if self.has_selection() {
                    self.selection()
                } else if key == "backspace" {
                    let from = if word { prev_word(&self.text, self.cursor) } else { self.step(self.cursor, false) };
                    from..self.cursor
                } else {
                    let to = if word { next_word(&self.text, self.cursor) } else { self.step(self.cursor, true) };
                    self.cursor..to
                };
                if !r.is_empty() {
                    self.snapshot(false);
                    self.replace(r, "");
                }
            }
            _ => {
                let to = match key {
                    "left" if !shift && self.has_selection() => self.selection().start,
                    "right" if !shift && self.has_selection() => self.selection().end,
                    "left" if word => prev_word(&self.text, self.cursor),
                    "right" if word => next_word(&self.text, self.cursor),
                    "left" => self.step(self.cursor, false),
                    "right" => self.step(self.cursor, true),
                    "home" => 0,
                    _ => total,
                };
                self.cursor = to;
                if !shift {
                    self.anchor = to;
                }
                self.typing = false;
            }
        }
        true
    }

    /// `at` 에서 글자 하나 앞(뒤)의 위치.
    fn step(&self, at: usize, forward: bool) -> usize {
        let b = utf16_to_byte(&self.text, at);
        if forward {
            at + self.text[b..].chars().next().map_or(0, char::len_utf16)
        } else {
            at - self.text[..b].chars().next_back().map_or(0, char::len_utf16)
        }
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.redo.push(Snap { text: std::mem::replace(&mut self.text, s.text), cursor: self.cursor, anchor: self.anchor });
            self.cursor = s.cursor;
            self.anchor = s.anchor;
            self.marked = None;
            self.typing = false;
        }
    }

    pub fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.undo.push(Snap { text: std::mem::replace(&mut self.text, s.text), cursor: self.cursor, anchor: self.anchor });
            self.cursor = s.cursor;
            self.anchor = s.anchor;
            self.marked = None;
            self.typing = false;
        }
    }
}

/// UTF-16 위치를 문자열의 바이트 위치로 바꾼다. 범위를 넘으면 끝으로 본다.
pub fn utf16_to_byte(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        if units >= utf16 {
            return byte;
        }
        units += ch.len_utf16();
    }
    text.len()
}

/// 바이트 위치를 UTF-16 위치로 바꾼다.
pub fn byte_to_utf16(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())].encode_utf16().count()
}

/// 0 공백, 1 글자·숫자(한글 포함), 2 기호. 같은 종류가 이어진 구간이 한 단어다.
fn class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

/// 글자마다 (UTF-16 시작 위치, 글자).
fn units(text: &str) -> Vec<(usize, char)> {
    let mut at = 0;
    text.chars()
        .map(|c| {
            let u = (at, c);
            at += c.len_utf16();
            u
        })
        .collect()
}

/// `at` 앞쪽의 단어 시작.
pub fn prev_word(text: &str, at: usize) -> usize {
    let u = units(text);
    let mut i = u.iter().take_while(|(s, _)| *s < at).count();
    while i > 0 && class(u[i - 1].1) == 0 {
        i -= 1;
    }
    if i > 0 {
        let c = class(u[i - 1].1);
        while i > 0 && class(u[i - 1].1) == c {
            i -= 1;
        }
    }
    u.get(i).map_or(0, |(s, _)| *s)
}

/// `at` 뒤쪽의 다음 단어 시작(없으면 끝).
pub fn next_word(text: &str, at: usize) -> usize {
    let u = units(text);
    let mut i = u.iter().take_while(|(s, _)| *s < at).count();
    if i < u.len() {
        let c = class(u[i].1);
        while i < u.len() && class(u[i].1) == c {
            i += 1;
        }
    }
    while i < u.len() && class(u[i].1) == 0 {
        i += 1;
    }
    u.get(i).map_or_else(|| text.encode_utf16().count(), |(s, _)| *s)
}

/// `at` 가 걸린 단어의 범위. 끝에 있으면 바로 앞 글자의 단어.
pub fn word_at(text: &str, at: usize) -> Range<usize> {
    let u = units(text);
    let total = text.encode_utf16().count();
    if u.is_empty() {
        return 0..0;
    }
    // `at` 는 글자 사이의 경계. 오른쪽 글자를 기본으로 하되, 공백·끝이면 왼쪽 글자(단어)를 잡는다.
    let mut i = u.iter().take_while(|(s, _)| *s < at).count().min(u.len() - 1);
    if i > 0 && class(u[i].1) == 0 && class(u[i - 1].1) != 0 && u[i].0 == at {
        i -= 1;
    }
    if u.last().is_some_and(|(s, c)| at >= s + c.len_utf16()) {
        i = u.len() - 1;
    }
    let c = class(u[i].1);
    let (mut lo, mut hi) = (i, i);
    while lo > 0 && class(u[lo - 1].1) == c {
        lo -= 1;
    }
    while hi + 1 < u.len() && class(u[hi + 1].1) == c {
        hi += 1;
    }
    u[lo].0..u.get(hi + 1).map_or(total, |(s, _)| *s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_arrows_select() {
        let mut e = Edit::new("hello", false);
        e.edit_key("left", true, false);
        e.edit_key("left", true, false);
        assert_eq!(e.selected_text(), Some("lo"));
        // 선택이 있을 때 방향키는 선택을 접는다.
        e.edit_key("left", false, false);
        assert!(!e.has_selection());
        assert_eq!(e.cursor, 3);
    }

    #[test]
    fn shift_home_end() {
        let mut e = Edit::new("가나다", false);
        e.edit_key("home", true, false);
        assert_eq!(e.selected_text(), Some("가나다"));
        e.edit_key("end", false, false);
        e.edit_key("left", false, false);
        e.edit_key("end", true, false);
        assert_eq!(e.selected_text(), Some("다"));
    }

    #[test]
    fn typing_replaces_selection() {
        let mut e = Edit::new("report.txt", false);
        e.anchor = 0;
        e.cursor = 6;
        e.insert("a", None);
        assert_eq!(e.text, "a.txt");
        assert_eq!(e.cursor, 1);
    }

    #[test]
    fn backspace_deletes_selection_then_char() {
        let mut e = Edit::new("abcd", false);
        e.edit_key("left", true, false);
        e.edit_key("left", true, false);
        e.edit_key("backspace", false, false);
        assert_eq!(e.text, "ab");
        e.edit_key("backspace", false, false);
        assert_eq!(e.text, "a");
    }

    #[test]
    fn surrogate_pairs_move_whole() {
        let mut e = Edit::new("a😀b", false);
        e.edit_key("left", false, false);
        assert_eq!(e.cursor, 3);
        e.edit_key("left", true, false);
        assert_eq!(e.selected_text(), Some("😀"));
        e.edit_key("delete", false, false);
        assert_eq!(e.text, "ab");
    }

    #[test]
    fn word_moves() {
        let t = "foo bar_baz  --qux";
        assert_eq!(next_word(t, 0), 4);
        assert_eq!(next_word(t, 4), 13);
        assert_eq!(next_word(t, 13), 15);
        assert_eq!(next_word(t, 17), t.len());
        assert_eq!(prev_word(t, t.len()), 15);
        assert_eq!(prev_word(t, 15), 13);
        assert_eq!(prev_word(t, 13), 4);
        assert_eq!(prev_word(t, 4), 0);
        assert_eq!(prev_word("한글 이름", 5), 3);
    }

    #[test]
    fn ctrl_backspace_and_delete_by_word() {
        let mut e = Edit::new("one two three", false);
        e.edit_key("backspace", false, true);
        assert_eq!(e.text, "one two ");
        e.edit_key("left", false, true);
        e.edit_key("delete", false, true);
        assert_eq!(e.text, "one ");
    }

    #[test]
    fn double_click_word() {
        let mut e = Edit::new("foo bar", false);
        e.select_word_at(5);
        assert_eq!(e.selected_text(), Some("bar"));
        e.select_word_at(7);
        assert_eq!(e.selected_text(), Some("bar"));
        e.select_word_at(3);
        assert_eq!(e.selected_text(), Some("foo"));
    }

    #[test]
    fn cut_and_undo() {
        let mut e = Edit::new("hello world", false);
        e.anchor = 0;
        e.cursor = 5;
        assert_eq!(e.cut().as_deref(), Some("hello"));
        assert_eq!(e.text, " world");
        e.undo();
        assert_eq!(e.text, "hello world");
        assert_eq!(e.selection(), 0..5);
        e.redo();
        assert_eq!(e.text, " world");
    }

    #[test]
    fn typing_is_one_undo_step() {
        let mut e = Edit::new("", false);
        for c in ["a", "b", "c"] {
            e.insert(c, None);
        }
        assert_eq!(e.text, "abc");
        e.undo();
        assert_eq!(e.text, "");
    }

    #[test]
    fn composition_keeps_marked() {
        let mut e = Edit::new("ab", false);
        let r = e.insert("ㅎ", None);
        e.marked = Some(r.clone());
        assert!(!e.edit_key("backspace", false, false));
        let r = e.insert("하", Some(r));
        assert_eq!(e.text, "ab하");
        assert_eq!(r, 2..3);
    }

    #[test]
    fn stem_selection() {
        let e = Edit::with_selection("report.txt", 0..6);
        assert_eq!(e.selected_text(), Some("report"));
    }
}
