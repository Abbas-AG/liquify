package io.github.abbas_ag.liquify;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;

/**
 * "Sign in with your computer": the computer's code opens a page in the phone's browser,
 * whose button opens liquify://pair?b=…&k=… here. The link is kept for Liquify (which
 * takes it when it comes to the front, src/android.rs), Liquify's own activity is brought
 * forward (started if it wasn't running), and this one goes: nothing is shown.
 */
public final class PairActivity extends Activity {
    private static volatile String pending;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Uri data = getIntent() == null ? null : getIntent().getData();
        // (play, car and find are Liquify's own, from its widget and the car.)
        if (data != null && "liquify".equals(data.getScheme()) && java.util.List.of("pair", "jam", "play", "car", "find").contains(String.valueOf(data.getHost()))) pending = data.toString();
        Intent launch = getPackageManager().getLaunchIntentForPackage(getPackageName());
        if (launch != null) {
            launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED);
            startActivity(launch);
        }
        finish();
    }

    /** A link from Liquify's own scanner (ScanActivity), or a choice made in the car. */
    public static void offer(String link) {
        pending = link;
    }

    /** The pairing link waiting for Liquify, once (null if none). */
    public static String take() {
        String p = pending;
        pending = null;
        return p;
    }
}
