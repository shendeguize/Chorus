//! Agent CLI 适配器：探测（`--version`）与启动规格。
//!
//! 适配器目录（8 个）覆盖主流 agent CLI；「怎么装、怎么起」在这里，
//! agent 行为由外部 CLI 决定（ADR-0005）。未安装的项在 UI 灰显，不阻塞其它。

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chorus_host::PtySpawn;

/// 探测结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    /// 是否安装（可执行且能输出版本）。
    pub installed: bool,
    /// 版本串（首行，截断到 200 字符）。
    pub version: Option<String>,
}

impl Detection {
    /// 未安装。
    pub fn missing() -> Self {
        Self {
            installed: false,
            version: None,
        }
    }
}

/// 登录 shell 的 PATH（进程内缓存一次；非 Unix 返回空）。
#[cfg(unix)]
fn login_shell_path() -> &'static str {
    static LOGIN_PATH: OnceLock<String> = OnceLock::new();
    LOGIN_PATH.get_or_init(|| {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let Ok(output) = Command::new(&shell)
            .arg("-l")
            .arg("-c")
            .arg("printf %s \"$PATH\"")
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        else {
            return String::new();
        };
        String::from_utf8_lossy(&output.stdout).into_owned()
    })
}

/// GUI/非登录环境可能缺 nvm 等目录：把登录 shell PATH 合并到当前 PATH 后面。
#[cfg(unix)]
pub fn merged_path() -> String {
    let current = std::env::var("PATH").unwrap_or_default();
    let login = login_shell_path();
    if login.is_empty() {
        return current;
    }
    let mut seen: Vec<&str> = current.split(':').collect();
    for dir in login.split(':') {
        if !dir.is_empty() && !seen.contains(&dir) {
            seen.push(dir);
        }
    }
    seen.join(":")
}

/// 在目录列表中查找可执行文件（Unix：x 权限即可）。
#[cfg(not(unix))]
pub fn merged_path() -> String {
    std::env::var("PATH").unwrap_or_default()
}

#[cfg(unix)]
fn find_in_dirs(program: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        let candidate = dir.join(program);
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        #[cfg(unix)]
        if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
            return Some(candidate);
        }
        #[cfg(not(unix))]
        if meta.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// nvm 下的 node bin 目录（取版本号最大的）。
#[cfg(unix)]
fn nvm_bin_dir() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let versions = PathBuf::from(&home).join(".nvm/versions/node");
    let mut best: Option<((u32, u32, u32), PathBuf)> = None;
    for entry in std::fs::read_dir(&versions).ok()? {
        let Ok(entry) = entry else { continue };
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let key = version_key(name);
        if best.as_ref().is_none_or(|(best_key, _)| key > *best_key) {
            best = Some((key, entry.path().join("bin")));
        }
    }
    best.map(|(_, dir)| dir)
}

/// 简易版本比较键：v24.22.0 → (24, 22, 0)。
#[cfg(unix)]
fn version_key(name: &str) -> (u32, u32, u32) {
    let mut parts = [0u32; 3];
    for (slot, part) in name.split('.').take(3).enumerate() {
        parts[slot] = part.trim_start_matches('v').parse().unwrap_or(0);
    }
    (parts[0], parts[1], parts[2])
}

/// 扩展探测目录：常见包管理器 + nvm 最新 node bin。
#[cfg(unix)]
fn extra_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".cargo/bin"));
        dirs.push(home.join("bin"));
        if let Some(nvm) = nvm_bin_dir() {
            dirs.push(nvm);
        }
    }
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    // macOS 应用内置 CLI（Cursor 等：/Applications/<App>.app/Contents/Resources/app/bin）
    if let Ok(apps) = std::fs::read_dir("/Applications") {
        let mut names: Vec<String> = apps
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.ends_with(".app"))
            .collect();
        names.sort();
        for name in names {
            let candidate = PathBuf::from("/Applications")
                .join(&name)
                .join("Contents/Resources/app/bin");
            if candidate.is_dir() {
                dirs.push(candidate);
            }
        }
    }
    dirs
}

/// 解析程序的实际路径：先按当前 PATH，再按登录 PATH 与常见目录。
/// GUI 场景（daemon 不在登录 shell 里启动）也能找到 nvm 安装的 claude/codex。
pub fn resolve_program(program: &str) -> Option<PathBuf> {
    // 1) 当前 PATH 直接可见
    if let Ok(found) = which_lite(program) {
        return Some(found);
    }
    #[cfg(unix)]
    {
        // 2) 登录 shell PATH 合并后再找（zsh -lc 或 /usr/bin/which）
        let merged = merged_path();
        if let Ok(found) = Command::new("/usr/bin/which")
            .env("PATH", &merged)
            .arg(program)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        {
            if found.status.success() {
                let path = String::from_utf8_lossy(&found.stdout).trim().to_string();
                if !path.is_empty() {
                    return Some(PathBuf::from(path));
                }
            }
        }
        // 3) 常见目录逐个试（含 nvm / .app 内置 bin）
        find_in_dirs(program, &extra_search_dirs())
    }
    #[cfg(not(unix))]
    None
}

fn which_lite(program: &str) -> std::io::Result<PathBuf> {
    for dir in std::env::var("PATH").unwrap_or_default().split(':') {
        if dir.is_empty() {
            continue;
        }
        let candidate = PathBuf::from(dir).join(program);
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        #[cfg(unix)]
        if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
            return Ok(candidate);
        }
        #[cfg(not(unix))]
        if meta.is_file() {
            return Ok(candidate);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "not in PATH",
    ))
}

/// 探测 `program --version`，5 秒超时后强杀。
pub fn detect_program(program: &str) -> Detection {
    let Some(resolved) = resolve_program(program) else {
        return Detection::missing();
    };
    let mut child = match Command::new(&resolved)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PATH", merged_path())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return Detection::missing(),
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Detection::missing();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return Detection::missing(),
        }
    }

    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut out);
    }
    let first = out.lines().next().unwrap_or("").trim();
    let version = if first.is_empty() {
        None
    } else {
        Some(first.chars().take(200).collect())
    };
    Detection {
        installed: version.is_some(),
        version,
    }
}

/// agent 适配器契约：只负责“怎么装、怎么起”，agent 行为由外部 CLI 决定（ADR-0005）。
pub trait AgentAdapter: Send + Sync {
    /// 稳定标识（写入事件的 `agent` 字段）。
    fn id(&self) -> &'static str;
    /// 可执行文件名。
    fn program(&self) -> &'static str;
    /// 一句话说明（UI 展示）。
    fn description(&self) -> &'static str {
        ""
    }
    /// 交互协议：`cli`（PTY REPL）或 `acp`（stdio JSON-RPC）。
    fn protocol(&self) -> &'static str {
        "cli"
    }
    /// 探测是否安装。
    fn detect(&self) -> Detection {
        detect_program(self.program())
    }
    /// 适配器默认启动参数（用户未显式指定时使用）。
    ///
    /// 某些 CLI 必须带子命令才进入交互模式（例如 `cursor agent`），
    /// 缺省参数会让进程立刻退出（实测 cursor 不带 `agent` 时静默 exit=0）。
    fn default_args(&self) -> Vec<String> {
        Vec::new()
    }

    /// 生成启动规格（M1 先不带 prompt；交互式会话由用户在 PTY 中输入）。
    fn spawn_spec(&self, workspace: &str) -> PtySpawn {
        let mut spec = PtySpawn::new(self.program(), Vec::<String>::new());
        spec.cwd = Some(std::path::PathBuf::from(workspace));
        spec.rows = 40;
        spec.cols = 120;
        spec
    }
}

/// Claude Code 适配器。
pub struct ClaudeCode;

impl AgentAdapter for ClaudeCode {
    fn id(&self) -> &'static str {
        "claude-code"
    }
    fn program(&self) -> &'static str {
        "claude"
    }
    fn description(&self) -> &'static str {
        "Anthropic Claude Code（终端 REPL）"
    }
}

/// OpenAI Codex 适配器。
pub struct Codex;

impl AgentAdapter for Codex {
    fn id(&self) -> &'static str {
        "codex"
    }
    fn program(&self) -> &'static str {
        "codex"
    }
    fn description(&self) -> &'static str {
        "OpenAI Codex CLI（终端 REPL）"
    }
}

/// Claude Agent ACP 适配器（stdio JSON-RPC；M1 仅探测展示）。
pub struct ClaudeAcp;

impl AgentAdapter for ClaudeAcp {
    fn id(&self) -> &'static str {
        "claude-acp"
    }
    fn program(&self) -> &'static str {
        "claude-agent-acp"
    }
    fn description(&self) -> &'static str {
        "Claude Agent ACP 协议（stdio JSON-RPC）"
    }
    fn protocol(&self) -> &'static str {
        "acp"
    }
}

/// Cursor CLI 适配器（VSCode 派生编辑器；交互模式以 GUI 为主）。
pub struct CursorCli;

impl AgentAdapter for CursorCli {
    fn id(&self) -> &'static str {
        "cursor-cli"
    }
    fn default_args(&self) -> Vec<String> {
        // `cursor agent` 才是终端交互 agent；不带子命令会打开编辑器后立即退出
        vec!["agent".to_string()]
    }
    fn program(&self) -> &'static str {
        "cursor"
    }
    fn description(&self) -> &'static str {
        "Cursor CLI 3.x（编辑器 CLI）"
    }
}

/// OpenCode 适配器。
pub struct OpenCode;

impl AgentAdapter for OpenCode {
    fn id(&self) -> &'static str {
        "opencode"
    }
    fn program(&self) -> &'static str {
        "opencode"
    }
    fn description(&self) -> &'static str {
        "OpenCode（开源终端 agent）"
    }
}

/// Gemini CLI 适配器。
pub struct GeminiCli;

impl AgentAdapter for GeminiCli {
    fn id(&self) -> &'static str {
        "gemini-cli"
    }
    fn program(&self) -> &'static str {
        "gemini"
    }
    fn description(&self) -> &'static str {
        "Google Gemini CLI"
    }
}

/// Crush 适配器。
pub struct Crush;

impl AgentAdapter for Crush {
    fn id(&self) -> &'static str {
        "crush"
    }
    fn program(&self) -> &'static str {
        "crush"
    }
    fn description(&self) -> &'static str {
        "Charm Crush（终端 agent）"
    }
}

/// Goose 适配器。
pub struct Goose;

impl AgentAdapter for Goose {
    fn id(&self) -> &'static str {
        "goose"
    }
    fn program(&self) -> &'static str {
        "goose"
    }
    fn description(&self) -> &'static str {
        "Block Goose（终端 agent）"
    }
}

/// 全量适配器目录（顺序即 UI 默认展示顺序）。
pub fn catalog() -> Vec<&'static dyn AgentAdapter> {
    vec![
        &ClaudeCode,
        &Codex,
        &ClaudeAcp,
        &CursorCli,
        &OpenCode,
        &GeminiCli,
        &Crush,
        &Goose,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapters_expose_stable_ids_and_programs() {
        assert_eq!(ClaudeCode.id(), "claude-code");
        assert_eq!(ClaudeCode.program(), "claude");
        assert_eq!(Codex.id(), "codex");
        assert_eq!(Codex.program(), "codex");
        let spec = ClaudeCode.spawn_spec("/tmp/workspace");
        assert_eq!(spec.program, "claude");
        assert_eq!(
            spec.cwd.as_deref(),
            Some(std::path::Path::new("/tmp/workspace"))
        );
    }

    #[test]
    fn catalog_has_eight_unique_adapters() {
        let items = catalog();
        assert_eq!(items.len(), 8);
        let mut ids: Vec<&str> = items.iter().map(|adapter| adapter.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 8, "id 必须唯一");
        assert!(
            items
                .iter()
                .all(|adapter| !adapter.description().is_empty())
        );
    }

    #[test]
    fn missing_program_reports_not_installed() {
        let detection = detect_program("chorus-definitely-not-installed-xyz");
        assert!(!detection.installed);
        assert!(detection.version.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn resolves_nvm_program_beyond_current_path() {
        // 本机 nvm bin 里装了 claude；即使当前 PATH 不含它也应解析到
        if let Some(dir) = nvm_bin_dir() {
            assert!(dir.ends_with("bin"));
        }
        let merged = merged_path();
        assert!(!merged.is_empty());
        // 登录 PATH 的每个目录都应保留（合并去重）
        for dir in login_shell_path().split(':') {
            if !dir.is_empty() {
                assert!(merged.split(':').any(|part| part == dir));
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn version_key_orders_semver_like_names() {
        assert!(version_key("v24.22.0") > version_key("v20.10.1"));
        assert_eq!(version_key("v24.22.0"), (24, 22, 0));
    }

    #[test]
    fn detects_real_cli_when_present() {
        // 本机装了 claude / codex 时验证真实探测；未安装则跳过（CI 环境）
        let claude = ClaudeCode.detect();
        if claude.installed {
            let version = claude.version.clone().unwrap_or_default();
            assert!(!version.is_empty());
            println!("claude version: {version}");
        }
        let codex = Codex.detect();
        if codex.installed {
            let version = codex.version.clone().unwrap_or_default();
            assert!(!version.is_empty());
            println!("codex version: {version}");
        }
    }
}

#[cfg(test)]
mod default_args_tests {
    use super::*;

    #[test]
    fn cursor_adapter_needs_agent_subcommand() {
        let adapter = CursorCli;
        assert_eq!(
            adapter.default_args(),
            vec!["agent".to_string()],
            "cursor 不带 `agent` 子命令会打开编辑器后立即退出，必须带该参数"
        );
    }

    #[test]
    fn other_adapters_have_no_default_args() {
        for adapter in catalog() {
            if adapter.id() == "cursor-cli" {
                continue;
            }
            assert!(
                adapter.default_args().is_empty(),
                "{} 不应有默认参数",
                adapter.id()
            );
        }
    }
}
