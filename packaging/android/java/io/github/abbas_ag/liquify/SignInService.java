package io.github.abbas_ag.liquify;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.os.Build;
import android.os.IBinder;

/**
 * Keeps Liquify awake while the person signs in to Spotify in their browser. The browser hands
 * the answer to Liquify at an address on the phone; behind the browser, Android froze Liquify
 * after a few seconds and nobody answered there. (Android allows this for three minutes. After
 * that the answer waits until Liquify is opened again.)
 *
 * Phones by Tecno, Infinix and itel freeze an app behind another one after 5 s whatever its
 * service says, wake lock or not, unless it plays (measured on a Tecno KM4, Dec 2026; reported from
 * an Infinix, issue 1). So it plays silence meanwhile, without asking for the sound: other music goes on.
 */
public final class SignInService extends Service {
    private static final int NOTIFICATION_ID = 7;
    private static final String CHANNEL = "sign-in";

    /** Any thread. */
    static void run(Activity activity, boolean on) {
        activity.runOnUiThread(() -> {
            Intent i = new Intent(activity, SignInService.class);
            try {
                if (!on) activity.stopService(i);
                else if (Build.VERSION.SDK_INT >= 26) activity.startForegroundService(i);
                else activity.startService(i);
            } catch (RuntimeException e) {
                android.util.Log.w("Liquify", "sign-in service: " + e);
            }
        });
    }

    @Override
    @SuppressWarnings("deprecation")
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationChannel c = new NotificationChannel(CHANNEL, "Signing in", NotificationManager.IMPORTANCE_LOW);
            getSystemService(NotificationManager.class).createNotificationChannel(c);
        }
        Intent open = getPackageManager().getLaunchIntentForPackage(getPackageName());
        Notification.Builder b = Build.VERSION.SDK_INT >= 26 ? new Notification.Builder(this, CHANNEL) : new Notification.Builder(this);
        b.setSmallIcon(getResources().getIdentifier("ic_stat_media", "drawable", getPackageName()))
                .setContentTitle("Signing in to Spotify")
                .setContentText("Finish in your browser. Liquify is waiting for its answer.")
                .setOngoing(true);
        if (open != null) b.setContentIntent(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE));
        if (Build.VERSION.SDK_INT >= 34) startForeground(NOTIFICATION_ID, b.build(), ServiceInfo.FOREGROUND_SERVICE_TYPE_SHORT_SERVICE);
        else startForeground(NOTIFICATION_ID, b.build());
        if (silence == null) silence = silence();
        return START_NOT_STICKY;
    }

    private AudioTrack silence;

    /** A second of nothing, over and over; null where the phone won't (the sign-in works without). */
    private static AudioTrack silence() {
        try {
            byte[] none = new byte[2 * 8000];
            AudioTrack t = new AudioTrack.Builder()
                    .setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
                    .setAudioFormat(new AudioFormat.Builder().setSampleRate(8000).setEncoding(AudioFormat.ENCODING_PCM_16BIT).setChannelMask(AudioFormat.CHANNEL_OUT_MONO).build())
                    .setTransferMode(AudioTrack.MODE_STATIC).setBufferSizeInBytes(none.length).build();
            t.write(none, 0, none.length);
            t.setLoopPoints(0, none.length / 2, -1);
            t.play();
            return t;
        } catch (RuntimeException e) {
            android.util.Log.w("Liquify", "sign-in service, silence: " + e);
            return null;
        }
    }

    @Override
    public void onDestroy() {
        if (silence != null) silence.release();
        super.onDestroy();
    }

    @Override
    public void onTimeout(int startId) {
        stopSelf();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
