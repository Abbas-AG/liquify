//! Signing in and out: Spotify (in Liquify's window or the browser) and YouTube Music.

use super::*;

pub(super) fn wire_signin(s: &State) {
    s.on_show_spotify_window(|| on(login));
    s.on_login(|| on(login));
    s.on_yt_login(|| on(youtube_sign_in));
    s.on_yt_logout(|| on(youtube_sign_out));
    s.on_login_player(|| on(|c| sign_in(c, SignInVia::Window)));
    s.on_logout(|| on(logout));
    // The plan as Spotify reports it for the account. (This used to forget
    // the plan and log in a playback session to find it again: for a Free
    // account that stopped Spotify's player mid-song and failed.)
    s.on_recheck_plan(|| {
        on(move |c| {
            let (sp, e) = (c.svc.spotify.clone(), c.svc.player.engine.clone());
            c.spawn(
                async move {
                    let plan = sp.plan_now().await?;
                    e.start(None, Some(plan.clone())).await?;
                    Ok::<_, anyhow::Error>(plan)
                },
                |c, r| match r {
                    Ok(p) => {
                        if let Some(ui) = c.ui() {
                            ui.global::<State>().set_plan(ss(crate::ui::plan_label(&p)));
                        }
                        c.toast(format!("Your plan: Spotify {}", crate::ui::plan_label(&p)), false)
                    }
                    Err(e) => c.error(e),
                },
            );
        });
    });
}

/// Signs in to the person's own YouTube Music, on Google's page (playback/ytlogin.rs).
pub(super) fn youtube_sign_in(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    if s.get_yt_signing_in() {
        return;
    }
    s.set_yt_signing_in(true);
    let yt = c.svc.player.youtube.clone();
    c.spawn(
        async move {
            let session = crate::playback::ytlogin::sign_in().await?;
            yt.sign_in(&session).await
        },
        |c, r| {
            // (The account first: the button never goes back to "Sign in" in between.)
            show_youtube_account(c);
            let Some(ui) = c.ui() else { return };
            ui.global::<State>().set_yt_signing_in(false);
            match r {
                Ok(name) => {
                    c.toast(if name.is_empty() { "Signed in to YouTube Music".to_string() } else { format!("Signed in to YouTube Music as {name}") }, false);
                    crate::ui::hearts::load_account(c);
                    crate::ui::hearts::send_youtube(c);
                    c.refresh_rows();
                    // Its pages are the account's from here on.
                    (c.home_youtube_at, c.home_youtube_shelves) = (None, vec![]);
                    c.home_youtube.clear();
                    if matches!(c.page, Page::Home | Page::Library) {
                        c.reload();
                    }
                }
                Err(e) if e.to_string() == crate::playback::ytlogin::CLOSED => {}
                Err(e) => c.toast(format!("YouTube Music sign-in: {e:#}"), true),
            }
        },
    );
}

pub(super) fn youtube_sign_out(c: &mut Ctx) {
    c.svc.player.youtube.sign_out();
    (c.home_youtube_at, c.home_youtube_shelves) = (None, vec![]);
    c.home_youtube.clear();
    show_youtube_account(c);
    let lost = crate::ui::hearts::signed_out(c, Place::YouTube);
    c.toast(crate::ui::hearts::signed_out_text("Signed out of YouTube Music", lost), false);
}

pub(super) fn show_youtube_account(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let account = c.svc.player.youtube.account();
    s.set_yt_signed_in(account.is_some());
    s.set_yt_name(ss(account.map(|a| a.0).unwrap_or_default()));
}

pub(super) fn login(c: &mut Ctx) {
    // One sign-in, on Spotify's page in Liquify's window: it signs in Liquify and
    // Spotify's player (the one music plays through) together. A browser sign-in signs
    // in Liquify only, and the player then needs a second one, so the browser is only the
    // fallback, offered when the window is closed without signing in (Spotify's check
    // doesn't always let people through in an app's window).
    sign_in(c, SignInVia::Window);
}

/// Where a Spotify sign-in happens.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SignInVia {
    /// Signing in to Liquify: Spotify's page in the person's own browser,
    /// which passes Spotify's reCAPTCHA and often has Spotify's login
    /// already. (In Liquify's window the captcha never let some people
    /// through, reported Nov 2026.) The authorisation comes back through
    /// Liquify's loopback address. Library, browsing and Premium playback
    /// need nothing more.
    Browser,
    /// Spotify Free's player: Spotify's page in Liquify's sign-in window,
    /// which signs in the player's own profile (the web player Free plays
    /// through) and authorises Liquify as well.
    Window,
    /// A quiet check of the player profile's saved session: no window,
    /// and nothing said if it needs the person.
    Silent,
}

/// Until when a Free player that turns out signed out gets its sign-in
/// window at once (the next step of a sign-in in the browser) instead of
/// a toast offering it.
pub(super) static PLAYER_SIGNIN_NEXT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// The player's sign-in opens by itself if Spotify's player turns out
/// signed out in the next two minutes (it just took over playback).
pub(crate) fn arm_player_signin() {
    *PLAYER_SIGNIN_NEXT.lock().unwrap() = Some(Instant::now() + std::time::Duration::from_secs(120));
}

/// Whether the player's sign-in should open now, as the second step of a
/// browser sign-in (true once). `logged_in`: the player is signed in, so
/// there's no second step.
pub(crate) fn player_signin_next(logged_in: bool) -> bool {
    let mut next = PLAYER_SIGNIN_NEXT.lock().unwrap();
    let due = !logged_in && next.is_some_and(|t| Instant::now() < t);
    if due || logged_in {
        *next = None;
    }
    due
}

/// The Spotify page a browser sign-in waits on, to open again from the
/// Sign in button (a closed tab, a browser on another workspace).
pub(super) static BROWSER_SIGNIN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Opens `url` in the person's browser. False when nothing could open it
/// (no xdg-open, or no browser set up for web links).
/// Android: the person's browser, by an intent (see `crate::open_url`).
#[cfg(target_os = "android")]
pub(super) async fn open_in_browser(url: &str) -> bool {
    crate::open_url(url);
    true
}

#[cfg(windows)]
pub(super) async fn open_in_browser(url: &str) -> bool {
    use crate::system::windows_shell::open;
    let url = url.to_string();
    // (No default browser set: Edge, which is always there.)
    tokio::task::spawn_blocking(move || open(&url).join().unwrap_or(false) || open(&format!("microsoft-edge:{url}")).join().unwrap_or(false)).await.unwrap_or(false)
}

#[cfg(target_os = "linux")]
pub(super) async fn open_in_browser(url: &str) -> bool {
    let child = tokio::process::Command::new("xdg-open").arg(url).stdin(std::process::Stdio::null()).spawn();
    let mut child = match child {
        Ok(ch) => ch,
        Err(e) => {
            log::warn!("couldn't run xdg-open: {e}");
            return false;
        }
    };
    // xdg-open returns once the browser has the page; one that keeps
    // running (some open the browser in the foreground) is a browser.
    match tokio::time::timeout(std::time::Duration::from_secs(8), child.wait()).await {
        Ok(Ok(status)) if !status.success() => {
            log::warn!("xdg-open couldn't open the sign-in page ({status})");
            false
        }
        _ => true,
    }
}

/// The sign-in's progress, for the Sign in buttons.
pub(super) fn set_login_stage(stage: &'static str) {
    let _ = slint::invoke_from_event_loop(move || {
        on(move |c| {
            if let Some(ui) = c.ui() {
                let s = ui.global::<State>();
                if s.get_logging_in() {
                    s.set_login_stage(ss(stage));
                }
            }
        })
    });
}

/// How a sign-in ended without signing in.
pub(super) enum SignInEnd {
    /// The window was closed: not an error.
    Cancelled,
    /// A silent attempt found no live Spotify session.
    NeedsUser,
    /// A silent attempt made way for the person's own (they pressed Sign in meanwhile).
    Superseded,
    Failed(anyhow::Error),
}

/// How long a silent sign-in may take before it counts as needing the person: Spotify's
/// page with a live session redirects in a few seconds; one that hangs (no network, a
/// stalled page) must not hold the Sign in buttons.
pub(super) const SILENT_SIGNIN_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The person pressed Sign in while a silent sign-in ran: theirs, once that one ends.
pub(super) static SIGNIN_NEXT: std::sync::Mutex<Option<SignInVia>> = std::sync::Mutex::new(None);

/// Ends a silent sign-in early (see SIGNIN_NEXT).
pub(super) static SIGNIN_YIELD: std::sync::LazyLock<tokio::sync::Notify> = std::sync::LazyLock::new(tokio::sync::Notify::new);

/// Remembers whether the person signed out themselves (then Liquify doesn't sign in again
/// by itself when it starts).
pub(super) fn set_signed_out(on: bool) {
    if config::load_settings().signed_out != on
        && let Err(e) = config::change_settings(|st| st.signed_out = on)
    {
        log::warn!("saving settings failed: {e}");
    }
}

/// Signs in to Spotify (see [`SignInVia`]). The account sign-in happens in
/// the person's browser; Spotify's own page in a small window of Liquify's
/// Spotify component signs in the web player Free plays through (and
/// opens nothing at all when the session saved there is still live).
pub(crate) fn sign_in(c: &mut Ctx, via: SignInVia) {
    // Windows: no sign-in window of Liquify's own (nor a session in it to look for).
    #[cfg(windows)]
    let via = match via {
        SignInVia::Silent => return,
        _ => SignInVia::Browser,
    };
    let silent = via == SignInVia::Silent;
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let engine = c.svc.player.engine.clone();
    if s.get_logging_in() {
        if silent {
            return;
        }
        // A quiet sign-in is running (Liquify just started, or Spotify ended the saved
        // login): it makes way for the person's own at once.
        if s.get_login_stage() == "silent" {
            *SIGNIN_NEXT.lock().unwrap() = Some(via);
            SIGNIN_YIELD.notify_waiters();
            s.set_login_stage(ss("opening"));
            return;
        }
        // A second click: Spotify's page is somewhere; bring it forward.
        let reopen = (s.get_login_stage() == "browser").then(|| BROWSER_SIGNIN.lock().unwrap().clone()).flatten();
        if let Some(url) = reopen {
            crate::open_url(&url);
        } else if !engine.show_signin() {
            c.toast("Signing in to Spotify…", false);
        }
        return;
    }
    if silent && !crate::playback::spotify_engine::web_profile_has_session() {
        return;
    }
    *SIGNIN_NEXT.lock().unwrap() = None;
    s.set_logging_in(true);
    s.set_login_stage(ss(if silent { "silent" } else { "opening" }));
    let sp = c.svc.spotify.clone();
    let all_youtube = c.svc.player.youtube_all();
    c.spawn(
        async move {
            let pending = sp.begin_login().await.map_err(SignInEnd::Failed)?;
            let in_browser = via == SignInVia::Browser && open_in_browser(pending.url()).await;
            if !in_browser && !crate::playback::webplayer::AVAILABLE {
                return Err(SignInEnd::Failed(anyhow::anyhow!("your browser didn't open. Choose a default browser in Windows' settings")));
            }
            log::info!("sign-in: waiting for Spotify's page ({})", if in_browser { "browser" } else if silent { "quietly" } else { "window" });
            let window = if in_browser {
                *BROWSER_SIGNIN.lock().unwrap() = Some(pending.url().to_string());
                set_login_stage("browser");
                None
            } else {
                if via == SignInVia::Browser {
                    log::warn!("no browser to sign in with; using Spotify's window");
                }
                match engine.open_signin(pending.url(), silent).await {
                    Ok(rx) => Some(rx),
                    // No Spotify component (a broken install): the browser.
                    Err(e) if !silent && via != SignInVia::Browser => {
                        log::warn!("sign-in window unavailable ({e:#}); signing in in the browser");
                        crate::open_url(pending.url());
                        *BROWSER_SIGNIN.lock().unwrap() = Some(pending.url().to_string());
                        set_login_stage("browser");
                        None
                    }
                    Err(e) => return Err(SignInEnd::Failed(e)),
                }
            };
            let why = std::sync::Arc::new(std::sync::Mutex::new(None));
            let ended = {
                let why = why.clone();
                async move {
                    let Some(mut rx) = window else { return std::future::pending().await };
                    let watch = async {
                        loop {
                            let st = rx.borrow_and_update().clone();
                            use crate::playback::spotify_engine::SignIn;
                            match st {
                                SignIn::Shown => set_login_stage("window"),
                                // (Its answer comes with it. If it never does, that's said.)
                                SignIn::Redirected => {
                                    set_login_stage("finishing");
                                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                                    let m = "Spotify's answer didn't arrive. Try again.";
                                    return (SignInEnd::Failed(anyhow::anyhow!(m)), m.into());
                                }
                                SignIn::Closed => return (SignInEnd::Cancelled, "Sign-in cancelled".to_string()),
                                SignIn::NeedsUser => return (SignInEnd::NeedsUser, "Spotify needs you to sign in".to_string()),
                                SignIn::Failed(m) => return (SignInEnd::Failed(anyhow::anyhow!("{m}")), m),
                                SignIn::Loading => {}
                            }
                            if rx.changed().await.is_err() {
                                return (SignInEnd::Cancelled, "Sign-in cancelled".to_string());
                            }
                        }
                    };
                    let (end, msg) = if silent {
                        // Registered before the check, so a press at any moment is seen.
                        let yielded = SIGNIN_YIELD.notified();
                        tokio::pin!(yielded);
                        yielded.as_mut().enable();
                        let pressed = SIGNIN_NEXT.lock().unwrap().is_some();
                        tokio::select! {
                            _ = std::future::ready(()), if pressed => (SignInEnd::Superseded, "Making way for your sign-in".to_string()),
                            r = watch => r,
                            _ = yielded => (SignInEnd::Superseded, "Making way for your sign-in".to_string()),
                            _ = tokio::time::sleep(SILENT_SIGNIN_LIMIT) => {
                                log::warn!("sign-in: the quiet sign-in took too long; leaving it to the person");
                                (SignInEnd::NeedsUser, "Spotify's page didn't answer".to_string())
                            }
                        }
                    } else {
                        watch.await
                    };
                    *why.lock().unwrap() = Some(end);
                    msg
                }
            };
            let token = sp.finish_login(pending, ended).await;
            // Done or not, the sign-in component goes; waiting for it lets
            // it write the signed-in profile before the web player uses it.
            engine.close_signin().await;
            let token = match token {
                Ok(t) => t,
                Err(e) => return Err(why.lock().unwrap().take().unwrap_or(SignInEnd::Failed(e))),
            };
            set_login_stage("finishing");
            // Signed in is signed in: the rest (the account's plan, which picks the player, and
            // the player itself, ~10 s in all) goes on behind it. A player that doesn't start
            // now starts on the first play, and says why there.
            tokio::spawn(async move {
                let me = tokio::time::timeout(std::time::Duration::from_secs(10), catalog::me(&sp)).await.ok().and_then(|r| r.ok());
                log::info!("sign-in: account {}, starting playback", me.as_ref().map_or("unknown".into(), |m| m.product.clone()));
                let hint = me.map(|m| m.product).filter(|p| !p.is_empty());
                if let Err(e) = engine.start(Some(token), hint).await {
                    log::warn!("sign-in: the player didn't start yet: {e:#}");
                }
                // Spotify's web player: started now, already signed in, so the first song
                // starts at once. (Not when everything plays from YouTube Music.) Signed in
                // in the browser, the player has its own sign-in still to do: its window
                // comes next.
                if engine.is_webplayer() && !all_youtube {
                    if in_browser {
                        arm_player_signin();
                    }
                    if let Err(err) = engine.use_webplayer().await {
                        log::warn!("starting Spotify's player after sign-in: {err:#}");
                    }
                }
            });
            Ok(())
        },
        move |c, r: Result<(), SignInEnd>| {
            *BROWSER_SIGNIN.lock().unwrap() = None;
            if let Some(ui) = c.ui() {
                let s = ui.global::<State>();
                s.set_logging_in(false);
                s.set_login_stage(ss(""));
                s.set_logged_in(c.svc.spotify.has_refresh_token());
            }
            // The person pressed Sign in while this one ran quietly: theirs now (unless
            // this one signed in after all).
            let next = SIGNIN_NEXT.lock().unwrap().take();
            if let (Some(next), false) = (next, r.is_ok()) {
                sign_in(c, next);
                return;
            }
            match r {
                Ok(()) => {
                    set_signed_out(false);
                    if !silent {
                        raise(c);
                    }
                    c.toast("Signed in to Spotify", false);
                    // (Home shows Spotify from now on, unless YouTube Music was chosen.)
                    load_settings_into_ui_ctx(c);
                    pages::refresh_me(c);
                    c.reload();
                }
                Err(SignInEnd::Superseded) => {}
                #[cfg(not(target_os = "android"))]
                Err(SignInEnd::Cancelled) if via == SignInVia::Window => {
                    c.toast_link("Sign-in cancelled. Stuck on Spotify's check?", "Use your browser", crate::ui::SPOTIFY_BROWSER_SIGNIN.to_string());
                }
                Err(SignInEnd::Cancelled) if !silent => c.toast("Sign-in cancelled", false),
                Err(SignInEnd::NeedsUser) | Err(SignInEnd::Cancelled) => {
                    c.toast_link("Spotify needs you to sign in again.", "Sign in", crate::ui::SPOTIFY_SIGNIN.to_string());
                }
                Err(SignInEnd::Failed(e)) if silent => {
                    log::warn!("signing in again with the saved session failed: {e:#}");
                    c.toast_link("Spotify needs you to sign in again.", "Sign in", crate::ui::SPOTIFY_SIGNIN.to_string());
                }
                Err(SignInEnd::Failed(e)) => {
                    log::warn!("sign-in failed: {e:#}");
                    // Another way in, right from the message: the browser on a computer
                    // (Spotify's check there knows the person), the same page again on a phone.
                    #[cfg(not(target_os = "android"))]
                    let (action, link) = if via == SignInVia::Window { ("Use your browser", crate::ui::SPOTIFY_BROWSER_SIGNIN) } else { ("Try again", crate::ui::SPOTIFY_SIGNIN) };
                    #[cfg(target_os = "android")]
                    let (action, link) = ("Try again", crate::ui::SPOTIFY_SIGNIN);
                    c.toast_link(format!("Sign-in didn't finish: {e:#}"), action, link.to_string());
                }
            }
        },
    );
}

pub(super) fn logout(c: &mut Ctx) {
    set_signed_out(true);
    let lost = c.likes.waiting_for(Place::Spotify);
    let engine = c.svc.player.engine.clone();
    let sp = c.svc.spotify.clone();
    show_signed_out(c);
    c.spawn(
        async move {
            engine.logout().await;
            sp.logout().await
        },
        move |c, r| {
            if let Err(e) = r {
                c.error(e);
            }
            // Again: the player's last reports while it was signed out still had the plan,
            // and said so (the Sign in button then only came back after a restart).
            show_signed_out(c);
            c.toast(crate::ui::hearts::signed_out_text("Signed out", lost), false);
            load_settings_into_ui_ctx(c);
            c.reload();
        },
    );
}

/// The account's name, picture, plan, likes and playlists go from everywhere.
pub(super) fn show_signed_out(c: &mut Ctx) {
    c.me = None;
    c.my_playlists.clear();
    c.home_spotify = Default::default();
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_logged_in(false);
        s.set_user_name(ss(""));
        s.set_has_user_avatar(false);
        s.set_user_avatar(slint::Image::default());
        s.set_plan(ss(""));
        s.set_free_plan(false);
        s.set_player_needs_login(false);
        s.set_engine_state(ss(""));
    }
    // (Their hearts too, the playing song's with them: it stayed filled until the next song.)
    crate::ui::hearts::signed_out(c, Place::Spotify);
}
