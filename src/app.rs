use gpui_kit::{
    App, Context, Entity, Render, Size, TitlebarOptions, Window, WindowBounds, WindowOptions, div,
    prelude::*, px,
};

use crate::theme::ControlState;
use crate::theme::{MaterialType, Tokens, materials};
use crate::top_bar::TopBarView;

/// The rshell application root.
///
/// Owns theme tokens, overlay visibility, and the top bar view entity.
pub struct ShellApp {
    tokens: Tokens,
    top_bar: Entity<TopBarView>,
    overview_visible: bool,
}

impl ShellApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let tokens = Tokens::built_in();
        let top_bar = cx.new(|_| TopBarView::new(tokens.clone()));
        Self {
            tokens,
            top_bar,
            overview_visible: false,
        }
    }
}

impl Render for ShellApp {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(
                materials::resolve_style(
                    ControlState::Resting,
                    MaterialType::Ambient,
                    &self.tokens,
                )
                .0,
            )
            .flex()
            .flex_col()
            .child(self.top_bar.clone())
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child("rshell"),
            )
            .child(self.render_overlay())
    }
}

impl ShellApp {
    fn render_overlay(&mut self) -> impl IntoElement {
        if !self.overview_visible {
            return div();
        }
        let bg = gpui_kit::Rgba {
            r: 0.08,
            g: 0.08,
            b: 0.10,
            a: 0.95,
        };
        let text = gpui_kit::Rgba {
            r: 0.95,
            g: 0.95,
            b: 1.0,
            a: 1.0,
        };
        div()
            .absolute()
            .inset_0()
            .bg(bg)
            .text_color(text)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child("Live Overview")
            .child("(press Escape to dismiss)")
    }
}

pub fn open_shell(cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(Size::new(px(960.), px(540.)), cx)),
        titlebar: Some(TitlebarOptions {
            title: Some("rshell".into()),
            ..Default::default()
        }),
        app_id: Some("rshell".to_owned()),
        ..Default::default()
    };

    if let Err(error) = gpui_kit::open_window(options, cx, |_, cx| cx.new(ShellApp::new)) {
        eprintln!("failed to open rshell window: {error:#}");
        std::process::exit(1);
    }
}
