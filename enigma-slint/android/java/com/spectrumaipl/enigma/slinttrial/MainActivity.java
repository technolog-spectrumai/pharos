// The trial's one Android activity: the native window of NativeActivity, plus
// the system's file picker, which native code cannot open by itself (the
// answer comes back through onActivityResult, which only Java receives).
//
// No permission is asked for: the picker is the system's own, and it hands
// over only the one picture the person chooses. The picture is read into
// memory and passed to the Rust side; nothing is written to storage.
package com.spectrumaipl.enigma.slinttrial;

import android.app.NativeActivity;
import android.content.Intent;
import android.net.Uri;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;

public class MainActivity extends NativeActivity {
    private static final int PICK_PICTURE = 0x5049;
    // The same limit as engine.rs PICTURE_MAX.
    private static final int MAX_BYTES = 32 * 1024 * 1024;

    // Registered from Rust (android.rs). Both null: nothing was chosen.
    private native void picked(byte[] data, String error);

    // Called from Rust, on any thread.
    public void pickPicture() {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                    intent.addCategory(Intent.CATEGORY_OPENABLE);
                    intent.setType("image/*");
                    startActivityForResult(intent, PICK_PICTURE);
                } catch (Exception e) {
                    answer(null, "this phone has no file picker");
                }
            }
        });
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != PICK_PICTURE) {
            return;
        }
        final Uri uri = (result == RESULT_OK && data != null) ? data.getData() : null;
        if (uri == null) {
            answer(null, null);
            return;
        }
        new Thread(new Runnable() {
            @Override
            public void run() {
                try {
                    answer(read(uri), null);
                } catch (TooLarge e) {
                    answer(null, "the picture is too large (over 32 MiB)");
                } catch (Throwable e) {
                    answer(null, "the picture could not be read");
                }
            }
        }, "pick-picture").start();
    }

    private static final class TooLarge extends Exception {
    }

    private byte[] read(Uri uri) throws Exception {
        InputStream in = getContentResolver().openInputStream(uri);
        if (in == null) {
            throw new java.io.IOException("no stream");
        }
        try {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buffer = new byte[64 * 1024];
            int n;
            while ((n = in.read(buffer)) > 0) {
                if (out.size() + n > MAX_BYTES) {
                    throw new TooLarge();
                }
                out.write(buffer, 0, n);
            }
            return out.toByteArray();
        } finally {
            in.close();
        }
    }

    // If Android restarted the app while the picker was open, the Rust side
    // may not be listening yet: then the answer is dropped.
    private void answer(byte[] data, String error) {
        try {
            picked(data, error);
        } catch (Throwable e) {
            // not registered (yet)
        }
    }
}
