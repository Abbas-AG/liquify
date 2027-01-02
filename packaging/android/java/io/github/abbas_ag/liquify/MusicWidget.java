package io.github.abbas_ag.liquify;

import android.app.Notification;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.appwidget.AppWidgetManager;
import android.appwidget.AppWidgetProvider;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.media.session.MediaController;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.net.Uri;
import android.os.Bundle;
import android.service.notification.StatusBarNotification;
import android.view.View;
import android.widget.RemoteViews;

/**
 * The song and its buttons on the home screen. Liquify hands it each change (src/android.rs);
 * its buttons go to the media session, as the notification's do. With nothing playing, its
 * play button opens Liquify, which goes on with the song from last time.
 */
public final class MusicWidget extends AppWidgetProvider {
    private static final String PRESS = "io.github.abbas_ag.liquify.WIDGET_PRESS";
    private static String title = "", artist = "", artPath = "";
    private static boolean playing, active;
    private static Bitmap art;

    /** The song and whether it plays, from Liquify. Any thread. */
    public static synchronized void show(Context ctx, String newTitle, String newArtist, String newArt, boolean nowPlaying, boolean nowActive) {
        if (!newArt.equals(artPath)) {
            artPath = newArt;
            art = newArt.isEmpty() ? null : small(newArt);
        }
        title = newTitle;
        artist = newArtist;
        playing = nowPlaying;
        active = nowActive;
        // (Kept for a widget drawn while Liquify isn't running.)
        ctx.getSharedPreferences("widget", Context.MODE_PRIVATE).edit().putString("title", title).putString("artist", artist).apply();
        draw(ctx);
    }

    /** Liquify is going: the widget offers to open it again. */
    static void rest(Context ctx) {
        playing = active = false;
        draw(ctx);
    }

    private static Bitmap small(String path) {
        BitmapFactory.Options o = new BitmapFactory.Options();
        o.inJustDecodeBounds = true;
        BitmapFactory.decodeFile(path, o);
        // (All a widget's pictures together may be a screen or so in size.)
        o.inSampleSize = Math.max(1, Math.max(o.outWidth, o.outHeight) / 320);
        o.inJustDecodeBounds = false;
        return BitmapFactory.decodeFile(path, o);
    }

    private static int id(Context ctx, String kind, String name) {
        return ctx.getResources().getIdentifier(name, kind, ctx.getPackageName());
    }

    private static void draw(Context ctx) {
        AppWidgetManager m = AppWidgetManager.getInstance(ctx);
        if (m == null) return;
        for (int w : m.getAppWidgetIds(new ComponentName(ctx, MusicWidget.class))) draw(ctx, m, w);
    }

    private static void draw(Context ctx, AppWidgetManager m, int widget) {
        Bundle size = m.getAppWidgetOptions(widget);
        int high = size.getInt(AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT, 0);
        boolean narrow = size.getInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH, 320) < 250;
        String layout = narrow ? high >= 176 ? "widget_square" : "widget_row" : high >= 110 ? "widget_card" : "widget_row";
        RemoteViews v = new RemoteViews(ctx.getPackageName(), id(ctx, "layout", layout));
        String name = title.isEmpty() ? ctx.getSharedPreferences("widget", Context.MODE_PRIVATE).getString("title", "") : title;
        String by = title.isEmpty() ? ctx.getSharedPreferences("widget", Context.MODE_PRIVATE).getString("artist", "") : artist;
        v.setTextViewText(id(ctx, "id", "title"), name.isEmpty() ? "Liquify" : name);
        v.setTextViewText(id(ctx, "id", "artist"), name.isEmpty() ? ctx.getString(id(ctx, "string", "widget_empty")) : by);
        if (art != null) v.setImageViewBitmap(id(ctx, "id", "cover"), art);
        else v.setImageViewResource(id(ctx, "id", "cover"), id(ctx, "drawable", "ic_stat_media"));
        v.setImageViewResource(id(ctx, "id", "play"), id(ctx, "drawable", playing ? "ic_pause" : "ic_play"));
        v.setContentDescription(id(ctx, "id", "play"), ctx.getString(id(ctx, "string", playing ? "widget_pause" : "widget_play")));
        // (A narrow row has room for the song's name or for these.)
        int steps = active && !(narrow && layout.equals("widget_row")) ? View.VISIBLE : View.GONE;
        v.setViewVisibility(id(ctx, "id", "previous"), steps);
        v.setViewVisibility(id(ctx, "id", "next"), steps);
        v.setOnClickPendingIntent(id(ctx, "id", "previous"), press(ctx, 1));
        v.setOnClickPendingIntent(id(ctx, "id", "next"), press(ctx, 3));
        v.setOnClickPendingIntent(id(ctx, "id", "play"), active ? press(ctx, 2) : open(ctx, "liquify://play"));
        v.setOnClickPendingIntent(id(ctx, "id", "ground"), open(ctx, null));
        m.updateAppWidget(widget, v);
    }

    private static PendingIntent press(Context ctx, int button) {
        Intent i = new Intent(ctx, MusicWidget.class).setAction(PRESS).putExtra("button", button);
        return PendingIntent.getBroadcast(ctx, button, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    /** Opens Liquify, with something to do there (PairActivity hands it over). */
    private static PendingIntent open(Context ctx, String link) {
        Intent i = link == null ? ctx.getPackageManager().getLaunchIntentForPackage(ctx.getPackageName())
                : new Intent(ctx, PairActivity.class).setData(Uri.parse(link)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        return PendingIntent.getActivity(ctx, link == null ? 10 : 11, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    @Override
    public void onUpdate(Context ctx, AppWidgetManager m, int[] widgets) {
        for (int w : widgets) draw(ctx, m, w);
    }

    @Override
    public void onAppWidgetOptionsChanged(Context ctx, AppWidgetManager m, int widget, Bundle options) {
        draw(ctx, m, widget);
    }

    @Override
    public void onReceive(Context ctx, Intent i) {
        if (!PRESS.equals(i.getAction())) {
            super.onReceive(ctx, i);
            return;
        }
        MediaController c = controller(ctx);
        if (c == null) {
            // (Android stopped Liquify since: from now on the button opens it.)
            rest(ctx);
            return;
        }
        PlaybackState s = c.getPlaybackState();
        int button = i.getIntExtra("button", 2);
        if (button == 1) c.getTransportControls().skipToPrevious();
        else if (button == 3) c.getTransportControls().skipToNext();
        else if (s != null && s.getState() == PlaybackState.STATE_PLAYING) c.getTransportControls().pause();
        else c.getTransportControls().play();
    }

    /** The media session's controls, by way of the notification that carries it. */
    private static MediaController controller(Context ctx) {
        for (StatusBarNotification n : ctx.getSystemService(NotificationManager.class).getActiveNotifications()) {
            if (n.getId() != PlaybackService.NOTIFICATION_ID) continue;
            MediaSession.Token t = n.getNotification().extras.getParcelable(Notification.EXTRA_MEDIA_SESSION);
            if (t != null) return new MediaController(ctx, t);
        }
        return null;
    }
}
