package io.github.abbas_ag.liquify;

import android.app.Activity;
import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Intent;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileNotFoundException;

/**
 * Update: the APK Liquify downloaded (cache/update/liquify.apk, src/system/update.rs) handed
 * to Android's own installer, which asks before it installs and offers to open the new
 * version. The installer can't read Liquify's files: this serves that one file to it, for
 * that one request (read permission granted with the intent). Nothing else is served.
 */
public final class UpdateProvider extends ContentProvider {
    static final String AUTHORITY = "io.github.abbas_ag.liquify.update";
    static final String TYPE = "application/vnd.android.package-archive";

    private File apk() {
        return new File(new File(getContext().getCacheDir(), "update"), "liquify.apk");
    }

    /** Called from Rust (src/android_web.rs install_apk). */
    public static void install(Activity activity) {
        Intent i = new Intent(Intent.ACTION_VIEW);
        i.setDataAndType(Uri.parse("content://" + AUTHORITY + "/liquify.apk"), TYPE);
        i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
        activity.startActivity(i);
    }

    @Override public boolean onCreate() { return true; }

    @Override public String getType(Uri uri) { return TYPE; }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!"liquify.apk".equals(uri.getLastPathSegment()) || !mode.startsWith("r")) throw new FileNotFoundException(uri.toString());
        return ParcelFileDescriptor.open(apk(), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Cursor query(Uri uri, String[] projection, String selection, String[] args, String order) {
        MatrixCursor c = new MatrixCursor(new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE});
        c.addRow(new Object[] {"liquify.apk", apk().length()});
        return c;
    }

    @Override public Uri insert(Uri uri, ContentValues values) { return null; }
    @Override public int delete(Uri uri, String selection, String[] args) { return 0; }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] args) { return 0; }
}
