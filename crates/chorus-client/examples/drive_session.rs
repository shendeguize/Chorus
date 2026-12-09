//! 会话驱动：等待输出出现指定模式后发送按键，再收集输出（用于真实 CLI 的交互验证）。
//!
//! 用法：`cargo run -q -p chorus-client --example drive_session -- \
//!   <socket> <program> <agent> <workspace> <wait-pattern> <keys> <seconds>`
//!
//! `keys` 支持 `<down> <up> <enter> <esc> <tab> <space>` 与普通字符；
//! `wait-pattern` 匹配时忽略大小写、空白与控制序列。

#[cfg(not(unix))]
fn main() {
    eprintln!("drive_session 仅支持 Unix socket");
    std::process::exit(2);
}

#[cfg(unix)]
fn main() -> std::io::Result<()> {
    use std::time::{Duration, Instant};

    use chorus_client::DaemonClient;

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 7 {
        eprintln!(
            "用法: drive_session <socket> <program> <agent> <workspace> <wait-pattern> <keys> <seconds>"
        );
        std::process::exit(2);
    }
    let (socket, program, agent, workspace) = (&args[0], &args[1], &args[2], &args[3]);
    let wait_pattern = normalize(&args[4]);
    let keys = decode_keys(&args[5]);
    let seconds: u64 = args[6].parse().unwrap_or(10);

    let mut client = DaemonClient::connect_unix(socket)?;
    client.ping()?;
    let id = client.create(program, &[], agent, workspace)?;
    let (replay, rx) = client.subscribe(&id, 0)?;

    let mut text = String::new();
    let mut sent = false;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    for record in &replay {
        if let chorus_proto::Event::PtyChunk { data, .. } = &record.event {
            text.push_str(&String::from_utf8_lossy(data));
        }
    }
    while Instant::now() < deadline {
        if !sent && normalize(&strip_ansi(&text)).contains(&wait_pattern) {
            std::thread::sleep(Duration::from_millis(300));
            client.input(&id, &keys)?;
            sent = true;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(record) => {
                if let chorus_proto::Event::PtyChunk { data, .. } = &record.event {
                    text.push_str(&String::from_utf8_lossy(data));
                }
            }
            Err(_) => continue,
        }
    }
    println!("--- sent={sent} ---");
    println!("{}", strip_ansi(&text));
    let _ = client.kill(&id);
    Ok(())
}

#[cfg(unix)]
fn decode_keys(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(index) = rest.find('<') {
        out.push_str(&rest[..index]);
        let tail = &rest[index..];
        let Some(end) = tail.find('>') else {
            out.push_str(tail);
            rest = "";
            break;
        };
        let token = &tail[1..end];
        out.push_str(match token {
            "down" => "\u{1b}[B",
            "up" => "\u{1b}[A",
            "enter" => "\r",
            "esc" => "\u{1b}",
            "tab" => "\t",
            "space" => " ",
            other => other,
        });
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(unix)]
fn normalize(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[cfg(unix)]
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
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
