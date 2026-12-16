// Platform abstraction layer for handling platform-specific behaviors
// This module provides a unified interface for platform differences

use std::path::PathBuf;

static APP_DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Overrides [`get_app_data_dir`]. Mobile entry points call it at startup with the
/// folder the OS gives the app (on Android, the activity's internal data path).
pub fn set_app_data_dir(dir: PathBuf) {
    let _ = APP_DATA_DIR.set(dir);
}

/// Get the application data directory appropriate for the current platform
pub fn get_app_data_dir() -> PathBuf {
    if let Some(dir) = APP_DATA_DIR.get() {
        return dir.clone();
    }

    #[cfg(target_os = "android")]
    {
        // Normally set through `set_app_data_dir` by the Android entry point.
        if let Ok(path) = std::env::var("EXTERNAL_CACHE_DIR") {
            return PathBuf::from(path);
        }
        // Fallback to temp
        std::env::temp_dir()
    }

    #[cfg(target_os = "ios")]
    {
        // On iOS, use the Documents directory in the app's sandbox
        use std::path::Path;
        if let Some(home) = dirs::home_dir() {
            return home.join("Documents");
        }
        std::env::temp_dir()
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        // Desktop platforms
        if let Some(data_dir) = dirs::data_dir() {
            return data_dir.join("book-app");
        }
        std::env::temp_dir()
    }
}

/// Get the database path appropriate for the current platform
pub fn get_db_path() -> PathBuf {
    let app_dir = get_app_data_dir();
    let _ = std::fs::create_dir_all(&app_dir);
    app_dir.join("books.db")
}

/// Get the directory where imported book files (epub, mobi, pdf) are stored.
pub fn get_books_dir() -> PathBuf {
    let app_dir = get_app_data_dir();
    let books_dir = app_dir.join("books");

    let _ = std::fs::create_dir_all(&books_dir);

    books_dir
}

/// Get the directory where webnovel chapter indexes and HTML files are stored.
pub fn get_webnovels_dir() -> PathBuf {
    let app_dir = get_app_data_dir();
    let webnovels_dir = app_dir.join("webnovels");

    let _ = std::fs::create_dir_all(&webnovels_dir);

    webnovels_dir
}

/// Get the covers cache directory
pub fn get_covers_dir() -> PathBuf {
    let app_dir = get_app_data_dir();
    let covers_dir = app_dir.join("covers");

    let _ = std::fs::create_dir_all(&covers_dir);

    covers_dir
}

/// Get the directory where imported source plugins (`sources/<id>/index.js`) are stored.
pub fn get_sources_dir() -> PathBuf {
    let sources_dir = get_app_data_dir().join("sources");

    let _ = std::fs::create_dir_all(&sources_dir);

    sources_dir
}

/// Initialize platform-specific logging
pub fn init_logging() {
    #[cfg(target_os = "android")]
    {
        // Shows in `adb logcat -s NovelReader`.
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("NovelReader"),
        );
    }

    #[cfg(target_os = "ios")]
    {
        // iOS logging: use standard println! which routes to system log
        // Or use log crate with a simple implementation
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        // Desktop: use standard logging if needed
    }
}

/// Check if running on a mobile platform
pub fn is_mobile() -> bool {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        true
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        false
    }
}

/// Get the optimal UI scale for the current platform
pub fn get_ui_scale() -> f32 {
    #[cfg(target_os = "android")]
    {
        1.0 // Will be scaled by system DPI
    }

    #[cfg(target_os = "ios")]
    {
        1.0 // Will be scaled by system DPI
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        1.0
    }
}
