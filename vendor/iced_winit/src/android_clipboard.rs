//! Local patch (book-app): the clipboard on Android, through the activity's
//! `ClipboardManager` over JNI. window_clipboard has no Android backend.
#![allow(unsafe_code)]

use jni::objects::{JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};

/// The clipboard's text, if it holds any.
pub(crate) fn read() -> Option<String> {
    with_clipboard(|env, context, manager| {
        let clip = env
            .call_method(manager, "getPrimaryClip", "()Landroid/content/ClipData;", &[])?
            .l()?;
        if clip.is_null() {
            return Ok(None);
        }
        if env.call_method(&clip, "getItemCount", "()I", &[])?.i()? < 1 {
            return Ok(None);
        }
        let item = env
            .call_method(
                &clip,
                "getItemAt",
                "(I)Landroid/content/ClipData$Item;",
                &[JValue::Int(0)],
            )?
            .l()?;
        // Text, or a URI / intent rendered as text.
        let text = env
            .call_method(
                &item,
                "coerceToText",
                "(Landroid/content/Context;)Ljava/lang/CharSequence;",
                &[context.into()],
            )?
            .l()?;
        if text.is_null() {
            return Ok(None);
        }
        let text = env
            .call_method(&text, "toString", "()Ljava/lang/String;", &[])?
            .l()?;
        let text: String = env.get_string(&JString::from(text))?.into();
        Ok(Some(text))
    })
    .flatten()
}

/// Puts `contents` on the clipboard as plain text.
pub(crate) fn write(contents: &str) {
    let _ = with_clipboard(|env, _context, manager| {
        let label = env.new_string("Novel Reader")?;
        let text = env.new_string(contents)?;
        let clip = env
            .call_static_method(
                "android/content/ClipData",
                "newPlainText",
                "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;",
                &[(&label).into(), (&text).into()],
            )?
            .l()?;
        let _ = env.call_method(
            manager,
            "setPrimaryClip",
            "(Landroid/content/ClipData;)V",
            &[(&clip).into()],
        )?;
        Ok(())
    });
}

/// Runs `f` with the activity and its `ClipboardManager` on this thread's JNI
/// environment. Java exceptions are logged and cleared; errors give `None`.
fn with_clipboard<T>(
    f: impl FnOnce(&mut JNIEnv<'_>, &JObject<'_>, &JObject<'_>) -> jni::errors::Result<T>,
) -> Option<T> {
    let context = ndk_context::android_context();
    // SAFETY: android-activity sets the VM and activity (a global reference)
    // before `android_main` runs, and keeps both alive for the process.
    let vm = unsafe { JavaVM::from_raw(context.vm().cast()) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let activity = unsafe { JObject::from_raw(context.context().cast()) };

    let result = env.with_local_frame(16, |env| {
        let service = env.new_string("clipboard")?;
        let manager = env
            .call_method(
                &activity,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[(&service).into()],
            )?
            .l()?;
        f(env, &activity, &manager)
    });

    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    result
        .map_err(|error| log::warn!("Clipboard: {error}"))
        .ok()
}
