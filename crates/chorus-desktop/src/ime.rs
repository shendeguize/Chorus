//! 输入法（IME）支持所需的核心逻辑。
//!
//! 背景：GPUI 的 IME 协议要求视图实现 `EntityInputHandler`，其中所有文本区间
//! 都以 **UTF-16 code unit** 索引（macOS 的 NSTextInputClient 约定），
//! 而本项目的输入状态用 **字符（char）** 索引。
//!
//! 本模块把这层换算与文本替换逻辑抽出来，做成**不依赖 GPU/窗口**的纯函数，
//! 于是可以在没有 GUI 的环境里完整测试 —— IME 的问题恰恰只在真实输入时暴露，
//! 一旦出错用户会直接打不出中文。

use std::ops::Range;

/// 字符索引 → UTF-16 索引。
///
/// GPUI `EntityInputHandler` 的协议要求（IME 回调里给的都是 UTF-16 索引）。
/// 完整接入该 trait 才能让系统输入法真正工作，属后续工作；
/// 换算逻辑连同测试先备好，接入时直接用。
#[allow(dead_code)]
pub fn char_to_utf16(text: &str, char_index: usize) -> usize {
    text.chars().take(char_index).map(char::len_utf16).sum()
}

/// UTF-16 索引 → 字符索引（越界则夹到末尾）。
///
/// 注意：若 `utf16_index` 落在代理对中间，会取到该字符之前的位置 ——
/// 这是安全的方向（宁可少算，不会切出半个字符）。
#[allow(dead_code)]
pub fn utf16_to_char(text: &str, utf16_index: usize) -> usize {
    let mut units = 0usize;
    for (chars, ch) in text.chars().enumerate() {
        // 该字符的 UTF-16 范围是 [units, units + len)。
        // 目标索引若落在字符内部（含代理对中间），归属于**该字符之前**，
        // 否则会切出半个字符（macOS 会在组合中途送来这种索引）。
        if utf16_index < units + ch.len_utf16() {
            return chars;
        }
        units += ch.len_utf16();
    }
    text.chars().count()
}

/// 把 UTF-16 区间转换为字符区间（夹到合法范围）。
pub fn utf16_range_to_char(text: &str, range: Range<usize>) -> Range<usize> {
    let start = utf16_to_char(text, range.start);
    let end = utf16_to_char(text, range.end).max(start);
    start..end
}

/// 把字符区间转换为 UTF-16 区间。
pub fn char_range_to_utf16(text: &str, range: Range<usize>) -> Range<usize> {
    char_to_utf16(text, range.start)..char_to_utf16(text, range.end)
}

/// 一次文本替换的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditResult {
    /// 替换后的完整文本。
    pub text: String,
    /// 新的光标位置（字符索引）。
    pub cursor: usize,
    /// 组字区（字符区间）：非空表示 IME 正在组合，尚未上屏。
    pub marked: Option<Range<usize>>,
}

/// 用 `new_text` 替换 `range`（字符区间），并给出新光标与组字区。
///
/// `mark_new` 为真时把插入内容标为组字区 —— IME 组合过程中必须这样做，
/// 否则用户会看到拼音字母「上屏」成正文，选字后又被替换，视觉上会闪。
pub fn replace_range(
    text: &str,
    range: Range<usize>,
    new_text: &str,
    mark_new: bool,
) -> EditResult {
    let chars: Vec<char> = text.chars().collect();
    let start = range.start.min(chars.len());
    let end = range.end.min(chars.len()).max(start);
    let mut out: String = chars[..start].iter().collect();
    out.push_str(new_text);
    out.extend(chars[end..].iter());

    let inserted = new_text.chars().count();
    let cursor = start + inserted;
    let marked = mark_new.then_some(start..cursor);
    EditResult {
        text: out,
        cursor,
        marked,
    }
}

/// 应用一次 IME 提交（`replace_text_in_range` 的语义）：替换后清除组字区。
pub fn commit_replacement(text: &str, range: Range<usize>, new_text: &str) -> EditResult {
    replace_range(text, range, new_text, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_indices_account_for_cjk_width() {
        // 中文是 1 个 code unit，emoji 是 2 个（代理对）
        assert_eq!(char_to_utf16("中文", 1), 1);
        assert_eq!(char_to_utf16("a😀b", 2), 3); // a(1) + 😀(2)
        assert_eq!(utf16_to_char("a😀b", 3), 2);
    }

    #[test]
    fn utf16_roundtrip_is_stable() {
        let text = "hello 中文 😀 end";
        let chars = text.chars().count();
        for index in 0..=chars {
            let utf16 = char_to_utf16(text, index);
            assert_eq!(utf16_to_char(text, utf16), index, "index={index}");
        }
    }

    #[test]
    fn index_inside_surrogate_pair_does_not_split() {
        // 落在 emoji 代理对中间时，应退回该字符之前，而不是造出半个字符
        let text = "a😀b";
        let inside = char_to_utf16(text, 1) + 1; // 代理对的第二个 code unit
        assert_eq!(utf16_to_char(text, inside), 1);
    }

    #[test]
    fn replace_mid_text_and_place_cursor() {
        let result = replace_range("helo", 3..3, "l", false);
        assert_eq!(result.text, "hello");
        assert_eq!(result.cursor, 4);
        assert!(result.marked.is_none());
    }

    #[test]
    fn replace_over_selection_deletes_it() {
        let result = replace_range("hello world", 5..11, "", false);
        assert_eq!(result.text, "hello");
        assert_eq!(result.cursor, 5);
    }

    #[test]
    fn marked_range_covers_inserted_text() {
        // IME 组合：「zhong」作为组字内容插入，光标在末尾，组字区覆盖它
        let result = replace_range("", 0..0, "zhong", true);
        assert_eq!(result.text, "zhong");
        assert_eq!(result.marked, Some(0..5));
        assert_eq!(result.cursor, 5);
    }

    #[test]
    fn commit_clears_marked_and_replaces_previous_composition() {
        // 先组合出 "zhong"，再用「中」替换整个组字区
        let composed = replace_range("", 0..0, "zhong", true);
        let committed = commit_replacement(&composed.text, 0..5, "中");
        assert_eq!(committed.text, "中");
        assert!(committed.marked.is_none(), "上屏后不应再有组字区");
        assert_eq!(committed.cursor, 1);
    }

    #[test]
    fn replace_in_middle_of_cjk_is_safe() {
        let result = replace_range("中文", 1..1, "X", false);
        assert_eq!(result.text, "中X文");
        assert_eq!(result.cursor, 2);
    }

    /// IME 完整一轮：组合 → 继续组合 → 上屏。
    ///
    /// 这条覆盖 `replace_and_mark_text_in_range` 与 `replace_text_in_range`
    /// 交替调用的典型序列（中文输入法的真实行为）。
    #[test]
    fn composition_then_commit_sequence() {
        // 1) 开始组合「z」
        let a = replace_range("", 0..0, "z", true);
        assert_eq!(a.text, "z");
        assert_eq!(a.marked, Some(0..1));
        // 2) 继续组合「zhong」——替换整个组字区
        let b = replace_range(&a.text, 0..1, "zhong", true);
        assert_eq!(b.text, "zhong");
        assert_eq!(b.marked, Some(0..5), "组字区应覆盖新内容");
        // 3) 上屏「中」——替换组字区并清除标记
        let c = commit_replacement(&b.text, 0..5, "中");
        assert_eq!(c.text, "中");
        assert_eq!(c.marked, None, "上屏后不应残留组字区");
        assert_eq!(c.cursor, 1);
    }

    #[test]
    fn out_of_order_range_is_clamped() {
        // end < start 时夹紧，不 panic（范围来自运行时，不是字面量）
        let start = 2usize;
        let end = 1usize;
        let result = replace_range("abc", start..end, "X", false);
        assert_eq!(result.text, "abXc");
    }

    #[test]
    fn range_beyond_text_is_clamped() {
        let result = replace_range("ab", 1..99, "X", false);
        assert_eq!(result.text, "aX");
    }
}
