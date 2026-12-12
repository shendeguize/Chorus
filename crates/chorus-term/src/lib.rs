//! 终端仿真层：agent 的 TUI 依赖真实终端语义。
//!
//! 作用：
//! 1. 用 `vt100` 维护屏幕状态（供 UI 渲染/断言，而不是原始字节流）；
//! 2. 自动应答常见终端能力查询（DA1/DA2、DSR、kitty keyboard、XTVERSION、OSC 10/11 颜色），
//!    否则 CLI 会一直等待应答而不处理按键（见验证日志 V-26）。

#![forbid(unsafe_code)]

use std::num::NonZeroU16;

use vt100::{Parser, Screen};

/// 终端仿真器：喂入 PTY 输出，产出应回写给 PTY 的应答。
pub struct Emulator {
    rows: NonZeroU16,
    cols: NonZeroU16,
    parser: Parser,
    /// 跨分片的查询残留（避免查询被 PTY 分片切断导致漏答）。
    carry: Vec<u8>,
}

impl Emulator {
    /// 创建 `rows x cols` 的仿真终端。
    pub fn new(rows: u16, cols: u16) -> Self {
        let rows = NonZeroU16::new(rows).unwrap_or(NonZeroU16::MIN);
        let cols = NonZeroU16::new(cols).unwrap_or(NonZeroU16::MIN);
        Self {
            rows,
            cols,
            parser: Parser::new(rows, cols, 0),
            carry: Vec::new(),
        }
    }

    /// 喂入一段 PTY 输出，返回需要回写给 PTY 的应答字节。
    pub fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        self.parser.process(data);
        let mut scan = std::mem::take(&mut self.carry);
        scan.extend_from_slice(data);
        let (replies, carry) = answer_queries(&scan, self.parser.screen());
        self.carry = carry;
        replies
    }

    /// 当前屏幕（供渲染/断言）。
    pub fn screen(&self) -> &Screen {
        self.parser.screen()
    }

    /// 当前屏幕的纯文本。
    pub fn screen_text(&self) -> String {
        self.parser.screen().contents()
    }

    /// 屏幕文本，但把**因终端折行而断开的长 URL**重新拼接成一行。
    ///
    /// 背景：登录链接常常超过终端宽度被硬折行，UI 里既不能点也无法完整复制。
    /// 这里在纯文本层做重排：若某行末尾是未闭合的 URL（行尾无空白且以 `://` 片段开头，
    /// 或续行紧接 URL 字符），则与下一行合并，直到 URL 结束。
    pub fn screen_text_reflowed(&self) -> String {
        reflow_urls(&self.screen_text())
    }

    /// 屏幕是否包含某段文本（大小写敏感）。
    pub fn contains(&self, needle: &str) -> bool {
        self.screen_text().contains(needle)
    }

    /// 调整尺寸。
    /// 当前终端尺寸（行, 列）。
    pub fn size(&self) -> (u16, u16) {
        (self.rows.get(), self.cols.get())
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.rows = NonZeroU16::new(rows).unwrap_or(NonZeroU16::MIN);
        self.cols = NonZeroU16::new(cols).unwrap_or(NonZeroU16::MIN);
        self.parser.set_size(self.rows, self.cols);
    }
}

/// 扫描终端查询并生成应答；返回（应答, 未完成的尾部残留）。
fn answer_queries(data: &[u8], screen: &Screen) -> (Vec<u8>, Vec<u8>) {
    let mut replies = Vec::new();
    let mut index = 0;
    let mut last_complete = 0;
    while index < data.len() {
        if data[index] != 0x1b {
            index += 1;
            continue;
        }
        // ESC ...
        let Some((consumed, reply)) = parse_sequence(&data[index..], screen) else {
            break; // 不完整，留作 carry
        };
        if let Some(reply) = reply {
            replies.extend_from_slice(&reply);
        }
        index += consumed;
        last_complete = index;
    }
    (replies, data[last_complete..].to_vec())
}

fn parse_sequence(data: &[u8], screen: &Screen) -> Option<(usize, Option<Vec<u8>>)> {
    // 至少 ESC + 一个字节
    if data.len() < 2 {
        return None;
    }
    match data[1] {
        b'[' => {
            // CSI ... final
            let mut index = 2;
            while index < data.len() {
                let byte = data[index];
                if (0x40..=0x7e).contains(&byte) {
                    let params = &data[2..index];
                    return Some((index + 1, csi_reply(params, byte, screen)));
                }
                index += 1;
            }
            None
        }
        b']' => {
            // OSC ... BEL 或 ST(ESC \)
            let mut index = 2;
            while index < data.len() {
                if data[index] == 0x07 {
                    let body = &data[2..index];
                    return Some((index + 1, osc_reply(body)));
                }
                if data[index] == 0x1b && index + 1 < data.len() && data[index + 1] == b'\\' {
                    let body = &data[2..index];
                    return Some((index + 2, osc_reply(body)));
                }
                index += 1;
            }
            None
        }
        b'P' => {
            // DCS ... ST
            let mut index = 2;
            while index + 1 < data.len() {
                if data[index] == 0x1b && data[index + 1] == b'\\' {
                    return Some((index + 2, None));
                }
                index += 1;
            }
            None
        }
        _ => Some((1, None)),
    }
}

fn csi_reply(params: &[u8], final_byte: u8, screen: &Screen) -> Option<Vec<u8>> {
    match final_byte {
        // DA1：主设备属性
        b'c' if params == b"" || params == b"0" => Some(b"\x1b[?62;22c".to_vec()),
        // DA2：二级设备属性
        b'c' if params.starts_with(b">") => Some(b"\x1b[>41;354;0c".to_vec()),
        // DSR 5：设备状态
        b'n' if params == b"5" => Some(b"\x1b[0n".to_vec()),
        // DSR 6：光标位置（1-based）
        b'n' if params == b"6" => {
            let (row, col) = screen.cursor_position();
            Some(format!("\x1b[{};{}R", row + 1, col + 1).into_bytes())
        }
        // kitty keyboard 查询：不支持
        b'u' if params == b"?" => Some(b"\x1b[?0u".to_vec()),
        // XTVERSION 查询
        b'q' if params == b">0" => Some(b"\x1bP>|XTerm(370)\x1b\\".to_vec()),
        _ => None,
    }
}

fn osc_reply(body: &[u8]) -> Option<Vec<u8>> {
    // OSC 7501;? 是某些 CLI（含 Claude Code）的终端探测查询；
    // 应答负载暂时用环境变量可配，便于实验不同终端标识。
    if body == b"7501;?" {
        let payload = std::env::var("CHORUS_OSC7501").unwrap_or_else(|_| "1".to_string());
        return Some(format!("\x1b]7501;{payload}\x07").into_bytes());
    }
    // OSC 10 = 前景色查询, OSC 11 = 背景色查询
    if body == b"10;?" {
        Some(b"\x1b]10;rgb:ffff/ffff/ffff\x07".to_vec())
    } else if body == b"11;?" {
        Some(b"\x1b]11;rgb:0000/0000/0000\x07".to_vec())
    } else {
        None
    }
}

/// 把被终端折行截断的 URL 重新拼回一行。
///
/// 判定规则（保守，避免误拼普通文本）：
/// - 行内出现 `http://` 或 `https://`，且该 URL 一直延续到行尾（行尾字符非空白）
/// - 后续行以 URL 合法字符开头，则视为同一 URL 的续行
pub fn reflow_urls(text: &str) -> String {
    fn is_url_char(c: char) -> bool {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '-' | '_'
                    | '.'
                    | '~'
                    | ':'
                    | '/'
                    | '?'
                    | '#'
                    | '['
                    | ']'
                    | '@'
                    | '!'
                    | '$'
                    | '&'
                    | '\''
                    | '('
                    | ')'
                    | '*'
                    | '+'
                    | ','
                    | ';'
                    | '='
                    | '%'
            )
    }
    let mut out: Vec<String> = Vec::new();
    let mut pending: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim_end();
        match pending.take() {
            Some(mut acc) => {
                // 续行：整行都是 URL 字符才算（避免把正文拼进 URL）
                let continuation: String =
                    trimmed.chars().take_while(|c| is_url_char(*c)).collect();
                if continuation.is_empty() {
                    out.push(acc);
                    out.push(line.to_string());
                } else {
                    acc.push_str(&continuation);
                    let rest = &trimmed[continuation.len()..];
                    if rest.is_empty() {
                        pending = Some(acc);
                    } else {
                        acc.push_str(rest);
                        out.push(acc);
                    }
                }
            }
            None => {
                out.push(line.to_string());
            }
        }
        // 判断本行（或刚合并的结果）末尾是否有未闭合 URL
        if pending.is_none()
            && let Some(last) = out.last()
            && let Some(pos) = last.rfind("https://").or_else(|| last.rfind("http://"))
        {
            let url = &last[pos..];
            if url.chars().all(is_url_char) && url.len() > 12 {
                let merged = out.pop().unwrap_or_default();
                pending = Some(merged);
            }
        }
    }
    if let Some(acc) = pending {
        out.push(acc);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_device_attributes_and_status() {
        let mut emu = Emulator::new(24, 80);
        let replies = emu.feed(b"hello\x1b[c world");
        assert!(
            replies.windows(3).any(|w| w == b"[?6"),
            "replies={replies:?}"
        );
        let replies = emu.feed(b"\x1b[5n");
        assert_eq!(replies, b"\x1b[0n");
    }

    #[test]
    fn answers_cursor_position() {
        let mut emu = Emulator::new(24, 80);
        emu.feed(b"\x1b[3;5H");
        let replies = emu.feed(b"\x1b[6n");
        assert_eq!(String::from_utf8_lossy(&replies), "\x1b[3;5R");
    }

    #[test]
    fn answers_kitty_and_xtversion_and_osc() {
        let mut emu = Emulator::new(24, 80);
        assert_eq!(emu.feed(b"\x1b[?u"), b"\x1b[?0u");
        assert!(emu.feed(b"\x1b[>0q").starts_with(b"\x1bP>|"));
        assert!(emu.feed(b"\x1b]11;?\x07").starts_with(b"\x1b]11;rgb:"));
    }

    #[test]
    fn split_query_is_answered_after_completion() {
        let mut emu = Emulator::new(24, 80);
        assert!(emu.feed(b"\x1b[5").is_empty());
        assert_eq!(emu.feed(b"n"), b"\x1b[0n");
    }

    #[test]
    fn maintains_screen_text() {
        let mut emu = Emulator::new(10, 40);
        emu.feed(b"first line\r\nsecond line");
        assert!(emu.contains("first line"));
        assert!(emu.screen_text().contains("second line"));
    }
}
