//! 审计日志的公共写入与保留策略。
//!
//! 所有审计文件都是 JSONL；超过上限时保留最近一半，避免无限增长。
//! 上限可用环境变量 `CHORUS_AUDIT_MAX_BYTES` 覆盖（默认 1 MiB）。

use std::io::Write;
use std::path::Path;

/// 默认审计文件上限（1 MiB）。
pub const DEFAULT_MAX_BYTES: u64 = 1024 * 1024;

/// 审计文件上限：优先环境变量，非法值回退默认。
pub fn max_bytes() -> u64 {
    std::env::var("CHORUS_AUDIT_MAX_BYTES")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_MAX_BYTES)
}

/// 追加一行 JSONL；超限时裁剪为最近一半（保留末尾换行）。
pub fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    append_line_with_limit(path, line, max_bytes())
}

/// 以指定上限追加一行（测试/调优用）。
pub fn append_line_with_limit(path: &Path, line: &str, limit: u64) -> std::io::Result<()> {
    if let Ok(meta) = std::fs::metadata(path) {
        let incoming = (line.len() + 1) as u64;
        if meta.len() + incoming > limit {
            if let Ok(raw) = std::fs::read_to_string(path) {
                let lines: Vec<&str> = raw.lines().collect();
                let keep = (lines.len() / 2).max(1);
                let keep: Vec<&str> = lines[lines.len().saturating_sub(keep)..].to_vec();
                let mut truncated = keep.join("\n");
                truncated.push('\n');
                let _ = std::fs::write(path, truncated);
            }
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{line}")
}

/// 读取 JSONL 行（解析失败的行跳过）。
pub fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .map(|raw| raw.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// 读取并解析 JSONL。
pub fn read_json(path: &Path) -> Vec<serde_json::Value> {
    read_lines(path)
        .iter()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_line_truncates_when_over_limit() {
        let dir = std::env::temp_dir().join(format!("audit-ret-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("a.log");
        for index in 0..20 {
            let line = format!("{{\"n\":{index},\"pad\":\"{}\"}}", "x".repeat(20));
            append_line_with_limit(&path, &line, 300).expect("append");
        }
        let raw = std::fs::read_to_string(&path).expect("read");
        assert!(raw.len() <= 300, "审计文件应被裁剪: {} bytes", raw.len());
        let last = raw.lines().last().expect("last");
        assert!(last.contains("\"n\":19"), "应保留最近记录: {last}");
        assert!(!raw.contains("\"n\":0,"), "旧记录应被丢弃");
        std::fs::remove_dir_all(dir).ok();
    }
}
