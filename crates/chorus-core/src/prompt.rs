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
        if best
            .as_ref()
            .is_none_or(|current| cleaned.len() > current.len())
        {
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
            trust_hint()
        }),
        (Some(_), None) => Some(trust_hint()),
        (None, Some(_)) => Some(login_hint(text)),
        (None, None) => None,
    }
}

fn trust_hint() -> String {
    "agent 在询问是否信任目录：按 i 输入回答后回车（如 1/2 或 y）".into()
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
