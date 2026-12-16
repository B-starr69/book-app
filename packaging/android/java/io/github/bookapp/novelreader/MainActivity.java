package io.github.bookapp.novelreader;

import android.app.NativeActivity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;

/**
 * NativeActivity plus what the Rust side can't do alone: Android's document
 * picker, whose answer only arrives in onActivityResult. Everything else is in
 * libbook_android.so (crate book-android).
 */
public class MainActivity extends NativeActivity {
    static {
        // NativeActivity loads the library too, but only a library loaded here
        // can provide this class's native methods.
        System.loadLibrary("book_android");
    }

    private static final int PICK_DOCUMENT = 1;

    /** Called from Rust, on any thread: opens the system document picker. */
    public void pickDocument(final String[] mimeTypes) {
        runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            intent.putExtra(Intent.EXTRA_MIME_TYPES, mimeTypes);
            try {
                startActivityForResult(intent, PICK_DOCUMENT);
            } catch (Exception e) {
                onDocumentPicked(null, e.toString());
            }
        });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != PICK_DOCUMENT) {
            return;
        }
        final Uri uri = resultCode == RESULT_OK && data != null ? data.getData() : null;
        if (uri == null) {
            onDocumentPicked(null, null);
            return;
        }
        // Off the UI thread: the file may be large, or still downloading from a cloud drive.
        new Thread(() -> {
            try {
                onDocumentPicked(copyToCache(uri).getAbsolutePath(), null);
            } catch (Exception e) {
                onDocumentPicked(null, e.toString());
            }
        }).start();
    }

    /** Copies the picked document into the app's cache, under its own file name. */
    private File copyToCache(Uri uri) throws IOException {
        String name = "import.epub";
        try (Cursor cursor = getContentResolver().query(
                uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (cursor != null && cursor.moveToFirst() && !cursor.isNull(0)) {
                name = new File(cursor.getString(0)).getName();
            }
        }
        File dir = new File(getCacheDir(), "imports");
        if (!dir.isDirectory() && !dir.mkdirs()) {
            throw new IOException("Can't create " + dir);
        }
        File file = new File(dir, name);
        try (InputStream in = getContentResolver().openInputStream(uri);
                OutputStream out = new FileOutputStream(file)) {
            if (in == null) {
                throw new IOException("Can't open " + uri);
            }
            byte[] buffer = new byte[64 * 1024];
            int read;
            while ((read = in.read(buffer)) > 0) {
                out.write(buffer, 0, read);
            }
        }
        return file;
    }

    /**
     * Implemented in Rust (book-android): the copied file's path; or null with
     * an error message, or with null when the picker was cancelled.
     */
    private static native void onDocumentPicked(String path, String error);
}
