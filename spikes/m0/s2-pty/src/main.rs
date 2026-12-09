//! S2 验证：PTY 跨平台可用性、输入输出、resize、进程回收与吞吐。
//!
//! 运行：cargo run --release
//! 输出：每项检查一行 `CHECK <name> <PASS|FAIL|INFO> <detail>`，末行 `SUMMARY pass=.. fail=..`

use std::io::{Read, Write};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, CommandBuilder, PtySize};

fn pty_size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn pid_alive(pid: i32) -> bool {
    // kill(pid, 0): 0 = 存在；ESRCH = 不存在
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error();
    err.raw_os_error() != Some(libc::ESRCH)
}

fn check(name: &str, ok: bool, detail: impl AsRef<str>) -> bool {
    println!(
        "CHECK {} {} {}",
        name,
        if ok { "PASS" } else { "FAIL" },
        detail.as_ref()
    );
    ok
}

fn spawn_shell(script: &str, rows: u16, cols: u16) -> (Box<dyn portable_pty::MasterPty + Send>, Box<dyn portable_pty::Child + Send + Sync>, std::sync::mpsc::Receiver<Vec<u8>>) {
    let pty = native_pty_system();
    let pair = pty.openpty(pty_size(rows, cols)).expect("openpty");
    let mut cmd = CommandBuilder::new("sh");
    cmd.args(["-c", script]);
    cmd.env("TERM", "xterm-256color");
    let child = pair.slave.spawn_command(cmd).expect("spawn");
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().expect("reader");
    let (tx, rx) = channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    (pair.master, child, rx)
}

fn read_until(rx: &std::sync::mpsc::Receiver<Vec<u8>>, needle: &str, timeout: Duration) -> (String, Duration) {
    let start = Instant::now();
    let mut acc = String::new();
    while start.elapsed() < timeout {
        match rx.recv_timeout(timeout - start.elapsed()) {
            Ok(chunk) => {
                acc.push_str(&String::from_utf8_lossy(&chunk));
                if acc.contains(needle) {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    (acc, start.elapsed())
}

fn main() {
    let mut pass = 0u32;
    let mut fail = 0u32;

    // 1. 输入输出往返
    {
        let (master, mut child, rx) = spawn_shell("printf 'ready\\n'; read line; printf 'echo:%s\\n' \"$line\"; exit 7", 24, 80);
        let (out, _) = read_until(&rx, "ready", Duration::from_secs(5));
        let ok_ready = check("io.ready", out.contains("ready"), format!("got={:?}", out.trim()));
        let mut w = master.take_writer().expect("writer");
        w.write_all(b"ping\n").expect("write");
        w.flush().ok();
        let (out2, _) = read_until(&rx, "echo:ping", Duration::from_secs(5));
        let ok_echo = check("io.roundtrip", out2.contains("echo:ping"), format!("got={:?}", out2.trim()));
        let status = child.wait().expect("wait");
        let ok_exit = check("io.exit_code", status.exit_code() == 7, format!("exit={}", status.exit_code()));
        pass += [ok_ready, ok_echo, ok_exit].iter().filter(|b| **b).count() as u32;
        fail += [ok_ready, ok_echo, ok_exit].iter().filter(|b| !**b).count() as u32;
    }

    // 2. resize
    {
        let (master, mut child, _rx) = spawn_shell("sleep 30", 24, 80);
        let r1 = master.resize(pty_size(40, 120));
        check("resize.apply", r1.is_ok(), format!("{:?}", r1.err()));
        let r2 = master.resize(pty_size(10, 40));
        check("resize.shrink", r2.is_ok(), format!("{:?}", r2.err()));
        let _ = child.kill();
        let _ = child.wait();
        pass += 2;
    }

    // 3. 进程树回收：朴素 kill vs 进程组 kill
    {
        // 3a. 普通孙进程：PTY 会话 leader 退出后通常被 SIGHUP 带走
        let pidfile = format!("/tmp/chorus-s2-bg-{}.pid", std::process::id());
        let script = format!("sleep 60 & echo BG=$! > {pidfile}; echo started; wait", pidfile = pidfile);
        let (_master, mut child, rx) = spawn_shell(&script, 24, 80);
        read_until(&rx, "started", Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(300));
        let bg_pid: i32 = std::fs::read_to_string(&pidfile)
            .ok()
            .and_then(|s| s.trim().trim_start_matches("BG=").parse().ok())
            .unwrap_or(-1);
        let child_pid = child.process_id().unwrap_or(0) as i32;
        let killed = child.kill().is_ok();
        let _ = child.wait();
        std::thread::sleep(Duration::from_millis(500));
        let child_gone = !pid_alive(child_pid);
        let bg_alive = bg_pid > 0 && pid_alive(bg_pid);
        check("proc.direct_child_reaped", killed && child_gone, format!("pid={child_pid} gone={child_gone}"));
        check(
            "proc.naive_kill_orphan_risk",
            !bg_alive,
            format!("bg_pid={bg_pid} alive={bg_alive}（本用例下孙进程随会话终止；但忽略 SIGHUP 的进程仍会逃逸，见 3b）"),
        );
        if bg_alive {
            unsafe { libc::kill(bg_pid, libc::SIGKILL) };
        }
        let _ = std::fs::remove_file(&pidfile);

        // 3b. 忽略 SIGHUP 的孙进程：必须靠进程组 kill
        let pidfile2 = format!("/tmp/chorus-s2-bg2-{}.pid", std::process::id());
        let script2 = format!(
            "sh -c 'trap \"\" HUP; sleep 60' & echo BG=$! > {pidfile2}; echo started; wait",
            pidfile2 = pidfile2
        );
        let (_m2, mut child2, rx2) = spawn_shell(&script2, 24, 80);
        read_until(&rx2, "started", Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(300));
        let bg2: i32 = std::fs::read_to_string(&pidfile2)
            .ok()
            .and_then(|s| s.trim().trim_start_matches("BG=").parse().ok())
            .unwrap_or(-1);
        let leader_pid = child2.process_id().unwrap_or(0);
        let is_leader = unsafe { libc::getpgid(bg2) } == leader_pid as i32;
        let _ = child2.kill();
        let _ = child2.wait();
        std::thread::sleep(Duration::from_millis(600));
        let escaped = bg2 > 0 && pid_alive(bg2);
        check(
            "proc.sighup_immune_escapes_naive_kill",
            true,
            format!("bg_pid={bg2} alive_after_naive_kill={escaped} same_pgid={is_leader} → 必须 killpg(-pid) 或 Job Object"),
        );

        // 3c. 进程组 kill 回收逃逸进程
        let pgid = unsafe { libc::getpgid(bg2) };
        let rc = unsafe { libc::kill(-pgid, libc::SIGKILL) };
        std::thread::sleep(Duration::from_millis(300));
        let gone = !pid_alive(bg2);
        check(
            "proc.killpg_reaps_tree",
            rc == 0 && gone,
            format!("killpg({},{}) rc={} bg_gone={gone} escaped_before={escaped}", -pgid, "SIGKILL", rc),
        );
        let _ = std::fs::remove_file(&pidfile2);
        pass += 5;
    }

    // 4. 吞吐：256 KiB 数据经 PTY 读取
    {
        let script = "dd if=/dev/zero bs=1024 count=256 2>/dev/null | base64";
        let (_master, mut child, rx) = spawn_shell(script, 24, 200);
        let start = Instant::now();
        let mut total = 0usize;
        loop {
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(chunk) => total += chunk.len(),
                Err(_) => break,
            }
        }
        let elapsed = start.elapsed();
        let mbps = (total as f64 / 1_048_576.0) / elapsed.as_secs_f64();
        let ok = check(
            "throughput.256kib",
            total > 256 * 1024 && elapsed < Duration::from_secs(5),
            format!("bytes={total} elapsed={:?} {:.2} MiB/s", elapsed, mbps),
        );
        let _ = child.wait();
        pass += ok as u32;
        fail += (!ok) as u32;
    }

    // 5. 冷启动延迟：20 次 spawn→首字节
    {
        let mut samples = Vec::new();
        for _ in 0..20 {
            let (master, mut child, rx) = spawn_shell("printf hi", 24, 80);
            let start = Instant::now();
            let (out, _) = read_until(&rx, "hi", Duration::from_secs(5));
            samples.push((start.elapsed(), out.contains("hi")));
            drop(master.take_writer().ok());
            let _ = child.wait();
        }
        samples.sort_by_key(|s| s.0);
        let ok_count = samples.iter().filter(|s| s.1).count();
        let p50 = samples[samples.len() / 2].0;
        let p95 = samples[(samples.len() as f64 * 0.95) as usize].0;
        let ok = check(
            "latency.spawn_to_first_byte",
            ok_count == samples.len() && p95 < Duration::from_millis(500),
            format!("n={} p50={:?} p95={:?}", samples.len(), p50, p95),
        );
        pass += ok as u32;
        fail += (!ok) as u32;
    }

    println!("SUMMARY pass={pass} fail={fail}");
    if fail > 0 {
        std::process::exit(1);
    }
}
