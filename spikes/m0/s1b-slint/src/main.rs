//! S1b：Slint 后端最小窗口验证（GPUI 被 Metal 工具链阻塞时的回退证据）。
//!
//! 验证：窗口可创建、CJK 文本可渲染、事件循环可正常退出（3 秒后自动关闭）。

use std::time::Duration;

slint::slint! {
    export component App inherits Window {
        width: 900px;
        height: 600px;
        background: #202020;
        Text {
            x: 24px;
            y: 24px;
            text: "Chorus S1b — 中文渲染测试 · CJK · Țėšt";
            color: white;
            font-size: 22px;
        }
        Text {
            x: 24px;
            y: 64px;
            text: "Slint 1.19 · winit + femtovg · 无 Xcode 环境下可编译可运行";
            color: #b0b0b0;
            font-size: 14px;
        }
    }
}

fn main() {
    println!("S1b: booting");
    let app = App::new().expect("create window");
    println!("S1b: window created");
    slint::Timer::single_shot(Duration::from_secs(3), || {
        slint::quit_event_loop().ok();
    });
    app.run().expect("run event loop");
    println!("S1b: clean exit");
}
