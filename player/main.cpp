// liquify-player: Liquify's playback engine for Spotify Free. It hosts
// Spotify's own web player (Qt WebEngine + Google's Widevine module, whose
// path Liquify passes as a Chromium switch), with Spotify's Free rules
// untouched (ads: see the ad blocker below and in bridge.js). Liquify talks to it over stdin/stdout, one JSON object
// per line, and shows everything in its own interface.
//
// Normally it runs headless (Qt's offscreen platform): no window ever
// appears. Sign-in mode (LIQUIFY_WEB_SIGNIN_URL) is Liquify's one sign-in:
// Spotify's own sign-in page, which signs in this profile (so the web
// player is signed in) and hands Liquify its account authorisation through
// the loopback redirect. Its window appears only when Spotify needs the
// person (a password, a consent); with a live session it completes unseen.
#include <QApplication>
#include <QGuiApplication>
#include <QTimer>
#include <functional>
#include <QCloseEvent>
#include <QFile>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMainWindow>
#include <QToolBar>
#include <QAction>
#include <QIcon>
#include <QDialog>
#include <QVBoxLayout>
#include <QSocketNotifier>
#include <QRegularExpression>
#include <QSet>
#include <QWebEnginePage>
#include <QWebEngineProfile>
#include <QWebEngineScript>
#include <QWebEngineScriptCollection>
#include <QWebEngineSettings>
#include <QWebEngineView>
#include <QWebEngineFullScreenRequest>
#include <QWebEngineUrlRequestInterceptor>
#include <QWebEngineCookieStore>
#include <QWebEngineClientHints>
#include <QNetworkCookie>
#include <QMap>
#include <QJsonArray>
#include <atomic>
#include <cerrno>
#include <csignal>
#include <cstdio>
#include <fcntl.h>
#include <unistd.h>

// SIGTERM/SIGINT/SIGHUP (Liquify quitting sends SIGTERM through
// PR_SET_PDEATHSIG) end the app the normal way, from the event loop: a
// process killed outright loses the cookie changes Chromium hadn't written
// out yet (it writes them in batches), which is how a fresh Spotify
// sign-in could be gone after a restart. Self-pipe: the handler only writes.
static int g_sigPipe[2] = {-1, -1};
static void onQuitSignal(int) {
  const char b = 1;
  const ssize_t r = write(g_sigPipe[1], &b, 1);
  (void)r;
}

// Headless mode: the page is made visible only while it starts something
// (Spotify's track lists render rows only while visible) and hidden again
// as soon as it has, so it isn't painted while music plays.
static std::function<void(bool)> g_setActive;
// Sign-in mode: called when Spotify redirects to Liquify's loopback address.
static std::function<void()> g_onSigninRedirect;

// Ad blocker, off unless the listener switched it on in Liquify (Settings →
// Spotify). Spotify puts audio ads into the play queue on its own servers,
// so they can't be filtered out on the way in: blocking what an ad needs
// (Spotify's ad services, or the ad's audio) leaves the player waiting on
// that ad for good. Seen live: with Spotify's /ads/ and /ad-logic/ blocked,
// playback stopped at the first ad and never moved on. An audio ad is
// silenced by the bridge instead (bridge.js, ad blocker).
// What is blocked here: the ad and tracking networks' scripts, frames,
// images and pings (the page's display ads, never shown headless anyway).
// Nothing of Spotify's own, and no media or XHR/fetch, which is how an
// in-stream ad's audio and data arrive. Playback reporting (how artists are
// credited and paid for plays) passes untouched.
class AdBlock : public QWebEngineUrlRequestInterceptor {
public:
  std::atomic<bool> on{false};
  // Sign-in mode: nothing is blocked (a captcha or a sign-in provider may
  // load from any of these hosts).
  std::atomic<bool> passAll{false};
  std::atomic<int> blocked{0};
  // Third-party analytics and tracking the page loads (seen live): blocked
  // whether or not the ad blocker is on. A hidden music player needs none
  // of it, and each script costs memory and CPU. Spotify's own services,
  // including play reporting (gabo-receiver-service), are not on it.
  static bool isTracker(const QUrl &u) {
    static const QStringList hosts = {
        "google-analytics.com", "analytics.google.com", "googletagmanager.com", "sentry.io", "hotjar.com", "hotjar.io",
        "fastly-insights.com", "analytics.tiktok.com", "redditstatic.com", "ads-twitter.com", "analytics.twitter.com",
        "pinimg.com", "sc-static.net", "contentsquare.net", "heap-api.com", "heapanalytics.com", "connect.facebook.net",
        "bat.bing.com", "clarity.ms"};
    const QString host = u.host().toLower();
    for (const QString &h : hosts)
      if (host == h || host.endsWith("." + h)) return true;
    // Google's Cast sender library: nothing here casts.
    if (host == "www.gstatic.com" && (u.path().startsWith("/cast/") || u.path().startsWith("/eureka/"))) return true;
    // Google's ad-audience pings (www.google.<tld>/ads/ga-audiences).
    if (host.startsWith("www.google.") && u.path().startsWith("/ads/")) return true;
    return false;
  }
  static bool isAdNetwork(const QUrl &u) {
    static const QStringList hosts = {
        "doubleclick.net", "googlesyndication.com", "googleadservices.com", "googletagservices.com",
        "adnxs.com", "adsrvr.org", "moatads.com", "pubmatic.com", "rubiconproject.com",
        "amazon-adsystem.com", "criteo.com", "criteo.net", "taboola.com", "outbrain.com", "casalemedia.com",
        "openx.net", "scorecardresearch.com"};
    const QString host = u.host().toLower();
    for (const QString &h : hosts)
      if (host == h || host.endsWith("." + h)) return true;
    return false;
  }
  static bool trackerType(QWebEngineUrlRequestInfo::ResourceType t) {
    return t != QWebEngineUrlRequestInfo::ResourceTypeMainFrame && t != QWebEngineUrlRequestInfo::ResourceTypeMedia;
  }
  static bool mayBlock(QWebEngineUrlRequestInfo::ResourceType t) {
    switch (t) {
      case QWebEngineUrlRequestInfo::ResourceTypeScript:
      case QWebEngineUrlRequestInfo::ResourceTypeSubFrame:
      case QWebEngineUrlRequestInfo::ResourceTypeImage:
      case QWebEngineUrlRequestInfo::ResourceTypeStylesheet:
      case QWebEngineUrlRequestInfo::ResourceTypePing:
      case QWebEngineUrlRequestInfo::ResourceTypePrefetch:
        return true;
      default:
        return false;   // media, XHR/fetch, workers, …: an in-stream ad may need them
    }
  }
  void interceptRequest(QWebEngineUrlRequestInfo &info) override {
    // Development only (never set by Liquify): every request's host, first
    // path segments and type, to see what Spotify's player fetches.
    static const bool logReq = qEnvironmentVariableIsSet("LIQUIFY_WEB_DEV") && qEnvironmentVariableIsSet("LIQUIFY_WEB_LOGREQ");
    if (logReq) {
      const QUrl u = info.requestUrl();
      const QString host = u.host();
      const QString path = u.path().section('/', 0, 2);
      const int rt = int(info.resourceType());
      QMetaObject::invokeMethod(qApp, [host, path, rt]() {
        QJsonObject o{{"type", "req"}, {"host", host}, {"path", path}, {"rt", rt}};
        QByteArray b = QJsonDocument(o).toJson(QJsonDocument::Compact);
        fwrite(b.constData(), 1, b.size(), stdout);
        fputc('\n', stdout);
        fflush(stdout);
      }, Qt::QueuedConnection);
    }
    if (passAll.load(std::memory_order_relaxed)) return;
    const bool tracker = trackerType(info.resourceType()) && isTracker(info.requestUrl());
    if (!tracker && (!on.load(std::memory_order_relaxed) || !mayBlock(info.resourceType()) || !isAdNetwork(info.requestUrl()))) return;
    info.block(true);
    blocked.fetch_add(1, std::memory_order_relaxed);
    // Each host once per run, for Liquify's log (the host only, no path).
    const QString host = info.requestUrl().host().toLower();
    QMetaObject::invokeMethod(qApp, [host, type = int(info.resourceType())]() {
      static QSet<QString> seen;
      if (seen.contains(host)) return;
      seen.insert(host);
      QJsonObject o{{"type", "blocked"}, {"host", host}, {"resource", type}};
      QByteArray b = QJsonDocument(o).toJson(QJsonDocument::Compact);
      fwrite(b.constData(), 1, b.size(), stdout);
      fputc('\n', stdout);
      fflush(stdout);
    }, Qt::QueuedConnection);
  }
};
static AdBlock *g_adblock = nullptr;
// Leaves the album/playlist view for a light page a while after the last
// start (see bridge.js `rest`). Long enough that the next click in the same
// list finds its rows already there.
static QTimer *g_restTimer = nullptr;

// LIQUIFY_WEB_REST_MS: tests shorten it.
static int restMs() {
  static const int ms = qEnvironmentVariableIsSet("LIQUIFY_WEB_REST_MS") ? qEnvironmentVariableIntValue("LIQUIFY_WEB_REST_MS") : 45000;
  return ms;
}

// A command's `list`: only track IDs get through (it becomes part of a script).
static QJsonArray songList(const QJsonObject &c) {
  static const QRegularExpression track("^spotify:track:[A-Za-z0-9]{22}$");
  QJsonArray list;
  for (const QJsonValue &u : c.value("list").toArray())
    if (track.match(u.toString()).hasMatch() && list.size() < 500) list.append(u);
  return list;
}

// A command's `shuffle`, for its list from its first song on ("": as Spotify has it).
static QString shuffleOf(const QJsonObject &c) {
  const QString s = c.value("shuffle").toString();
  return s == "on" || s == "off" || s == "smart" ? s : QString();
}

static void emitLine(const QJsonObject &o) {
  QByteArray b = QJsonDocument(o).toJson(QJsonDocument::Compact);
  fwrite(b.constData(), 1, b.size(), stdout);
  fputc('\n', stdout);
  fflush(stdout);
}

// Sign-in mode: Spotify's authorisation page (accounts.spotify.com) for
// Liquify's login, given by Liquify. Anything else is refused.
static QString signinUrl() {
  static const QString u = [] {
    const QString v = qEnvironmentVariable("LIQUIFY_WEB_SIGNIN_URL");
    if (v.isEmpty()) return QString();
    if (v.startsWith("https://accounts.spotify.com/") || v.startsWith("https://accounts.google.com/") || v.startsWith("https://secure.soundcloud.com/web-auth?")) return v;
    // Tests: a local stand-in for Spotify's accounts page.
    if (qEnvironmentVariableIsSet("LIQUIFY_WEB_TEST_URL") && v.startsWith("http://127.0.0.1:")) return v;
    fprintf(stderr, "refusing sign-in URL\n");
    return QString();
  }();
  return u;
}
static bool signinMode() { return qEnvironmentVariableIsSet("LIQUIFY_WEB_SIGNIN_URL"); }
// The sign-in is Google's, for YouTube Music (src/playback/signin.rs): once it's through,
// the session's cookies go to Liquify, and nothing of it stays here.
static bool googleSignin() { return signinUrl().startsWith("https://accounts.google.com/"); }
// ... or SoundCloud's: its page ends on an address of SoundCloud's with the answer to Liquify's
// question, which is taken from there; the address itself is never opened.
static bool soundcloudSignin() { return signinUrl().startsWith("https://secure.soundcloud.com/"); }
static bool isSoundcloudAnswer(const QUrl &u) {
  return u.scheme() == "https" && (u.host() == "soundcloud.com" || u.host() == "m.soundcloud.com") && u.path() == "/signin/callback";
}
// LIQUIFY_WEB_YTMUSIC: YouTube Music's web player (player/ytm.js), for songs Spotify keeps
// from the listener's country. Its own profile; nothing of it is blocked (its ads play).
static bool ytMode() { return qEnvironmentVariableIsSet("LIQUIFY_WEB_YTMUSIC"); }
static const QString kYtSearch = QStringLiteral("https://music.youtube.com/search?q=");
static const QString kYtWatch = QStringLiteral("https://music.youtube.com/watch?v=");
// SoundCloud's own player, for songs it only hands out encrypted (player/sc.js).
static const QString kScWidget = QStringLiteral("https://w.soundcloud.com/player/?url=https%3A//api.soundcloud.com/tracks/");

// The loopback address Spotify sends the browser back to with Liquify's
// authorisation (the redirect librespot registers: 127.0.0.1:8898/login).
static bool isLoopbackRedirect(const QUrl &u) {
  return u.scheme() == "http" && u.host() == "127.0.0.1" && u.port() == 8898 && u.path() == "/login";
}

static QString startUrl() {
  if (signinMode()) return signinUrl().isEmpty() ? QString("about:blank") : signinUrl();
  if (ytMode()) return QString("about:blank");   // YouTube Music loads only for a song (`load`)
  // Test hook: the bridge test loads a local page instead of Spotify.
  const QString t = qEnvironmentVariable("LIQUIFY_WEB_TEST_URL");
  // Start on a page without artwork or long lists: nothing is shown, and
  // Home would cost ~60 MB more for nothing. Playback works from any page.
  return t.isEmpty() ? QString("https://open.spotify.com/preferences") : t;
}

// Hosts a link may lead to from a *user click* without leaving the window:
// Spotify itself and the sign-in providers its login offers. Redirects and
// form posts (how sign-in flows move between these sites) are never blocked.
static bool keepInside(const QUrl &url) {
  static const QRegularExpression re(
      R"(^(.+\.)?(spotify\.com|scdn\.co|spotifycdn\.com|spotify\.link|youtube\.com|gstatic\.com|googleusercontent\.com|facebook\.com|fbcdn\.net|apple\.com|icloud\.com|soundcloud\.com|sndcdn\.com)$|^(.+\.)?google\.[a-z.]+$)");
  return re.match(url.host()).hasMatch();
}

class Page : public QWebEnginePage {
public:
  Page(QWebEngineProfile *p, QObject *parent) : QWebEnginePage(p, parent) {}
protected:
  void javaScriptConsoleMessage(JavaScriptConsoleMessageLevel, const QString &msg, int, const QString &) override {
    static const QString prefix = QStringLiteral("LIQUIFY:");
    if (!msg.startsWith(prefix)) return;   // never forward the site's own console output
    QJsonDocument d = QJsonDocument::fromJson(msg.mid(prefix.size()).toUtf8());
    if (!d.isObject()) return;
    const QString t = d.object().value("type").toString();
    if (g_setActive && (t == "started" || t == "error" || t == "search_done" || t == "ytm_found" || t == "ytm_none" || t == "ytm_held")) g_setActive(false);
    // The bridge starts something again (Spotify ignored a press): the page
    // is shown meanwhile, as for any start, and the light page waits.
    if (t == "pressed_again") { if (g_setActive) g_setActive(true); if (g_restTimer) g_restTimer->stop(); }
    // Once something has started, leave the album/playlist view for a light
    // page later (see bridge.js `rest`): nothing is shown, so nothing is lost.
    if ((t == "started" || t == "search_done") && g_restTimer) g_restTimer->start(restMs());
    emitLine(d.object());
  }
  bool acceptNavigationRequest(const QUrl &url, NavigationType type, bool isMainFrame) override {
    if (!isMainFrame) return true;
    // Sign-in finished: Spotify sends the page back to Liquify's loopback
    // listener with the authorisation. The listener answers it; the window
    // goes away at once rather than show that page.
    if (signinMode() && isLoopbackRedirect(url)) {
      if (g_onSigninRedirect) g_onSigninRedirect();
      return true;
    }
    if (soundcloudSignin() && isSoundcloudAnswer(url)) {
      emitLine({{"type", "sc_answer"}, {"answer", url.query(QUrl::FullyEncoded)}});
      if (g_onSigninRedirect) g_onSigninRedirect();
      return false;
    }
    if (qEnvironmentVariableIsSet("LIQUIFY_WEB_TEST_URL") && url.host() == "127.0.0.1") return true;
    const QString scheme = url.scheme();
    if (scheme != "https" && scheme != "http" && scheme != "about" && scheme != "data" && scheme != "blob") {
      emitLine({{"type", "open_external"}, {"url", url.toString()}});   // mailto:, spotify:, …
      return false;
    }
    // Only a link the user clicks to an unrelated site goes to their browser.
    if (type == NavigationTypeLinkClicked && !keepInside(url)) {
      emitLine({{"type", "open_external"}, {"url", url.toString()}});
      return false;
    }
    return true;
  }
  QWebEnginePage *createWindow(WebWindowType type) override;
};

// Popup windows (e.g. "Continue with Google/Apple/Facebook" when the site opens
// one): same profile, keeps window.opener so the sign-in can report back.
class Popup : public QDialog {
public:
  QWebEngineView *view;
  Popup(QWebEngineProfile *profile, QWidget *parent) : QDialog(parent) {
    setWindowTitle("Liquify · Spotify sign-in");
    resize(520, 720);
    setAttribute(Qt::WA_DeleteOnClose);
    auto *lay = new QVBoxLayout(this);
    lay->setContentsMargins(0, 0, 0, 0);
    view = new QWebEngineView(this);
    auto *page = new Page(profile, view);
    view->setPage(page);
    lay->addWidget(view);
    QObject::connect(page, &QWebEnginePage::windowCloseRequested, this, &QDialog::close);
    QObject::connect(page, &QWebEnginePage::titleChanged, this, [this](const QString &t) { if (!t.isEmpty()) setWindowTitle(t + " · Liquify"); });
  }
};

static QWidget *g_mainWindow = nullptr;
QWebEnginePage *Page::createWindow(WebWindowType) {
  auto *popup = new Popup(profile(), g_mainWindow);
  popup->show();
  return popup->view->page();
}

class Window : public QMainWindow {
public:
  bool reallyQuit = false;
protected:
  void closeEvent(QCloseEvent *e) override {
    if (reallyQuit) { e->accept(); return; }
    if (signinMode()) {
      // Closing the sign-in window cancels the sign-in.
      emitLine({{"type", "signin"}, {"state", "closed"}});
      e->accept();
      reallyQuit = true;
      QTimer::singleShot(0, qApp, &QCoreApplication::quit);
      return;
    }
    hide();
    e->ignore();
    emitLine({{"type", "window"}, {"visible", false}});
  }
};

int main(int argc, char **argv) {
  QApplication::setApplicationName("liquify-player");
  // The desktop knows Liquify as "liquify", or by the Flatpak's ID.
  const QString appId = qEnvironmentVariableIsEmpty("FLATPAK_ID") ? QString("liquify") : qEnvironmentVariable("FLATPAK_ID");
  QApplication::setDesktopFileName(appId);
  QApplication app(argc, argv);
  app.setQuitOnLastWindowClosed(false);

  const QString dataDir = qEnvironmentVariable("LIQUIFY_WEB_DATA");
  const QString cacheDir = qEnvironmentVariable("LIQUIFY_WEB_CACHE");
  if (dataDir.isEmpty() || cacheDir.isEmpty()) { fprintf(stderr, "LIQUIFY_WEB_DATA/LIQUIFY_WEB_CACHE not set\n"); return 2; }

  // Persistent, Liquify-only profile: the web player's own login cookies live here.
  // (Named before Riffle became Liquify; the name is internal, and keeping it
  // keeps the profile's Spotify sign-in exactly as it was.)
  // (Google's and SoundCloud's sign-in: a profile in memory only.)
  const bool passing = googleSignin() || soundcloudSignin();
  auto *profile = passing ? new QWebEngineProfile(&app) : new QWebEngineProfile(ytMode() ? "liquify-ytmusic" : "riffle-spotify", &app);
  if (!passing) {
    profile->setPersistentStoragePath(dataDir);
    profile->setCachePath(cacheDir);
    profile->setPersistentCookiesPolicy(QWebEngineProfile::ForcePersistentCookies);
    profile->setHttpCacheType(QWebEngineProfile::DiskHttpCache);
    profile->setHttpCacheMaximumSize(256 * 1024 * 1024);
  }
  // English UI: the bridge reads the player's (English) control labels.
  profile->setHttpAcceptLanguage("en-US,en;q=0.9");
  // The Chromium this is, without Qt's "QtWebEngine/x" token: sites see
  // the same browser its client hints already describe (Chromium N). With
  // the token, Spotify's sign-in reCAPTCHA treated the window as an
  // embedded browser and some people could never get past it (Nov 2026).
  // Both modes use it, so the player's session is the sign-in's browser.
  profile->setHttpUserAgent(profile->httpUserAgent().remove(QRegularExpression(" QtWebEngine/\\S+")));
  // Google's page turns away a Chromium that isn't Chrome ("This browser or app may not be
  // secure"), and lets a Firefox through: the same way qutebrowser signs in, also Qt's.
  if (googleSignin()) {
    profile->setHttpUserAgent("Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0");
    profile->clientHints()->setAllClientHintsEnabled(false);
  }
  profile->setSpellCheckEnabled(false);

  // LIQUIFY_WEB_IMPORT: Spotify's sign-in as the person's own browser has it (a line of JSON
  // on stdin: name, value, domain, http_only, expires in seconds) into the player's profile, so
  // one sign-in does for both. That's all such a run does.
  if (qEnvironmentVariableIsSet("LIQUIFY_WEB_IMPORT")) {
    QFile in;
    if (!in.open(stdin, QIODevice::ReadOnly)) return 2;
    int left = 0;
    QObject::connect(profile->cookieStore(), &QWebEngineCookieStore::cookieAdded, &app, [&left](const QNetworkCookie &) {
      if (--left == 0) QTimer::singleShot(300, qApp, &QCoreApplication::quit);
    });
    auto *blank = new QWebEnginePage(profile, profile);   // (the store works once a page is there)
    blank->load(QUrl("about:blank"));
    for (const QJsonValue &v : QJsonDocument::fromJson(in.readLine()).array()) {
      const QJsonObject o = v.toObject();
      const QString domain = o.value("domain").toString();
      if (domain != ".spotify.com") continue;
      QNetworkCookie c(o.value("name").toString().toUtf8(), o.value("value").toString().toUtf8());
      c.setDomain(domain);
      c.setPath("/");
      c.setSecure(true);
      c.setHttpOnly(o.value("http_only").toBool());
      if (const qint64 t = o.value("expires").toInteger()) c.setExpirationDate(QDateTime::fromSecsSinceEpoch(t));
      left++;
      profile->cookieStore()->setCookie(c, QUrl("https://open.spotify.com/"));
    }
    const bool any = left > 0;
    QTimer::singleShot(any ? 8000 : 0, &app, &QCoreApplication::quit);
    app.exec();
    delete profile;   // (written to disk with it)
    return any && left <= 0 ? 0 : 1;
  }

  g_adblock = new AdBlock();
  g_adblock->on = qEnvironmentVariable("LIQUIFY_ADBLOCK") == "1" && !signinMode() && !ytMode();
  g_adblock->passAll = signinMode() || ytMode();
  profile->setUrlRequestInterceptor(g_adblock);

  // (Development: LIQUIFY_WEB_BRIDGE is a bridge.js to try without building this again.)
  const QString tried = qEnvironmentVariableIsSet("LIQUIFY_WEB_DEV") ? qEnvironmentVariable("LIQUIFY_WEB_BRIDGE") : QString();
  QFile f(!tried.isEmpty() ? tried : ytMode() ? ":/ytm.js" : ":/bridge.js");
  if (!f.open(QIODevice::ReadOnly)) { fprintf(stderr, "bridge script missing\n"); return 3; }
  QString bridgeSource = QString::fromUtf8(f.readAll());
  if (QFile l(":/louder.js"); l.open(QIODevice::ReadOnly)) bridgeSource = QString::fromUtf8(l.readAll()) + "\n" + bridgeSource;
  // (Each of the two only starts on its own site.)
  if (QFile sc(":/sc.js"); ytMode() && sc.open(QIODevice::ReadOnly)) bridgeSource += "\n" + QString::fromUtf8(sc.readAll());
  Window win;
  g_mainWindow = &win;
  win.setWindowTitle(googleSignin() ? "Sign in to YouTube Music · Liquify" : soundcloudSignin() ? "Sign in to SoundCloud · Liquify" : signinMode() ? "Sign in to Spotify · Liquify" : ytMode() ? "Liquify · YouTube Music" : "Liquify · Spotify");
  win.setWindowIcon(QIcon::fromTheme(appId));
  if (signinMode()) win.resize(500, 840); else win.resize(1000, 760);
  auto *view = new QWebEngineView(&win);
  auto *page = new Page(profile, view);
  view->setPage(page);
  // The bridge starts with the blocker's current state: installed again on
  // each change (`adblock`), so a page that reloads later starts with it too. (The page's
  // script, not the profile's: Qt leaves those out of the process that follows a crash.)
  auto installBridge = [page, bridgeSource](bool adblock) {
    for (const QWebEngineScript &old : page->scripts().find("liquify-bridge")) page->scripts().remove(old);
    QWebEngineScript s;
    s.setName("liquify-bridge");
    s.setSourceCode(QString("window.__liquifyAdblock = %1;\n").arg(adblock ? "true" : "false") + bridgeSource);
    s.setInjectionPoint(QWebEngineScript::DocumentCreation);
    s.setWorldId(QWebEngineScript::MainWorld);   // needs the page's navigator.mediaSession
    s.setRunsOnSubFrames(false);
    page->scripts().insert(s);
  };
  // The bridge drives the player; the sign-in pages get nothing injected.
  // (YouTube Music: its ad blocker lives in its page script; no request of it is blocked.)
  if (!signinMode()) installBridge(ytMode() ? qEnvironmentVariable("LIQUIFY_ADBLOCK") == "1" : g_adblock->on.load());
  page->settings()->setAttribute(QWebEngineSettings::PlaybackRequiresUserGesture, false);
  // A music player needs none of these; each costs memory or work. The
  // sign-in window keeps a normal browser's (WebGL, canvas, the PDF viewer
  // and its plugin list): a browser without them looks automated to
  // reCAPTCHA, which then never lets the person through.
  if (!signinMode())
    for (auto a : {QWebEngineSettings::WebGLEnabled, QWebEngineSettings::Accelerated2dCanvasEnabled, QWebEngineSettings::PluginsEnabled,
                   QWebEngineSettings::PdfViewerEnabled, QWebEngineSettings::ScrollAnimatorEnabled, QWebEngineSettings::DnsPrefetchEnabled,
                   QWebEngineSettings::TouchIconsEnabled, QWebEngineSettings::AutoLoadIconsForPage, QWebEngineSettings::NavigateOnDropEnabled})
      page->settings()->setAttribute(a, false);
  else   // Qt starts with plugins off (an empty navigator.plugins); Chrome lists its PDF viewer
    for (auto a : {QWebEngineSettings::PluginsEnabled, QWebEngineSettings::PdfViewerEnabled}) page->settings()->setAttribute(a, true);
  // LIQUIFY_WEB_NO_IMAGES (a Premium account: no ads): the page loads no
  // pictures at all. Liquify shows its own artwork, so cover art decoded
  // in a page nobody sees is ~20-40 MB for nothing (measured on a list
  // page). The bridge reads image addresses (src), which stay there. Free
  // accounts keep them: an ad may count on its pictures loading.
  if (!signinMode() && qEnvironmentVariable("LIQUIFY_WEB_NO_IMAGES") == "1")
    page->settings()->setAttribute(QWebEngineSettings::AutoLoadImages, false);
  page->settings()->setAttribute(QWebEngineSettings::FullScreenSupportEnabled, true);
  QObject::connect(page, &QWebEnginePage::fullScreenRequested, [](QWebEngineFullScreenRequest r) { r.accept(); });
  // Protected-media (Widevine) permission: Spotify needs it to play anything.
  QObject::connect(page, &QWebEnginePage::permissionRequested, [](QWebEnginePermission p) {
    // The sign-in pages need nothing (no camera, location, notifications…).
    if (signinMode() || p.permissionType() == QWebEnginePermission::PermissionType::Notifications) p.deny(); else p.grant();
  });
  win.setCentralWidget(view);
  // Slim native toolbar: back/forward/reload for the page, and a way to Liquify's own window.
  auto *tb = new QToolBar(&win);
  tb->setMovable(false);
  tb->setIconSize(QSize(18, 18));
  tb->addAction(view->pageAction(QWebEnginePage::Back));
  tb->addAction(view->pageAction(QWebEnginePage::Forward));
  tb->addAction(view->pageAction(QWebEnginePage::Reload));
  auto *spacer = new QWidget(tb);
  spacer->setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Preferred);
  tb->addWidget(spacer);
  if (!signinMode()) {
    QAction *liquify = tb->addAction(QIcon::fromTheme(appId), "Local files && settings");
    liquify->setToolTip("Open Liquify's window: your local music library, lyrics and settings");
    QObject::connect(liquify, &QAction::triggered, []() { emitLine({{"type", "show_liquify"}}); });
  }
  win.addToolBar(Qt::TopToolBarArea, tb);
  QObject::connect(page, &QWebEnginePage::loadFinished, [page](bool ok) {
    if (ok || signinMode() || ytMode()) return emitLine({{"type", "load"}, {"ok", ok}});
    // No connection: the player comes up by itself once there is one. (A load another one
    // replaced isn't "ok" either: only the error page counts.)
    QTimer::singleShot(2000, page, [page]() {
      page->runJavaScript("location.protocol", [page](const QVariant &v) {
        if (v.toString() != "chrome-error:") return;
        emitLine({{"type", "load"}, {"ok", false}});
        page->load(QUrl(startUrl()));
      });
    });
  });
  QObject::connect(page, &QWebEnginePage::renderProcessTerminated, [page](QWebEnginePage::RenderProcessTerminationStatus st, int code) {
    emitLine({{"type", "crashed"}, {"message", QString("The Spotify page crashed (status %1, code %2); reloading.").arg(int(st)).arg(code)}});
    QTimer::singleShot(0, page, [page]() { page->triggerAction(QWebEnginePage::Reload); });   // (as Qt asks: not from in here)
  });
  g_restTimer = new QTimer(&app);
  g_restTimer->setSingleShot(true);
  QObject::connect(g_restTimer, &QTimer::timeout, [page]() { page->runJavaScript("window.__liquify && window.__liquify.rest()"); });
  view->load(QUrl(startUrl()));
  // Headless (Qt's offscreen platform): the window is "shown" only inside
  // Qt, never on a screen, so the page gets a real viewport. Spotify's
  // track lists render rows only inside a viewport, and a row has to exist
  // before its play button can be pressed.
  const bool headless = QGuiApplication::platformName() == "offscreen";
  QTimer activeTimeout;
  activeTimeout.setSingleShot(true);
  // Every hide checks `active`, so a start that's under way is never cut
  // short (e.g. one that arrives right after launch).
  static bool active = false;
  if (headless) {
    win.setAttribute(Qt::WA_DontShowOnScreen);
    win.show();   // once, so the page gets its size …
    QTimer::singleShot(4000, &win, [&win]() { if (!active) win.hide(); });   // … then hidden until needed
    g_setActive = [&win, &activeTimeout](bool on) {
      active = on;
      if (on) { win.show(); activeTimeout.start(30000); }
      else { activeTimeout.stop(); QTimer::singleShot(1500, &win, [&win]() { if (!active) win.hide(); }); }
    };
    QObject::connect(&activeTimeout, &QTimer::timeout, &win, [&win]() { active = false; win.hide(); });
  } else if (signinMode()) {
    // Spotify's sign-in: shown only when it waits for the person. A page
    // that has finished loading and stays put for a moment (the sign-in
    // form, a consent page, an error) brings the window up; a live session
    // goes straight on to the loopback redirect without it ever showing.
    // LIQUIFY_WEB_SIGNIN_SHOW: Liquify knows there's no session (a fresh
    // profile), so the window comes up at once.
    static bool redirected = false, shown = false;
    // LIQUIFY_WEB_SIGNIN_HIDDEN: a silent check of the saved session (never
    // a window Liquify didn't ask for): it reports that the person is
    // needed instead of showing the page.
    static const bool hiddenOnly = qEnvironmentVariableIsSet("LIQUIFY_WEB_SIGNIN_HIDDEN");
    // Where the sign-in stopped, for Liquify's log: host and path only (the
    // query can hold the authorisation's state).
    auto where = [page]() { const QUrl u = page->url(); return u.host() + u.path(); };
    auto showWin = [&win, where]() {
      if (redirected || shown) return;
      shown = true;
      if (hiddenOnly) { emitLine({{"type", "signin"}, {"state", "needs_user"}, {"where", where()}}); return; }
      win.show(); win.raise(); win.activateWindow();
      emitLine({{"type", "signin"}, {"state", "shown"}, {"where", where()}});
      emitLine({{"type", "window"}, {"visible", true}});
    };
    auto *settle = new QTimer(&app);
    settle->setSingleShot(true);
    settle->setInterval(qEnvironmentVariableIsSet("LIQUIFY_WEB_SIGNIN_SETTLE_MS") ? qEnvironmentVariableIntValue("LIQUIFY_WEB_SIGNIN_SETTLE_MS") : 1200);
    QObject::connect(settle, &QTimer::timeout, &win, showWin);
    // A page that never settles (a slow or stalled network, a script that keeps it
    // busy): the window comes up anyway, so the person sees where it is (a silent
    // check reports that the person is needed instead).
    auto *stall = new QTimer(&app);
    stall->setSingleShot(true);
    QObject::connect(stall, &QTimer::timeout, &win, showWin);
    stall->start(hiddenOnly ? 20000 : 8000);
    g_onSigninRedirect = [&win, settle]() {
      if (redirected) return;
      redirected = true;
      settle->stop();
      win.hide();
      emitLine({{"type", "signin"}, {"state", "redirect"}});
    };
    QObject::connect(page, &QWebEnginePage::loadStarted, settle, [settle]() { settle->stop(); });
    QObject::connect(page, &QWebEnginePage::urlChanged, settle, [settle](const QUrl &u) {
      if (isLoopbackRedirect(u)) { if (g_onSigninRedirect) g_onSigninRedirect(); return; }
      if (settle->isActive()) settle->start();
    });
    QObject::connect(page, &QWebEnginePage::loadFinished, settle, [page, settle, showWin](bool ok) {
      if (isLoopbackRedirect(page->url())) { if (g_onSigninRedirect) g_onSigninRedirect(); return; }
      if (!ok) { showWin(); return; }   // an error page: the person should see it
      settle->start();
    });
    if (googleSignin()) {
      // YouTube Music's cookies as the page gets them; handed over once its own page is up
      // with the account's among them.
      static QMap<QString, QString> jar;
      QObject::connect(profile->cookieStore(), &QWebEngineCookieStore::cookieAdded, &app, [](const QNetworkCookie &c) {
        if (c.domain() == ".youtube.com" || c.domain() == "music.youtube.com") jar[QString::fromUtf8(c.name())] = QString::fromUtf8(c.value());
      });
      auto handOver = [page, &win]() {
        if (redirected || page->url().host() != "music.youtube.com" || !jar.contains("SAPISID") || !jar.contains("LOGIN_INFO")) return;
        redirected = true;
        win.hide();
        QStringList line;
        for (auto it = jar.cbegin(); it != jar.cend(); ++it) line << it.key() + "=" + it.value();
        emitLine({{"type", "yt_session"}, {"cookie", line.join("; ")}});
      };
      // ("This browser or app may not be secure": Liquify goes on in the person's browser.)
      QObject::connect(page, &QWebEnginePage::urlChanged, &app, [](const QUrl &u) {
        if (u.host() == "accounts.google.com" && u.path().endsWith("/rejected")) emitLine({{"type", "yt_session"}, {"refused", true}});
      });
      QObject::connect(page, &QWebEnginePage::loadFinished, &app, [handOver](bool) { QTimer::singleShot(400, qApp, handOver); });
    }
    if (signinUrl().isEmpty()) emitLine({{"type", "signin"}, {"state", "failed"}, {"message", "bad sign-in address"}});
    else if (qEnvironmentVariableIsSet("LIQUIFY_WEB_SIGNIN_SHOW")) showWin();
  } else if (qEnvironmentVariableIsSet("LIQUIFY_WEB_SHOW")) win.show();

  // Commands from Liquify on stdin.
  auto handle = [&](const QByteArray &line) {
    QJsonObject c = QJsonDocument::fromJson(line).object();
    const QString cmd = c.value("cmd").toString();
    if (cmd == "show" && headless) { emitLine({{"type", "needs_window"}}); }   // Liquify restarts it on screen
    else if (cmd == "show" && signinMode() && qEnvironmentVariableIsSet("LIQUIFY_WEB_SIGNIN_HIDDEN")) {}
    else if (cmd == "show") { win.show(); win.raise(); win.activateWindow(); emitLine({{"type", "window"}, {"visible", true}}); }
    else if (cmd == "hide") { win.hide(); emitLine({{"type", "window"}, {"visible", false}}); }
    else if (cmd == "toggle") { if (win.isVisible()) win.hide(); else { win.show(); win.raise(); win.activateWindow(); } emitLine({{"type", "window"}, {"visible", win.isVisible()}}); }
    else if (cmd == "media") {
      const QString action = c.value("action").toString();
      const QString extra = c.contains("seekTime") ? QString("{seekTime:%1}").arg(c.value("seekTime").toDouble()) : "null";
      static const QStringList allowed = {"play", "pause", "nexttrack", "previoustrack", "seekto", "seekforward", "seekbackward", "stop"};
      if (allowed.contains(action))
        page->runJavaScript(QString("window.__liquify && window.__liquify.act('%1', %2)").arg(action, extra));  // action is allow-listed
    }
    else if (cmd == "open") {
      // path like /album/<id>; validated by Liquify, re-checked here.
      const QString path = c.value("path").toString();
      static const QRegularExpression re("^(/|/search|/collection/(tracks|albums|artists|playlists)|/(track|album|playlist|artist|episode|show)/[A-Za-z0-9]{22})$");
      if (!re.match(path).hasMatch()) { emitLine({{"type", "error"}, {"message", "bad path"}}); return; }
      const bool play = c.value("play").toBool(true);
      // Optional: the row to start (0-based) and the track expected there.
      const int index = c.contains("index") ? c.value("index").toInt(-1) : -1;
      static const QRegularExpression track("^spotify:track:[A-Za-z0-9]{22}$");
      const QString uri = track.match(c.value("uri").toString()).hasMatch() ? c.value("uri").toString() : QString();
      // Relinked versions of that track (same validation), as a JS array.
      QStringList linked;
      for (const QJsonValue &l : c.value("linked").toArray())
        if (track.match(l.toString()).hasMatch() && linked.size() < 8) linked << "'" + l.toString() + "'";
      const QJsonArray list = songList(c);
      const QString shuffle = shuffleOf(c).isEmpty() ? QString("null") : "'" + shuffleOf(c) + "'";
      if (g_setActive && play) g_setActive(true);
      // A list opened ahead of time (Liquify shows it) is left for the light
      // page again later, like one that was started.
      if (g_restTimer) { if (!play && !c.value("show").toBool()) g_restTimer->start(restMs()); else g_restTimer->stop(); }
      page->runJavaScript(QString("window.__liquify && window.__liquify.openAndPlay('%1', %2, %3, %4, [%5], %6, %7, 0, %8)")
                              .arg(path, play ? "true" : "false", index >= 0 ? QString::number(index) : "null", uri.isEmpty() ? "null" : "'" + uri + "'", linked.join(","), c.value("alone").toBool() ? "true" : "false", shuffle, list.isEmpty() ? "null" : QString::fromUtf8(QJsonDocument(list).toJson(QJsonDocument::Compact))));
      if (c.value("show").toBool()) { win.show(); win.raise(); win.activateWindow(); emitLine({{"type", "window"}, {"visible", true}}); }
    }
    else if (cmd == "resume") {
      // Liquify stopped this player while nothing played and started it
      // again to play on: the song it shows, from where it was (bridge.js
      // `resume`). Everything is checked here, and reaches the page as
      // JSON (a JS literal), never as code.
      static const QRegularExpression pathRe("^(/collection/tracks|/(track|album|playlist|artist|episode|show)/[A-Za-z0-9]{22})$");
      static const QRegularExpression track("^spotify:track:[A-Za-z0-9]{22}$");
      QJsonObject w;
      w["title"] = c.value("title").toString().left(300);
      w["pos"] = qBound(0.0, c.value("pos").toDouble(), 24 * 3600.0);
      const QString path = c.value("path").toString();
      if (pathRe.match(path).hasMatch()) w["path"] = path;
      if (c.contains("index") && c.value("index").toInt(-1) >= 0) w["index"] = c.value("index").toInt();
      if (track.match(c.value("uri").toString()).hasMatch()) w["uri"] = c.value("uri").toString();
      QJsonArray linked;
      for (const QJsonValue &l : c.value("linked").toArray())
        if (track.match(l.toString()).hasMatch() && linked.size() < 8) linked.append(l);
      w["linked"] = linked;
      if (const QJsonArray list = songList(c); !list.isEmpty()) w["list"] = list;
      w["shuffle"] = shuffleOf(c);
      // `prime`: only get the song ready (someone is at Liquify; nothing
      // was pressed): the page stays hidden.
      const bool prime = c.value("prime").toBool();
      if (!prime && g_setActive) g_setActive(true);
      if (!prime && g_restTimer) g_restTimer->stop();
      page->runJavaScript(QString("window.__liquify && window.__liquify.resume(%1, %2)").arg(QString::fromUtf8(QJsonDocument(w).toJson(QJsonDocument::Compact)), prime ? "true" : "false"));
    }
    else if (cmd == "eval" && qEnvironmentVariableIsSet("LIQUIFY_WEB_DEV")) {
      // Development only (never set by Liquify): inspect the page's DOM.
      const QString id = c.value("id").toString();
      page->runJavaScript(c.value("js").toString(), [id](const QVariant &v) {
        emitLine({{"type", "eval"}, {"id", id}, {"result", QJsonValue::fromVariant(v)}});
      });
    }
    else if (cmd == "nav" && qEnvironmentVariableIsSet("LIQUIFY_WEB_DEV")) { if (g_setActive) g_setActive(true); view->load(QUrl(c.value("url").toString())); }
    else if (cmd == "shuffle") {
      page->runJavaScript(QString("window.__liquify && window.__liquify.setShuffle(%1, %2)").arg(c.value("on").toBool() ? "true" : "false", c.value("smart").toBool() ? "true" : "false"));
    }
    // The visualizer's bass meter in the page (bridge.js `setViz`).
    else if (cmd == "viz") {
      page->runJavaScript(QString("window.__liquify && window.__liquify.setViz(%1)").arg(c.value("on").toBool() ? "true" : "false"));
    }
    // Louder than 100 % (louder.js).
    else if (cmd == "louder") {
      page->runJavaScript(QString("window.__liquifyLouder && window.__liquifyLouder.set(%1, %2)").arg(qBound(1.0, c.value("gain").toDouble(1), 4.0)).arg(qBound(0.1, c.value("ceiling").toDouble(1), 1.0)));
    }
    // A song for Spotify's own queue, or (`uid`) one of it to go on to.
    else if (cmd == "queue") {
      static const QRegularExpression track("^spotify:track:[A-Za-z0-9]{22}$"), id("^[A-Za-z0-9_-]{1,64}$");
      const QString uri = c.value("uri").toString(), uid = c.value("uid").toString();
      if (track.match(uri).hasMatch() && (uid.isEmpty() || id.match(uid).hasMatch()))
        page->runJavaScript(QString("window.__liquify && window.__liquify.queue('%1', '%2')").arg(uri, uid));
    }
    else if (cmd == "repeat") {
      const QString mode = c.value("mode").toString();
      if (mode == "off" || mode == "all" || mode == "one") page->runJavaScript(QString("window.__liquify && window.__liquify.setRepeat('%1')").arg(mode));
    }
    else if (cmd == "search") {
      // The query reaches the page as JSON (a JS literal), never as code.
      const QString q = c.value("q").toString().left(200);
      const QByteArray args = QJsonDocument(QJsonArray{q, c.value("id").toInt()}).toJson(QJsonDocument::Compact);
      if (g_setActive) g_setActive(true);
      if (g_restTimer) g_restTimer->stop();
      page->runJavaScript(QString("window.__liquify && window.__liquify.search(...%1)").arg(QString::fromUtf8(args)));
    }
    else if (cmd == "adblock") {
      const bool on = c.value("on").toBool();
      g_adblock->on = on;
      installBridge(on);
      page->runJavaScript(QString("window.__liquify && window.__liquify.setAdblock(%1)").arg(on ? "true" : "false"));
      emitLine({{"type", "adblock"}, {"on", on}, {"blocked", g_adblock->blocked.load()}});
    }
    else if (cmd == "reload") { view->load(QUrl(startUrl())); }
    // YouTube Music: its search for a song, with what Liquify wants after #lqy= (ytm.js
    // reads it). Only YouTube Music's own search address.
    else if (cmd == "load" && ytMode()) {
      const QString url = c.value("url").toString();
      if (!(url.startsWith(kYtSearch) || url.startsWith(kYtWatch) || url.startsWith(kScWidget)) || url.size() > 4000) { emitLine({{"type", "error"}, {"message", "bad address"}}); return; }
      if (g_setActive) g_setActive(true);
      view->load(QUrl(url));
    }
    else if (cmd == "ytm" && ytMode()) {
      const QString op = c.value("op").toString();
      if (op != "play" && op != "pause" && op != "seek" && op != "stop" && op != "go") return;
      const double t = qBound(0.0, c.value("t").toDouble(), 24 * 3600.0);
      page->runJavaScript(QString("window.__lqy && window.__lqy.act('%1', %2)").arg(op).arg(t));
    }
    else if (cmd == "rest") { page->runJavaScript("window.__liquify && window.__liquify.rest()"); }
    else if (cmd == "quit") { win.reallyQuit = true; app.quit(); }
  };
  // Every complete line each time stdin is readable. (One fgets per
  // notification left a second command that arrived in the same write in
  // stdio's buffer, unseen until the next command came: a pause right
  // after a start ran seconds late.)
  auto *notifier = new QSocketNotifier(STDIN_FILENO, QSocketNotifier::Read, &app);
  static QByteArray inbuf;
  QObject::connect(notifier, &QSocketNotifier::activated, [&]() {
    char buf[65536];
    const ssize_t n = read(STDIN_FILENO, buf, sizeof buf);
    if (n < 0 && (errno == EINTR || errno == EAGAIN)) return;
    if (n <= 0) { notifier->setEnabled(false); win.reallyQuit = true; app.quit(); return; }  // Liquify went away
    inbuf.append(buf, n);
    for (qsizetype nl; (nl = inbuf.indexOf('\n')) >= 0;) {
      const QByteArray line = inbuf.left(nl).trimmed();
      inbuf.remove(0, nl + 1);
      if (!line.isEmpty()) handle(line);
    }
  });

  if (pipe2(g_sigPipe, O_CLOEXEC | O_NONBLOCK) == 0) {
    auto *sigN = new QSocketNotifier(g_sigPipe[0], QSocketNotifier::Read, &app);
    QObject::connect(sigN, &QSocketNotifier::activated, [&]() {
      char b[16];
      while (read(g_sigPipe[0], b, sizeof b) > 0) {}
      if (signinMode() && !win.reallyQuit) emitLine({{"type", "signin"}, {"state", "closed"}});
      win.reallyQuit = true;
      app.quit();
    });
    struct sigaction sa {};
    sa.sa_handler = onQuitSignal;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = SA_RESTART;
    for (int sig : {SIGTERM, SIGINT, SIGHUP}) sigaction(sig, &sa, nullptr);
  }

  emitLine({{"type", "ready"}, {"pid", (qint64)QCoreApplication::applicationPid()}});
  return app.exec();
}
