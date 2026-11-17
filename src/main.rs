mod app;

use std::time::Duration;

const SMOKE_TEST_DELAY: Duration = Duration::from_secs(3);

fn main() {
    let smoke_test = std::env::args().any(|arg| arg == "--smoke-test");

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            app::open_shell(cx);

            if smoke_test {
                eprintln!("rshell smoke test: window opened");
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(SMOKE_TEST_DELAY).await;
                    eprintln!("rshell smoke test: requesting shutdown");
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });

    if smoke_test {
        eprintln!("rshell smoke test: application returned normally");
    }
}
