//! The YouTube Music and SoundCloud accounts: signing in (playback/signin.rs) and out, and what
//! the interface shows of them. Spotify's is signin.rs.

use super::*;
use crate::core::{scaccount, youtube};
use crate::playback::signin::{self, Service, Session};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// What the person says while a sign-in waits for them.
enum Word {
    /// Which of the browser's profiles.
    Pick(usize),
    /// Sign in was pressed again: the question, or the page, once more.
    Again,
    /// Rather in a window of Liquify's.
    Window,
    Cancel,
}

/// The sign-ins running, by service.
static RUNNING: std::sync::Mutex<[Option<UnboundedSender<Word>>; 2]> = std::sync::Mutex::new([None, None]);

/// How long a sign-in waits for someone to finish in their browser.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

fn service(id: &str) -> Service {
    if id == "soundcloud" { Service::SoundCloud } else { Service::YouTube }
}

fn id(service: Service) -> &'static str {
    if service == Service::SoundCloud { "soundcloud" } else { "youtube" }
}

fn place(service: Service) -> Place {
    if service == Service::SoundCloud { Place::SoundCloud } else { Place::YouTube }
}

fn say(service: Service, word: Word) {
    if let Some(tx) = &RUNNING.lock().unwrap()[service as usize] {
        let _ = tx.send(word);
    }
}

pub(super) fn wire_accounts(s: &State) {
    s.on_account_login(|v| on(move |c| account_sign_in(c, service(&v))));
    s.on_account_logout(|v| on(move |c| account_sign_out(c, service(&v))));
    s.on_account_stop(|v| say(service(&v), Word::Cancel));
    s.on_account_window(|v| say(service(&v), Word::Window));
}

/// Shows where `service`'s sign-in is ("": nowhere).
fn stage(service: Service, stage: &'static str) {
    let _ = slint::invoke_from_event_loop(move || on(move |c| set_stage(c, service, stage)));
}

fn set_stage(c: &Ctx, service: Service, stage: &str) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    match service {
        Service::YouTube => s.set_yt_stage(ss(stage)),
        Service::SoundCloud => s.set_sc_stage(ss(stage)),
    }
}

/// Signs in to `service` with the session the person's own browser has. Without one there, on
/// the service's page in that browser; where that can't be read, in a window.
pub(crate) fn account_sign_in(c: &mut Ctx, service: Service) {
    let (tx, mut words) = unbounded_channel();
    {
        let mut running = RUNNING.lock().unwrap();
        if let Some(tx) = &running[service as usize] {
            let _ = tx.send(Word::Again);
            return;
        }
        running[service as usize] = Some(tx);
    }
    set_stage(c, service, "looking");
    let yt = c.svc.player.youtube.clone();
    c.spawn(
        async move {
            #[cfg(not(target_os = "android"))]
            if let Some(name) = in_their_browser(service, &yt, &mut words).await? {
                return Ok(name);
            }
            let _ = &mut words;
            stage(service, "window");
            let session = signin::in_window(service, yt.http()).await?;
            stage(service, "looking");
            accept(service, &yt, session).await
        },
        move |c, r| {
            RUNNING.lock().unwrap()[service as usize] = None;
            signed_in(c, service, r);
        },
    );
}

fn signed_in(c: &mut Ctx, service: Service, r: anyhow::Result<String>) {
    // (The account first: the button never goes back to "Sign in" in between.)
    show_accounts(c);
    set_stage(c, service, "");
    match r {
        Ok(name) => {
            let of = service.name();
            c.toast(if name.is_empty() { format!("Signed in to {of}") } else { format!("Signed in to {of} as {name}") }, false);
            account_came(c, service);
        }
        Err(e) if e.to_string() == signin::CLOSED => {}
        Err(e) => c.toast(format!("{} sign-in: {e:#}", service.name()), true),
    }
}

/// Signs in with the sessions the computer's code brought (pairing.rs).
#[cfg(target_os = "android")]
pub(super) fn accounts_from_code(c: &mut Ctx, youtube: Option<String>, soundcloud: Option<String>) {
    for (service, cookies) in [(Service::YouTube, youtube), (Service::SoundCloud, soundcloud)] {
        let Some(cookies) = cookies else { continue };
        set_stage(c, service, "looking");
        let yt = c.svc.player.youtube.clone();
        c.spawn(async move { accept(service, &yt, Session { cookies, shared: false }).await }, move |c, r| signed_in(c, service, r));
    }
}

/// The account's pages, likes and what waited for it are read and sent from here on.
fn account_came(c: &mut Ctx, service: Service) {
    c.hearts.held.retain(|p| *p != place(service));
    crate::ui::hearts::load_account(c, place(service));
    crate::ui::hearts::send_next(c);
    c.refresh_rows();
    forget_home(c);
    if matches!(c.page, Page::Home | Page::Library) {
        c.reload();
    }
}

fn forget_home(c: &mut Ctx) {
    (c.home_youtube_at, c.home_youtube_shelves) = (None, vec![]);
    c.home_youtube.clear();
}

async fn accept(service: Service, yt: &youtube::YouTube, session: Session) -> anyhow::Result<String> {
    match service {
        Service::YouTube => yt.sign_in(&session.cookies).await,
        Service::SoundCloud => scaccount::sign_in(yt.http(), &session.cookies, session.shared).await,
    }
}

/// None: on in a window (this browser can't be read, or the person would rather).
#[cfg(not(target_os = "android"))]
async fn in_their_browser(service: Service, yt: &youtube::YouTube, words: &mut UnboundedReceiver<Word>) -> anyhow::Result<Option<String>> {
    let Some(mut look) = tokio::task::spawn_blocking(move || signin::Look::new(service)).await? else { return Ok(None) };
    let (from, mut opened) = (Instant::now(), false);
    loop {
        let mut found = match look.now().await {
            Ok(f) => f,
            Err(e) => {
                log::info!("{} sign-in: {e:#}", service.name());
                return Ok(None);
            }
        };
        if found.len() > 1 {
            let names: Vec<String> = found.iter().map(|f| f.0.clone()).collect();
            stage(service, "choose");
            loop {
                let (browser, names) = (look.browser(), names.clone());
                let _ = slint::invoke_from_event_loop(move || on(move |c| ask_which(c, service, browser, &names)));
                match words.recv().await {
                    Some(Word::Again) => {}
                    Some(Word::Pick(i)) if i < found.len() => break found = vec![found.swap_remove(i)],
                    Some(Word::Window) => return Ok(None),
                    _ => anyhow::bail!(signin::CLOSED),
                }
            }
        }
        if let Some((_, session)) = found.pop() {
            stage(service, "looking");
            match accept(service, yt, session).await {
                Ok(name) => return Ok(Some(name)),
                Err(e) if youtube::offline(&e) => return Err(e),
                // (Ended there too: its page signs in again.)
                Err(e) => log::info!("{}: the browser's session wasn't taken: {e:#}", service.name()),
            }
        }
        if !look.is_default() {
            return Ok(None);
        }
        if !opened {
            if !open_in_browser(service.page()).await {
                return Ok(None);
            }
            log::info!("{} sign-in: waiting for the page in the browser", service.name());
            opened = true;
        }
        stage(service, "browser");
        if from.elapsed() > PATIENCE {
            anyhow::bail!("nobody signed in on the page in {}", look.browser());
        }
        tokio::select! {
            w = words.recv() => match w {
                Some(Word::Window) => return Ok(None),
                Some(Word::Again) => opened = false,
                Some(Word::Pick(_)) => {}
                _ => anyhow::bail!(signin::CLOSED),
            },
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
        }
    }
}

/// The browser is signed in as several people, one in each of its profiles: which one?
#[cfg(not(target_os = "android"))]
fn ask_which(c: &mut Ctx, service: Service, browser: &str, names: &[String]) {
    let Some(ui) = c.ui() else { return };
    let ic = icons(&ui);
    let mut entries: Vec<_> = names.iter().enumerate().map(|(i, n)| menu_entry(&format!("signin:{}:{i}", id(service)), n, ic.get_artist(), false)).collect();
    entries.push(menu_entry(&format!("signin:{}:no", id(service)), "Cancel", ic.get_close(), false));
    c.menu_target = None;
    c.menu_mode = "picker".into();
    let size = ui.window().size().to_logical(ui.window().scale_factor());
    show_menu(c, format!("Which {browser} profile?").as_str().into(), entries, size.width / 2.0 - 120.0, size.height / 3.0);
}

/// ... answered (`youtube:1`), or not (`youtube:no`).
pub(super) fn which(answer: &str) {
    let (of, i) = answer.split_once(':').unwrap_or((answer, ""));
    say(service(of), i.parse().map_or(Word::Cancel, Word::Pick));
}

pub(super) fn account_sign_out(c: &mut Ctx, service: Service) {
    match service {
        Service::YouTube => c.svc.player.youtube.sign_out(),
        Service::SoundCloud => scaccount::sign_out(),
    }
    forget_home(c);
    let lost = crate::ui::hearts::signed_out(c, place(service));
    show_accounts(c);
    c.toast(crate::ui::hearts::signed_out_text(&format!("Signed out of {}", service.name()), lost), false);
    if c.page == Page::Library {
        c.reload();
    }
}

/// Who is signed in, for Settings and the pages.
pub(super) fn show_accounts(c: &Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let yt = c.svc.player.youtube.account();
    s.set_yt_signed_in(yt.is_some());
    s.set_yt_name(ss(yt.map(|a| a.0).unwrap_or_default()));
    s.set_yt_ended(false);
    let sc = scaccount::current();
    s.set_sc_signed_in(sc.is_some());
    s.set_sc_ended(sc.as_ref().is_some_and(|a| a.ended));
    s.set_sc_name(ss(sc.map(|a| a.name).unwrap_or_default()));
}

/// The browser a sign-in would take the session from, for the sentence beside its button
/// (asked of the desktop once, when a page with that button is opened).
pub(crate) fn know_browser(c: &Ctx) {
    #[cfg(not(target_os = "android"))]
    {
        static ASKED: std::sync::Once = std::sync::Once::new();
        ASKED.call_once(|| {
            c.spawn(async { tokio::task::spawn_blocking(crate::core::browsers::Browser::mine).await.ok().flatten() }, |c, b| {
                if let (Some(ui), Some(b)) = (c.ui(), b) {
                    ui.global::<State>().set_signin_browser(ss(b.name));
                }
            })
        });
    }
    #[cfg(target_os = "android")]
    let _ = c;
}

/// `msg` says that an account's sign-in has ended: Settings shows it, and one press of the
/// message signs in again. False: it says something else.
pub(crate) fn session_ended(c: &mut Ctx, msg: &str) -> bool {
    let service = match msg {
        youtube::SESSION_ENDED => Service::YouTube,
        scaccount::SESSION_ENDED => Service::SoundCloud,
        _ => return false,
    };
    let Some(ui) = c.ui() else { return true };
    let s = ui.global::<State>();
    match service {
        Service::YouTube => s.set_yt_ended(true),
        Service::SoundCloud => s.set_sc_ended(true),
    }
    c.toast_link(format!("Your {} sign-in has ended.", service.name()), "Sign in again", format!("{SIGN_IN}{}", id(service)));
    true
}

/// Toast link: sign in to the service named after it.
const SIGN_IN: &str = "liquify:sign-in-";

/// `link` was one of those.
pub(super) fn follow_sign_in(c: &mut Ctx, link: &str) -> bool {
    let of = link.strip_prefix(SIGN_IN).map(service);
    if let Some(s) = of {
        account_sign_in(c, s);
    }
    of.is_some()
}
