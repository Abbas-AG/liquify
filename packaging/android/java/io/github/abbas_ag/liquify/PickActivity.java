package io.github.abbas_ag.liquify;

import android.app.Activity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;

/**
 * Android's own file chooser for one file (a backup, a playlist). What's picked is copied into
 * the cache, since Liquify reads paths and Android hands out addresses; Rust waits for
 * {@link #take} (src/system/android_portal.rs).
 */
public final class PickActivity extends Activity {
    private static volatile String answer;

    /** Opens the chooser. */
    public static void start(Activity from) {
        answer = null;
        from.runOnUiThread(() -> from.startActivity(new Intent(from, PickActivity.class)));
    }

    /** The copy's path, "" when nothing was picked, "!why" when it couldn't be read, null while it's open. */
    public static String take() {
        return answer;
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state != null) return;
        try {
            // (In Downloads, where the backups are: it would open on "Recent", which doesn't show them.)
            Uri downloads = DocumentsContract.buildDocumentUri("com.android.externalstorage.documents", "primary:Download");
            startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                    .putExtra(DocumentsContract.EXTRA_INITIAL_URI, downloads), 1);
        } catch (RuntimeException e) {
            answer = "!This phone has no file chooser";
            finish();
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        Uri from = result == RESULT_OK && data != null ? data.getData() : null;
        if (from == null) {
            answer = "";
            finish();
            return;
        }
        // (A file from the cloud comes over the network.)
        new Thread(() -> {
            answer = copy(from);
            runOnUiThread(this::finish);
        }).start();
    }

    private String copy(Uri from) {
        String name = "file";
        try (Cursor c = getContentResolver().query(from, new String[] { OpenableColumns.DISPLAY_NAME }, null, null, null)) {
            if (c != null && c.moveToFirst() && c.getString(0) != null) name = c.getString(0);
        } catch (RuntimeException ignored) {
        }
        File dir = new File(getCacheDir(), "picked");
        File[] before = dir.listFiles();
        if (before != null) for (File f : before) f.delete();
        dir.mkdirs();
        File to = new File(dir, name.replaceAll("[/\\\\\\x00]", "_"));
        try (InputStream in = getContentResolver().openInputStream(from); OutputStream out = new FileOutputStream(to)) {
            byte[] some = new byte[64 * 1024];
            for (int n; (n = in.read(some)) > 0; ) out.write(some, 0, n);
            return to.getPath();
        } catch (Exception e) {
            return "!That file can't be read";
        }
    }
}
