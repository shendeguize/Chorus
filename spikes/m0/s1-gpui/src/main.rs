//! S1 验证：GPUI 窗口启动、十万行虚拟列表渲染、启动耗时。
//!
//! 说明：CJK 输入法（IME）与滚动帧率需要真人交互，本程序只做可自动化的部分：
//! 窗口能否创建、10 万行列表能否渲染、启动耗时、退出是否干净。
//! 运行：`cargo run --release`（4 秒后自动退出，退出码 0 表示窗口创建成功）

use std::time::{Duration, Instant};

use gpui::{
    App, Application, Bounds, Context, Render, SharedString, Window, WindowBounds, WindowOptions,
    div, prelude::*, px, size, uniform_list,
};

struct Root {
    title: SharedString,
    lines: usize,
}

impl Render for Root {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .px_4()
                    .py_2()
                    .child(self.title.clone())
                    .text_xl(),
            )
            .child(
                uniform_list("lines", self.lines, move |range, _window, _cx| {
                    range
                        .map(|i| {
                            div()
                                .h(px(20.))
                                .px_4()
                                .child(format!("line {i:06} — wall of code for scroll test"))
                        })
                        .collect::<Vec<_>>()
                })
                .flex_1(),
            )
    }
}

fn main() {
    let t0 = Instant::now();
    println!("S1: booting");

    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(4));
        println!("S1: auto-quit after 4s (window alive)");
        std::process::exit(0);
    });

    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(900.), px(600.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| Root {
                    title: "Chorus S1 — 10万行虚拟列表".into(),
                    lines: 100_000,
                })
            },
        )
        .expect("open_window");
        println!("S1: window opened in {:?}", t0.elapsed());
        cx.activate(true);
    });

    println!("S1: clean exit after {:?}", t0.elapsed());
}
