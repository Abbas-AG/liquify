package io.github.abbas_ag.liquify;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.pm.ApplicationInfo;
import android.graphics.Color;
import android.graphics.PixelFormat;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.webkit.ConsoleMessage;
import android.webkit.CookieManager;
import android.webkit.PermissionRequest;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import android.window.OnBackInvokedDispatcher;
import androidx.webkit.ScriptHandler;
import androidx.webkit.UserAgentMetadata;
import androidx.webkit.WebSettingsCompat;
import androidx.webkit.WebViewCompat;
import androidx.webkit.WebViewFeature;
import java.io.ByteArrayInputStream;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Liquify's Spotify player on Android: Spotify's own web player in an Android WebView
 * (Widevine through the system's MediaDrm), in place of the desktop's liquify-player
 * (player/main.cpp, Qt WebEngine), and speaking its protocol: Liquify sends commands as
 * JSON lines ({@link #send}); the page's bridge (player/bridge.js, injected at document
 * start) reports through console messages that start with "LIQUIFY:", which go back to
 * Liquify ({@link #nativeEvent}), as do the host's own messages. src/android_web.rs is the
 * other end. One host at a time; every call names the host it is for ({@code gen}).
 *
 * <p>Headless (normal playback): the page lives in a window of Liquify's that is never
 * seen (fully transparent, untouchable, sized like the desktop's window so Spotify lays
 * out its desktop page, which the bridge reads). Like the desktop's, it is shown (to
 * Android: drawn) only while it starts something, since Spotify's track lists create
 * their rows only while visible, and hidden again once it has.
 *
 * <p>Sign-in: Spotify's authorisation page for Liquify's login, which signs in the
 * WebView's cookies (the web player's session) and hands Liquify its authorisation
 * through the loopback redirect. The window comes up only when Spotify waits for the
 * person.
 */
public final class WebPlayerHost {
    /** A message for Liquify: one JSON object, as a line. */
    static native void nativeEvent(long gen, String line);
    /** The host has gone (quit, closed, or failed to start). */
    static native void nativeClosed(long gen);

    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    /**
     * The live hosts, by number: at most one for Spotify (its player or its sign-in, which
     * share a profile and take turns) and one for YouTube Music (songs Spotify keeps from
     * the listener's country), which plays beside it.
     */
    private static final Map<Long, WebPlayerHost> HOSTS = new java.util.HashMap<>();

    /**
     * Start a host (closing any other). {@code config}: {"mode": "headless" | "signin",
     * "url": the sign-in page, "show": up at once, "hidden": never shown, "adblock",
     * "no_images"}. Any thread.
     */
    public static void start(final Activity activity, final long gen, final String bridge, final String config) {
        MAIN.post(() -> {
            try {
                JSONObject c = new JSONObject(config);
                boolean yt = "ytmusic".equals(c.optString("mode")) || c.optString("url").startsWith(GOOGLE) || c.optString("url").startsWith(SOUNDCLOUD);
                // The one of the same kind goes (Spotify's player and its sign-in share a profile).
                for (WebPlayerHost h : new ArrayList<>(HOSTS.values())) if ((h.ytmusic || h.google || h.soundcloud) == yt) h.close();
                HOSTS.put(gen, new WebPlayerHost(activity, gen, bridge, c));
            } catch (Throwable t) {
                HOSTS.remove(gen);
                nativeEvent(gen, obj("type", "error", "message", "The web player couldn't start: " + t).toString());
                nativeClosed(gen);
            }
        });
    }

    /** One command line from Liquify. Any thread. */
    public static void send(final long gen, final String line) {
        MAIN.post(() -> {
            WebPlayerHost h = HOSTS.get(gen);
            if (h != null) h.handle(line);
        });
    }

    /**
     * "Sign in with your computer": the computer's Spotify session (its player's spotify.com
     * cookies, as JSON: name, value, domain, path, secure, http_only, expires in seconds) into
     * the WebView's cookie store, so Liquify's player here is signed in with it. Waits until
     * they are stored (call it off the main thread). True when any was stored.
     */
    public static boolean importSession(final String json) {
        final java.util.concurrent.CountDownLatch done = new java.util.concurrent.CountDownLatch(1);
        final boolean[] ok = {false};
        MAIN.post(() -> {
            try {
                CookieManager cm = CookieManager.getInstance();
                cm.setAcceptCookie(true);
                JSONArray a = new JSONArray(json);
                java.text.SimpleDateFormat http = new java.text.SimpleDateFormat("EEE, dd MMM yyyy HH:mm:ss 'GMT'", java.util.Locale.US);
                http.setTimeZone(java.util.TimeZone.getTimeZone("GMT"));
                int n = 0;
                for (int i = 0; i < a.length(); i++) {
                    JSONObject c = a.getJSONObject(i);
                    String domain = c.optString("domain");
                    String name = c.optString("name");
                    if (name.isEmpty() || !(domain.equals("spotify.com") || domain.endsWith(".spotify.com"))) continue;
                    String host = domain.startsWith(".") ? domain.substring(1) : domain;
                    String path = c.optString("path", "/");
                    StringBuilder v = new StringBuilder(name).append('=').append(c.optString("value"));
                    if (domain.startsWith(".")) v.append("; Domain=").append(domain);
                    v.append("; Path=").append(path.isEmpty() ? "/" : path);
                    long exp = c.optLong("expires", 0);
                    if (exp > 0) v.append("; Expires=").append(http.format(new java.util.Date(exp * 1000)));
                    if (c.optBoolean("secure")) v.append("; Secure");
                    if (c.optBoolean("http_only")) v.append("; HttpOnly");
                    cm.setCookie("https://" + host + (path.isEmpty() ? "/" : path), v.toString());
                    n++;
                }
                cm.flush();
                ok[0] = n > 0;
            } catch (Exception e) {
                ok[0] = false;
            }
            done.countDown();
        });
        try {
            done.await(10, java.util.concurrent.TimeUnit.SECONDS);
        } catch (InterruptedException ignored) {
        }
        return ok[0];
    }

    /** Every host closes now (Liquify ends): music stops, cookies are written. Main thread. */
    public static void closeAll() {
        for (WebPlayerHost h : new ArrayList<>(HOSTS.values())) h.close();
        CookieManager.getInstance().flush();
    }

    /** Sign the web player out (Liquify's logout): its cookies and site data go. Any thread. */
    public static void forget() {
        MAIN.post(() -> {
            for (WebPlayerHost h : new ArrayList<>(HOSTS.values())) if (!h.ytmusic) h.close();
            CookieManager.getInstance().removeAllCookies(null);
            android.webkit.WebStorage.getInstance().deleteAllData();
            CookieManager.getInstance().flush();
        });
    }

    // ---------------------------------------------------------------- the host

    /** The desktop window's size, in CSS pixels: Spotify's desktop layout. */
    private static final int PAGE_W = 1000, PAGE_H = 760;
    /** A finite number within [lo, hi] (0 for anything else). */
    /** A command's "list": only track IDs get through (it becomes part of a script). */
    private static JSONArray songList(JSONObject c) {
        JSONArray l = c.optJSONArray("list");
        if (l == null) return null;
        JSONArray out = new JSONArray();
        for (int i = 0; i < l.length() && out.length() < 500; i++)
            if (TRACK.matcher(l.optString(i)).matches()) out.put(l.optString(i));
        return out;
    }

    /** A command's "shuffle", for its list from its first song on ("": as Spotify has it). */
    private static String shuffleOf(JSONObject c) {
        String s = c.optString("shuffle");
        return s.equals("on") || s.equals("off") || s.equals("smart") ? s : "";
    }

    private static double num(double v, double lo, double hi) {
        return Double.isNaN(v) || Double.isInfinite(v) ? 0 : Math.max(lo, Math.min(hi, v));
    }

    /** After a start, the album/playlist view is left for a light page (bridge.js `rest`). */
    private static final int REST_MS = 45000;
    /**
     * A command for the page attaches it this long (unless it is already up for a start). Seen
     * live (Dec 2026): Chromium freezes the detached page once it is hidden and silent (paused):
     * no timer, network reply or Spotify code of its own runs, so a play, a pause or a press on
     * the lock screen did nothing (a pause pressed then took effect 153 s later, when a start
     * attached the page) and the listener had to force-stop Liquify. Attached, it thaws at once;
     * once it plays it is audible, which Chromium never freezes.
     */
    private static final int WAKE_MS = 8000;
    private static final String START_URL = "https://open.spotify.com/preferences";
    /** YouTube Music loads only for a song, at its search (see "load"). */
    private static final String YT_START_URL = "about:blank";
    private static final String YT_SEARCH = "https://music.youtube.com/search?q=";
    private static final String YT_WATCH = "https://music.youtube.com/watch?v=";
    /** SoundCloud's own player, for songs it only hands out encrypted (player/sc.js). */
    private static final String SC_WIDGET = "https://w.soundcloud.com/player/?url=https%3A//api.soundcloud.com/tracks/";

    private String startUrl() {
        return signin ? signinUrl : ytmusic ? YT_START_URL : START_URL;
    }

    private final Activity activity;
    private final long gen;
    private final String bridge;
    private final boolean signin, hiddenOnly;
    /** YouTube Music's web player (player/ytm.js), for songs Spotify keeps from this country. */
    private final boolean ytmusic;
    /**
     * The sign-in is Google's, for YouTube Music (src/playback/ytlogin.rs): once it's
     * through, the session's cookies go to Liquify and out of the WebView.
     */
    private final boolean google;
    private static final String GOOGLE = "https://accounts.google.com/";
    /**
     * ... or SoundCloud's own page: it ends on an address of SoundCloud's with the answer to
     * Liquify's question, which goes with the event; the address itself is never opened.
     */
    private final boolean soundcloud;
    private static final String SOUNDCLOUD = "https://secure.soundcloud.com/web-auth?";
    private final String signinUrl;
    private final boolean noImages;
    private volatile boolean adblock;
    private final WindowManager wm;
    private final WindowManager.LayoutParams lp;
    private final ViewGroup root;
    private FrameLayout holder;
    private WebView web;
    private ScriptHandler bridgeScript;
    private boolean closed, active, redirected, shown, settling, mainFrameFailed;
    /** The player's (invisible) window is up: only while it starts something. */
    private boolean windowUp;
    private final Set<String> blockedHosts = new HashSet<>();
    private int blocked;

    /**
     * YouTube Music plays (its page says so): its page stays in its window meanwhile. Unlike
     * Spotify's audio, a video stops the moment its WebView leaves its window (measured Dec
     * 2026: 3.2 → 7.3 s while attached, paused at once when taken out); in the window it
     * plays on with Liquify in the background (the window is hidden, not removed, and
     * PlayerWebView keeps the page visible).
     */
    private boolean ytPlaying;
    private final Runnable settle = () -> { settling = false; showSignin(); };
    /**
     * Sign-in: a page that never settles (a slow or stalled network, a page that keeps
     * loading) brings the window up anyway, so the person sees where it is; a silent check
     * reports that the person is needed.
     */
    private final Runnable stalled = this::showSignin;
    /** Sign-in: the loading bar and the Retry button (an error page, no network). */
    private ProgressBar progress;
    private TextView retry;
    private final Runnable hideLater = () -> { if (!active && !ytPlaying) setDrawn(false); };
    private final Runnable activeTimeout = () -> { active = false; if (!ytPlaying) setDrawn(false); };
    private final Runnable rest = () -> js("window.__liquify && window.__liquify.rest()");

    private WebPlayerHost(Activity activity, long gen, String bridge, JSONObject c) {
        this.activity = activity;
        this.gen = gen;
        this.bridge = bridge;
        this.signin = "signin".equals(c.optString("mode"));
        this.ytmusic = "ytmusic".equals(c.optString("mode"));
        String url = c.optString("url", "");
        this.google = signin && url.startsWith(GOOGLE);
        this.soundcloud = signin && url.startsWith(SOUNDCLOUD);
        this.signinUrl = url.startsWith("https://accounts.spotify.com/") || google || soundcloud ? url : "";
        this.hiddenOnly = signin && c.optBoolean("hidden");
        this.noImages = !signin && c.optBoolean("no_images");
        // The ad blocker: Spotify's requests here (shouldInterceptRequest); YouTube Music's
        // in its page only (player/ytm.js), none of its requests are touched.
        this.adblock = !signin && c.optBoolean("adblock");
        this.wm = activity.getWindowManager();

        WebView.setWebContentsDebuggingEnabled((activity.getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0);
        makeWebView();

        float density = activity.getResources().getDisplayMetrics().density;
        lp = new WindowManager.LayoutParams();
        lp.format = PixelFormat.TRANSLUCENT;
        lp.gravity = Gravity.TOP | Gravity.START;
        lp.setTitle(google ? "Liquify · YouTube Music sign-in" : soundcloud ? "Liquify · SoundCloud sign-in" : signin ? "Liquify · Spotify sign-in" : ytmusic ? "Liquify · YouTube Music" : "Liquify · Spotify player");
        // Liquify's own window's child: it comes and goes with Liquify and never decides the
        // system bars. Before Liquify's window is up (no token yet), a window of the app's.
        IBinder token = activity.getWindow().getDecorView().getWindowToken();
        lp.type = token != null ? WindowManager.LayoutParams.TYPE_APPLICATION_PANEL : WindowManager.LayoutParams.TYPE_APPLICATION;
        if (token != null) lp.token = token;
        if (signin) {
            root = signinLayout();
            lp.width = ViewGroup.LayoutParams.MATCH_PARENT;
            lp.height = ViewGroup.LayoutParams.MATCH_PARENT;
            lp.softInputMode = WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE;
            setSigninVisible(false, false);
        } else {
            holder = new FrameLayout(activity);
            holder.addView(web, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
            root = holder;
            lp.width = Math.round(PAGE_W * density);
            lp.height = Math.round(PAGE_H * density);
            lp.alpha = 0f;
            lp.flags = WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE | WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                    | WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS | WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN;
        }
        wm.addView(root, lp);
        windowUp = true;

        if (!signin) installBridge();
        watchCalls();
        if (signin && signinUrl.isEmpty()) {
            emit(obj("type", "signin", "state", "failed", "message", "bad sign-in address"));
            web.loadUrl("about:blank");
        } else {
            web.loadUrl(startUrl());
        }
        if (!signin) {
            // Drawn once, so the page gets its size, then hidden until needed.
            setDrawn(true);
            MAIN.postDelayed(hideLater, 4000);
        } else if (c.optBoolean("show")) {
            showSignin();
        } else {
            MAIN.postDelayed(stalled, hiddenOnly ? 20000 : 8000);
        }
        emit(obj("type", "ready", "pid", android.os.Process.myPid()));
    }

    @SuppressLint("SetJavaScriptEnabled")
    /**
     * The player's page: Chromium always sees its window as visible. Its window is drawn only
     * while it starts something, and goes away with Liquify's (in the background, screen off),
     * and a page Chromium thinks hidden doesn't play: seen live, a song started while hidden
     * sat at 0:00, and one that was playing paused as soon as its window was hidden again.
     * Nothing more is drawn for it (an undrawn window composites nothing).
     */
    static final class PlayerWebView extends WebView {
        PlayerWebView(Activity a) {
            super(a);
        }

        @Override
        protected void onWindowVisibilityChanged(int visibility) {
            super.onWindowVisibilityChanged(View.VISIBLE);
        }
    }

    private void makeWebView() {
        web = signin ? new WebView(activity) : new PlayerWebView(activity);
        // Its renderer stays important when Liquify is in the background (it plays there).
        if (!signin && Build.VERSION.SDK_INT >= 26) web.setRendererPriorityPolicy(WebView.RENDERER_PRIORITY_IMPORTANT, false);
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setMediaPlaybackRequiresUserGesture(false);
        // The page lays out at the view's own width in CSS pixels (no mobile viewport).
        s.setUseWideViewPort(false);
        s.setLoadWithOverviewMode(false);
        s.setTextZoom(100);
        s.setSupportZoom(false);
        // Sign-in providers that open a window load in this one.
        s.setSupportMultipleWindows(false);
        s.setJavaScriptCanOpenWindowsAutomatically(true);
        // A Premium account: the hidden page needs no pictures (Liquify shows its own).
        s.setBlockNetworkImage(noImages);
        // Chromium on Linux, as the desktop's player is: Spotify serves its desktop web
        // player (which the bridge knows), and the sign-in's browser is the player's.
        // (Google's and SoundCloud's sign-in get the phone's own, and their page for phones.)
        if (google || soundcloud) {
            s.setUseWideViewPort(true);
        } else {
            s.setUserAgentString(desktopAgent(s.getUserAgentString()));
        }
        if (!google && !soundcloud && WebViewFeature.isFeatureSupported(WebViewFeature.USER_AGENT_METADATA)) {
            UserAgentMetadata m = WebSettingsCompat.getUserAgentMetadata(s);
            List<UserAgentMetadata.BrandVersion> brands = new ArrayList<>();
            for (UserAgentMetadata.BrandVersion b : m.getBrandVersionList())
                brands.add(b.getBrand().contains("WebView")
                        ? new UserAgentMetadata.BrandVersion.Builder(b).setBrand("Chromium").build() : b);
            UserAgentMetadata.Builder d = new UserAgentMetadata.Builder(m).setBrandVersionList(brands)
                    .setPlatform("Linux").setPlatformVersion("").setModel("").setMobile(false)
                    .setArchitecture("x86").setBitness(64);
            if (WebViewFeature.isFeatureSupported(WebViewFeature.USER_AGENT_METADATA_FORM_FACTORS))
                d.setFormFactors(Collections.singletonList("Desktop"));
            WebSettingsCompat.setUserAgentMetadata(s, d.build());
        }
        CookieManager.getInstance().setAcceptCookie(true);
        CookieManager.getInstance().setAcceptThirdPartyCookies(web, true);
        web.setBackgroundColor(signin ? 0xFF121212 : Color.TRANSPARENT);
        web.setWebChromeClient(new Chrome());
        web.setWebViewClient(new Client());
    }

    private static String desktopAgent(String android) {
        Matcher m = Pattern.compile("Chrome/(\\d+)").matcher(android);
        String major = m.find() ? m.group(1) : "130";
        return "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/" + major + ".0.0.0 Safari/537.36";
    }

    /** The bridge, with the ad blocker's current state, for every open.spotify.com document. */
    private void installBridge() {
        if (bridgeScript != null) {
            bridgeScript.remove();
            bridgeScript = null;
        }
        if (!WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)) {
            emit(obj("type", "error", "message", "This phone's Android System WebView is too old for Spotify's player; update it in the Play Store."));
            return;
        }
        bridgeScript = WebViewCompat.addDocumentStartJavaScript(web, "window.__liquifyAdblock = " + adblock + ";\n" + bridge,
                ytmusic ? new HashSet<>(java.util.Arrays.asList("https://music.youtube.com", "https://w.soundcloud.com")) : Collections.singleton("https://open.spotify.com"));
    }

    // -------------------------------------------------------------- the window

    /** The sign-in window: a slim bar (title, close) over Spotify's page, inside the system bars. */
    private ViewGroup signinLayout() {
        LinearLayout col = new LinearLayout(activity) {
            @Override
            public boolean dispatchKeyEvent(KeyEvent e) {
                if (e.getKeyCode() == KeyEvent.KEYCODE_BACK) {
                    if (e.getAction() == KeyEvent.ACTION_UP) back();
                    return true;
                }
                return super.dispatchKeyEvent(e);
            }

            // (From Android 16 on, Back isn't a key any more.)
            @Override
            protected void onAttachedToWindow() {
                super.onAttachedToWindow();
                if (Build.VERSION.SDK_INT >= 33) {
                    findOnBackInvokedDispatcher().registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::back);
                }
            }

            private void back() {
                if (web != null && web.canGoBack()) web.goBack();
                else cancelSignin();
            }
        };
        col.setOrientation(LinearLayout.VERTICAL);
        col.setBackgroundColor(0xFF121212);
        col.setOnApplyWindowInsetsListener((v, insets) -> {
            int top, bottom, left, right;
            if (Build.VERSION.SDK_INT >= 30) {
                android.graphics.Insets i = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                top = i.top; bottom = i.bottom; left = i.left; right = i.right;
            } else {
                top = insets.getSystemWindowInsetTop(); bottom = insets.getSystemWindowInsetBottom();
                left = insets.getSystemWindowInsetLeft(); right = insets.getSystemWindowInsetRight();
            }
            v.setPadding(left, top, right, bottom);
            return insets;
        });
        float d = activity.getResources().getDisplayMetrics().density;
        LinearLayout bar = new LinearLayout(activity);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        bar.setPadding(Math.round(20 * d), 0, Math.round(8 * d), 0);
        LinearLayout words = new LinearLayout(activity);
        words.setOrientation(LinearLayout.VERTICAL);
        TextView title = new TextView(activity);
        title.setText(google ? "Sign in to YouTube Music" : soundcloud ? "Sign in to SoundCloud" : "Sign in to Spotify");
        title.setTextColor(0xFFFFFFFF);
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 17);
        title.setTypeface(android.graphics.Typeface.DEFAULT_BOLD);
        words.addView(title);
        // Google refuses its sign-in inside apps (an anti-phishing rule); Spotify's email
        // sign-in (a code by email, or a password) works for every account, Google's too.
        TextView hint = new TextView(activity);
        hint.setText(google ? "On Google's own page. Liquify keeps only the sign-in, not your password." : soundcloud ? "Use your email there: Google's sign-in doesn't work inside apps." : "Use your email: Google's sign-in doesn't work inside apps.");
        hint.setTextColor(0xFFB3B3B3);
        hint.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
        words.addView(hint);
        bar.addView(words, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));
        // Spotify's page didn't load (no network, a failed request): load it again here
        // instead of starting over.
        retry = new TextView(activity);
        retry.setText("Retry");
        retry.setTextColor(0xFF1ED760);
        retry.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15);
        retry.setTypeface(android.graphics.Typeface.DEFAULT_BOLD);
        retry.setGravity(Gravity.CENTER);
        retry.setPadding(Math.round(14 * d), 0, Math.round(14 * d), 0);
        retry.setVisibility(View.GONE);
        retry.setOnClickListener(v -> { retry.setVisibility(View.GONE); web.loadUrl(signinUrl); });
        bar.addView(retry, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.MATCH_PARENT));
        TextView close = new TextView(activity);
        close.setText("Cancel");
        close.setTextColor(0xFFB3B3B3);
        close.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15);
        close.setGravity(Gravity.CENTER);
        close.setPadding(Math.round(16 * d), 0, Math.round(16 * d), 0);
        close.setOnClickListener(v -> cancelSignin());
        bar.addView(close, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.MATCH_PARENT));
        col.addView(bar, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, Math.round(64 * d)));
        // How far Spotify's page has loaded (a slow network shows it moving, not a blank page).
        progress = new ProgressBar(activity, null, android.R.attr.progressBarStyleHorizontal);
        progress.setMax(100);
        progress.setIndeterminate(false);
        progress.setProgressTintList(android.content.res.ColorStateList.valueOf(0xFF1ED760));
        progress.setProgressBackgroundTintList(android.content.res.ColorStateList.valueOf(0x22FFFFFF));
        col.addView(progress, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, Math.round(3 * d)));
        holder = new FrameLayout(activity);
        holder.addView(web, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        col.addView(holder, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        return col;
    }

    /** The sign-in window on screen (touchable, keyboard) or out of sight. */
    private void setSigninVisible(boolean on, boolean apply) {
        lp.alpha = on ? 1f : 0f;
        int quiet = WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE | WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE;
        lp.flags = on ? (lp.flags & ~quiet) : (lp.flags | quiet);
        if (apply && !closed) {
            try {
                wm.updateViewLayout(root, lp);
            } catch (RuntimeException ignored) {
            }
        }
    }

    /**
     * Headless: whether the page is drawn (it's never on screen). Between starts the
     * WebView is taken out of its window altogether: an attached WebView that isn't
     * drawn still has Chromium ask for a frame at every vsync on Liquify's main thread
     * (measured Dec 2026: 3.4 % of a core all through background playback, in
     * ExternalBeginFrameSourceAndroid.doFrame, with nothing animating on the page),
     * while one outside any window counts as visible to Chromium (its page plays on,
     * as the forced window visibility below keeps it while attached) and draws nothing.
     */
    private void setDrawn(boolean on) {
        if (closed || signin) return;
        if (on) {
            if (!windowUp) {
                // Under Liquify's window as it is now (it may have been made again since).
                IBinder token = activity.getWindow().getDecorView().getWindowToken();
                lp.type = token != null ? WindowManager.LayoutParams.TYPE_APPLICATION_PANEL : WindowManager.LayoutParams.TYPE_APPLICATION;
                lp.token = token;
                try {
                    wm.addView(root, lp);
                    windowUp = true;
                } catch (RuntimeException e) {
                    emit(obj("type", "error", "message", "Spotify's player window: " + e));
                }
            }
            root.setVisibility(View.VISIBLE);
            if (web.getParent() == null) {
                holder.addView(web, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
            }
        } else {
            root.setVisibility(View.INVISIBLE);
            if (web.getParent() == holder) holder.removeView(web);
            // The window too: an empty one still holds its buffers (28 MB measured).
            if (windowUp) {
                try {
                    wm.removeViewImmediate(root);
                } catch (RuntimeException ignored) {
                }
                windowUp = false;
            }
        }
    }

    /** Headless: the page is drawn while it starts something (30 s at most). */
    private void setActive(boolean on) {
        if (signin) return;
        active = on;
        MAIN.removeCallbacks(activeTimeout);
        MAIN.removeCallbacks(hideLater);
        if (on) {
            setDrawn(true);
            MAIN.postDelayed(activeTimeout, 30000);
        } else {
            MAIN.postDelayed(hideLater, 1500);
        }
    }

    // ------------------------------------------------------------------ sign-in

    /** Where the sign-in stopped, for Liquify's log: host and path only. */
    private String where() {
        Uri u = Uri.parse(web.getUrl() == null ? "" : web.getUrl());
        return (u.getHost() == null ? "" : u.getHost()) + (u.getPath() == null ? "" : u.getPath());
    }

    /** Spotify waits for the person (a form, a consent, an error): the window comes up. */
    private void showSignin() {
        if (!signin || redirected || shown || closed) return;
        shown = true;
        if (hiddenOnly) {
            emit(obj("type", "signin", "state", "needs_user", "where", where()));
            return;
        }
        setSigninVisible(true, true);
        web.requestFocus();
        emit(obj("type", "signin", "state", "shown", "where", where()));
        emit(obj("type", "window", "visible", true));
    }

    /**
     * Spotify is done with the person and sends the page to Liquify's loopback listener
     * ({@code to}). The page never opens it: a WebView refuses plain http in an app that
     * doesn't allow it, without a word. Its answer goes with the event instead.
     */
    private void onSigninRedirect(Uri to) {
        if (!signin || redirected) return;
        redirected = true;
        MAIN.removeCallbacks(settle);
        MAIN.removeCallbacks(stalled);
        settling = false;
        setSigninVisible(false, true);
        if (soundcloud) {
            emit(obj("type", "sc_answer", "answer", to.getEncodedQuery()));
            // One holder of the sign-in: Liquify.
            for (String at : new String[] {"https://soundcloud.com", "https://secure.soundcloud.com", "https://api-auth.soundcloud.com"}) forgetCookies(at, ".soundcloud.com");
            CookieManager.getInstance().flush();
        }
        emit(obj("type", "signin", "state", "redirect", "answer", to == null ? null : to.getEncodedQuery()));
    }

    /** Every cookie a page at {@code at} gets, off {@code domain} and off its own host. */
    private static void forgetCookies(String at, String domain) {
        CookieManager cm = CookieManager.getInstance();
        String line = cm.getCookie(at);
        if (line == null) return;
        for (String c : line.split(";")) {
            String name = c.trim().split("=", 2)[0];
            for (String where : new String[] {"; Domain=" + domain, ""})
                cm.setCookie(at, name + "=; Max-Age=0; Path=/; Secure" + where);
        }
    }

    /** Google's sign-in is through (YouTube Music's page is up, with the account's cookies). */
    private void handOver(String url) {
        if (!google || redirected || !url.startsWith("https://music.youtube.com")) return;
        CookieManager cm = CookieManager.getInstance();
        String line = cm.getCookie("https://music.youtube.com");
        if (line == null || !line.contains("SAPISID=") || !line.contains("LOGIN_INFO=")) return;
        onSigninRedirect(null);
        web.loadUrl("about:blank");
        emit(obj("type", "yt_session", "cookie", line));
        // One holder of the session: Liquify. (YouTube Music's web player here, for songs its
        // catalogue doesn't hand out, stays signed out.)
        forgetCookies("https://music.youtube.com", ".youtube.com");
        cm.flush();
    }

    private void cancelSignin() {
        if (closed) return;
        emit(obj("type", "signin", "state", "closed"));
        close();
    }

    /** Where a sign-in ends (never opened, see onSigninRedirect). */
    private boolean isAnswer(Uri u) {
        if (soundcloud) return "https".equals(u.getScheme()) && u.getHost() != null && u.getHost().matches("(m\\.)?soundcloud\\.com") && "/signin/callback".equals(u.getPath());
        return "http".equals(u.getScheme()) && "127.0.0.1".equals(u.getHost()) && u.getPort() == 8898 && "/login".equals(u.getPath());
    }

    private static final Pattern KEEP_INSIDE = Pattern.compile(
            "^(.+\\.)?(spotify\\.com|scdn\\.co|spotifycdn\\.com|spotify\\.link|youtube\\.com|gstatic\\.com|googleusercontent\\.com|facebook\\.com|fbcdn\\.net|apple\\.com|icloud\\.com|soundcloud\\.com|sndcdn\\.com)$|^(.+\\.)?google\\.[a-z.]+$");

    // ------------------------------------------------------------------ commands

    private static final Pattern OPEN_PATH = Pattern.compile("^(/|/search|/collection/(tracks|albums|artists|playlists)|/(track|album|playlist|artist|episode|show)/[A-Za-z0-9]{22})$");
    private static final Pattern RESUME_PATH = Pattern.compile("^(/collection/tracks|/(track|album|playlist|artist|episode|show)/[A-Za-z0-9]{22})$");
    private static final Pattern TRACK = Pattern.compile("^spotify:track:[A-Za-z0-9]{22}$");
    private static final Pattern QUEUE_ID = Pattern.compile("^[A-Za-z0-9_-]{1,64}$");
    private static final Set<String> MEDIA_ACTIONS = new HashSet<>(java.util.Arrays.asList(
            "play", "pause", "nexttrack", "previoustrack", "seekto", "seekforward", "seekbackward", "stop"));

    private void handle(String line) {
        if (closed) return;
        JSONObject c;
        try {
            c = new JSONObject(line);
        } catch (Exception e) {
            return;
        }
        String cmd = c.optString("cmd");
        switch (cmd) {
            case "show":
                if (!signin) emit(obj("type", "needs_window"));   // Liquify opens the sign-in
                else if (!hiddenOnly) { shown = false; showSignin(); }
                break;
            case "hide":
                if (signin) { setSigninVisible(false, true); emit(obj("type", "window", "visible", false)); }
                break;
            case "toggle":
                if (signin) {
                    boolean on = lp.alpha < 0.5f;
                    setSigninVisible(on, true);
                    emit(obj("type", "window", "visible", on));
                }
                break;
            case "media": {
                String action = c.optString("action");
                if (!MEDIA_ACTIONS.contains(action)) break;   // allow-listed: it goes into script
                String extra = "null";
                if (c.has("seekTime")) {
                    double t = c.optDouble("seekTime", 0);
                    if (!Double.isNaN(t) && !Double.isInfinite(t)) extra = "{seekTime:" + t + "}";
                }
                js("window.__liquify && window.__liquify.act('" + action + "', " + extra + ")");
                break;
            }
            case "open": {
                String path = c.optString("path");
                if (!OPEN_PATH.matcher(path).matches()) { emit(obj("type", "error", "message", "bad path")); break; }
                boolean play = c.optBoolean("play", true);
                int index = c.has("index") ? c.optInt("index", -1) : -1;
                String uri = TRACK.matcher(c.optString("uri")).matches() ? c.optString("uri") : "";
                StringBuilder linked = new StringBuilder();
                JSONArray l = c.optJSONArray("linked");
                for (int i = 0, n = 0; l != null && i < l.length() && n < 8; i++) {
                    String t = l.optString(i);
                    if (!TRACK.matcher(t).matches()) continue;
                    if (n++ > 0) linked.append(',');
                    linked.append('\'').append(t).append('\'');
                }
                String shuffle = shuffleOf(c).isEmpty() ? "null" : "'" + shuffleOf(c) + "'";
                if (play) setActive(true);
                // A list opened ahead of time is left for the light page later too.
                MAIN.removeCallbacks(rest);
                if (!play && !c.optBoolean("show")) MAIN.postDelayed(rest, REST_MS);
                if (c.optBoolean("show")) setActive(true);
                js("window.__liquify && window.__liquify.openAndPlay('" + path + "', " + play + ", "
                        + (index >= 0 ? Integer.toString(index) : "null") + ", " + (uri.isEmpty() ? "null" : "'" + uri + "'")
                        + ", [" + linked + "], " + c.optBoolean("alone") + ", " + shuffle + ", 0, " + songList(c) + ")");
                break;
            }
            case "resume": {
                try {
                    JSONObject w = new JSONObject();
                    String title = c.optString("title");
                    w.put("title", title.length() > 300 ? title.substring(0, 300) : title);
                    double pos = c.optDouble("pos", 0);
                    w.put("pos", Double.isNaN(pos) ? 0 : Math.max(0, Math.min(pos, 24 * 3600.0)));
                    String path = c.optString("path");
                    if (RESUME_PATH.matcher(path).matches()) w.put("path", path);
                    if (c.has("index") && c.optInt("index", -1) >= 0) w.put("index", c.optInt("index"));
                    if (TRACK.matcher(c.optString("uri")).matches()) w.put("uri", c.optString("uri"));
                    JSONArray linked = new JSONArray();
                    JSONArray l = c.optJSONArray("linked");
                    for (int i = 0; l != null && i < l.length() && linked.length() < 8; i++)
                        if (TRACK.matcher(l.optString(i)).matches()) linked.put(l.optString(i));
                    w.put("linked", linked);
                    w.put("list", songList(c));
                    w.put("shuffle", shuffleOf(c));
                    boolean prime = c.optBoolean("prime");
                    if (!prime) { setActive(true); MAIN.removeCallbacks(rest); }
                    js("window.__liquify && window.__liquify.resume(" + w + ", " + prime + ")");
                } catch (Exception ignored) {
                }
                break;
            }
            case "shuffle":
                js("window.__liquify && window.__liquify.setShuffle(" + c.optBoolean("on") + ", " + c.optBoolean("smart") + ")");
                break;
            // A song for Spotify's own queue, or ("uid") one of it to go on to.
            case "queue": {
                String uri = c.optString("uri"), uid = c.optString("uid");
                if (TRACK.matcher(uri).matches() && (uid.isEmpty() || QUEUE_ID.matcher(uid).matches()))
                    js("window.__liquify && window.__liquify.queue('" + uri + "', '" + uid + "')");
                break;
            }
            // The phone's equaliser, bass boost and width (bridge.js `setFx`): rebuilt
            // from plain numbers, so nothing else reaches the page's script.
            case "fx": {
                JSONObject f = c.optJSONObject("fx");
                String arg = "null";
                if (f != null) {
                    try {
                        JSONObject o = new JSONObject();
                        o.put("pre", num(f.optDouble("pre", 0), -24, 0));
                        o.put("bass", num(f.optDouble("bass", 0), 0, 12));
                        o.put("width", num(f.optDouble("width", 1), 0, 2));
                        JSONArray eq = new JSONArray();
                        JSONArray in = f.optJSONArray("eq");
                        for (int i = 0; i < 7; i++) eq.put(num(in == null ? 0 : in.optDouble(i, 0), -12, 12));
                        o.put("eq", eq);
                        arg = o.toString();
                    } catch (Exception ignored) {
                    }
                }
                js("window.__liquify && window.__liquify.setFx(" + arg + ")");
                break;
            }
            // The visualizer's bass meter (bridge.js `setViz`).
            case "viz":
                js("window.__liquify && window.__liquify.setViz(" + c.optBoolean("on") + ")");
                break;
            // Louder than 100 % (louder.js).
            case "louder":
                js("window.__liquifyLouder && window.__liquifyLouder.set(" + num(c.optDouble("gain", 1), 1, 4) + ", " + num(c.optDouble("ceiling", 1), 0.1, 1) + ")");
                break;
            case "repeat": {
                String mode = c.optString("mode");
                if (mode.equals("off") || mode.equals("all") || mode.equals("one"))
                    js("window.__liquify && window.__liquify.setRepeat('" + mode + "')");
                break;
            }
            case "search": {
                String q = c.optString("q");
                JSONArray args = new JSONArray();
                args.put(q.length() > 200 ? q.substring(0, 200) : q);
                args.put(c.optInt("id"));
                setActive(true);
                MAIN.removeCallbacks(rest);
                js("window.__liquify && window.__liquify.search(..." + args + ")");
                break;
            }
            case "adblock": {
                adblock = c.optBoolean("on");
                installBridge();
                js("window.__liquify && window.__liquify.setAdblock(" + adblock + ")");
                int n;
                synchronized (blockedHosts) { n = blocked; }
                emit(obj("type", "adblock", "on", adblock, "blocked", n));
                break;
            }
            case "reload":
                web.loadUrl(startUrl());
                break;
            // YouTube Music: its search for a song, with what Liquify wants after #lqy= (ytm.js
            // reads it). Only YouTube Music's own search address.
            case "load": {
                String url = c.optString("url");
                if (!ytmusic || !(url.startsWith(YT_SEARCH) || url.startsWith(YT_WATCH) || url.startsWith(SC_WIDGET)) || url.length() > 4000) { emit(obj("type", "error", "message", "bad address")); break; }
                setActive(true);
                web.loadUrl(url);
                break;
            }
            case "ytm": {
                String op = c.optString("op");
                if (!ytmusic || !(op.equals("play") || op.equals("pause") || op.equals("seek") || op.equals("stop") || op.equals("go"))) break;
                double t = c.optDouble("t", 0);
                if (Double.isNaN(t) || Double.isInfinite(t)) t = 0;
                js("window.__lqy && window.__lqy.act('" + op + "', " + Math.max(0, Math.min(t, 24 * 3600.0)) + ")");
                break;
            }
            case "rest":
                js("window.__liquify && window.__liquify.rest()");
                break;
            case "quit":
                close();
                break;
            default:
                break;
        }
    }

    private void js(String code) {
        if (closed || web == null) return;
        wake();
        web.evaluateJavascript(code, null);
    }

    /** The page thaws for WAKE_MS (see WAKE_MS); a start keeps it up longer (setActive). */
    private void wake() {
        if (signin || closed || active) return;
        MAIN.removeCallbacks(hideLater);
        setDrawn(true);
        MAIN.postDelayed(hideLater, WAKE_MS);
    }

    // A call (a phone or an app call) pauses the song through Android's audio focus, and
    // Chromium plays it on when the call ends; by then the paused page may be frozen, so it
    // is woken as the call ends.
    private android.media.AudioManager.OnModeChangedListener modeListener;

    private void watchCalls() {
        if (signin || Build.VERSION.SDK_INT < 31 || modeListener != null) return;
        android.media.AudioManager am = activity.getSystemService(android.media.AudioManager.class);
        modeListener = mode -> {
            if (mode == android.media.AudioManager.MODE_NORMAL) MAIN.post(this::wake);
        };
        try {
            am.addOnModeChangedListener(activity.getMainExecutor(), modeListener);
        } catch (RuntimeException e) {
            modeListener = null;
        }
    }

    // ------------------------------------------------------------- the clients

    private final class Chrome extends WebChromeClient {
        @Override
        public void onProgressChanged(WebView v, int p) {
            if (progress == null) return;
            progress.setProgress(p);
            progress.setVisibility(p >= 100 ? View.INVISIBLE : View.VISIBLE);
        }

        @Override
        public boolean onConsoleMessage(ConsoleMessage m) {
            String msg = m.message();
            if (msg == null || !msg.startsWith("LIQUIFY:")) return true;   // never the site's own output
            JSONObject o;
            try {
                o = new JSONObject(msg.substring(8));
            } catch (Exception e) {
                return true;
            }
            String t = o.optString("type");
            if (ytmusic && t.equals("ytm_state")) {
                boolean p = o.optBoolean("playing");
                if (p != ytPlaying) {
                    ytPlaying = p;
                    MAIN.removeCallbacks(hideLater);
                    if (p) setDrawn(true);
                    else MAIN.postDelayed(hideLater, 15000);
                }
            }
            if (t.equals("started") || t.equals("error") || t.equals("search_done") || t.equals("ytm_found") || t.equals("ytm_none") || t.equals("ytm_held")) setActive(false);
            // The bridge starts something again (Spotify ignored a press): drawn meanwhile.
            if (t.equals("pressed_again")) { setActive(true); MAIN.removeCallbacks(rest); }
            if (t.equals("started") || t.equals("search_done")) { MAIN.removeCallbacks(rest); MAIN.postDelayed(rest, REST_MS); }
            emit(o);
            return true;
        }

        @Override
        public void onPermissionRequest(PermissionRequest r) {
            // Protected media (Widevine) is what Spotify needs to play; nothing else, and
            // the sign-in pages get nothing.
            if (!signin) {
                for (String res : r.getResources()) {
                    if (PermissionRequest.RESOURCE_PROTECTED_MEDIA_ID.equals(res)) {
                        r.grant(new String[] {PermissionRequest.RESOURCE_PROTECTED_MEDIA_ID});
                        return;
                    }
                }
            }
            r.deny();
        }
    }

    private final class Client extends WebViewClient {
        @Override
        public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest r) {
            if (!r.isForMainFrame()) return false;
            Uri u = r.getUrl();
            if (signin && isAnswer(u)) {
                onSigninRedirect(u);
                return true;
            }
            String scheme = u.getScheme() == null ? "" : u.getScheme();
            if (!scheme.equals("https") && !scheme.equals("http") && !scheme.equals("about") && !scheme.equals("data") && !scheme.equals("blob")) {
                emit(obj("type", "open_external", "url", u.toString()));   // mailto:, spotify:, …
                return true;
            }
            // Only a link the person taps to an unrelated site goes to their browser.
            if (r.hasGesture() && !r.isRedirect() && !KEEP_INSIDE.matcher(u.getHost() == null ? "" : u.getHost()).matches()) {
                emit(obj("type", "open_external", "url", u.toString()));
                return true;
            }
            return false;
        }

        @Override
        public void onPageStarted(WebView v, String url, android.graphics.Bitmap icon) {
            mainFrameFailed = false;
            if (!signin) return;
            if (retry != null) retry.setVisibility(View.GONE);
            if (isAnswer(Uri.parse(url))) { onSigninRedirect(Uri.parse(url)); return; }
            MAIN.removeCallbacks(settle);
            settling = false;
        }

        @Override
        public void onPageFinished(WebView v, String url) {
            emit(obj("type", "load", "ok", !mainFrameFailed));
            // No connection: the player comes up by itself once there is one.
            if (mainFrameFailed && !signin && !ytmusic) MAIN.postDelayed(() -> { if (!closed && mainFrameFailed) web.loadUrl(startUrl()); }, 3000);
            if (!signin) return;
            if (isAnswer(Uri.parse(url))) { onSigninRedirect(Uri.parse(url)); return; }
            handOver(url);
            if (mainFrameFailed) {   // an error page: the person should see it, and can retry
                if (retry != null) retry.setVisibility(View.VISIBLE);
                showSignin();
                return;
            }
            MAIN.removeCallbacks(settle);
            settling = true;
            MAIN.postDelayed(settle, 1200);
        }

        @Override
        public void doUpdateVisitedHistory(WebView v, String url, boolean isReload) {
            if (!signin) return;
            if (isAnswer(Uri.parse(url))) { onSigninRedirect(Uri.parse(url)); return; }
            if (settling) { MAIN.removeCallbacks(settle); MAIN.postDelayed(settle, 1200); }
        }

        @Override
        public void onReceivedError(WebView v, WebResourceRequest r, WebResourceError e) {
            if (r.isForMainFrame() && !(signin && isAnswer(r.getUrl()))) mainFrameFailed = true;
        }

        @Override
        public boolean onRenderProcessGone(WebView v, RenderProcessGoneDetail d) {
            emit(obj("type", "crashed", "message", "The Spotify page crashed" + (d.didCrash() ? "" : " (Android ended it)") + "; reloading."));
            if (closed) return true;
            // A WebView whose page process is gone can't be used again: a new one.
            ScriptHandler old = bridgeScript;
            bridgeScript = null;
            if (old != null) try { old.remove(); } catch (RuntimeException ignored) {}
            if (web.getParent() == holder) holder.removeView(web);
            web.destroy();
            makeWebView();
            holder.addView(web, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
            if (!signin) installBridge();
            web.loadUrl(startUrl());
            return true;
        }

        @Override
        public WebResourceResponse shouldInterceptRequest(WebView v, WebResourceRequest r) {
            if (signin || ytmusic || r.isForMainFrame()) return null;   // sign-in, YouTube Music: nothing is blocked
            Uri u = r.getUrl();
            String host = u.getHost() == null ? "" : u.getHost().toLowerCase(Locale.ROOT);
            String path = u.getPath() == null ? "" : u.getPath();
            Map<String, String> h = r.getRequestHeaders();
            String accept = "";
            boolean range = false;
            for (Map.Entry<String, String> e : h.entrySet()) {
                if (e.getKey().equalsIgnoreCase("Accept")) accept = e.getValue().toLowerCase(Locale.ROOT);
                if (e.getKey().equalsIgnoreCase("Range")) range = true;
            }
            // Media (an in-stream ad's audio, the music) always passes, as do XHR/fetch
            // (Accept */*, not a script): an ad may need them.
            boolean media = range || accept.startsWith("audio") || accept.startsWith("video");
            boolean xhr = accept.isEmpty() || (accept.startsWith("*/*") && !path.endsWith(".js"));
            boolean tracker = !media && isTracker(host, path);
            boolean ad = adblock && !media && !xhr && isAdNetwork(host);
            if (!tracker && !ad) return null;
            boolean first;
            synchronized (blockedHosts) {
                blocked++;
                first = blockedHosts.add(host);
            }
            if (first) MAIN.post(() -> emit(obj("type", "blocked", "host", host)));
            return new WebResourceResponse("text/plain", "utf-8", 403, "Blocked", Collections.<String, String>emptyMap(),
                    new ByteArrayInputStream(new byte[0]));
        }
    }

    // Third-party analytics and tracking the page loads: blocked whether or not the ad
    // blocker is on (as on the desktop; Spotify's own services, play reporting included,
    // are not on it).
    private static final String[] TRACKERS = {
            "google-analytics.com", "analytics.google.com", "googletagmanager.com", "sentry.io", "hotjar.com", "hotjar.io",
            "fastly-insights.com", "analytics.tiktok.com", "redditstatic.com", "ads-twitter.com", "analytics.twitter.com",
            "pinimg.com", "sc-static.net", "contentsquare.net", "heap-api.com", "heapanalytics.com", "connect.facebook.net",
            "bat.bing.com", "clarity.ms"};
    private static final String[] AD_NETWORKS = {
            "doubleclick.net", "googlesyndication.com", "googleadservices.com", "googletagservices.com",
            "adnxs.com", "adsrvr.org", "moatads.com", "pubmatic.com", "rubiconproject.com",
            "amazon-adsystem.com", "criteo.com", "criteo.net", "taboola.com", "outbrain.com", "casalemedia.com",
            "openx.net", "scorecardresearch.com"};

    private static boolean under(String host, String[] list) {
        for (String h : list) if (host.equals(h) || host.endsWith("." + h)) return true;
        return false;
    }

    private static boolean isTracker(String host, String path) {
        if (under(host, TRACKERS)) return true;
        if (host.equals("www.gstatic.com") && (path.startsWith("/cast/") || path.startsWith("/eureka/"))) return true;
        return host.startsWith("www.google.") && path.startsWith("/ads/");
    }

    private static boolean isAdNetwork(String host) {
        return under(host, AD_NETWORKS);
    }

    // ------------------------------------------------------------------ the end

    private void close() {
        if (closed) return;
        closed = true;
        HOSTS.remove(gen);
        for (Runnable r : new Runnable[] {settle, stalled, hideLater, activeTimeout, rest}) MAIN.removeCallbacks(r);
        if (modeListener != null && Build.VERSION.SDK_INT >= 31) {
            try {
                activity.getSystemService(android.media.AudioManager.class).removeOnModeChangedListener(modeListener);
            } catch (RuntimeException ignored) {
            }
            modeListener = null;
        }
        // The session's cookies on disk before anything else uses them.
        CookieManager.getInstance().flush();
        if (bridgeScript != null) try { bridgeScript.remove(); } catch (RuntimeException ignored) {}
        if (windowUp) {
            try {
                wm.removeViewImmediate(root);
            } catch (RuntimeException ignored) {
            }
            windowUp = false;
        }
        web.stopLoading();
        web.destroy();
        nativeClosed(gen);
    }

    private void emit(JSONObject o) {
        if (!closed) nativeEvent(gen, o.toString());
    }

    private static JSONObject obj(Object... kv) {
        JSONObject o = new JSONObject();
        try {
            for (int i = 0; i + 1 < kv.length; i += 2) o.put((String) kv[i], kv[i + 1]);
        } catch (Exception ignored) {
        }
        return o;
    }
}
