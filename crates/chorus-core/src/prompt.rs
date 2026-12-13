//! 交互式 CLI 的前置提示识别（信任目录 / 登录），供 TUI 与桌面共用。
//!
//! 这些提示来自 agent CLI 的终端画面，常被光标控制序列拆散、被终端宽度折行。
//! 因此这里统一做两件事：
//! 1. 去掉 ANSI 转义、只留小写字母数字后再匹配关键词（跨「空格/控制序列」）
//! 2. 登录链接用 [`chorus_term::reflow_urls`] 把**折行断开的长 URL 拼回一行**，
//!    否则用户既点不了也复制不全（cursor-agent 的登录链接实测就是这种情况）

use chorus_term::reflow_urls;

/// 只保留小写字母与数字，便于跨「空格/控制序列」匹配。
pub fn normalize(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// 从屏幕文本判断「怎么中断这个 agent」。
///
/// 各家不同：claude 提示 `esc to interrupt`，多数 CLI 是 Ctrl+C。
/// 硬编码 Ctrl+C 会让用户按了没反应（实测 claude 就是 esc）。
pub fn interrupt_key_hint(text: &str) -> &'static str {
    let plain = normalize(text);
    if plain.contains("esctointerrupt") || plain.contains("esctostop") {
        "Esc"
    } else {
        "Ctrl+C"
    }
}

/// 判断一个 URL 是否像「登录链接」。
///
/// 不能见到 URL 就当成登录链接：agent 的输出里经常夹带文档链接
/// （实测 claude 的账单说明里有 `code.claude.com/docs/...`，
/// 导致状态栏误报「需要登录」）。
pub fn looks_like_login_url(url: &str) -> bool {
    let lower = url.to_lowercase();
    const LOGIN_HINTS: &[&str] = &[
        "login",
        "log-in",
        "signin",
        "sign-in",
        "authorize",
        "oauth",
        "auth/",
        "/auth",
        "sso",
        "device-code",
        "challenge=",
        "redirect_uri",
    ];
    LOGIN_HINTS.iter().any(|hint| lower.contains(hint))
}

/// 从屏幕文本中提取最长的 http(s) 链接（会先把折行拼接回去）。
pub fn extract_url(text: &str) -> Option<String> {
    let reflowed = reflow_urls(text);
    let mut best: Option<String> = None;
    for token in reflowed.split_whitespace() {
        if !(token.starts_with("https://") || token.starts_with("http://")) || token.len() <= 16 {
            continue;
        }
        let cleaned: String = token
            .trim_end_matches(['│', ')', ',', '.', ';', '"', '\''])
            .to_string();
        // 优先「像登录链接」的 URL：屏幕上常同时有登录链接与文档链接，
        // 只按长度取最长会选中文档链接，用户复制后根本登不进去（实测场景）。
        let better = match best.as_ref() {
            None => true,
            Some(current) => {
                let current_is_login = looks_like_login_url(current);
                let candidate_is_login = looks_like_login_url(&cleaned);
                match (current_is_login, candidate_is_login) {
                    (false, true) => true,
                    (true, false) => false,
                    _ => cleaned.len() > current.len(),
                }
            }
        };
        if better {
            best = Some(cleaned);
        }
    }
    best
}

/// 识别 CLI 前置提示，返回给用户的可操作文案。
///
/// 多个提示同时出现时，取文本中**最后出现**的那个（最能代表当前屏幕）。
pub fn detect_hint(text: &str) -> Option<String> {
    let plain = normalize(text);
    let last_pos = |patterns: &[&str]| patterns.iter().filter_map(|p| plain.rfind(p)).max();
    let trust = last_pos(&["trustthisfolder", "doyoutrust", "quicksafetycheck"]);
    let login = last_pos(&[
        "selectloginmethod",
        "logini",
        "signin",
        "authenticate",
        "pressanykeytologin",
    ]);
    match (trust, login) {
        // 两个提示都在：取最后出现的那个（最能代表当前屏幕）
        (Some(t), Some(l)) => Some(if l > t {
            login_hint(text)
        } else {
            trust_hint(text)
        }),
        (Some(_), None) => Some(trust_hint(text)),
        (None, Some(_)) => Some(login_hint(text)),
        (None, None) => None,
    }
}

fn trust_hint(text: &str) -> String {
    // 信任提示的作答方式各 agent 不同：有的要输入 1/2 或 y，
    // 有的只能方向键选择后回车。不要硬编码其中一种 ——
    // 硬编码会让用户按提示操作却失败（实测 claude 就是方向键式）。
    let plain = normalize(text);
    if plain.contains("entertoconfirm") || plain.contains("esctocancel") {
        "agent 在询问是否信任目录：用 ↑/↓ 选中「Yes」后回车（Esc 会取消退出）".into()
    } else {
        "agent 在询问是否信任目录：按 i 输入回答后回车（如 1/2 或 y）".into()
    }
}

fn login_hint(text: &str) -> String {
    match extract_url(text) {
        Some(url) => format!("agent 需要登录：在浏览器打开 {url}"),
        None => "agent 需要登录：按 i 输入后回车，或先在该终端完成登录".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_url_wins_over_a_longer_docs_url() {
        // 屏幕上同时有登录链接与更长的文档链接时，必须选登录链接
        let screen = concat!(
            "Please sign in to continue. ",
            "https://cursor.com/loginDeepControl?challenge=abc&uuid=xyz ",
            "Docs: https://code.claude.com/docs/en/auto-mode-classifier-billing"
        );
        let url = extract_url(screen).unwrap_or_default();
        assert!(
            url.contains("loginDeepControl"),
            "应优先选登录链接，实际选到: {url}"
        );
    }

    #[test]
    fn plain_longest_url_still_returned_when_no_login_marker() {
        let screen = "see https://example.com/a and https://example.com/longer/path here";
        let url = extract_url(screen).unwrap_or_default();
        assert!(url.ends_with("longer/path"), "无登录特征时仍取最长: {url}");
    }

    #[test]
    fn interrupt_key_follows_the_screen() {
        // claude 的屏幕写着 "esc to interrupt"：只提示 Ctrl+C 会让用户按了没反应
        assert_eq!(
            interrupt_key_hint("  ⏵⏵ auto mode on · esc to interrupt"),
            "Esc"
        );
        assert_eq!(interrupt_key_hint("press Esc to stop"), "Esc");
        // 没有这类提示时退回 Ctrl+C（终端通用语义）
        assert_eq!(interrupt_key_hint("just a normal prompt"), "Ctrl+C");
    }

    #[test]
    fn trust_hint_matches_arrow_key_ui() {
        // 方向键式信任页（claude）：提示不能写成「按 i 输入 1/2 或 y」
        let arrow =
            detect_hint("Quick safety check: Enter to confirm · Esc to cancel").unwrap_or_default();
        assert!(arrow.contains("↑/↓"), "应提示方向键选择：{arrow}");
        // 输入式信任页仍然保留原提示
        let typed = detect_hint("Do you trust this folder? [1] yes [2] no").unwrap_or_default();
        assert!(typed.contains("按 i"), "应提示输入回答：{typed}");
    }

    #[test]
    fn docs_url_is_not_a_login_hint() {
        // 实测 claude 的账单说明会带这个链接；见到 URL 就喊「需要登录」是误报
        assert!(!looks_like_login_url(
            "https://code.claude.com/docs/en/auto-mode-classifier-billing"
        ));
        assert!(!looks_like_login_url(
            "https://github.com/shendeguize/Chorus"
        ));
        assert!(!looks_like_login_url("https://example.com/blog/post"));
    }

    #[test]
    fn real_login_urls_are_recognised() {
        for url in [
            "https://cursor.com/loginDeepControl?challenge=abc&uuid=1",
            "https://accounts.example.com/oauth/authorize?client_id=x",
            "https://console.aws.amazon.com/device-code",
            "https://sso.company.com/signin",
        ] {
            assert!(looks_like_login_url(url), "应识别为登录链接: {url}");
        }
    }

    #[test]
    fn detects_trust_prompt() {
        assert!(
            detect_hint("Quick safety check: do you trust this folder?")
                .unwrap()
                .contains("信任")
        );
    }

    #[test]
    fn detects_login_with_wrapped_url() {
        let text = "Signing in with the browser...\nhttps://cursor.com/loginDeepControl?challenge=ABC\n&uuid=123&mode=login\nPress q to show a QR code";
        let hint = detect_hint(text).expect("应识别登录提示");
        assert!(
            hint.contains("https://cursor.com/loginDeepControl?challenge=ABC&uuid=123&mode=login"),
            "登录链接应拼回完整形式: {hint}"
        );
    }

    #[test]
    fn detects_login_without_url() {
        let hint = detect_hint("Select login method: 1) browser").unwrap();
        assert!(hint.contains("登录"));
        assert!(!hint.contains("https://"));
    }

    #[test]
    fn returns_none_for_plain_output() {
        assert!(detect_hint("test result: ok. 150 passed").is_none());
    }

    #[test]
    fn picks_later_signal() {
        // 信任在前、登录在后 → 应给登录提示
        let text = "do you trust this folder?\nSelect login method: 1) browser";
        assert!(detect_hint(text).unwrap().contains("登录"));
    }
}
