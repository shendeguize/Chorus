//! 会话管理的端到端测试：真实 PTY 进程 → 事件日志 → 多订阅者 / 断点续传 / 重启回放。

#![cfg(unix)]

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use chorus_core::{EventLog, SessionManager};
use chorus_host::PtySpawn;
use chorus_proto::{Event, EventRecord};

fn tmp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "chorus-core-e2e-{}-{}-{tag}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

/// 收集事件直到输出的文本包含 `needle`（同时保留 replay）。
fn collect_until(
    rx: &Receiver<EventRecord>,
    mut seen: Vec<EventRecord>,
    needle: &str,
    timeout: Duration,
) -> (Vec<EventRecord>, String) {
    let deadline = Instant::now() + timeout;
    let mut text = String::new();
    for rec in &seen {
        if let Event::PtyChunk { data, .. } = &rec.event {
            text.push_str(&String::from_utf8_lossy(data));
        }
    }
    while Instant::now() < deadline {
        if text.contains(needle) {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(rec) => {
                if let Event::PtyChunk { data, .. } = &rec.event {
                    text.push_str(&String::from_utf8_lossy(data));
                }
                seen.push(rec);
            }
            Err(_) => continue,
        }
    }
    (seen, text)
}

#[test]
fn session_lifecycle_two_subscribers_and_resume() {
    let dir = tmp_dir("lifecycle");
    let mgr = SessionManager::new(&dir).expect("manager");
    let spec = PtySpawn::new(
        "sh",
        [
            "-c",
            "printf 'ready\\n'; read line; printf 'echo:%s\\n' \"$line\"; exit 7",
        ],
    );
    let id = mgr
        .create(spec, "fake-agent", "/tmp/workspace")
        .expect("create");

    let (replay_a, rx_a) = mgr.subscribe(&id, 0).expect("subscribe a");
    let (replay_b, rx_b) = mgr.subscribe(&id, 0).expect("subscribe b");
    assert!(
        !replay_a.is_empty(),
        "创建后应已有 SessionCreated/AgentSpawned"
    );
    assert_eq!(replay_a[0].event, replay_b[0].event);

    let (events, text) = collect_until(&rx_a, replay_a, "ready", Duration::from_secs(5));
    assert!(text.contains("ready"), "text={text:?}");

    mgr.write(&id, b"ping\n").expect("write");
    let (_events, text) = collect_until(&rx_a, events, "echo:ping", Duration::from_secs(5));
    assert!(text.contains("echo:ping"), "text={text:?}");

    let code = mgr.wait_exit(&id, Duration::from_secs(5)).expect("wait");
    assert_eq!(code, Some(7), "退出码应保真");

    // 订阅者 B 也应收到退出事件
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut b_exit = false;
    let mut b_events = replay_b;
    while Instant::now() < deadline && !b_exit {
        match rx_b.recv_timeout(Duration::from_millis(50)) {
            Ok(rec) => {
                if matches!(rec.event, Event::SessionExited { .. }) {
                    b_exit = true;
                }
                b_events.push(rec);
            }
            Err(_) => continue,
        }
    }
    assert!(b_exit, "第二个订阅者应收到 SessionExited");

    // 日志序号连续
    let log = mgr.log().replay(&id, 0).expect("replay log");
    let seqs: Vec<u64> = log.iter().map(|r| r.seq).collect();
    assert_eq!(
        seqs,
        (1..=log.len() as u64).collect::<Vec<_>>(),
        "seq 应连续"
    );

    // 断点续传：从第 3 条开始
    let tail = mgr.log().replay(&id, 3).expect("replay tail");
    assert_eq!(tail.first().map(|r| r.seq), Some(3));

    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn session_log_survives_restart() {
    let dir = tmp_dir("restart");
    let id = {
        let mgr = SessionManager::new(&dir).expect("manager");
        let spec = PtySpawn::new("sh", ["-c", "printf 'hi\\n'; exit 0"]);
        let id = mgr
            .create(spec, "fake-agent", "/tmp/workspace")
            .expect("create");
        let code = mgr.wait_exit(&id, Duration::from_secs(5)).expect("wait");
        assert_eq!(code, Some(0));
        id
    }; // manager drop 终止会话

    // 「重启」：重新打开同一目录
    let log = EventLog::open(&dir).expect("reopen log");
    let records = log.replay(&id, 0).expect("replay");
    assert!(records.len() >= 4, "至少 created/spawned/chunk/exited");
    assert!(matches!(records[0].event, Event::SessionCreated { .. }));
    assert!(
        matches!(
            records.last().unwrap().event,
            Event::SessionExited { code: 0, .. }
        ),
        "最后一条应为退出事件"
    );
    let seqs: Vec<u64> = records.iter().map(|r| r.seq).collect();
    assert_eq!(seqs, (1..=records.len() as u64).collect::<Vec<_>>());

    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn write_after_idle_reaches_child() {
    // 回归：会话空闲 >200ms 后，读取线程曾因 recv_timeout 退出，导致输出/回显全丢。
    let dir = tmp_dir("idle");
    let mgr = SessionManager::new(&dir).expect("manager");
    let id = mgr
        .create(PtySpawn::new("cat", Vec::<String>::new()), "shell", "/tmp")
        .expect("create");
    std::thread::sleep(Duration::from_secs(1));
    mgr.write(&id, b"late-input\n").expect("write");

    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut text = String::new();
    while std::time::Instant::now() < deadline && !text.contains("late-input") {
        std::thread::sleep(Duration::from_millis(50));
        for record in mgr.log().replay(&id, 0).expect("replay") {
            if let Event::PtyChunk { data, .. } = &record.event {
                text.push_str(&String::from_utf8_lossy(data));
            }
        }
    }
    assert!(text.contains("late-input"), "text={text:?}");
    mgr.terminate(&id).ok();
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn cold_session_replays_from_log_after_restart() {
    let dir = tmp_dir("cold");
    let id = {
        let mgr = SessionManager::new(&dir).expect("manager");
        let spec = PtySpawn::new("sh", ["-c", "printf 'cold\n'; exit 0"]);
        let id = mgr
            .create(spec, "fake-agent", "/tmp/workspace")
            .expect("create");
        mgr.wait_exit(&id, Duration::from_secs(5)).expect("wait");
        id
    };

    // 重新打开同一目录（模拟 daemon 重启）：会话已不在内存，但日志仍在
    let mgr2 = SessionManager::new(&dir).expect("manager2");
    assert!(!mgr2.list().expect("list").iter().any(|s| s.id == id));
    let (replay, rx) = mgr2.subscribe(&id, 0).expect("cold subscribe");
    assert!(!replay.is_empty(), "冷会话应能从日志回放");
    assert!(replay.len() >= 3);
    assert!(rx.recv().is_err(), "冷会话的实时通道应已关闭");

    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn long_session_compacts_and_replays_truncation_marker() {
    let dir = tmp_dir("compact");
    let mgr = SessionManager::new_with_limits(&dir, 32 * 1024, 8 * 1024).expect("manager");
    let spec = PtySpawn::new(
        "sh",
        [
            "-c",
            "i=0; while [ $i -lt 20000 ]; do printf 'line%05d-abcdefghijklmnop\\n' $i; i=$((i+1)); done",
        ],
    );
    let id = mgr
        .create(spec, "chatty", "/tmp/workspace")
        .expect("create");
    mgr.wait_exit(&id, Duration::from_secs(30)).expect("wait");

    let records = mgr.log().replay(&id, 0).expect("replay");
    assert!(
        records
            .iter()
            .any(|r| matches!(r.event, Event::LogTruncated { .. })),
        "长会话应产生压缩标记"
    );
    assert!(
        records.len() < 20000,
        "旧事件应被丢弃，实际 {}",
        records.len()
    );
    let size = mgr.log().file_size(&id).expect("size");
    assert!(size < 512 * 1024, "压缩后仍有 {size} bytes");
    // 头部元信息仍在，尾部保留
    assert!(matches!(records[0].event, Event::SessionCreated { .. }));

    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn snapshot_recovers_metadata_and_recent_output_after_compaction() {
    let dir = tmp_dir("snapshot");
    let mgr = SessionManager::new_with_limits(&dir, 32 * 1024, 8 * 1024).expect("manager");
    let spec = PtySpawn::new(
        "sh",
        [
            "-c",
            "i=0; while [ $i -lt 20000 ]; do printf 'line%05d-abcdefghijklmnop\\n' $i; i=$((i+1)); done",
        ],
    );
    let id = mgr
        .create(spec, "chatty", "/tmp/workspace")
        .expect("create");
    mgr.wait_exit(&id, Duration::from_secs(30)).expect("wait");

    let snap = mgr.snapshot(&id, 4096).expect("snapshot");
    assert_eq!(snap.id, id);
    assert_eq!(snap.agent, "chatty");
    assert!(snap.truncated, "长会话应已压缩");
    assert!(snap.last_seq > 0);
    assert!(snap.tail.len() <= 4096);
    assert!(!snap.tail.is_empty(), "应带最近输出");
    assert!(
        snap.tail.contains("line"),
        "tail={:?}",
        &snap.tail[..snap.tail.len().min(80)]
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn exit_compaction_keeps_all_events_after_stabilization() {
    // 回归：退出压缩曾与读取线程并发，rename 后仍有 append 指向旧 inode → 丢失尾部事件。
    // 稳定后日志最大序号必须等于内存 last_seq。
    let dir = tmp_dir("no-loss");
    let mgr = SessionManager::new(&dir).expect("manager");
    let spec = PtySpawn::new("sh", ["-c", "yes keep-all | head -c 5000000"]);
    let id = mgr.create(spec, "shell", "/tmp").expect("create");
    mgr.wait_exit(&id, Duration::from_secs(30)).expect("wait");
    let mut stable = None;
    for _ in 0..150 {
        std::thread::sleep(Duration::from_millis(100));
        let snapshot = mgr.snapshot(&id, 0).expect("snapshot");
        let records = mgr.log().replay(&id, 0).expect("replay");
        let log_max = records.last().map(|r| r.seq).unwrap_or(0);
        if snapshot.last_seq == log_max && snapshot.truncated {
            stable = Some((snapshot.last_seq, records.len()));
            break;
        }
    }
    let (last_seq, kept) = stable.expect("等待日志稳定后 last_seq 应与日志最大序号一致（无丢失）");
    // 事件数依赖 PTY 分块大小（macOS 约 4KB/块，Linux 可达 64KB/块），
    // 只要求「足够多且已触发压缩」；压缩确实发生由上面的 snapshot.truncated 保证。
    assert!(last_seq > 1_000, "高吞吐会话事件数异常: {last_seq}");
    assert!(kept < last_seq as usize, "压缩后应只保留部分事件");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn default_limits_bound_log_size_for_high_throughput_session() {
    // 回归：默认阈值（4 MiB 触发 / 1 MiB 保留）下，5 MB 输出的会话日志应有界。
    let dir = tmp_dir("bound");
    let mgr = SessionManager::new(&dir).expect("manager");
    let spec = PtySpawn::new("sh", ["-c", "yes bound-marker | head -c 5000000"]);
    let id = mgr.create(spec, "shell", "/tmp").expect("create");
    let started = std::time::Instant::now();
    mgr.wait_exit(&id, Duration::from_secs(30)).expect("wait");
    // 退出后的压缩是异步收尾：轮询等待（最多 10s）
    let mut truncated = false;
    let mut size = 0;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(100));
        size = mgr.log().file_size(&id).expect("size");
        truncated = mgr
            .log()
            .replay(&id, 0)
            .expect("replay")
            .iter()
            .any(|r| matches!(r.event, Event::LogTruncated { .. }));
        if truncated {
            break;
        }
    }
    assert!(truncated, "应发生压缩");
    // 退出后仍有尾部 append 落盘；等文件大小稳定再断言（Linux PTY 单块 64KB，抖动更大）。
    let mut last = size;
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        size = mgr.log().file_size(&id).expect("size");
        if size == last {
            break;
        }
        last = size;
    }
    // 压缩是「触发阈值 4MiB + 保留 1MiB」策略：压缩完成后还会继续 append 尾部事件，
    // 因此稳定态上限是「触发阈值 + 后续增量」。这里用 8MiB 兜住「压缩完全没有生效」
    // 这种真回归（未压缩的 5MB 输出日志会远超 8MiB）。压缩确实发生由 truncated 断言保证。
    assert!(
        size < 8 * 1024 * 1024,
        "压缩后日志有界性异常（> 8MiB 说明压缩未生效），实际 {size}"
    );
    // 性能门禁：读取线程曾因逐块审批扫描退化到 26s+（导致压缩失效），此处兜住吞吐退化
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(10),
        "5MB 高吞吐会话应在 10s 内完成读取与压缩，实际 {elapsed:?}"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn terminate_reaps_tree_and_exits() {
    let dir = tmp_dir("terminate");
    let mgr = SessionManager::new(&dir).expect("manager");
    let spec = PtySpawn::new("sh", ["-c", "trap '' TERM HUP; sleep 60"]);
    let id = mgr
        .create(spec, "fake-agent", "/tmp/workspace")
        .expect("create");
    std::thread::sleep(Duration::from_millis(200));
    mgr.terminate(&id).expect("terminate");
    let code = mgr.wait_exit(&id, Duration::from_secs(5)).expect("wait");
    assert!(code.is_some(), "terminate 后应产生退出事件");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn restart_marks_interrupted_and_resume_works() {
    let dir = tmp_dir("recover");
    let session_id = {
        let manager = SessionManager::new(&dir).expect("manager");
        let id = manager
            .create(PtySpawn::new("sh", ["-c", "sleep 30"]), "shell", "/tmp")
            .expect("create");
        assert!(manager.list().expect("list").iter().all(|s| !s.interrupted));
        // 用 forget 模拟 daemon 被 SIGKILL：不能走 Drop（否则子进程退出会写 SessionExited）
        std::mem::forget(manager);
        id
    };

    // 模拟 daemon 重启：同一 data dir 重新打开
    let manager = SessionManager::new(&dir).expect("manager2");
    let interrupted = manager.interrupted().expect("interrupted");
    assert_eq!(interrupted.len(), 1, "应发现 1 个中断会话");
    assert_eq!(interrupted[0].id, session_id);
    assert!(interrupted[0].interrupted);
    assert_eq!(interrupted[0].pid, 0);

    let records = manager.log().replay(&session_id, 0).expect("replay");
    assert!(
        records
            .iter()
            .any(|record| matches!(record.event, Event::SessionInterrupted { .. })),
        "应补写 SessionInterrupted 事件"
    );

    // 再次重启不应重复追加
    let manager2 = SessionManager::new(&dir).expect("manager3");
    let count = manager2
        .log()
        .replay(&session_id, 0)
        .expect("replay2")
        .iter()
        .filter(|record| matches!(record.event, Event::SessionInterrupted { .. }))
        .count();
    assert_eq!(count, 1, "SessionInterrupted 只应写一次");

    // resume：按 meta 重新 spawn，且重复调用幂等（返回同一新会话）
    let new_id = manager2.resume(&session_id).expect("resume");
    assert_ne!(new_id, session_id);
    let again = manager2.resume(&session_id).expect("resume again");
    assert_eq!(again, new_id, "重复 resume 应返回同一会话");
    let running = manager2
        .list()
        .expect("list")
        .into_iter()
        .filter(|s| s.id != session_id && !s.interrupted)
        .count();
    assert_eq!(running, 1, "幂等 resume 不应创建额外会话");
    let list = manager2.list().expect("list");
    assert!(
        list.iter().any(|s| s.id == new_id && !s.interrupted),
        "resume 后应有运行中的新会话"
    );
    assert!(manager2.resume("s-missing").is_err(), "未知会话应报错");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn lone_chunk_is_flushed_even_without_further_writes() {
    // 回归：单条事件后长时间无写入时，后台定时 flush 必须把它落盘（崩溃不丢尾部）
    let dir = tmp_dir("flush-idle");
    let manager = SessionManager::new(&dir).expect("manager");
    let id = manager
        .create(
            PtySpawn::new("sh", ["-c", "printf 'idle-flush-marker\n'; sleep 30"]),
            "shell",
            "/tmp",
        )
        .expect("create");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let raw = std::fs::read(dir.join(format!("{id}.log"))).expect("read log");
    let text = String::from_utf8_lossy(&raw);
    assert!(
        text.contains("idle-flush-marker"),
        "单条输出应被后台 flush 落盘（不等下一次 append）"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn resize_is_emitted_and_reflected_in_snapshot() {
    let dir = tmp_dir("resize-events");
    let manager = SessionManager::new(&dir).expect("manager");
    let id = manager
        .create(PtySpawn::new("sh", ["-c", "sleep 30"]), "shell", "/tmp")
        .expect("create");
    manager.resize(&id, 33, 101).expect("resize");
    let records = manager.log().replay(&id, 0).expect("replay");
    assert!(
        records.iter().any(|record| matches!(
            &record.event,
            Event::SessionResized {
                rows: 33,
                cols: 101,
                ..
            }
        )),
        "应写入 SessionResized 事件"
    );
    let snapshot = manager.snapshot(&id, 1024).expect("snapshot");
    assert_eq!((snapshot.rows, snapshot.cols), (33, 101));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn tool_call_and_approval_events_are_recorded() {
    let dir = tmp_dir("events-tool");
    let manager = SessionManager::new(&dir).expect("manager");
    let id = manager
        .create(PtySpawn::new("sh", ["-c", "sleep 30"]), "shell", "/tmp")
        .expect("create");
    manager
        .emit_tool_call(&id, "edit", br#"{"path":"a.rs"}"#)
        .expect("tool");
    manager
        .emit_approval_request(&id, "write outside workspace")
        .expect("approval");
    manager.emit_approval_resolved(&id, true).expect("resolve");
    let records = manager.log().replay(&id, 0).expect("replay");
    assert!(
        records
            .iter()
            .any(|r| matches!(&r.event, Event::ToolCall { tool, .. } if tool == "edit"))
    );
    assert!(records.iter().any(|r| matches!(&r.event, Event::ApprovalRequested { reason, .. } if reason.contains("outside"))));
    assert!(
        records
            .iter()
            .any(|r| matches!(&r.event, Event::ApprovalResolved { approved: true, .. }))
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn trust_prompt_emits_single_approval_request() {
    let dir = tmp_dir("approval-watch");
    let manager = SessionManager::new(&dir).expect("manager");
    // 脚本改为「打印提示 → 读一行 → 再打印提示」：
    // 第二条提示必须由测试在 resolve **之后**写一行触发，而不是靠 sleep 0.4 定时。
    // 旧写法是时序竞争（v0.9.164 的 ubuntu CI 偶发：首条提示检测得晚 → 第二条
    // 在 resolve 之前已经进了 output_bytes → resolved_at == output_bytes →
    // 不再有新输出 → 第二个审批请求永远不触发 → total=1 而期望 2）。
    let id = manager
        .create(
            PtySpawn::new(
                "sh",
                [
                    "-c",
                    "printf 'Do you trust the files in this folder?\n'; \
                     while read l; do printf 'Do you trust the files in this folder?\n'; done",
                ],
            ),
            "claude-code",
            "/tmp",
        )
        .expect("create");
    let count = |manager: &SessionManager| -> usize {
        manager
            .log()
            .replay(&id, 0)
            .expect("replay")
            .into_iter()
            .filter(|r| matches!(r.event, Event::ApprovalRequested { .. }))
            .count()
    };
    let mut requests = 0usize;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        requests = count(&manager);
        if requests > 0 {
            break;
        }
    }
    assert_eq!(
        requests, 1,
        "同一提示只应产生一次审批请求（实际 {requests}）"
    );
    // 处理后可再次触发：resolve 后写一行 → shell 再打印一次提示 → 应有第二个请求
    manager.emit_approval_resolved(&id, true).expect("resolve");
    manager.write(&id, b"again\n").expect("write again");
    let mut total = 1usize;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        total = count(&manager);
        if total >= 2 {
            break;
        }
    }
    assert_eq!(total, 2, "resolve 之后再次出现提示应重新发审批请求");

    // 登录提示同样进入审批事件流
    let login_id = manager
        .create(
            PtySpawn::new("sh", ["-c", "printf 'Select login method\n'; sleep 30"]),
            "claude-code",
            "/tmp",
        )
        .expect("create login");
    let mut reason = String::new();
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        let found = manager
            .log()
            .replay(&login_id, 0)
            .expect("replay login")
            .into_iter()
            .find_map(|r| match r.event {
                Event::ApprovalRequested { reason, .. } => Some(reason),
                _ => None,
            });
        if let Some(value) = found {
            reason = value;
            break;
        }
    }
    assert!(
        reason.contains("登录"),
        "登录提示应触发审批事件: {reason:?}"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn approval_policy_auto_approves_and_persists() {
    let dir = tmp_dir("approval-policy");
    {
        let manager = SessionManager::new(&dir).expect("manager");
        manager
            .allow_approvals_for("/tmp/workspace")
            .expect("allow");
        assert_eq!(
            manager.approval_policy().expect("policy"),
            vec!["/tmp/workspace".to_string()]
        );
    }
    // 重新打开：策略应持久化
    let manager = SessionManager::new(&dir).expect("manager2");
    assert!(manager.approvals_auto_allowed("/tmp/workspace/project"));
    assert!(!manager.approvals_auto_allowed("/home/other"));

    let id = manager
        .create(
            PtySpawn::new(
                "sh",
                [
                    "-c",
                    "printf 'Do you trust the files in this folder?\n'; sleep 30",
                ],
            ),
            "claude-code",
            "/tmp/workspace/project",
        )
        .expect("create");
    let mut resolved = false;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        let records = manager.log().replay(&id, 0).expect("replay");
        if records
            .iter()
            .any(|r| matches!(r.event, Event::ApprovalResolved { approved: true, .. }))
        {
            assert!(
                records
                    .iter()
                    .any(|r| matches!(r.event, Event::ApprovalRequested { .. })),
                "自动通过也应保留 request 审计记录"
            );
            resolved = true;
            break;
        }
    }
    assert!(resolved, "白名单工作区应自动通过审批");

    let removed = manager.deny_approvals_for("/tmp/workspace").expect("deny");
    assert!(removed);
    assert!(!manager.approvals_auto_allowed("/tmp/workspace/project"));

    // 策略变更留审计（allow + deny 各一条）
    let history = manager.approval_policy_history();
    assert_eq!(history.len(), 2, "history={history:?}");
    assert!(history[0].contains("\"allow\""), "history={history:?}");
    assert!(history[1].contains("\"deny\""), "history={history:?}");
    assert!(history[0].contains("/tmp/workspace"));
    // 撤回不存在的规则不写审计
    assert!(!manager.deny_approvals_for("/nope").expect("deny2"));
    assert_eq!(manager.approval_policy_history().len(), 2);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn resume_mapping_is_cleaned_when_resumed_session_exits() {
    let dir = tmp_dir("resume-cleanup");
    let old_id = {
        let manager = SessionManager::new(&dir).expect("manager");
        let id = manager
            .create(PtySpawn::new("sh", ["-c", "sleep 30"]), "shell", "/tmp")
            .expect("create");
        std::mem::forget(manager);
        id
    };
    let manager = SessionManager::new(&dir).expect("manager2");
    let new_id = manager.resume(&old_id).expect("resume");
    let mapping = dir.join(format!("{old_id}.resumed"));
    assert!(mapping.exists(), "resume 后应有映射文件");

    manager.terminate(&new_id).expect("terminate");
    manager
        .wait_exit(&new_id, std::time::Duration::from_secs(10))
        .expect("wait exit");
    let mut removed = false;
    for _ in 0..50 {
        if !mapping.exists() {
            removed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(removed, "恢复会话退出后映射应被清理");

    // 启动时应清理失效映射（目标不存在）
    std::fs::write(dir.join("bogus.resumed"), "s-does-not-exist\n").expect("write mapping");
    let _manager = SessionManager::new(&dir).expect("manager3");
    assert!(!dir.join("bogus.resumed").exists(), "启动时应清理失效映射");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn prune_exited_sessions_keeps_newest_and_spares_resumable() {
    let dir = tmp_dir("prune");
    let manager = SessionManager::new(&dir).expect("manager");
    let mut exited_ids = Vec::new();
    for index in 0..3 {
        let id = manager
            .create(
                PtySpawn::new("sh", ["-c", &format!("printf 'old-{index}\n'")]),
                "shell",
                "/tmp",
            )
            .expect("create");
        manager
            .wait_exit(&id, std::time::Duration::from_secs(10))
            .expect("wait");
        exited_ids.push(id);
    }
    // 一个可恢复会话：crash 模拟后重新打开
    let resumable = {
        let crash = SessionManager::new(&dir).expect("crash manager");
        let id = crash
            .create(PtySpawn::new("sh", ["-c", "sleep 30"]), "shell", "/tmp")
            .expect("create");
        std::mem::forget(crash);
        id
    };
    let manager = SessionManager::new(&dir).expect("manager2");
    assert!(
        manager
            .interrupted()
            .expect("list")
            .iter()
            .any(|s| s.id == resumable)
    );

    let removed = manager.prune_exited_sessions(1).expect("prune");
    assert_eq!(removed, 2, "应删除 2 个旧退出会话");

    // 最新退出会话仍可快照；旧会话已被删除
    assert!(manager.snapshot(&exited_ids[2], 64).is_ok());
    assert!(manager.snapshot(&exited_ids[0], 64).is_err());
    // 可恢复会话不被清理
    assert!(manager.resume(&resumable).is_ok());
    std::fs::remove_dir_all(dir).ok();
}
