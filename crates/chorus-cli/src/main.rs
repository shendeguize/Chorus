//! chorus CLI：脚本化操作 daemon（会话、插件、设备）。
//!
//! 用法示例：
//! ```text
//! chorus-cli --socket /tmp/chorus.sock list
//! chorus-cli --tcp 127.0.0.1:7000 --token <t> create --program sh --agent shell --workspace /tmp
//! chorus-cli --socket /tmp/chorus.sock send <id> "hello\n"
//! chorus-cli --socket /tmp/chorus.sock tail <id> --timeout 5
//! ```

use std::io::Write;
use std::time::{Duration, Instant};

use chorus_client::DaemonClient;

/// 输出一行；写失败（如 stdout 被关闭）时静默忽略，避免 broken pipe panic。
macro_rules! outln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

/// 扫描本机常见的 daemon socket 位置，返回可连上的路径。
///
/// 用途：用户忘了 `--socket`（或路径写错）时，能直接指出「daemon 其实在那边」，
/// 而不是让人以为没启动、再起一个。
/// 非 Unix 平台没有 unix socket（走 --tcp），恒返回空。
/// `allow(dead_code)`：对应调用点在 `#[cfg(unix)]` 分支里，Windows 上不会用到它。
#[cfg(not(unix))]
#[allow(dead_code)]
fn find_running_daemons() -> Vec<String> {
    Vec::new()
}

#[cfg(unix)]
fn find_running_daemons() -> Vec<String> {
    let mut candidates: Vec<String> = vec!["/tmp/chorus.sock".to_string()];
    if let Ok(dir) = std::env::var("TMPDIR") {
        candidates.push(format!("{}/chorus.sock", dir.trim_end_matches('/')));
    }
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(format!("{home}/.chorus/chorus.sock"));
    }
    // 扫描 /tmp 与 TMPDIR 下形如 *.sock 的文件（限深度，避免遍历整个磁盘）
    let mut dirs: Vec<std::path::PathBuf> = vec![std::path::PathBuf::from("/tmp")];
    if let Ok(dir) = std::env::var("TMPDIR") {
        dirs.push(std::path::PathBuf::from(dir));
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().is_some_and(|e| e == "sock") {
                candidates.push(p.display().to_string());
            }
            // /tmp/d1/real.sock 这类一层子目录也扫
            if p.is_dir() {
                if let Ok(inner) = std::fs::read_dir(&p) {
                    for e2 in inner.flatten() {
                        let p2 = e2.path();
                        if p2.extension().is_some_and(|e| e == "sock") {
                            candidates.push(p2.display().to_string());
                        }
                    }
                }
            }
        }
    }
    candidates.sort();
    candidates.dedup();
    // 只靠 connect 成功不够：任意一个 unix socket 都能 connect。
    // 必须真的问一句 hello，确认对面是 Chorus（实测：/tmp 下别的工具的 rpc.sock
    // 也能 connect，会被误列为「正在运行的 daemon」）。
    candidates
        .into_iter()
        .filter(|c| match DaemonClient::connect_unix(c) {
            Ok(mut client) => client
                .call(serde_json::json!({"cmd": "doctor"}))
                .map(|v| {
                    // Chorus daemon 的 doctor 一定带 proto 与 checks
                    v.get("proto").is_some() && v.get("checks").is_some()
                })
                .unwrap_or(false),
            Err(_) => false,
        })
        .collect()
}

fn main() {
    if let Err(err) = run() {
        eprintln!("chorus-cli: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg_attr(not(unix), allow(unused_variables, unused_mut, unused_assignments))]
    let mut socket = Some("/tmp/chorus.sock".to_string());
    let mut tcp: Option<String> = None;
    let mut token: Option<String> = None;
    let mut json_out = false;
    let mut rest: Vec<String> = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--socket" => socket = iter.next(),
            "--tcp" => {
                tcp = iter.next();
                socket = None;
            }
            "--token" => token = iter.next(),
            "--json" => json_out = true,
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            other => {
                rest.push(other.to_string());
                rest.extend(iter.by_ref());
                break;
            }
        }
    }

    // 离线命令：不依赖 daemon，先于连接处理
    if let Some((cmd, cmd_args)) = rest.split_first() {
        match cmd.as_str() {
            "plugin-keygen" => {
                let mut seed = [0u8; 32];
                getrandom::fill(&mut seed).map_err(|_| "rng unavailable")?;
                let key = chorus_sign::signing_key_from_seed(&seed);
                outln!("seed={}", hex(&seed));
                outln!("pubkey={}", chorus_sign::public_key_hex(&key));
                return Ok(());
            }
            "plugin-sign" => {
                let wasm_path = flag(cmd_args, "--wasm").ok_or("plugin-sign 需要 --wasm <file>")?;
                let key_hex = flag(cmd_args, "--key").ok_or("plugin-sign 需要 --key <seed-hex>")?;
                let seed: [u8; 32] = decode_hex(&key_hex)
                    .and_then(|v| v.try_into().ok())
                    .ok_or("--key 需要 64 hex 字符（32 字节种子）")?;
                let bytes =
                    std::fs::read(&wasm_path).map_err(|e| format!("读取 {wasm_path} 失败: {e}"))?;
                let key = chorus_sign::signing_key_from_seed(&seed);
                outln!("pubkey={}", chorus_sign::public_key_hex(&key));
                outln!("signature={}", chorus_sign::sign_wasm(&key, &bytes));
                return Ok(());
            }
            "vault-set" if flag(cmd_args, "--dir").is_some() => {
                let dir = flag(cmd_args, "--dir").expect("dir");
                let name = cmd_args.first().ok_or("vault-set 需要 <name>")?;
                let value = cmd_args.get(1).ok_or("vault-set 需要 <value>")?;
                let mut vault = chorus_secrets::Vault::open(&dir)?;
                vault.set(name, value)?;
                outln!("ok");
                return Ok(());
            }
            "vault-get" if flag(cmd_args, "--dir").is_some() => {
                let dir = flag(cmd_args, "--dir").expect("dir");
                let name = cmd_args.first().ok_or("vault-get 需要 <name>")?;
                let vault = chorus_secrets::Vault::open(&dir)?;
                match vault.get(name) {
                    Some(value) => outln!("{value}"),
                    None => return Err(format!("凭据不存在: {name}").into()),
                }
                return Ok(());
            }
            "vault-list" if flag(cmd_args, "--dir").is_some() => {
                let dir = flag(cmd_args, "--dir").expect("dir");
                let vault = chorus_secrets::Vault::open(&dir)?;
                for name in vault.list() {
                    outln!("{name}");
                }
                return Ok(());
            }
            "device-keygen" => {
                let dir = flag(cmd_args, "--dir").ok_or("device-keygen 需要 --dir")?;
                let identity = chorus_secrets::DeviceIdentity::load_or_create(&dir)?;
                outln!("pubkey={}", identity.public_key_hex());
                return Ok(());
            }
            // 仅当显式给了 --dir 才走**离线**文件模式；否则落到 daemon 分支
            // （daemon 的 vault-export 会按配对的公钥加密，供另一台设备导入）。
            // 此前这里无条件要求 --dir，导致 daemon 版根本没有 CLI 入口。
            "vault-export" if flag(cmd_args, "--dir").is_some() => {
                let dir = flag(cmd_args, "--dir").expect("dir");
                let to = recipient_key(cmd_args, "vault-export")?;
                let vault = chorus_secrets::Vault::open(&dir)?;
                let payload = serde_json::to_vec(vault.entries())?;
                let sealed = chorus_secrets::seal_to(&to, &payload)?;
                emit_sealed(cmd_args, &sealed)?;
                return Ok(());
            }
            "vault-import" if flag(cmd_args, "--dir").is_some() => {
                let dir = flag(cmd_args, "--dir").expect("dir");
                let sealed =
                    flag(cmd_args, "--sealed").ok_or("vault-import 需要 --sealed <hex>")?;
                let identity = chorus_secrets::DeviceIdentity::load_or_create(&dir)?;
                let plain = identity.open_sealed(&sealed)?;
                let mut vault = chorus_secrets::Vault::open(&dir)?;
                let value: serde_json::Value = serde_json::from_slice(&plain)?;
                let entries_value = value.get("entries").cloned().unwrap_or(value);
                let report = match serde_json::from_value::<
                    std::collections::BTreeMap<String, chorus_secrets::Entry>,
                >(entries_value.clone())
                {
                    Ok(incoming) => vault.merge(incoming)?,
                    Err(_) => {
                        let legacy: std::collections::BTreeMap<String, String> =
                            serde_json::from_value(entries_value)?;
                        vault.merge_legacy(legacy)?
                    }
                };
                outln!("imported {}", report.applied);
                return Ok(());
            }
            _ => {}
        }
    }

    // Windows 只用 --tcp；这里显式消费 socket 以免 dead-code 告警
    #[cfg(not(unix))]
    let _ = socket.take();

    let mut client = match &tcp {
        Some(addr) => DaemonClient::connect_tcp(addr.clone()).map_err(|err| {
            format!(
                "连接 daemon 失败（{addr}）：{err}\n\
                 请确认 daemon 正在运行：chorus-daemon --tcp {addr} --token <token>"
            )
        })?,
        None => {
            #[cfg(unix)]
            {
                let path = socket.unwrap_or_default();
                DaemonClient::connect_unix(&path).map_err(|err| {
                    // 新用户最容易卡在这里：不知道要先启动 daemon。
                    // 区分「socket 不存在」与「socket 在但没人监听」（后者常由残留文件造成）。
                    let hint = if std::path::Path::new(&path).exists() {
                        format!(
                            "socket 文件存在但没有 daemon 在监听（可能是残留文件）。\n\
                             先删除它再启动：rm -f {path}"
                        )
                    } else {
                        // 不能断言「daemon 尚未启动」：它可能正在别的 socket 上跑。
                        // 实测：daemon 监听 /tmp/d1/real.sock 时，用错路径的 CLI
                        // 会说「尚未启动」，用户会再起一个 daemon，越搞越乱。
                        match find_running_daemons() {
                            ref found if !found.is_empty() => format!(
                                "这个路径上没有 daemon，但本机有正在运行的：\n  {}\n\
                                 改用：chorus-cli --socket {} <子命令>",
                                found.join("\n  "),
                                found[0]
                            ),
                            _ => "daemon 尚未启动。".to_string(),
                        }
                    };
                    format!(
                        "连接 daemon 失败（{path}）：{err}\n{hint}\n\
                         启动方式：chorus-daemon --socket {path} --data-dir ~/.chorus/data"
                    )
                })?
            }
            #[cfg(not(unix))]
            {
                return Err("非 Unix 平台请使用 --tcp".into());
            }
        }
    };
    if let Some(token) = &token {
        client.authenticate(token)?;
    }

    let (cmd, cmd_args) = rest.split_first().ok_or("缺少子命令（--help 查看）")?;
    match cmd.as_str() {
        "list" => {
            let want_health = cmd_args.iter().any(|arg| arg == "--health");
            // --all：连磁盘上的历史会话一起列（daemon 重启后已退出的会话不在内存里）
            let want_all = cmd_args.iter().any(|arg| arg == "--all");
            if want_health {
                let value =
                    client.call(serde_json::json!({"cmd":"list","health":true,"all":want_all}))?;
                let rows = value["sessions"].as_array().cloned().unwrap_or_default();
                if json_out {
                    outln!("{}", serde_json::to_string_pretty(&rows)?);
                } else {
                    for s in rows {
                        let state = match s["exit_code"].as_i64() {
                            Some(code) => format!("exit={code}"),
                            None if s["interrupted"].as_bool() == Some(true) => {
                                "interrupted".to_string()
                            }
                            None => "running".to_string(),
                        };
                        outln!(
                            "{}\t{}\t{}\t{}\tresults={}",
                            s["id"].as_str().unwrap_or("?"),
                            s["agent"].as_str().unwrap_or("?"),
                            s["pid"].as_u64().unwrap_or(0),
                            state,
                            s["results_count"].as_u64().unwrap_or(0)
                        );
                    }
                }
            } else {
                let sessions = client.list_with(want_all)?;
                if json_out {
                    let rows: Vec<_> = sessions
                        .iter()
                        .map(|s| {
                            serde_json::json!({
                                "id": s.id, "agent": s.agent, "workspace": s.workspace,
                                "pid": s.pid, "exit_code": s.exit_code,
                                "created_ms": s.created_ms
                            })
                        })
                        .collect();
                    outln!("{}", serde_json::to_string_pretty(&rows)?);
                } else {
                    for s in sessions {
                        let state = match s.exit_code {
                            Some(code) => format!("exit={code}"),
                            None if s.interrupted => "interrupted".to_string(),
                            None => "running".to_string(),
                        };
                        outln!("{}\t{}\t{}\t{}", s.id, s.agent, s.pid, state);
                    }
                }
            }
        }
        "export" => {
            let to = recipient_key(cmd_args, "export")?;
            let sealed = client.vault_export(&to)?;
            emit_sealed(cmd_args, &sealed)?;
        }
        "config" => {
            let config = client.config()?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&config)?);
            } else {
                let effective = config["effective"].as_array().cloned().unwrap_or_default();
                let invalid = config["invalid"].as_array().cloned().unwrap_or_default();
                if invalid.is_empty() {
                    outln!(
                        "配置: {}",
                        if effective.is_empty() {
                            "全部使用默认值".to_string()
                        } else {
                            effective
                                .iter()
                                .filter_map(|value| value.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        }
                    );
                } else {
                    outln!(
                        "非法配置: {}",
                        invalid
                            .iter()
                            .filter_map(|value| value.as_str())
                            .collect::<Vec<_>>()
                            .join(" ")
                    );
                }
                for entry in config["entries"].as_array().cloned().unwrap_or_default() {
                    outln!(
                        "{}\traw={}\tvalue={}\tdefault={}\tvalid={}",
                        entry["name"].as_str().unwrap_or("?"),
                        entry["raw"].as_str().unwrap_or("-"),
                        entry["value"]
                            .as_u64()
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "-".into()),
                        entry["default"]
                            .as_u64()
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "-".into()),
                        entry["valid"].as_bool().unwrap_or(false),
                    );
                    if entry["restart_required"].as_bool() == Some(true) {
                        outln!("\t（修改后需重启 daemon 生效）");
                    }
                }
            }
        }
        "export-results" => {
            let session_id = flag(cmd_args, "--session");
            let to = flag(cmd_args, "--to");
            // 成果/报告类命令必须能处理**已退出**的会话 ——
            // 用户最想导出成果的时刻往往正是会话跑完之后。
            // 默认 list 只返回活跃会话，实测：daemon 重启后导出旧会话的成果会报
            // 「没有该会话」，而该会话明明在 `list --all` 里。
            let sessions = client.list_all()?;
            let row = match session_id {
                Some(id) => sessions
                    .iter()
                    .find(|row| row.id == id)
                    .ok_or_else(|| format!("没有该会话: {id}"))?,
                None => sessions
                    .iter()
                    .find(|row| row.exit_code.is_none() && !row.interrupted)
                    .or_else(|| sessions.first())
                    .ok_or("没有可导出的会话")?,
            };
            let snapshot = client.snapshot(&row.id, 64 * 1024)?;
            // 双路解析：屏幕还原 + 原始文本。
            // 只用终端仿真会丢成果 —— 仿真器只有 40 行，长会话早期的成果随滚动消失
            // （实测 200 条 test result 只提取到 10 条，而 tail 里 200 条都在）。
            let raw = snapshot["tail"].as_str().unwrap_or_default();
            let mut emulator = chorus_term::Emulator::new(40, 160);
            let _ = emulator.feed(raw.as_bytes());
            let mut blocks = chorus_core::report::parse_blocks(&emulator.screen_text());
            let seen: std::collections::HashSet<String> = blocks
                .iter()
                .filter_map(|b| match b {
                    chorus_core::report::Block::Result { title, detail, .. } => {
                        Some(format!("{title}\u{1}{detail}"))
                    }
                    _ => None,
                })
                .collect();
            for block in chorus_core::report::parse_blocks(raw) {
                if let chorus_core::report::Block::Result {
                    ref title,
                    ref detail,
                    ..
                } = block
                {
                    if seen.contains(&format!("{title}\u{1}{detail}")) {
                        continue;
                    }
                    blocks.push(block);
                }
            }
            let state = chorus_core::report::session_state_label(row.exit_code, row.interrupted);
            let meta = chorus_core::report::SessionMeta {
                id: &row.id,
                agent: &row.agent,
                workspace: &row.workspace,
                state: &state,
            };
            let markdown = chorus_core::report::results_markdown(
                &meta,
                &blocks,
                &chorus_core::report::format_timestamp(now_unix()),
            );
            match to {
                Some(path) => {
                    std::fs::write(&path, markdown)?;
                    outln!("成果已写入 {path}");
                }
                None => outln!("{markdown}"),
            }
        }
        "share" => {
            let session = cmd_args
                .iter()
                .find(|arg| !arg.starts_with("--"))
                .ok_or("share 需要 <session-id>")?;
            // 给了 --ttl 但解析不出来时必须报错，不能静默回落到 24h ——
            // 否则用户写 `--ttl 1y`（不支持的单位）会得到一个 24 小时的链接，
            // 却以为设成了「一年」（实测：`--ttl abc` 也会照常生成链接）。
            let ttl = match cmd_args.iter().position(|arg| arg == "--ttl") {
                Some(index) => {
                    let raw = cmd_args
                        .get(index + 1)
                        .ok_or("--ttl 需要值（如 3600 / 30m / 2h / 1d）")?;
                    parse_duration_seconds(raw).ok_or_else(|| {
                        format!("无法解析 --ttl {raw}（支持纯秒数或 30s/5m/2h/1d）")
                    })?
                }
                None => 24 * 3600,
            };
            let reply = client.call(serde_json::json!({
                "cmd": "share-create",
                "session": session,
                "ttl_seconds": ttl,
            }))?;
            if reply["ok"].as_bool() != Some(true) {
                return Err(format!("创建分享失败: {}", reply["error"]).into());
            }
            outln!("{}", reply["url"].as_str().unwrap_or_default());
        }
        "share-list" => {
            let reply = client.call(serde_json::json!({"cmd":"share-list"}))?;
            let count = reply["count"].as_u64().unwrap_or(0);
            outln!("active_shares={count}");
            for row in reply["shares"].as_array().cloned().unwrap_or_default() {
                outln!(
                    "{}\t{}\tage={}s\tremaining={}s",
                    row["token_prefix"].as_str().unwrap_or("?"),
                    row["session"].as_str().unwrap_or("?"),
                    row["age_seconds"].as_u64().unwrap_or(0),
                    row["remaining_seconds"].as_u64().unwrap_or(0)
                );
            }
        }
        "share-revoke" => {
            let token = cmd_args
                .first()
                .ok_or("share-revoke 需要 <token 或前 8 位>")?;
            let reply = client.call(serde_json::json!({
                "cmd": "share-revoke",
                "token": token,
            }))?;
            let revoked = reply["revoked"].as_bool().unwrap_or(false);
            outln!("revoked={revoked}");
            if !revoked {
                return Err("没有匹配的分享".into());
            }
        }
        "export-html" => {
            let session_id = flag(cmd_args, "--session");
            let to = flag(cmd_args, "--to");
            // 成果/报告类命令必须能处理**已退出**的会话 ——
            // 用户最想导出成果的时刻往往正是会话跑完之后。
            // 默认 list 只返回活跃会话，实测：daemon 重启后导出旧会话的成果会报
            // 「没有该会话」，而该会话明明在 `list --all` 里。
            let sessions = client.list_all()?;
            let row = match session_id {
                Some(id) => sessions
                    .iter()
                    .find(|row| row.id == id)
                    .ok_or_else(|| format!("没有该会话: {id}"))?,
                None => sessions
                    .iter()
                    .find(|row| row.exit_code.is_none() && !row.interrupted)
                    .or_else(|| sessions.first())
                    .ok_or("没有可导出的会话")?,
            };
            let snapshot = client.snapshot(&row.id, 64 * 1024)?;
            // 双路解析：屏幕还原 + 原始文本。
            // 只用终端仿真会丢成果 —— 仿真器只有 40 行，长会话早期的成果随滚动消失
            // （实测 200 条 test result 只提取到 10 条，而 tail 里 200 条都在）。
            let raw = snapshot["tail"].as_str().unwrap_or_default();
            let mut emulator = chorus_term::Emulator::new(40, 160);
            let _ = emulator.feed(raw.as_bytes());
            let mut blocks = chorus_core::report::parse_blocks(&emulator.screen_text());
            let seen: std::collections::HashSet<String> = blocks
                .iter()
                .filter_map(|b| match b {
                    chorus_core::report::Block::Result { title, detail, .. } => {
                        Some(format!("{title}\u{1}{detail}"))
                    }
                    _ => None,
                })
                .collect();
            for block in chorus_core::report::parse_blocks(raw) {
                if let chorus_core::report::Block::Result {
                    ref title,
                    ref detail,
                    ..
                } = block
                {
                    if seen.contains(&format!("{title}\u{1}{detail}")) {
                        continue;
                    }
                    blocks.push(block);
                }
            }
            let state = chorus_core::report::session_state_label(row.exit_code, row.interrupted);
            let meta = chorus_core::report::SessionMeta {
                id: &row.id,
                agent: &row.agent,
                workspace: &row.workspace,
                state: &state,
            };
            let html = chorus_core::report::results_html(
                &meta,
                &blocks,
                &chorus_core::report::format_timestamp(now_unix()),
            );
            match to {
                Some(path) => {
                    std::fs::write(&path, html)?;
                    outln!("HTML 已写入 {path}");
                }
                None => outln!("{html}"),
            }
        }
        "diagnostics" => {
            let value = client.diagnostics()?;
            let text = serde_json::to_string_pretty(&value)?;
            if let Some(pos) = cmd_args.iter().position(|arg| arg == "--to") {
                let path = cmd_args.get(pos + 1).ok_or("--to 需要文件路径")?;
                std::fs::write(path, format!("{text}\n"))?;
                outln!("diagnostics 已写入 {path}");
            } else {
                outln!("{text}");
            }
        }
        "doctor" => {
            let value = client.doctor()?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                outln!(
                    "chorus {} · proto {}",
                    value["version"].as_str().unwrap_or("?"),
                    value["proto"].as_u64().unwrap_or(0)
                );
                let mut failed = false;
                for check in value["checks"].as_array().cloned().unwrap_or_default() {
                    let status = check["status"].as_str().unwrap_or("?");
                    if status == "fail" {
                        failed = true;
                    }
                    outln!(
                        "[{status}] {}: {}",
                        check["name"].as_str().unwrap_or("?"),
                        check["detail"].as_str().unwrap_or("")
                    );
                }
                // IPC 往返延迟（复用同一连接，纯本地开销）
                let samples = 5u32;
                let mut total_us = 0u128;
                let mut rtt_failed = false;
                for _ in 0..samples {
                    let started = std::time::Instant::now();
                    match client.call(serde_json::json!({"cmd":"info"})) {
                        Ok(_) => total_us += started.elapsed().as_micros(),
                        Err(err) => {
                            outln!("[fail] ipc_rtt: {err}");
                            rtt_failed = true;
                            break;
                        }
                    }
                }
                if !rtt_failed {
                    let avg_ms = total_us / u128::from(samples) / 1000;
                    let status = if avg_ms < 100 { "ok" } else { "warn" };
                    outln!("[{status}] ipc_rtt: avg={avg_ms}ms samples={samples}");
                } else {
                    failed = true;
                }
                // 客户端/daemon 协议兼容性
                match client.remote_proto() {
                    Some(proto) if proto == chorus_proto::PROTO_MAJOR => outln!(
                        "[ok] proto_match: client={} daemon={proto}",
                        chorus_proto::PROTO_MAJOR
                    ),
                    Some(proto) => outln!(
                        "[warn] proto_match: client={} daemon={proto}（建议升级）",
                        chorus_proto::PROTO_MAJOR
                    ),
                    None => outln!("[warn] proto_match: 未获得 daemon 协议版本"),
                }
                if failed {
                    return Err("doctor 检测到失败项".into());
                }
            }
        }
        "storage" => {
            let value = client.storage()?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                outln!("sessions={}", value["sessions"].as_u64().unwrap_or(0));
                outln!(
                    "session_bytes={}",
                    value["session_bytes"].as_u64().unwrap_or(0)
                );
                outln!("live={}", value["live"].as_u64().unwrap_or(0));
                outln!("interrupted={}", value["interrupted"].as_u64().unwrap_or(0));
                outln!("exited={}", value["exited"].as_u64().unwrap_or(0));
                outln!("data_bytes={}", value["data_bytes"].as_u64().unwrap_or(0));
                outln!(
                    "storage_max_bytes={}",
                    value["storage_max_bytes"].as_u64().unwrap_or(0)
                );
                outln!(
                    "storage_keep={}",
                    value["storage_keep"].as_u64().unwrap_or(0)
                );
            }
        }
        "prune" => {
            // 不显式传 --keep 时不要自己编一个默认值：让 daemon 决定
            // （它才认识 CHORUS_STORAGE_KEEP）。实测这里写死 100 会让那个环境变量失效。
            let keep = flag(cmd_args, "--keep").and_then(|value| value.parse::<usize>().ok());
            let removed = client.prune_sessions_opt(keep)?;
            match keep {
                Some(keep) => outln!("removed={removed} keep={keep}"),
                None => outln!("removed={removed} keep=按 daemon 配置"),
            }
        }
        "policy" => {
            let action = cmd_args.first().map(String::as_str).unwrap_or("list");
            let policy = match action {
                "allow" => {
                    let workspace = cmd_args
                        .get(1)
                        .ok_or("policy allow 需要 <workspace-prefix>")?;
                    client.approval_policy_allow(workspace)?
                }
                "deny" => {
                    let workspace = cmd_args
                        .get(1)
                        .ok_or("policy deny 需要 <workspace-prefix>")?;
                    client.approval_policy_deny(workspace)?
                }
                _ => client.approval_policy()?,
            };
            if policy.is_empty() {
                outln!("(no auto-approve rules)");
            }
            for item in policy {
                outln!("{item}");
            }
        }
        "policy-audit" => {
            for line in client.approval_policy_history()? {
                outln!("{line}");
            }
        }
        "events" => {
            // --export <file>: 分页拉取含负载的事件并以 JSONL 落盘（大日志安全）
            if let Some(pos) = cmd_args.iter().position(|arg| arg == "--export") {
                let session = cmd_args
                    .first()
                    .filter(|arg| *arg != "--export")
                    .ok_or("events --export 需要 <session-id>")?;
                let path = cmd_args.get(pos + 1).ok_or("--export 需要文件路径")?;
                let mut file = std::fs::File::create(path)?;
                let mut from = 0u64;
                let mut count = 0usize;
                loop {
                    let (records, next) = client.replay_page(session, from, 200, false)?;
                    for record in &records {
                        use std::io::Write as _;
                        writeln!(file, "{}", serde_json::to_string(record)?)?;
                    }
                    count += records.len();
                    match next {
                        Some(next_seq) => from = next_seq,
                        None => break,
                    }
                    if records.is_empty() {
                        break;
                    }
                }
                outln!("exported {count} events to {path}");
                return Ok(());
            }
            // --json：以 JSONL 输出完整事件负载（供脚本断言 approved 等字段）
            if let Some(pos) = cmd_args.iter().position(|arg| arg == "--json") {
                let session = cmd_args
                    .iter()
                    .enumerate()
                    .find(|(index, _)| *index != pos)
                    .map(|(_, arg)| arg.as_str())
                    .ok_or("events --json 需要 <session-id>")?;
                let mut from = 0u64;
                loop {
                    let (records, next) = client.replay_page(session, from, 200, false)?;
                    for record in &records {
                        outln!("{}", serde_json::to_string(record)?);
                    }
                    match next {
                        Some(next_seq) => from = next_seq,
                        None => break,
                    }
                    if records.is_empty() {
                        break;
                    }
                }
                return Ok(());
            }
            let session = cmd_args.first().ok_or("events 需要 <session-id>")?;
            for record in client.replay_meta(session, 0)? {
                let value = serde_json::to_value(&record.event)?;
                let name = value
                    .as_object()
                    .and_then(|object| object.keys().next().cloned())
                    .unwrap_or_else(|| "?".into());
                outln!("{}\t{}", record.seq, name);
            }
        }
        "tool-call" => {
            let session = cmd_args.first().ok_or("tool-call 需要 <session-id>")?;
            let tool = cmd_args.get(1).ok_or("tool-call 需要 <tool>")?;
            let args = cmd_args.get(2).cloned().unwrap_or_default();
            let seq = client.emit_tool_call(session, tool, &args)?;
            outln!("seq={seq}");
        }
        "approval" => {
            let session = cmd_args.first().ok_or("approval 需要 <session-id>")?;
            let reason = cmd_args.get(1).ok_or("approval 需要 <reason>")?;
            let seq = client.emit_approval_request(session, reason)?;
            outln!("seq={seq}");
        }
        "approve" | "deny" => {
            let session = cmd_args.first().ok_or("approve/deny 需要 <session-id>")?;
            let approved = cmd == "approve";
            let seq = client.emit_approval_resolved(session, approved)?;
            outln!("seq={seq}");
        }
        "resize" => {
            let session = cmd_args.first().ok_or("resize 需要 <session-id>")?;
            let rows: u16 = cmd_args.get(1).ok_or("resize 需要 <rows>")?.parse()?;
            let cols: u16 = cmd_args.get(2).ok_or("resize 需要 <cols>")?.parse()?;
            client.resize(session, rows, cols)?;
            outln!("ok");
        }
        "resume" => {
            let arg = cmd_args
                .first()
                .ok_or("resume 需要 <session-id> 或 --last")?;
            let session = if arg == "--last" {
                client
                    .list()?
                    .into_iter()
                    .rev()
                    .find(|row| row.interrupted)
                    .map(|row| row.id)
                    .ok_or("没有可恢复的中断会话")?
            } else {
                arg.clone()
            };
            let new_id = client.resume(&session)?;
            outln!("{new_id}");
        }
        "create" => {
            let program = flag(cmd_args, "--program").ok_or("create 需要 --program")?;
            let agent = flag(cmd_args, "--agent").unwrap_or("unknown".to_string());
            let workspace = flag(cmd_args, "--workspace").unwrap_or(".".to_string());
            let extra: Vec<String> = values(cmd_args, "--arg");
            let worktree = cmd_args.iter().any(|arg| arg == "--worktree");
            let id = client.create_with_worktree(&program, &extra, &agent, &workspace, worktree)?;
            outln!("{id}");
        }
        "send" => {
            let id = cmd_args.first().ok_or("send 需要 <session>")?;
            let data = cmd_args.get(1).ok_or("send 需要 <data>")?;
            client.input(id, data)?;
        }
        "kill" => {
            let id = cmd_args.first().ok_or("kill 需要 <session>")?;
            client.kill(id)?;
        }
        "device-pubkey" => outln!("{}", client.device_pubkey()?),
        // daemon 版 vault-export：按收件人公钥加密当前保险库，输出密封数据。
        // 配合另一台设备的 vault-import 即可跨设备迁移凭据（配对后）。
        "vault-export" => {
            let to = flag(cmd_args, "--to").ok_or("vault-export 需要 --to <收件人公钥>")?;
            let reply = client.call(serde_json::json!({
                "cmd": "vault-export", "to": to
            }))?;
            if reply["ok"].as_bool() == Some(true) {
                outln!("{}", reply["sealed"].as_str().unwrap_or(""));
            } else {
                return Err(format!("导出失败: {}", reply["error"].as_str().unwrap_or("?")).into());
            }
        }
        // daemon 版 vault-import：把别处导出的密封数据并入当前保险库。
        "vault-import" => {
            let sealed = flag(cmd_args, "--sealed").ok_or("vault-import 需要 --sealed <hex>")?;
            let reply = client.call(serde_json::json!({
                "cmd": "vault-import", "sealed": sealed
            }))?;
            if reply["ok"].as_bool() == Some(true) {
                outln!("imported {}", reply["count"].as_u64().unwrap_or(0));
            } else {
                return Err(format!("导入失败: {}", reply["error"].as_str().unwrap_or("?")).into());
            }
        }
        "vault-status" => {
            let status = client.vault_status()?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                outln!(
                    "version={} count={} conflicts={} epoch={}",
                    status["version"].as_u64().unwrap_or(0),
                    status["count"].as_u64().unwrap_or(0),
                    status["conflicts"].as_u64().unwrap_or(0),
                    status["key_epoch"].as_u64().unwrap_or(0)
                );
                for peer in status["peers"].as_array().cloned().unwrap_or_default() {
                    outln!("peer={}", peer.as_str().unwrap_or(""));
                }
            }
        }
        "peers" => {
            for peer in client.peers()? {
                outln!("{peer}");
            }
        }
        "vault-rotate" => outln!("version={}", client.vault_rotate()?),
        "peers-json" => {
            let reply = client.call(serde_json::json!({"cmd":"peers"}))?;
            outln!("{}", serde_json::to_string_pretty(&reply)?);
        }
        "sync-bundle" => {
            let peer = flag(cmd_args, "--peer").ok_or("sync-bundle 需要 --peer <pubkey>")?;
            outln!("{}", client.sync_bundle(&peer)?);
        }
        "vault-set" => {
            let name = cmd_args.first().ok_or("vault-set 需要 <name>")?;
            let value = cmd_args.get(1).ok_or("vault-set 需要 <value>")?;
            client.vault_set(name, value)?;
            outln!("ok");
        }
        "vault-get" => {
            let name = cmd_args.first().ok_or("vault-get 需要 <name>")?;
            match client.vault_get(name)? {
                Some(value) => outln!("{value}"),
                None => return Err(format!("凭据不存在: {name}").into()),
            }
        }
        "vault-list" => {
            for name in client.vault_list()? {
                outln!("{name}");
            }
        }
        "pair-init" => {
            let peer = flag(cmd_args, "--peer").ok_or("pair-init 需要 --peer <pubkey>")?;
            let addr = flag(cmd_args, "--addr");
            let (id, code) = client.pair_initiate_with_addr(&peer, addr.as_deref())?;
            outln!("id={id}");
            outln!("code={code}");
        }
        "pair-confirm" => {
            let id = flag(cmd_args, "--id").ok_or("pair-confirm 需要 --id")?;
            let sealed = client.pair_confirm(&id)?;
            outln!("{sealed}");
        }
        "pair-complete" => {
            let id = flag(cmd_args, "--id").ok_or("pair-complete 需要 --id")?;
            let sealed = flag(cmd_args, "--sealed").ok_or("pair-complete 需要 --sealed")?;
            outln!("imported {}", client.pair_complete(&id, &sealed)?);
        }
        "pair-status" => {
            let id = flag(cmd_args, "--id").ok_or("pair-status 需要 --id")?;
            outln!("{}", client.pair_status(&id)?);
        }
        "snapshot" => {
            let id = cmd_args.first().ok_or("snapshot 需要 <session>")?;
            let snap = client.snapshot(id, 4096)?;
            outln!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "agents" => {
            let refresh = cmd_args.iter().any(|arg| arg == "--refresh");
            let value = client.call(serde_json::json!({
                "cmd": "agents",
                "refresh": refresh,
            }))?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&value["agents"])?);
            } else {
                for agent in value["agents"].as_array().cloned().unwrap_or_default() {
                    let id = agent["id"].as_str().unwrap_or("?");
                    let installed = agent["installed"].as_bool().unwrap_or(false);
                    let version = agent["version"].as_str().unwrap_or("-");
                    outln!(
                        "{}\t{}\t{}\t{}",
                        id,
                        if installed { "installed" } else { "missing" },
                        version,
                        agent["description"].as_str().unwrap_or("")
                    );
                }
            }
        }
        "search" => {
            let query = cmd_args.first().ok_or("search 需要 <关键词>")?;
            let session = flag(cmd_args, "--session");
            let max_hits = flag(cmd_args, "--max")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(200);
            let value = client.search(query, session.as_deref(), max_hits)?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                outln!(
                    "扫描 {} 个会话，{} 处命中",
                    value["scanned_sessions"],
                    value["hits"].as_array().map(Vec::len).unwrap_or(0)
                );
                for hit in value["hits"].as_array().cloned().unwrap_or_default() {
                    outln!(
                        "{}\t{}\t{}:{}\t{}",
                        hit["session"].as_str().unwrap_or("?"),
                        hit["agent"].as_str().unwrap_or("?"),
                        short_id_of(hit["session"].as_str().unwrap_or("")),
                        hit["line_no"].as_u64().unwrap_or(0),
                        hit["text"].as_str().unwrap_or("")
                    );
                }
            }
        }
        "worktree-status" => {
            let session = cmd_args.first().ok_or("worktree-status 需要 <会话 id>")?;
            let value = client.call(serde_json::json!({
                "cmd": "worktree-status", "session": session
            }))?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&value)?);
            } else if value["ok"].as_bool() == Some(true) {
                outln!("worktree: {}", value["worktree"].as_str().unwrap_or("?"));
                outln!("改动文件: {}", value["files"].as_u64().unwrap_or(0));
                let stat = value["shortstat"].as_str().unwrap_or("");
                if !stat.is_empty() {
                    outln!("统计: {stat}");
                }
                for entry in value["entries"].as_array().cloned().unwrap_or_default() {
                    outln!("  {}", entry.as_str().unwrap_or(""));
                }
            } else {
                return Err(value["error"]
                    .as_str()
                    .unwrap_or("查询失败")
                    .to_string()
                    .into());
            }
        }
        "worktree-merge" => {
            let session = cmd_args.first().ok_or("worktree-merge 需要 <会话 id>")?;
            let workspace = flag(cmd_args, "--workspace");
            let verify = flag(cmd_args, "--verify");
            let mut payload = serde_json::json!({
                "cmd": "worktree-merge", "session": session
            });
            if cmd_args.iter().any(|arg| arg == "--take-theirs") {
                payload["take_theirs"] = serde_json::json!(true);
            }
            if let Some(workspace) = workspace {
                payload["workspace"] = serde_json::json!(workspace);
            }
            if let Some(verify) = verify {
                payload["verify"] = serde_json::json!(verify);
            }
            let value = client.call(payload)?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&value)?);
            } else if value["ok"].as_bool() == Some(true) {
                outln!("{}", value["message"].as_str().unwrap_or("已合并"));
            } else {
                return Err(value["error"]
                    .as_str()
                    .unwrap_or("合并失败")
                    .to_string()
                    .into());
            }
        }
        "info" => {
            let reply = client.call(serde_json::json!({"cmd":"info"}))?;
            if client.protocol_mismatch() {
                eprintln!(
                    "警告: daemon 协议 v{} 与本客户端 v{} 不兼容，请升级一端",
                    client.remote_proto().unwrap_or(0),
                    chorus_proto::PROTO_MAJOR
                );
            }
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&reply)?);
            } else {
                outln!(
                    "version={} proto={} sessions={} plugins={} devices={}",
                    reply["version"].as_str().unwrap_or("?"),
                    reply["proto"].as_u64().unwrap_or(0),
                    reply["session_count"].as_u64().unwrap_or(0),
                    reply["plugins"].as_u64().unwrap_or(0),
                    reply["devices"].as_u64().unwrap_or(0)
                );
            }
        }
        "audit" if cmd_args.iter().any(|arg| arg == "--unified") => {
            let limit = flag(cmd_args, "--limit")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(50);
            let source = flag(cmd_args, "--source");
            let since = flag(cmd_args, "--since")
                .map(|value| {
                    parse_time_ms(&value).ok_or_else(|| format!("无法解析 --since {value}"))
                })
                .transpose()?;
            let until = flag(cmd_args, "--until")
                .map(|value| {
                    parse_time_ms(&value).ok_or_else(|| format!("无法解析 --until {value}"))
                })
                .transpose()?;
            let entries = client.audit_unified_window(limit, source.as_deref(), since, until)?;
            if let Some(path) = flag(cmd_args, "--export") {
                let mut out = String::new();
                for entry in &entries {
                    out.push_str(&serde_json::to_string(entry)?);
                    out.push('\n');
                }
                std::fs::write(&path, out)?;
                outln!("exported {} entries to {path}", entries.len());
                return Ok(());
            }
            for entry in entries {
                let ts = entry["ts_ms"].as_u64().unwrap_or(0);
                outln!(
                    "{ts}\t{}\t{}\t{}",
                    entry["source"].as_str().unwrap_or("?"),
                    entry["action"].as_str().unwrap_or("?"),
                    entry["detail"].as_str().unwrap_or(""),
                );
            }
        }
        "audit" => {
            let limit = flag(cmd_args, "--limit")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(50);
            let entries = client.audit(limit)?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&entries)?);
            } else {
                for entry in entries {
                    outln!(
                        "{}\t{}\t{}\t{}",
                        entry["id"]
                            .as_str()
                            .unwrap_or(entry["dir"].as_str().unwrap_or("?")),
                        entry["status"].as_str().unwrap_or("?"),
                        entry["signature_verified"].as_bool().unwrap_or(false),
                        entry["error"].as_str().unwrap_or("")
                    );
                }
            }
        }
        "plugins" => {
            let plugins = client.plugins()?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&plugins)?);
            } else {
                for p in plugins {
                    outln!(
                        "{}\t{}\t{}\t{}",
                        p["id"].as_str().unwrap_or("?"),
                        p["version"].as_str().unwrap_or("?"),
                        p["status"].as_str().unwrap_or("?"),
                        p["error"].as_str().unwrap_or("")
                    );
                }
            }
        }
        "plugin-run" => {
            let id = cmd_args.first().ok_or("plugin-run 需要 <plugin-id>")?;
            outln!("{}", client.plugin_run(id)?);
        }
        "devices" => {
            let devices = client.devices()?;
            if json_out {
                outln!("{}", serde_json::to_string_pretty(&devices)?);
            } else {
                for d in devices {
                    outln!(
                        "{}\t{}\t{}",
                        d["id"].as_str().unwrap_or("?"),
                        d["name"].as_str().unwrap_or("?"),
                        d["created_at_ms"].as_u64().unwrap_or(0)
                    );
                }
            }
        }
        "revoke" => {
            let id = cmd_args.first().ok_or("revoke 需要 <device-id>")?;
            let remaining = client.revoke_device(id)?;
            outln!("{remaining}");
        }
        "tail" => {
            let id = cmd_args.first().ok_or("tail 需要 <session>")?;
            // --screen：用终端仿真器渲染**当前屏幕**（可读文本），而不是原始转义流。
            // 原始流里全是光标移动序列，直接在终端输出是乱码堆叠 ——
            // 新用户按文档敲 `tail` 看到的就是这个（实测）。
            if cmd_args.iter().any(|arg| arg == "--screen") {
                let bytes = flag(cmd_args, "--tail-bytes")
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(200_000);
                let snapshot = client.snapshot(id, bytes)?;
                let mut emulator = chorus_term::Emulator::new(40, 160);
                let _ = emulator.feed(snapshot["tail"].as_str().unwrap_or("").as_bytes());
                println!("{}", emulator.screen_text().trim_end());
                return Ok(());
            }
            let timeout = if let Some(ms) = flag(cmd_args, "--timeout-ms") {
                Duration::from_millis(ms.parse::<u64>().unwrap_or(1000))
            } else {
                flag(cmd_args, "--timeout")
                    .and_then(|v| v.parse::<u64>().ok())
                    .map(Duration::from_secs)
                    .unwrap_or(Duration::from_secs(5))
            };
            let (replay, rx) = client.subscribe(id, 0)?;
            let mut stdout = std::io::stdout();
            for record in &replay {
                if let chorus_proto::Event::PtyChunk { data, .. } = &record.event {
                    stdout.write_all(data)?;
                }
                if let chorus_proto::Event::SessionExited { code, .. } = &record.event {
                    stdout.flush()?;
                    eprintln!("\n[exited code={code}]");
                    return Ok(());
                }
            }
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(record) => match &record.event {
                        chorus_proto::Event::PtyChunk { data, .. } => {
                            stdout.write_all(data)?;
                            stdout.flush()?;
                        }
                        chorus_proto::Event::SessionExited { code, .. } => {
                            eprintln!("\n[exited code={code}]");
                            return Ok(());
                        }
                        _ => {}
                    },
                    Err(_) => continue,
                }
            }
        }
        other => return Err(format!("未知子命令: {other}（--help 查看）").into()),
    }
    Ok(())
}

/// 解析时间表达式：epoch 毫秒，或相对时间（30s/5m/2h/7d，从当前时间往前推）。
/// 解析「时长」为秒：`3600` / `10s` / `2m` / `1h` / `1d`。
///
/// 与 `parse_time_ms` 的区别：那个返回**绝对时间戳**（用于 `--since/--until`），
/// 这个返回**相对时长**（用于 `--ttl`）。两者语义不同，不能混用；
/// 但**单位写法应当一致** —— 否则同一个 CLI 里 `--since 1h` 能用、`--ttl 1h` 不能用，
/// 用户会困惑（实测就是这样）。
fn parse_duration_seconds(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(value) = text.parse::<u64>() {
        return Some(value);
    }
    let (number, unit) = text.split_at(text.len().saturating_sub(1));
    let amount: u64 = number.parse().ok()?;
    let per_unit: u64 = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        _ => return None,
    };
    amount.checked_mul(per_unit)
}

fn parse_time_ms(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Ok(value) = text.parse::<u64>() {
        return Some(value);
    }
    let (number, unit) = text.split_at(text.len().saturating_sub(1));
    let amount: u64 = number.parse().ok()?;
    // 用 checked_mul：用户输入 `999999999999999999d` 这类值时，
    // 直接 `amount * 24 * 3600 * 1000` 会在 debug 构建下 panic、
    // release 下静默回绕 —— 前者把 CLI 打崩，后者算出荒谬的过去时间。
    // 超出 u64 毫秒范围时视为无效输入。
    let per_unit_ms: u64 = match unit {
        "s" => 1_000,
        "m" => 60 * 1_000,
        "h" => 60 * 60 * 1_000,
        "d" => 24 * 60 * 60 * 1_000,
        _ => return None,
    };
    let delta_ms = amount.checked_mul(per_unit_ms)?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Some(now_ms.saturating_sub(delta_ms))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex(input: &str) -> Option<Vec<u8>> {
    if input.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() / 2);
    let bytes = input.as_bytes();
    for pair in bytes.chunks(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push((high * 16 + low) as u8);
    }
    Some(out)
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// 读取收件方公钥（hex）；若误传文件路径给出明确提示。
fn recipient_key(args: &[String], command: &str) -> Result<String, Box<dyn std::error::Error>> {
    let value = flag(args, "--to")
        .ok_or_else(|| format!("{command} 需要 --to <收件方公钥 hex>（不是文件路径）"))?;
    if value.contains('/') || value.ends_with(".txt") || value.ends_with(".json") {
        return Err(
            format!("{command}: --to 需要收件方公钥（hex）；若要写文件请用 --out <路径>").into(),
        );
    }
    Ok(value)
}

/// 输出封存结果：`--out <文件>` 写文件，否则打印到 stdout。
fn emit_sealed(args: &[String], sealed: &str) -> Result<(), Box<dyn std::error::Error>> {
    match flag(args, "--out") {
        Some(path) => {
            std::fs::write(&path, format!("{sealed}\n"))?;
            outln!("已写入 {path}");
        }
        None => outln!("{sealed}"),
    }
    Ok(())
}

/// 会话 id 的短形式（末 6 位），用于紧凑输出。
fn short_id_of(id: &str) -> String {
    id.chars()
        .rev()
        .take(6)
        .collect::<Vec<char>>()
        .into_iter()
        .rev()
        .collect()
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn values(args: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == name && i + 1 < args.len() {
            out.push(args[i + 1].clone());
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn print_help() {
    outln!(
        "chorus-cli — 操作 Chorus daemon\n\n\
         全局: --socket <path> | --tcp <addr> --token <t> [--json]\n\n\
         子命令:\n  \
         list [--health]              列出会话（--health 附带成果数）\n  \
         create --program p [--arg x] [--agent a] [--workspace w] [--worktree]\n  \
         send <session> <data>        写入输入（可含 \\n）\n  \
         resume <id>|--last           恢复中断会话（--last 选最近的）\n  \
         resize <id> <rows> <cols>    调整 PTY 尺寸\n  \
         events <id> [--json]         回放事件（--json 输出完整负载 JSONL）\n  \
         doctor                      运行时自检（目录/存储/审计/插件/保险库）\n  \
         diagnostics [--to F]        诊断包（doctor/storage/sessions/audit 聚合）\n  \
         export-results [--session ID] [--to F]  导出会话成果 Markdown（默认输出到 stdout）\n  \
         export-html [--session ID] [--to F]     导出会话成果自包含 HTML（默认输出到 stdout）\n  \
         share <id> [--ttl s]           生成只读分享链接（默认 24h）\n  \
         share-list                     列出有效分享（前缀/会话/剩余时间）\n  \
         share-revoke <前缀>            撤销一个分享链接\n  \
         config                      配置快照（生效值/默认值/合法性）\n  \
         storage                     会话/数据目录占用统计\n  \
         prune [--keep N]             清理已退出会话日志\n  \
         policy [allow|deny <prefix>] 审批自动通过策略\n  \
         policy-audit                 策略变更历史\n  \
         audit [--unified] [--source s] [--since t] [--until t]\n  \
                                      审计（t 支持 epoch ms 或 30s/5m/2h/7d）\n  \
         tool-call <id> <tool> [args] 记录工具调用事件\n  \
         approval <id> <reason>       记录审批请求\n  \
         approve|deny <id>            记录审批结论\n  \
         tail <session> [--timeout s] [--timeout-ms ms] 输出事件流\n  \
         kill <session>\n  \
         agents [--refresh]           探测本机 agent（8 适配器）
  worktree-status <id>         预览会话 worktree 的改动（合并前检查）
  worktree-merge <id> --workspace <repo> [--verify CMD]
                               合并回主仓库；--verify 失败则自动回滚
  search <q> [--session ID] [--max N] 跨会话搜索输出（默认扫全部会话）\n  \
  info                         守护进程信息\n  \
         snapshot <session>           会话快照（元信息+最近输出）\n  \
         plugin-keygen                生成插件签名密钥（seed/pubkey）\n  \
         plugin-sign --wasm f --key k 对 wasm 文件签名\n  \
         vault-set/get/list --dir d   本地凭据保险库\n  \
         vault-status/rotate, peers   daemon 凭据状态/轮换/已配对设备\n  \
         device-keygen --dir d        设备密钥（E2EE 交换）\n  \
         pair-init --peer p [--addr h:p] 设备配对（SAS 确认 + 凭据交换 + 网络同步地址）\n  \
         vault-export --dir d --to <pubkey> [--out F] 导出加密凭据（离线）\n  \
         export --to <pubkey> [--out F] 经 daemon 导出加密凭据\n  \
         vault-import --dir d --sealed h 导入设备密文\n  \
         plugins | plugin-run <id> | audit [--limit N]\n  \
         devices | revoke <device-id>"
    );
}

#[cfg(test)]
mod time_parse_tests {
    use super::parse_time_ms;

    /// 纯数字：当作毫秒原样返回。
    #[test]
    fn bare_number_is_millis() {
        assert_eq!(parse_time_ms("1000"), Some(1000));
        assert_eq!(parse_time_ms("  0  "), Some(0));
    }

    /// 各单位的换算关系必须是 1000 / 60s / 60m / 24h。
    #[test]
    fn parse_time_ms_handles_units() {
        for (text, delta) in [
            ("10s", 10_000u64),
            ("2m", 120_000),
            ("1h", 3_600_000),
            ("1d", 86_400_000),
        ] {
            let before = super::now_unix() * 1000;
            let got = parse_time_ms(text).expect("应能解析");
            let after = super::now_unix() * 1000;
            // now_unix() 只有秒精度，而 parse_time_ms 内部用毫秒 ——
            // 容差放宽到 2 秒，避免时钟精度差异造成假失败（实测踩到）。
            let lo = before.saturating_sub(delta).saturating_sub(2_000);
            let hi = after.saturating_sub(delta).saturating_add(2_000);
            assert!(
                got >= lo && got <= hi,
                "{text}: got={got}, 期望 {lo}..={hi}"
            );
        }
    }

    /// `--ttl` 这类「相对时长」必须支持与 `--since` 一致的单位写法。
    /// 此前 `share --ttl` 只接受纯数字，`--ttl 1h` 会被静默忽略并回落到 24 小时。
    #[test]
    fn parse_duration_seconds_supports_units() {
        use super::parse_duration_seconds;
        assert_eq!(parse_duration_seconds("3600"), Some(3600));
        assert_eq!(parse_duration_seconds("30s"), Some(30));
        assert_eq!(parse_duration_seconds("5m"), Some(300));
        assert_eq!(parse_duration_seconds("2h"), Some(7200));
        assert_eq!(parse_duration_seconds("1d"), Some(86_400));
        // 无单位/非法单位/空值都必须是 None，让调用方报错
        assert_eq!(parse_duration_seconds("1y"), None);
        assert_eq!(parse_duration_seconds("abc"), None);
        assert_eq!(parse_duration_seconds(""), None);
        // 溢出不能 panic
        assert_eq!(parse_duration_seconds("999999999999999999d"), None);
    }

    /// 无法解析的输入必须返回 None，而不是 panic。
    #[test]
    fn invalid_input_is_none() {
        for bad in ["", "abc", "10x", "-5", "1.5h", "s"] {
            assert_eq!(parse_time_ms(bad), None, "输入 {bad:?} 应当返回 None");
        }
    }

    /// 极大数值不能 panic（u64 乘法溢出）。
    /// 注意：debug 构建下 u64 溢出会 panic，这里正是要盯住这个风险点。
    #[test]
    fn huge_amount_does_not_panic() {
        let r = std::panic::catch_unwind(|| parse_time_ms("999999999999999999d"));
        assert!(r.is_ok(), "极大 TTL 输入导致 panic（u64 乘法溢出）");
    }
}
