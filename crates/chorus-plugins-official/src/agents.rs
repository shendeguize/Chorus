//! Agent CLI 适配器：探测（`--version`）与启动规格。

use std::io::Read;
use std::process::{Command, Stdio};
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

/// 探测 `program --version`，5 秒超时后强杀。
pub fn detect_program(program: &str) -> Detection {
    let mut child = match Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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
    /// 探测是否安装。
    fn detect(&self) -> Detection {
        detect_program(self.program())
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
    fn missing_program_reports_not_installed() {
        let detection = detect_program("chorus-definitely-not-installed-xyz");
        assert!(!detection.installed);
        assert!(detection.version.is_none());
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
