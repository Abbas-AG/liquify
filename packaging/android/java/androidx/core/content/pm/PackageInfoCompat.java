package androidx.core.content.pm;

import android.content.pm.PackageInfo;
import android.os.Build;

/**
 * The one member of androidx.core that androidx.webkit uses at run time (its check of the
 * WebView's version), written here so the app needn't bundle androidx.core
 * (android/fetch-androidx.sh).
 */
public final class PackageInfoCompat {
    private PackageInfoCompat() {}

    @SuppressWarnings("deprecation")
    public static long getLongVersionCode(PackageInfo info) {
        return Build.VERSION.SDK_INT >= 28 ? info.getLongVersionCode() : info.versionCode;
    }
}
