//! Append-only 事件日志：每会话一个分段文件，记录为 CBOR 帧。
//!
//! 落盘策略可配置（[`FlushPolicy`]）：默认批量 flush（每 64 条或 50 ms），
//! 会话退出时显式 `sync`（flush + fsync）。崩溃只会丢尾部未落盘部分，且回放会丢弃半帧。

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chorus_proto::{EventRecord, FrameError, decode_record, encode_record};

/// 日志层错误。
#[derive(Debug, thiserror::Error)]
pub enum LogError {
    /// 文件系统错误。
    #[error("io failed: {0}")]
    Io(#[from] std::io::Error),
    /// 帧解码错误（尾部截断会被容忍，其余错误向上抛出）。
    #[error("frame decode failed: {0}")]
    Frame(#[from] FrameError),
    /// 会话 id 不合法（防止路径穿越）。
    #[error("invalid session id: {0}")]
    InvalidSession(String),
}

/// 批量落盘策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushPolicy {
    /// 累计多少条后 flush。
    pub max_pending: usize,
    /// 距上次 flush 超过多久后 flush。
    pub max_delay: Duration,
}

impl Default for FlushPolicy {
    fn default() -> Self {
        Self {
            max_pending: 64,
            max_delay: Duration::from_millis(50),
        }
    }
}

impl FlushPolicy {
    /// 每条都 flush（测试/极端可靠场景）。
    pub fn immediate() -> Self {
        Self {
            max_pending: 1,
            max_delay: Duration::ZERO,
        }
    }
}

/// 日志统计（测试与观测用）。
#[derive(Debug, Default)]
pub struct LogStats {
    appends: AtomicU64,
    flushes: AtomicU64,
    syncs: AtomicU64,
}

impl LogStats {
    /// 追加次数。
    pub fn appends(&self) -> u64 {
        self.appends.load(Ordering::Relaxed)
    }
    /// flush 次数。
    pub fn flushes(&self) -> u64 {
        self.flushes.load(Ordering::Relaxed)
    }
    /// fsync 次数。
    pub fn syncs(&self) -> u64 {
        self.syncs.load(Ordering::Relaxed)
    }
}

struct WriterState {
    writer: BufWriter<File>,
    pending: usize,
    last_flush: Instant,
}

/// 每会话一个分段文件的 append-only 事件日志。
pub struct EventLog {
    dir: PathBuf,
    policy: FlushPolicy,
    writers: Mutex<HashMap<String, WriterState>>,
    stats: LogStats,
}

impl EventLog {
    /// 以默认批量策略打开日志目录。
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, LogError> {
        Self::open_with(dir, FlushPolicy::default())
    }

    /// 以指定落盘策略打开日志目录。
    pub fn open_with(dir: impl AsRef<Path>, policy: FlushPolicy) -> Result<Self, LogError> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            policy,
            writers: Mutex::new(HashMap::new()),
            stats: LogStats::default(),
        })
    }

    /// 日志根目录。
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 统计计数。
    pub fn stats(&self) -> &LogStats {
        &self.stats
    }

    /// 追加一条记录（按策略批量 flush）。
    pub fn append(&self, session: &str, record: &EventRecord) -> Result<(), LogError> {
        validate_session(session)?;
        let mut frame = Vec::new();
        encode_record(record, &mut frame)?;

        let mut writers = self
            .writers
            .lock()
            .map_err(|_| std::io::Error::other("log writers poisoned"))?;
        let policy = self.policy;
        let entry = writers.entry(session.to_string()).or_insert_with(|| {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.path(session))
                .unwrap_or_else(|_| File::create(self.path(session)).expect("create log"));
            WriterState {
                writer: BufWriter::new(file),
                pending: 0,
                last_flush: Instant::now(),
            }
        });
        entry.writer.write_all(&frame)?;
        entry.pending += 1;
        self.stats.appends.fetch_add(1, Ordering::Relaxed);

        let due = entry.pending >= policy.max_pending.max(1)
            || entry.last_flush.elapsed() >= policy.max_delay;
        if due {
            entry.writer.flush()?;
            entry.pending = 0;
            entry.last_flush = Instant::now();
            self.stats.flushes.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// flush 所有会话的缓冲（不 fsync）。
    pub fn flush_all(&self) -> Result<(), LogError> {
        let mut writers = self
            .writers
            .lock()
            .map_err(|_| std::io::Error::other("log writers poisoned"))?;
        for state in writers.values_mut() {
            state.writer.flush()?;
            state.pending = 0;
            state.last_flush = Instant::now();
        }
        self.stats.flushes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// flush + fsync 某个会话（会话结束/关键事件后调用）。
    pub fn sync_session(&self, session: &str) -> Result<(), LogError> {
        validate_session(session)?;
        let mut writers = self
            .writers
            .lock()
            .map_err(|_| std::io::Error::other("log writers poisoned"))?;
        if let Some(state) = writers.get_mut(session) {
            state.writer.flush()?;
            state.writer.get_ref().sync_all()?;
            state.pending = 0;
            state.last_flush = Instant::now();
            self.stats.syncs.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// 回放某个会话从 `from_seq`（含）开始的记录。
    ///
    /// 先 flush 缓冲保证语义；崩溃残留的半帧会被丢弃。
    pub fn replay(&self, session: &str, from_seq: u64) -> Result<Vec<EventRecord>, LogError> {
        validate_session(session)?;
        self.flush_all()?;
        let path = self.path(session);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let mut buf = Vec::new();
        File::open(&path)?.read_to_end(&mut buf)?;
        let mut records = Vec::new();
        let mut rest = buf.as_slice();
        while !rest.is_empty() {
            match decode_record(rest) {
                Ok((record, used)) => {
                    if record.seq >= from_seq {
                        records.push(record);
                    }
                    rest = &rest[used..];
                }
                Err(FrameError::TruncatedHeader { .. } | FrameError::TruncatedPayload { .. }) => {
                    // 崩溃导致的尾部残缺：保留已解析部分
                    break;
                }
                Err(e) => return Err(LogError::Frame(e)),
            }
        }
        Ok(records)
    }

    /// 列出已有会话 id（按文件名排序）。
    pub fn sessions(&self) -> Result<Vec<String>, LogError> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(id) = name.strip_suffix(".log") {
                out.push(id.to_string());
            }
        }
        out.sort();
        Ok(out)
    }

    fn path(&self, session: &str) -> PathBuf {
        self.dir.join(format!("{session}.log"))
    }
}

fn validate_session(session: &str) -> Result<(), LogError> {
    let ok = !session.is_empty()
        && session.len() <= 64
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(LogError::InvalidSession(session.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chorus_proto::{Event, EventRecord};
    use serde_bytes::ByteBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "chorus-core-log-{}-{}-{tag}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn rec(seq: u64) -> EventRecord {
        EventRecord {
            seq,
            ts_ms: 1_700_000_000_000 + seq,
            event: Event::PtyChunk {
                seq,
                data: ByteBuf::from(vec![b'x'; 64]),
            },
        }
    }

    #[test]
    fn append_replay_and_resume() {
        let dir = tmp_dir("resume");
        let log = EventLog::open(&dir).unwrap();
        for seq in 1..=10 {
            log.append("s1", &rec(seq)).unwrap();
        }
        assert_eq!(log.sessions().unwrap(), vec!["s1".to_string()]);
        let all = log.replay("s1", 0).unwrap();
        assert_eq!(all.len(), 10);
        assert_eq!(all[0].seq, 1);
        let tail = log.replay("s1", 6).unwrap();
        assert_eq!(tail.len(), 5);
        assert_eq!(tail[0].seq, 6);
        assert!(log.replay("missing", 0).unwrap().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn replay_tolerates_truncated_tail() {
        let dir = tmp_dir("truncated");
        let log = EventLog::open(&dir).unwrap();
        for seq in 1..=3 {
            log.append("s1", &rec(seq)).unwrap();
        }
        log.flush_all().unwrap();
        // 模拟崩溃：在半帧处截断
        let path = dir.join("s1.log");
        let full = std::fs::read(&path).unwrap();
        std::fs::write(&path, &full[..full.len() - 7]).unwrap();
        // 需要新开 log 让 writer 重新打开文件
        let log2 = EventLog::open(&dir).unwrap();
        let records = log2.replay("s1", 0).unwrap();
        assert_eq!(records.len(), 2, "最后一条半帧应被丢弃");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rejects_path_traversal_session_ids() {
        let dir = tmp_dir("traversal");
        let log = EventLog::open(&dir).unwrap();
        assert!(log.append("../evil", &rec(1)).is_err());
        assert!(log.replay("a/b", 0).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn batching_reduces_flushes_and_keeps_replay_complete() {
        let dir = tmp_dir("batch");
        let policy = FlushPolicy {
            max_pending: 16,
            max_delay: Duration::from_secs(60),
        };
        let log = EventLog::open_with(&dir, policy).unwrap();
        for seq in 1..=100 {
            log.append("s1", &rec(seq)).unwrap();
        }
        let flushes = log.stats().flushes();
        assert!(flushes <= 10, "flushes={flushes} 应远小于 100");
        let records = log.replay("s1", 0).unwrap();
        assert_eq!(records.len(), 100, "replay 前 flush 必须保证完整");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn immediate_policy_flushes_every_append() {
        let dir = tmp_dir("immediate");
        let log = EventLog::open_with(&dir, FlushPolicy::immediate()).unwrap();
        for seq in 1..=5 {
            log.append("s1", &rec(seq)).unwrap();
        }
        assert_eq!(log.stats().flushes(), 5);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn sync_session_counts_and_persists() {
        let dir = tmp_dir("sync");
        let log = EventLog::open(&dir).unwrap();
        for seq in 1..=3 {
            log.append("s1", &rec(seq)).unwrap();
        }
        log.sync_session("s1").unwrap();
        assert_eq!(log.stats().syncs(), 1);
        let n = std::fs::metadata(dir.join("s1.log")).unwrap().len();
        assert!(n > 0);
        std::fs::remove_dir_all(dir).ok();
    }
}
