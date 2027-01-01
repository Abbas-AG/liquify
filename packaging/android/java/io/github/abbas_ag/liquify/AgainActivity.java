package io.github.abbas_ag.liquify;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;

/**
 * Starts Liquify anew (a language, a restored backup). In a process of its own: it waits until
 * the running one has put its things away, ends it, and opens Liquify again.
 */
public final class AgainActivity extends Activity {
    public static void start(Activity from) {
        from.startActivity(new Intent(from, AgainActivity.class).putExtra("pid", Process.myPid()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        int old = getIntent().getIntExtra("pid", 0);
        new Handler(Looper.getMainLooper()).postDelayed(() -> {
            if (old > 0) Process.killProcess(old);
            Intent open = getPackageManager().getLaunchIntentForPackage(getPackageName());
            if (open != null) startActivity(Intent.makeRestartActivityTask(open.getComponent()));
            finish();
        }, 1500);
    }
}
