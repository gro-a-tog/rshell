use gpui_kit::*;

pub struct ShellApp;

impl Render for ShellApp {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .p_4()
                    .child("rshell")
                    .child("GPUI bootstrap is running"),
            )
    }
}

pub fn open_shell(cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(Size::new(px(720.), px(420.)), cx)),
        titlebar: Some(TitlebarOptions {
            title: Some("rshell".into()),
            ..Default::default()
        }),
        app_id: Some("rshell".to_owned()),
        ..Default::default()
    };

    if let Err(error) = gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| ShellApp)) {
        eprintln!("failed to open rshell window: {error:#}");
        std::process::exit(1);
    }
}
