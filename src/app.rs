use gpui_kit::{
    App, Context, IntoElement, Render, Size, TitlebarOptions, Window, WindowBounds, WindowOptions,
    div, prelude::*, px,
};

use crate::application::Coordinator;
use crate::theme::{ControlState, MaterialType, Tokens, materials};
use crate::top_bar::TopBarView;

/// The rshell application root.
///
/// Owns theme tokens and the S03 coordinator (confirmed shell state), and
/// renders the S06 top bar on top of the ambient material.
pub struct ShellApp {
    tokens: Tokens,
    coordinator: Coordinator,
    top_bar: TopBarView,
}

impl ShellApp {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        let tokens = Tokens::built_in();
        let top_bar = TopBarView::new(tokens.clone(), None);
        Self {
            tokens,
            coordinator: Coordinator::new(),
            top_bar,
        }
    }
}

impl Render for ShellApp {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(materials::resolve_style(
                ControlState::Resting,
                MaterialType::Ambient,
                &self.tokens,
            )
            .0)
            .flex()
            .flex_col()
            .child(self.top_bar.render_bar(window, self.coordinator.state()))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child("rshell"),
            )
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
