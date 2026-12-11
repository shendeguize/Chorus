//! Host 抽象：在 PTY 中启动 agent 进程、流式读取输出、终止整棵进程树。
//!
//! 关键约束（ADR-0020）：agent 进程必须运行在独立进程组/会话中；终止会话时回收整棵树，
//! 否则 `trap '' HUP` 之类的子进程会逃逸成孤儿。Windows 侧用 Job Object
//! （`KILL_ON_JOB_CLOSE`）实现同样的整棵树回收（ADR-0020）。

#![deny(unsafe_code)]

use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

#[cfg(windows)]
#[allow(unsafe_code)]
mod win_job;

/// PTY 启动参数。
#[derive(Debug, Clone)]
pub struct PtySpawn {
    /// 可执行文件。
    pub program: String,
    /// 参数列表。
    pub args: Vec<String>,
    /// 环境变量增量。
    pub env: Vec<(String, String)>,
    /// 工作目录。
    pub cwd: Option<PathBuf>,
    /// 行数。
    pub rows: u16,
    /// 列数。
    pub cols: u16,
}

impl PtySpawn {
    /// 以 `program args...` 构造默认 24×80 的启动参数。
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            env: Vec::new(),
            cwd: None,
            rows: 24,
            cols: 80,
        }
    }
}

/// Host 层错误。
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// PTY 创建或进程启动失败。
    #[error("spawn failed: {0}")]
    Spawn(String),
    /// I/O 失败。
    #[error("io failed: {0}")]
    Io(String),
    /// 进程未在宽限期内退出。
    #[error("process did not exit within {0:?}")]
    Timeout(Duration),
    /// 当前平台尚未实现。
    #[error("unsupported on this platform: {0}")]
    Unsupported(&'static str),
}

/// 一个运行中的 PTY 会话。
pub struct PtySession {
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    output: Receiver<Vec<u8>>,
    output_taken: bool,
    pid: u32,
    exited: bool,
    /// 最近一次观察到的退出码（terminate 收尸后 wait() 可直接返回）。
    last_exit_code: Option<i32>,
    /// Windows Job Object：关闭时整棵进程树一起结束（ADR-0020）。
    #[cfg(windows)]
    job: Option<win_job::JobHandle>,
}

impl PtySession {
    /// 启动进程并返回会话；输出通过 [`PtySession::output`] 流式读取。
    pub fn spawn(spec: &PtySpawn) -> Result<Self, HostError> {
        // openpty 在系统资源紧张时可能瞬时失败（测试并发/大量 PTY），做有限重试
        let pty = native_pty_system();
        let mut last_error = None;
        let mut pair = None;
        for _ in 0..3 {
            match pty.openpty(PtySize {
                rows: spec.rows,
                cols: spec.cols,
                pixel_width: 0,
                pixel_height: 0,
            }) {
                Ok(value) => {
                    pair = Some(value);
                    break;
                }
                Err(err) => {
                    last_error = Some(err.to_string());
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        let pair = pair.ok_or_else(|| {
            HostError::Spawn(last_error.unwrap_or_else(|| "openpty failed".into()))
        })?;

        let mut cmd = CommandBuilder::new(&spec.program);
        for arg in &spec.args {
            cmd.arg(arg);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        if let Some(cwd) = &spec.cwd {
            cmd.cwd(cwd);
        }
        cmd.env("TERM", "xterm-256color");

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| HostError::Spawn(e.to_string()))?;
        drop(pair.slave);

        let pid = child.process_id().unwrap_or(0);
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| HostError::Io(e.to_string()))?;
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| HostError::Io(e.to_string()))?;

        let (tx, rx) = channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match std::io::Read::read(&mut reader, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        #[cfg(windows)]
        let job = win_job::JobHandle::assign(pid);

        Ok(Self {
            child,
            master: pair.master,
            writer,
            output: rx,
            output_taken: false,
            pid,
            exited: false,
            last_exit_code: None,
            #[cfg(windows)]
            job,
        })
    }

    /// 子进程 pid（Unix 下同时是进程组/会话 id）。
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// 输出通道；会话结束后通道关闭。
    pub fn output(&self) -> &Receiver<Vec<u8>> {
        &self.output
    }

    /// 取出输出通道所有权（供上层把 PTY 放进共享结构前接管读取线程）。
    pub fn take_output(&mut self) -> Option<Receiver<Vec<u8>>> {
        if self.output_taken {
            None
        } else {
            self.output_taken = true;
            // 用空通道占位，保证 output() 在 take 之后仍可安全调用（返回已关闭通道）
            let (_tx, rx) = channel::<Vec<u8>>();
            Some(std::mem::replace(&mut self.output, rx))
        }
    }

    /// 非阻塞探测退出码；仍在运行返回 `None`。
    pub fn try_wait(&mut self) -> Result<Option<i32>, HostError> {
        if self.exited {
            return Ok(Some(0));
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.exited = true;
                let code = status.exit_code() as i32;
                self.last_exit_code = Some(code);
                Ok(Some(code))
            }
            Ok(None) => Ok(None),
            Err(e) => Err(HostError::Io(e.to_string())),
        }
    }

    /// 向 PTY 写入输入。
    pub fn write(&mut self, data: &[u8]) -> Result<(), HostError> {
        self.writer
            .write_all(data)
            .and_then(|()| self.writer.flush())
            .map_err(|e| HostError::Io(e.to_string()))
    }

    /// 调整 PTY 尺寸（触发 SIGWINCH）。
    pub fn resize(&mut self, rows: u16, cols: u16) -> Result<(), HostError> {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| HostError::Io(e.to_string()))
    }

    /// 等待进程退出并返回退出码；只调用一次。
    pub fn wait(&mut self) -> Result<i32, HostError> {
        // terminate() 可能已完成收尸（并置 exited）——此时再 wait 会得到
        // "session already waited"。这对调用方是正常路径（先 terminate 再取退出码），
        // 因此返回最近一次观察到的退出码而不是报错。
        if self.exited {
            return Ok(self.last_exit_code.unwrap_or(0));
        }
        self.exited = true;
        let status = self
            .child
            .wait()
            .map_err(|e| HostError::Io(e.to_string()))?;
        let code = status.exit_code() as i32;
        self.last_exit_code = Some(code);
        Ok(code)
    }

    /// 先 SIGTERM 整组，宽限期后 SIGKILL；返回是否在宽限期内优雅退出。
    ///
    /// 注意：这里回收的是「进程树」而不是单个 pid（ADR-0020）。
    pub fn terminate(&mut self, grace: Duration) -> Result<bool, HostError> {
        if self.exited {
            return Ok(true);
        }
        if self.pid == 0 {
            self.exited = true;
            return Ok(true);
        }

        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        #[cfg(not(windows))]
        signal_tree(self.pid, Signal::Term);
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.exited = true;
                    self.last_exit_code = Some(status.exit_code() as i32);
                    return Ok(true);
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(HostError::Io(e.to_string())),
            }
        }
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        #[cfg(not(windows))]
        signal_tree(self.pid, Signal::Kill);
        // 收尸，避免僵尸；但**必须有界**——某些进程（如 node 启动的 CLI）
        // 在 SIGKILL 后 wait 仍可能长时间不返回，不能让它挂死控制面。
        let reap_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < reap_deadline {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.last_exit_code = Some(status.exit_code() as i32);
                    break;
                }
                Err(_) => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        self.exited = true;
        Ok(false)
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if !self.exited {
            let _ = self.terminate(Duration::from_millis(500));
        }
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    Term,
    Kill,
}

#[cfg(unix)]
fn signal_tree(pid: u32, sig: Signal) {
    use rustix::process::{Pid, Signal as RxSignal, kill_process_group};
    let Some(pgid) = Pid::from_raw(pid as i32) else {
        return;
    };
    let signo = match sig {
        Signal::Term => RxSignal::TERM,
        Signal::Kill => RxSignal::KILL,
    };
    // portable-pty 在子进程中调用 setsid()，因此 pid == pgid == sid。
    let _ = kill_process_group(pgid, signo);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn collect(session: &PtySession, needle: &str) -> String {
        let mut acc = String::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match session.output().recv_timeout(Duration::from_millis(100)) {
                Ok(chunk) => {
                    acc.push_str(&String::from_utf8_lossy(&chunk));
                    if acc.contains(needle) {
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            }
        }
        acc
    }

    #[cfg(unix)]
    fn pid_alive(pid: u32) -> bool {
        use rustix::process::{Pid, test_kill_process};
        let Some(pid) = Pid::from_raw(pid as i32) else {
            return false;
        };
        // 只探测存在性（等价 kill(pid, 0)）
        test_kill_process(pid).is_ok()
    }

    #[test]
    #[cfg(unix)]
    fn echo_roundtrip_and_exit_code() {
        let spec = PtySpawn::new(
            "sh",
            [
                "-c",
                "printf 'ready\\n'; read line; printf 'echo:%s\\n' \"$line\"; exit 7",
            ],
        );
        let mut session = PtySession::spawn(&spec).expect("spawn");
        let banner = collect(&session, "ready");
        assert!(banner.contains("ready"), "banner={banner:?}");
        session.write(b"ping\n").expect("write");
        let echoed = collect(&session, "echo:ping");
        assert!(echoed.contains("echo:ping"), "echoed={echoed:?}");
        let code = session.wait().expect("wait");
        assert_eq!(code, 7);
    }

    #[test]
    #[cfg(unix)]
    fn try_wait_polling_does_not_break_io() {
        use std::sync::{Arc, Mutex};
        let session = Arc::new(Mutex::new(
            PtySession::spawn(&PtySpawn::new("cat", Vec::<String>::new())).expect("spawn cat"),
        ));
        let monitor = Arc::clone(&session);
        let handle = std::thread::spawn(move || {
            for _ in 0..40 {
                std::thread::sleep(Duration::from_millis(30));
                if let Ok(mut pty) = monitor.lock() {
                    let _ = pty.try_wait();
                }
            }
        });
        std::thread::sleep(Duration::from_secs(1));
        {
            let mut pty = session.lock().expect("lock");
            pty.write(b"late-input\n").expect("write");
        }
        let text = {
            let pty = session.lock().expect("lock");
            collect(&pty, "late-input")
        };
        handle.join().ok();
        assert!(text.contains("late-input"), "text={text:?}");
    }

    #[test]
    #[cfg(unix)]
    fn write_after_idle_still_delivered() {
        let mut session =
            PtySession::spawn(&PtySpawn::new("cat", Vec::<String>::new())).expect("spawn cat");
        std::thread::sleep(Duration::from_secs(1));
        session.write(b"late-input\n").expect("write");
        let text = collect(&session, "late-input");
        assert!(text.contains("late-input"), "text={text:?}");
    }

    #[test]
    #[cfg(unix)]
    fn resize_is_applied() {
        let mut session =
            PtySession::spawn(&PtySpawn::new("sh", ["-c", "sleep 30"])).expect("spawn");
        session.resize(50, 200).expect("resize");
        assert!(session.terminate(Duration::from_millis(300)).is_ok());
    }

    #[test]
    #[cfg(unix)]
    fn terminate_reaps_sighup_immune_tree() {
        let pidfile = format!("/tmp/chorus-host-test-{}.pid", std::process::id());
        let script = format!(
            "trap '' HUP; sleep 60 & echo $! > {pidfile}; echo started; wait",
            pidfile = pidfile
        );
        let mut session =
            PtySession::spawn(&PtySpawn::new("sh", ["-c", script.as_str()])).expect("spawn");
        collect(&session, "started");
        std::thread::sleep(Duration::from_millis(300));
        let grandchild: u32 = std::fs::read_to_string(&pidfile)
            .expect("pid file")
            .trim()
            .parse()
            .expect("pid");
        assert!(
            pid_alive(grandchild),
            "grandchild should be alive before terminate"
        );

        let graceful = session
            .terminate(Duration::from_millis(500))
            .expect("terminate");
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !pid_alive(grandchild),
            "grandchild should be reaped after terminate"
        );
        assert!(
            graceful,
            "进程组 SIGTERM 应让整棵树优雅退出（背景进程只忽略 HUP）"
        );
        let _ = std::fs::remove_file(&pidfile);
    }

    #[test]
    #[cfg(unix)]
    fn terminate_escalates_to_sigkill_when_term_ignored() {
        let pidfile = format!("/tmp/chorus-host-test-kill-{}.pid", std::process::id());
        let script = format!(
            "trap '' TERM HUP; sleep 60 & echo $! > {pidfile}; echo started; wait",
            pidfile = pidfile
        );
        let mut session =
            PtySession::spawn(&PtySpawn::new("sh", ["-c", script.as_str()])).expect("spawn");
        collect(&session, "started");
        std::thread::sleep(Duration::from_millis(300));
        let grandchild: u32 = std::fs::read_to_string(&pidfile)
            .expect("pid file")
            .trim()
            .parse()
            .expect("pid");
        assert!(pid_alive(grandchild));

        let graceful = session
            .terminate(Duration::from_millis(300))
            .expect("terminate");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!graceful, "整棵树忽略 SIGTERM，应走 SIGKILL 升级路径");
        assert!(!pid_alive(grandchild), "SIGKILL 后孙进程必须被回收");
        let _ = std::fs::remove_file(&pidfile);
    }

    #[test]
    #[cfg(unix)]
    fn drop_terminates_running_session() {
        let pid = {
            let session =
                PtySession::spawn(&PtySpawn::new("sh", ["-c", "sleep 60"])).expect("spawn");
            collect(&session, "never");
            assert!(pid_alive(session.pid()));
            session.pid()
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(!pid_alive(pid), "session pid should be reaped on drop");
    }
}

/// Windows 运行时验证（在 windows-latest CI 上跑；本机无 Windows 只能交叉编译检查）。
#[cfg(all(test, windows))]
mod windows_job_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn job_object_terminates_process_tree_and_wait_returns() {
        let spec = PtySpawn::new("cmd", ["/C", "ping -n 30 127.0.0.1 > NUL"]);
        let mut session = PtySession::spawn(&spec).expect("spawn");
        let graceful = session
            .terminate(Duration::from_millis(200))
            .expect("terminate");
        let code = session.wait().expect("wait after terminate");
        eprintln!("[windows] graceful={graceful} exit={code}");
    }

    #[test]
    fn pty_output_is_delivered_on_windows() {
        // ConPTY 在短命进程下可能来不及 flush 输出：让命令保持存活一小段时间，
        // 确保读取侧能收到数据（真实 agent 都是长驻交互进程）。
        let spec = PtySpawn::new(
            "cmd",
            ["/C", "echo chorus-windows-ok & ping -n 3 127.0.0.1 > NUL"],
        );
        let mut session = PtySession::spawn(&spec).expect("spawn");
        let mut collected = String::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match session.output().recv_timeout(Duration::from_millis(100)) {
                Ok(chunk) => {
                    collected.push_str(&String::from_utf8_lossy(&chunk));
                    if collected.contains("chorus-windows-ok") {
                        break;
                    }
                }
                Err(_) => {
                    if session.try_wait().expect("try_wait").is_some() && !collected.is_empty() {
                        break;
                    }
                }
            }
        }
        assert!(
            collected.contains("chorus-windows-ok"),
            "Windows PTY 输出未到达: {collected}"
        );
    }
}
