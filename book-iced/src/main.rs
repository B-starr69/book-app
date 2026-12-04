pub mod app;
pub mod book_render;
pub mod helpers;
pub mod html_parser;
pub mod icons;
pub mod novel_preprocessor;
pub mod theme;
pub mod tts_manager;

use app::MyApp;

fn get_theme(_app: &MyApp) -> iced::Theme {
    static THEME: std::sync::LazyLock<iced::Theme> = std::sync::LazyLock::new(theme::app_theme);
    THEME.clone()
}

pub fn main() -> iced::Result {
    // rustls refuses to pick a crypto backend on its own when several are compiled in.
    let _ = rustls::crypto::ring::default_provider().install_default();
    app::warm_up_fonts();
    iced::application(MyApp::new, MyApp::update, MyApp::view)
        .title("Novel Reader")
        .theme(get_theme)
        .subscription(MyApp::subscription)
        // Closing is handled in `update` so reading progress is saved first.
        .window(iced::window::Settings {
            min_size: Some(iced::Size::new(360.0, 480.0)),
            ..Default::default()
        })
        .exit_on_close_request(false)
        .window_size(iced::Size::new(1180.0, 780.0))
        .run()
}
