//! chorus-desktop 入口：平台门禁 + GUI 启动。
//!
//! GPUI 的传递依赖 `xattr 0.2.3` 在 `target_os = "linux"` 下引用不存在的
//! `libc::ENOATTR`，因此 Linux 上没有可用构建。ADR-0007 规定首发 macOS + Linux
//! 终端面、Windows beta；桌面壳按平台门禁跳过 Linux，由 TUI / Web / WASM 承担 Linux 交互。

#[cfg(not(target_os = "linux"))]
mod app;
mod ime;
mod ime_input;
mod line_edit;

#[cfg(not(target_os = "linux"))]
fn main() {
    app::main();
}

#[cfg(target_os = "linux")]
fn main() {
    eprintln!(
        "chorus-desktop: Linux 暂不支持 GPUI 桌面壳（上游 zed-async-tar/xattr 在 Linux 构建失败）。\n\
         请使用 `chorus-tui`（终端）或 Web 壳（`chorus-daemon --http ...`）——见 ADR-0007。"
    );
    std::process::exit(2);
}
