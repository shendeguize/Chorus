//! 会话「承载协议」一致性审计。
//!
//! 背景：ACP 支持曾在两个不同入口各出一次问题：
//! - `create` 路径把 ACP agent 当 PTY 启动（v0.7.0 修复）
//! - `resume` 路径同样把它当 PTY 启动（v0.7.3 修复）
//!
//! 本测试把「协议必须被持久化、且在每条派生路径上被遵守」变成机器可验证的约束，
//! 避免同类缺陷第三次出现。

use chorus_core::session::SessionManager;
use chorus_host::PtySpawn;

fn tmp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "chorus-proto-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 会话元信息必须记录承载协议，否则 resume 无法选择正确后端。
#[test]
fn session_meta_records_protocol() {
    let dir = tmp_dir("meta");
    let manager = SessionManager::new(&dir).expect("manager");
    let mut spec = PtySpawn::new("sh", ["-c", "sleep 5"]);
    spec.cwd = Some(std::env::temp_dir());
    let id = manager
        .create(spec, "shell", "/tmp")
        .expect("create session");
    let raw = std::fs::read_to_string(dir.join(format!("{id}.meta.json"))).expect("meta 文件");
    assert!(
        raw.contains("\"protocol\""),
        "meta.json 必须记录 protocol 字段（否则 resume 会选错后端）: {raw}"
    );
    assert!(raw.contains("\"cli\""), "PTY 会话协议应为 cli: {raw}");
}

/// 旧版本 meta（无 protocol 字段）必须能读，且回落为 cli ——
/// 否则升级后所有历史会话都无法 resume。
#[test]
fn legacy_meta_without_protocol_is_readable() {
    let dir = tmp_dir("legacy");
    let manager = SessionManager::new(&dir).expect("manager");
    let mut spec = PtySpawn::new("sh", ["-c", "sleep 5"]);
    spec.cwd = Some(std::env::temp_dir());
    let id = manager.create(spec, "shell", "/tmp").expect("create");
    // 手工删掉 protocol 字段，模拟旧版本写入的 meta
    let path = dir.join(format!("{id}.meta.json"));
    let raw = std::fs::read_to_string(&path).expect("read");
    let mut value: serde_json::Value = serde_json::from_str(&raw).expect("json");
    value.as_object_mut().expect("object").remove("protocol");
    std::fs::write(&path, serde_json::to_string(&value).expect("ser")).expect("write");
    std::mem::forget(manager);

    let reopened = SessionManager::new(&dir).expect("重新打开");
    let interrupted = reopened.interrupted().expect("interrupted");
    assert!(
        interrupted.iter().any(|row| row.id == id),
        "旧 meta 应被识别为中断会话"
    );
    let resumed = reopened.resume(&id).expect("旧 meta 应可 resume");
    assert_ne!(resumed, id);
}

/// resume 必须按 meta 里的协议选后端：ACP 会话恢复后应仍是 ACP（有握手输出），
/// 而不是被当成 PTY 启动的空会话。
#[test]
fn resume_preserves_acp_backend() {
    if chorus_plugins_official::agents::catalog()
        .into_iter()
        .find(|adapter| adapter.id() == "claude-acp")
        .map(|adapter| !adapter.detect().installed)
        .unwrap_or(true)
    {
        eprintln!("跳过：未安装 claude-agent-acp");
        return;
    }
    let dir = tmp_dir("acp");
    let workspace = std::env::temp_dir().join(format!("chorus-acp-ws-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&workspace);
    let id = {
        let manager = SessionManager::new(&dir).expect("manager");
        let session = chorus_core::acp::AcpSession::spawn(
            "claude-agent-acp",
            &workspace.display().to_string(),
        )
        .expect("启动 ACP");
        let mut spec = PtySpawn::new("claude-agent-acp", Vec::<String>::new());
        spec.cwd = Some(workspace.clone());
        let id = manager
            .create_with_backend_protocol(
                Box::new(session),
                &spec,
                "claude-acp",
                &workspace.display().to_string(),
                "acp",
            )
            .expect("创建 ACP 会话");
        std::mem::forget(manager); // 模拟 daemon 被 kill
        id
    };
    let raw = std::fs::read_to_string(dir.join(format!("{id}.meta.json"))).expect("meta");
    assert!(
        raw.contains("\"acp\""),
        "ACP 会话的 meta 必须记录 acp: {raw}"
    );

    let reopened = SessionManager::new(&dir).expect("重新打开");
    let resumed = reopened.resume(&id).expect("resume ACP");
    let resumed_raw =
        std::fs::read_to_string(dir.join(format!("{resumed}.meta.json"))).expect("meta2");
    assert!(
        resumed_raw.contains("\"acp\""),
        "resume 出的会话必须仍是 acp 协议（否则会变成无输出的空会话）: {resumed_raw}"
    );
    let _ = reopened.terminate(&resumed);
}
