package io.github.abbas_ag.liquify;

import android.app.Activity;
import android.content.ClipData;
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
 * Two files of Liquify's that another app gets, which can't read them itself: the update it
 * downloaded (cache/update/liquify.apk, src/system/update.rs) for Android's own installer,
 * which asks before it installs and offers to open the new version, and a problem report
 * (cache/logs, src/system/logbuf.rs) for the app the person picks. Each only for that one
 * request (read permission granted with the intent). Nothing else is served.
 */
public final class UpdateProvider extends ContentProvider {
    static final String AUTHORITY = "io.github.abbas_ag.liquify.update";
    static final String TYPE = "application/vnd.android.package-archive";

    private File file(Uri uri) throws FileNotFoundException {
        String name = uri.getLastPathSegment();
        if ("liquify.apk".equals(name)) return new File(new File(getContext().getCacheDir(), "update"), name);
        if (name != null && name.matches("liquify-log-[0-9]+[.]txt")) return new File(new File(getContext().getCacheDir(), "logs"), name);
        throw new FileNotFoundException(uri.toString());
    }

    /** Called from Rust (src/android_web.rs install_apk). */
    public static void install(Activity activity) {
        Intent i = new Intent(Intent.ACTION_VIEW);
        i.setDataAndType(Uri.parse("content://" + AUTHORITY + "/liquify.apk"), TYPE);
        i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
        activity.startActivity(i);
    }

    /** A problem report, by its name in cache/logs. Called from Rust (send_report). */
    public static void send(Activity activity, String name) {
        Uri report = Uri.parse("content://" + AUTHORITY + "/" + name);
        Intent i = new Intent(Intent.ACTION_SEND).setType("text/plain");
        i.putExtra(Intent.EXTRA_STREAM, report).putExtra(Intent.EXTRA_SUBJECT, "Liquify problem report");
        i.setClipData(ClipData.newRawUri(null, report));     // (Android's sheet may read it, too.)
        i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        activity.startActivity(Intent.createChooser(i, null));
    }

    @Override public boolean onCreate() { return true; }

    @Override public String getType(Uri uri) { return uri.getPath().endsWith(".apk") ? TYPE : "text/plain"; }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!mode.startsWith("r")) throw new FileNotFoundException(uri.toString());
        return ParcelFileDescriptor.open(file(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Cursor query(Uri uri, String[] projection, String selection, String[] args, String order) {
        MatrixCursor c = new MatrixCursor(new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE});
        try {
            c.addRow(new Object[] {uri.getLastPathSegment(), file(uri).length()});
        } catch (FileNotFoundException ignored) {
        }
        return c;
    }

    @Override public Uri insert(Uri uri, ContentValues values) { return null; }
    @Override public int delete(Uri uri, String selection, String[] args) { return 0; }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] args) { return 0; }
}
