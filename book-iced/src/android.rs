//! Android's document picker, opened through `MainActivity.pickDocument`
//! (packaging/android/java). Its answer comes back through `book-android`'s
//! JNI callback, which calls [`document_picked`].

use std::path::PathBuf;
use std::sync::Mutex;

use jni::JavaVM;
use jni::objects::{JObject, JValue};
use tokio::sync::oneshot;

/// What the picker returns: a copy of the file in the app's cache, `None` when
/// cancelled, or an error message.
pub type Picked = Result<Option<PathBuf>, String>;

static WAITING: Mutex<Option<oneshot::Sender<Picked>>> = Mutex::new(None);

/// Opens the system document picker for EPUB files and waits for the choice.
pub async fn pick_epub() -> Picked {
    let (sender, receiver) = oneshot::channel();
    // A picker opened earlier and never answered is abandoned.
    *WAITING.lock().unwrap_or_else(|e| e.into_inner()) = Some(sender);
    // Some file managers label EPUBs as generic binary files.
    open_picker(&["application/epub+zip", "application/octet-stream"])
        .map_err(|e| format!("Couldn't open the document picker: {e}"))?;
    receiver
        .await
        .map_err(|_| "The document picker was closed".to_string())?
}

/// Delivers the picker's answer to [`pick_epub`].
pub fn document_picked(picked: Picked) {
    if let Some(sender) = WAITING.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = sender.send(picked);
    }
}

fn open_picker(mime_types: &[&str]) -> jni::errors::Result<()> {
    let context = ndk_context::android_context();
    // SAFETY: android-activity sets the VM and the activity (a global
    // reference) before `android_main` runs and keeps both for the process.
    let vm = unsafe { JavaVM::from_raw(context.vm().cast()) }?;
    let mut env = vm.attach_current_thread()?;
    let activity = unsafe { JObject::from_raw(context.context().cast()) };

    let result = env.with_local_frame(8, |env| {
        let types =
            env.new_object_array(mime_types.len() as i32, "java/lang/String", JObject::null())?;
        for (i, mime_type) in mime_types.iter().enumerate() {
            let mime_type = env.new_string(mime_type)?;
            env.set_object_array_element(&types, i as i32, mime_type)?;
        }
        env.call_method(
            &activity,
            "pickDocument",
            "([Ljava/lang/String;)V",
            &[JValue::Object(&types)],
        )?;
        Ok(())
    });
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    result
}
