pub mod app;
pub mod book_render;
pub mod helpers;
pub mod html_parser;
pub mod novel_preprocessor;
pub mod theme;
pub mod tts_manager;

use app::MyApp;

fn get_theme(_app: &MyApp) -> iced::Theme {
    iced::Theme::Dark
}

pub fn main() -> iced::Result {
    // rustls refuses to pick a crypto backend on its own when several are compiled in.
    let _ = rustls::crypto::ring::default_provider().install_default();
    iced::application(MyApp::new, MyApp::update, MyApp::view)
        .title("Antigravity Novel Reader")
        .theme(get_theme)
        .subscription(MyApp::subscription)
        // Closing is handled in `update` so reading progress is saved first.
        .exit_on_close_request(false)
        .window_size(iced::Size::new(1080.0, 750.0))
        .run()
}
