//! Android entry point. NativeActivity loads this library and calls
//! `android_main` on its own thread; the app is the same iced interface as on
//! desktop, run by the patched iced_winit in vendor/.

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: iced_winit::winit::platform::android::activity::AndroidApp) {
    book_core::platform::init_logging();
    // Panics would otherwise vanish: there's no stderr on Android.
    std::panic::set_hook(Box::new(|info| log::error!("{info}")));

    // The app's private storage (/data/data/<package>/files): database, covers, sources.
    if let Some(dir) = app.internal_data_path() {
        book_core::platform::set_app_data_dir(dir);
    }
    iced_winit::set_android_app(app);
    load_system_fonts();

    if let Err(e) = book_iced::run() {
        log::error!("The app stopped: {e}");
    }
}

/// fontdb only knows desktop font folders, so on Android iced would find no
/// fonts and draw no text. Load Android's, and map the generic families to them.
#[cfg(target_os = "android")]
fn load_system_fonts() {
    let mut fonts = iced_graphics::text::font_system()
        .write()
        .expect("font system lock");
    let db = fonts.raw().db_mut();
    db.load_fonts_dir("/system/fonts");
    db.set_sans_serif_family("Roboto");
    db.set_serif_family("Noto Serif");
    db.set_monospace_family("Droid Sans Mono");
    log::info!("Loaded {} system font faces", db.len());
}

/// `MainActivity.onDocumentPicked(String path, String error)`: the document
/// picker's answer, a copy of the file in the app's cache; both null when cancelled.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_bookapp_novelreader_MainActivity_onDocumentPicked(
    mut env: jni::JNIEnv<'_>,
    _class: jni::objects::JClass<'_>,
    path: jni::objects::JString<'_>,
    error: jni::objects::JString<'_>,
) {
    let mut read = |s: &jni::objects::JString<'_>| -> Option<String> {
        if s.is_null() {
            None
        } else {
            env.get_string(s).ok().map(String::from)
        }
    };
    let picked = match (read(&path), read(&error)) {
        (Some(path), _) => Ok(Some(std::path::PathBuf::from(path))),
        (None, Some(error)) => Err(error),
        (None, None) => Ok(None),
    };
    log::info!("Document picker: {picked:?}");
    book_iced::android::document_picked(picked);
}
