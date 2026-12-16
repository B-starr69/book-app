//! Novel Reader's iced interface. The desktop binary (`main.rs`) and the Android
//! library (`book-android`) both start it through [`run`].

#[cfg(target_os = "android")]
pub mod android;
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

/// The app's id on Linux desktops (the `.desktop` file's basename).
#[cfg(target_os = "linux")]
const APP_ID: &str = "io.github.bookapp.NovelReader";

/// The title bar and taskbar icon (book-iced/assets/icon.svg rendered at 256 px).
fn window_icon() -> Option<iced::window::Icon> {
    iced::window::icon::from_file_data(include_bytes!("../assets/icon.png"), None).ok()
}

/// Starts the app: the desktop binary, and `book-android`'s `android_main`.
pub fn run() -> iced::Result {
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
            icon: window_icon(),
            #[cfg(target_os = "linux")]
            platform_specific: iced::window::settings::PlatformSpecific {
                // Matches packaging/io.github.bookapp.NovelReader.desktop, so desktops pair the
                // window with its launcher and icon.
                application_id: APP_ID.to_string(),
                ..Default::default()
            },
            ..Default::default()
        })
        .exit_on_close_request(false)
        .window_size(iced::Size::new(1180.0, 780.0))
        .run()
}
