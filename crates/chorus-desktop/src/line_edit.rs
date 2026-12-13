//! 单行文本编辑状态：文本 + 光标，供桌面壳所有输入框复用。
//!
//! 背景：主输入框加了光标编辑后，命令面板 / 全局搜索 / 输出过滤三个筛选框
//! 仍然只有「尾部追加 + 尾部退格」。同类缺陷重复出现，说明应该抽成一个可复用的
//! 结构，而不是每处再写一遍。

use crate::ime;

/// 一段可编辑的文本 + 光标位置（字符索引）。
#[derive(Debug, Default, Clone)]
pub struct LineEditor {
    text: String,
    cursor: usize,
}

impl LineEditor {
    /// 新建空编辑器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 用初始内容创建（光标在末尾）。
    pub fn with_text(text: &str) -> Self {
        Self {
            text: text.to_string(),
            cursor: text.chars().count(),
        }
    }

    /// 当前文本。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 光标位置（字符索引）。
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// 清空文本与光标。
    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    /// 在光标处插入文本。
    pub fn insert(&mut self, text: &str) {
        let result = ime::commit_replacement(&self.text, self.cursor..self.cursor, text);
        self.text = result.text;
        self.cursor = result.cursor;
    }

    /// 删除光标前一个字符。
    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let result = ime::commit_replacement(&self.text, self.cursor - 1..self.cursor, "");
        self.text = result.text;
        self.cursor = self.cursor.saturating_sub(1);
    }

    /// 删除光标处字符。
    pub fn delete(&mut self) {
        if self.cursor >= self.text.chars().count() {
            return;
        }
        let result = ime::commit_replacement(&self.text, self.cursor..self.cursor + 1, "");
        self.text = result.text;
    }

    /// 光标左移。
    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    /// 光标右移。
    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.text.chars().count());
    }

    /// 光标移到开头。
    pub fn home(&mut self) {
        self.cursor = 0;
    }

    /// 光标移到末尾。
    pub fn end(&mut self) {
        self.cursor = self.text.chars().count();
    }
}

/// 在文本的光标位置插入可见标记（`▌`），供 UI 渲染使用。
///
/// 把光标画在**真实位置**而不是总在末尾 —— 否则用户看不到插入点。
pub fn render_with_cursor(text: &str, cursor: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let at = cursor.min(chars.len());
    let mut out: String = chars[..at].iter().collect();
    out.push('▌');
    out.extend(chars[at..].iter());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_moves_cursor() {
        let mut e = LineEditor::new();
        e.insert("abc");
        assert_eq!(e.text(), "abc");
        assert_eq!(e.cursor(), 3);
    }

    #[test]
    fn editing_in_middle_works() {
        let mut e = LineEditor::with_text("helo");
        e.left();
        e.insert("l");
        assert_eq!(e.text(), "hello");
        assert_eq!(e.cursor(), 4);
        e.backspace();
        assert_eq!(e.text(), "helo");
        e.delete();
        assert_eq!(e.text(), "hel");
    }

    #[test]
    fn boundaries_are_safe() {
        let mut e = LineEditor::new();
        e.backspace(); // 空文本退格
        e.delete();
        e.left();
        assert_eq!(e.text(), "");
        assert_eq!(e.cursor(), 0);
        e.insert("x");
        e.end();
        e.right(); // 已到末尾
        assert_eq!(e.cursor(), 1);
        e.delete(); // 末尾删除
        assert_eq!(e.text(), "x");
    }

    #[test]
    fn cjk_editing_is_char_based() {
        let mut e = LineEditor::with_text("中文");
        e.home();
        e.right();
        e.insert("X");
        assert_eq!(e.text(), "中X文");
        e.backspace();
        assert_eq!(e.text(), "中文");
    }

    #[test]
    fn render_puts_marker_at_cursor() {
        assert_eq!(render_with_cursor("abc", 0), "▌abc");
        assert_eq!(render_with_cursor("abc", 1), "a▌bc");
        assert_eq!(render_with_cursor("abc", 3), "abc▌");
        // 越界夹到末尾
        assert_eq!(render_with_cursor("abc", 99), "abc▌");
        assert_eq!(render_with_cursor("", 0), "▌");
    }

    #[test]
    fn clear_and_reset() {
        let mut e = LineEditor::with_text("abc");
        e.clear();
        assert!(e.is_empty());
        assert_eq!(e.cursor(), 0);
        let e2 = LineEditor::with_text("xy");
        assert_eq!(e2.cursor(), 2);
    }
}
