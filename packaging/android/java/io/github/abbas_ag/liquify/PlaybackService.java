package io.github.abbas_ag.liquify;

import android.app.Notification;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;

/**
 * Keeps Liquify in the foreground while a song is loaded, so Android lets it play on in
 * the background. It only shows the media notification the app hands it (built with the
 * media session in the Slint backend's Java helper, see media_update there).
 */
public final class PlaybackService extends Service {
    static final int NOTIFICATION_ID = 1;

    @Override
    @SuppressWarnings("deprecation")
    public int onStartCommand(Intent intent, int flags, int startId) {
        Notification n = null;
        if (intent != null) {
            n = Build.VERSION.SDK_INT >= 33
                    ? intent.getParcelableExtra("notification", Notification.class)
                    : intent.getParcelableExtra("notification");
        }
        if (n == null) {
            stopSelf();
            return START_NOT_STICKY;
        }
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIFICATION_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
        } else {
            startForeground(NOTIFICATION_ID, n);
        }
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    /**
     * Liquify swiped away from the recent apps: it stops altogether, as the listener asked
     * (Dec 2026), music included. Its players close first (each saves its cookies, the
     * sign-ins), the notification goes, and then the process: with it the media session,
     * and so the lock screen's controls and HONOR's Magic Capsule that follow it.
     */
    @Override
    public void onTaskRemoved(Intent rootIntent) {
        WebPlayerHost.closeAll();
        MusicWidget.rest(this);
        if (Build.VERSION.SDK_INT >= 24) stopForeground(STOP_FOREGROUND_REMOVE);
        else stopForeground(true);
        stopSelf();
        new Handler(Looper.getMainLooper()).postDelayed(() -> android.os.Process.killProcess(android.os.Process.myPid()), 400);
    }
}
