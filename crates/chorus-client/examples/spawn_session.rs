//! 创建一个会话并打印 id（不等待、不终止），用于脚本化验证。
//!
//! 用法：`cargo run -q -p chorus-client --example spawn_session -- \
//!   <socket> <program> <agent> <workspace>`

#[cfg(not(unix))]
fn main() {
    eprintln!("spawn_session 仅支持 Unix socket");
    std::process::exit(2);
}

#[cfg(unix)]
fn main() -> std::io::Result<()> {
    use chorus_client::DaemonClient;

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 4 {
        eprintln!("用法: spawn_session <socket> <program> <agent> <workspace>");
        std::process::exit(2);
    }
    let mut client = DaemonClient::connect_unix(&args[0])?;
    client.ping()?;
    let id = client.create(&args[1], &[], &args[2], &args[3])?;
    println!("{id}");
    Ok(())
}
