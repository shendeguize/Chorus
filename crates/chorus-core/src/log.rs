//! Append-only 事件日志：每会话一个分段文件，记录为 CBOR 帧。

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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

/// 每会话一个分段文件的 append-only 事件日志。
///
/// 目录结构：`<dir>/<session>.log`。写入后会 flush（不做 fsync，M1 决定批量策略）。
pub struct EventLog {
    dir: PathBuf,
    writers: Mutex<HashMap<String, BufWriter<File>>>,
}

impl EventLog {
    /// 打开（必要时创建）日志目录。
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, LogError> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            writers: Mutex::new(HashMap::new()),
        })
    }

    /// 日志根目录。
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 追加一条记录。
    pub fn append(&self, session: &str, record: &EventRecord) -> Result<(), LogError> {
        validate_session(session)?;
        let mut frame = Vec::new();
        encode_record(record, &mut frame)?;

        let mut writers = self
            .writers
            .lock()
            .map_err(|_| std::io::Error::other("log writers poisoned"))?;
        if !writers.contains_key(session) {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.path(session))?;
            writers.insert(session.to_string(), BufWriter::new(file));
        }
        let writer = writers.get_mut(session).expect("writer inserted above");
        writer.write_all(&frame)?;
        writer.flush()?;
        Ok(())
    }

    /// 回放某个会话从 `from_seq`（含）开始的记录。
    ///
    /// 崩溃可能留下半帧：尾部截断会被静默丢弃（返回已完整写入的部分）。
    pub fn replay(&self, session: &str, from_seq: u64) -> Result<Vec<EventRecord>, LogError> {
        validate_session(session)?;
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
}
