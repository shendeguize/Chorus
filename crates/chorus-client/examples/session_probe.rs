//! 会话探针：创建会话、采集若干秒输出、打印纯文本并终止。
//!
//! 用法：`cargo run -q -p chorus-client --example session_probe -- \
//!   <socket> <program> <agent> <workspace> <seconds>`
//!
//! 用于手动/E2E 验证真实 agent CLI（只启动、不发送 prompt）。

#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use chorus_client::DaemonClient;

#[cfg(not(unix))]
fn main() {
    eprintln!("session_probe 仅支持 Unix socket；Windows 请用 --tcp + token 方式连接");
    std::process::exit(2);
}

#[cfg(unix)]
fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 5 {
        eprintln!("用法: session_probe <socket> <program> <agent> <workspace> <seconds>");
        std::process::exit(2);
    }
    let (socket, program, agent, workspace) = (&args[0], &args[1], &args[2], &args[3]);
    let seconds: u64 = args[4].parse().unwrap_or(5);

    let mut client = DaemonClient::connect_unix(socket)?;
    client.ping()?;
    let id = client.create(program, &[], agent, workspace)?;
    let (replay, rx) = client.subscribe(&id, 0)?;

    let mut text = String::new();
    for record in &replay {
        if let chorus_proto::Event::PtyChunk { data, .. } = &record.event {
            text.push_str(&String::from_utf8_lossy(data));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        if let Ok(record) = rx.recv_timeout(Duration::from_millis(100))
            && let chorus_proto::Event::PtyChunk { data, .. } = &record.event
        {
            text.push_str(&String::from_utf8_lossy(data));
        }
    }
    println!("{}", strip_ansi(&text));
    client.kill(&id)?;
    Ok(())
}

#[cfg(unix)]
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            // ESC [ ... final byte，或 ESC ] ... BEL/ST
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next == '\u{7}' {
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(ch);
    }
    out
}
