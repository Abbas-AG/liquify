package io.github.abbas_ag.liquify;

import android.content.Context;
import android.content.Intent;
import android.media.MediaDescription;
import android.media.browse.MediaBrowser;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.net.Uri;
import android.os.Bundle;
import android.service.media.MediaBrowserService;
import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Liquify in the car (Android Auto): the lists and songs to choose from, and the media session.
 * The lists are the ones Liquify wrote down last (src/ui/car.rs). A choice goes to the session,
 * whose callback is Liquify's while it runs; until then it's the one here, which opens it.
 */
public final class CarService extends MediaBrowserService {
    private static MediaSession session;

    /** The one media session: the phone's controls and the car's show the same song. */
    public static synchronized MediaSession session(Context ctx) {
        if (session == null) {
            Context app = ctx.getApplicationContext();
            session = new MediaSession(app, "Liquify");
            session.setCallback(new MediaSession.Callback() {
                @Override public void onPlay() { open(app, "liquify://play"); }
                @Override public void onPlayFromMediaId(String id, Bundle extras) { open(app, link("car", id)); }
                @Override public void onPlayFromSearch(String query, Bundle extras) { open(app, link("find", query)); }
            });
        }
        return session;
    }

    /** What was chosen in the car or asked for by voice, as PairActivity hands it to Liquify. */
    public static String link(String what, String value) {
        return "liquify://" + what + "?q=" + Uri.encode(value == null ? "" : value);
    }

    private static void open(Context ctx, String link) {
        try {
            ctx.startActivity(new Intent(ctx, PairActivity.class).setData(Uri.parse(link)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        } catch (RuntimeException e) {
            android.util.Log.w("Liquify", "car: " + e);
        }
        // Android may keep an app from opening by itself (a locked phone): the car says what to do.
        session.setPlaybackState(new PlaybackState.Builder()
                .setActions(PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PLAY_FROM_MEDIA_ID | PlaybackState.ACTION_PLAY_FROM_SEARCH)
                .setState(PlaybackState.STATE_ERROR, 0, 0f)
                .setErrorMessage(ctx.getString(ctx.getResources().getIdentifier("car_open_first", "string", ctx.getPackageName()))).build());
    }

    @Override
    public void onCreate() {
        super.onCreate();
        setSessionToken(session(this).getSessionToken());
    }

    @Override
    public BrowserRoot onGetRoot(String client, int uid, Bundle hints) {
        // (The lists' names and songs are the listener's own: for the car, and Android itself.)
        boolean known = uid == android.os.Process.myUid() || uid == android.os.Process.SYSTEM_UID
                || client.equals("com.google.android.projection.gearhead") || client.equals("com.google.android.googlequicksearchbox")
                || client.equals("com.android.bluetooth") || client.equals("com.google.android.bluetooth");
        return known ? new BrowserRoot("root", null) : null;
    }

    @Override
    public void onLoadChildren(String parent, Result<List<MediaBrowser.MediaItem>> result) {
        result.detach();
        new Thread(() -> result.sendResult(items(parent))).start();
    }

    private List<MediaBrowser.MediaItem> items(String parent) {
        List<MediaBrowser.MediaItem> out = new ArrayList<>();
        try {
            byte[] all = Files.readAllBytes(new File(getFilesDir(), "car.json").toPath());
            JSONArray lists = new JSONArray(new String(all, StandardCharsets.UTF_8));
            for (int i = 0; i < lists.length(); i++) {
                JSONObject l = lists.getJSONObject(i);
                if (parent.equals("root")) {
                    out.add(item(l, MediaBrowser.MediaItem.FLAG_BROWSABLE));
                } else if (parent.equals(l.getString("id"))) {
                    JSONArray songs = l.getJSONArray("songs");
                    for (int j = 0; j < songs.length(); j++) out.add(item(songs.getJSONObject(j), MediaBrowser.MediaItem.FLAG_PLAYABLE));
                }
            }
        } catch (Exception e) {
            android.util.Log.i("Liquify", "car: no lists yet (" + e + ")");
        }
        return out;
    }

    private static MediaBrowser.MediaItem item(JSONObject o, int flags) throws org.json.JSONException {
        return new MediaBrowser.MediaItem(new MediaDescription.Builder().setMediaId(o.getString("id")).setTitle(o.getString("title")).setSubtitle(o.optString("subtitle")).build(), flags);
    }
}
