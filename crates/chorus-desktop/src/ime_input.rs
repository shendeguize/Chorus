//! 让桌面输入框接入系统输入法（IME）的自定义 Element。
//!
//! 背景：GPUI 要求 `window.handle_input()` 只在 **paint 阶段**调用，
//! 因此普通 `div` 无法挂载输入法；必须实现自己的 `Element`，
//! 在 paint 里把 `ElementInputHandler` 交给窗口。
//!
//! 同时该 Element 负责把文本 shape 成行（`ShapedLine`），
//! 这样 `bounds_for_range` 才能把字符位置换算成屏幕坐标 —— 输入法候选窗
//! 需要这个坐标才能出现在正确位置。

use std::ops::Range;

use gpui::{
    App, Bounds, Element, ElementId, ElementInputHandler, Entity, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, PaintQuad, Pixels, ShapedLine, SharedString, Style,
    TextRun, UnderlineStyle, Window, fill, point, px, relative, size,
};

use crate::app::Desktop;

/// 输入框元素：负责排版、光标、以及向窗口注册输入法处理器。
pub struct ImeInputElement {
    /// 宿主视图（Desktop）。
    pub view: Entity<Desktop>,
    /// 当前文本。
    pub text: SharedString,
    /// 占位符（文本为空时显示）。
    pub placeholder: SharedString,
    /// 光标位置（字节索引，GPUI 的 ShapedLine 按字节）。
    pub cursor_byte: usize,
    /// 组字区（字节区间），用于给 IME 组合内容加下划线。
    pub marked: Option<Range<usize>>,
    /// 文本颜色。
    pub text_color: gpui::Hsla,
    /// 占位符颜色。
    pub placeholder_color: gpui::Hsla,
    /// 字号。
    pub font_size: Pixels,
    /// 行高。
    pub line_height: Pixels,
}

/// 排版结果（prepaint 产出，paint 使用）。
pub struct Prepaint {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    marked_underline: Option<PaintQuad>,
}

impl IntoElement for ImeInputElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for ImeInputElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let _ = cx;
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = self.line_height.into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let text_style = window.text_style();
        let (display_text, color) = if self.text.is_empty() {
            (self.placeholder.clone(), self.placeholder_color)
        } else {
            (self.text.clone(), self.text_color)
        };

        let base_run = TextRun {
            len: display_text.len(),
            font: text_style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // 组字区加下划线：让用户区分「正在组合」与「已上屏」
        let runs = match &self.marked {
            Some(range) if range.end <= display_text.len() && !range.is_empty() => vec![
                TextRun {
                    len: range.start,
                    ..base_run.clone()
                },
                TextRun {
                    len: range.end - range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..base_run.clone()
                },
                TextRun {
                    len: display_text.len() - range.end,
                    ..base_run.clone()
                },
            ],
            _ => vec![base_run],
        };

        let font_size = self.font_size;
        let line_height = self.line_height;
        let shaped = window
            .text_system()
            .shape_line(display_text.clone(), font_size, &runs, None);

        // 把「每个字节位置的 x 偏移」写回宿主，供 IME 的 bounds_for_range 使用
        let mut x_offsets = Vec::with_capacity(display_text.len() + 1);
        for byte in 0..=display_text.len() {
            x_offsets.push(f32::from(shaped.x_for_index(byte)));
        }
        self.view.update(cx, |desktop, _cx| {
            desktop.ime_geometry = Some(crate::app::ImeGeometry {
                bounds,
                line_height: self.line_height,
                x_offsets,
            });
        });

        let cursor_byte = self.cursor_byte.min(display_text.len());
        let cursor_x = shaped.x_for_index(cursor_byte);
        let cursor = fill(
            Bounds::new(
                point(bounds.left() + cursor_x, bounds.top()),
                size(px(1.5), line_height),
            ),
            self.text_color,
        );
        let marked_underline = None;

        Prepaint {
            line: Some(shaped),
            cursor: Some(cursor),
            marked_underline,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // 关键：在 paint 阶段把 IME 处理器注册给窗口。
        // 没有这一步，系统输入法完全不知道这里有一个文本输入区域。
        if let Some(focus_handle) = self.view.read(cx).focus_handle() {
            window.handle_input(
                &focus_handle,
                ElementInputHandler::new(bounds, self.view.clone()),
                cx,
            );
        }

        if let Some(line) = prepaint.line.take() {
            let _ = line.paint(bounds.origin, self.line_height, window, cx);
        }
        if let Some(quad) = prepaint.cursor.take() {
            window.paint_quad(quad);
        }
        if let Some(quad) = prepaint.marked_underline.take() {
            window.paint_quad(quad);
        }
    }
}
