//! "Set up your phone": the code that hands the phone this PC's sign-in.

use super::*;

pub(super) fn wire_pairing(s: &State) {
    s.on_pair_phone(|| on(pair_phone));
    #[cfg(target_os = "android")]
    s.on_scan_code(|| {
        if let Err(e) = crate::android_web::scan_code() {
            on(move |c| c.error(e));
        }
    });
    s.on_pair_close(|| on(pair_close));
}

thread_local! {
    /// "Set up your phone": the countdown that hides the code again (UI thread).
    static PAIR_TICK: slint::Timer = slint::Timer::default();
}

/// The QR code for `text`: dark modules on white, a two-module quiet zone, 8 px a module.
/// Error correction L: the code is read off a clean screen, and it carries a session.
pub(crate) fn qr_image(text: &str) -> Option<slint::Image> {
    let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::L).ok()?;
    let (w, quiet, scale) = (code.width(), 2usize, 8usize);
    let colors = code.to_colors();
    let n = (w + quiet * 2) * scale;
    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(n as u32, n as u32);
    let px = buf.make_mut_slice();
    for y in 0..n {
        for x in 0..n {
            let (mx, my) = (x / scale, y / scale);
            let dark = mx >= quiet && my >= quiet && mx < quiet + w && my < quiet + w && colors[(my - quiet) * w + (mx - quiet)] == qrcode::Color::Dark;
            px[y * n + x] = if dark { slint::Rgba8Pixel { r: 0x0b, g: 0x17, b: 0x30, a: 255 } } else { slint::Rgba8Pixel { r: 255, g: 255, b: 255, a: 255 } };
        }
    }
    Some(slint::Image::from_rgba8(buf))
}

pub(super) fn pair_set(c: &Ctx, stage: &str, error: &str) {
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_pair_stage(ss(stage));
        s.set_pair_error(ss(error));
    }
}

/// Settings → Account → Set up your phone: this computer's sign-ins in a QR code the
/// phone's camera opens (see core/pairing.rs). Shown for a short while only: the code is
/// the sign-in.
pub(super) fn pair_phone(c: &mut Ctx) {
    pair_close(c);
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_pair_open(true);
        s.set_pair_seconds(crate::core::pairing::SHOWN_FOR.as_secs() as i32);
    }
    pair_set(c, "making", "");
    let (engine, yt, spotify) = (c.svc.player.engine.clone(), c.svc.player.youtube.clone(), c.svc.spotify.has_refresh_token());
    c.spawn(
        async move {
            // One that can't be handed over doesn't keep the others back.
            let spotify = if spotify { engine.export_session().await } else { Ok(Default::default()) };
            let soundcloud = crate::core::scaccount::for_phone(yt.http()).await;
            let missed = spotify.as_ref().err().or(soundcloud.as_ref().err()).map(|e| format!("{e:#}"));
            let accounts = crate::core::pairing::Accounts { spotify: spotify.unwrap_or_default(), youtube: yt.session(), soundcloud: soundcloud.unwrap_or_default() };
            match (crate::core::pairing::code_text(&accounts), missed) {
                (Err(_), Some(why)) => anyhow::bail!(why),
                (text, why) => {
                    if let Some(why) = why {
                        log::warn!("set up your phone: not every account is in the code: {why}");
                    }
                    text
                }
            }
        },
        |c, r: anyhow::Result<String>| {
            let still_open = c.ui().is_some_and(|ui| ui.global::<State>().get_pair_open());
            let text = match r {
                Ok(t) if still_open => t,
                Ok(_) => return,
                Err(e) => {
                    log::warn!("set up your phone: {e:#}");
                    pair_set(c, "error", &format!("{e:#}"));
                    return;
                }
            };
            let Some(img) = qr_image(&text) else {
                pair_set(c, "error", "Couldn't make the code.");
                return;
            };
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_pair_qr(img);
            }
            pair_set(c, "ready", "");
            log::info!("set up your phone: code shown");
            // Tests only: the code's text (it carries the sign-in), for a scripted phone.
            if let Some(out) = std::env::var_os("LIQUIFY_TEST_PAIR_OUT") {
                let _ = std::fs::write(out, &text);
            }
            PAIR_TICK.with(|t| {
                t.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(1), || {
                    on(|c| {
                        let Some(ui) = c.ui() else { return };
                        let s = ui.global::<State>();
                        let left = s.get_pair_seconds() - 1;
                        s.set_pair_seconds(left.max(0));
                        if left <= 0 {
                            PAIR_TICK.with(|t| t.stop());
                            s.set_pair_qr(slint::Image::default());
                            pair_set(c, "error", "The code is hidden again. Show a new one when your phone is ready.");
                        }
                    })
                });
            });
        },
    );
}

pub(super) fn pair_close(c: &mut Ctx) {
    PAIR_TICK.with(|t| t.stop());
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_pair_open(false);
        // The code is the sign-in: it doesn't stay around.
        s.set_pair_qr(slint::Image::default());
    }
}

/// The phone side: Liquify was opened by the computer's code (`liquify://pair?s=…`), and
/// signs in to the accounts it carries. Spotify's goes to its player here, and Liquify signs
/// in with it the quiet way (no window, no password).
#[cfg(target_os = "android")]
pub(crate) fn pair_from_link(c: &mut Ctx, link: String) {
    let carried = match crate::core::pairing::decode_link(&link) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("sign in with your computer: {e:#}");
            c.error(e);
            return;
        }
    };
    accounts_from_code(c, carried.youtube, carried.soundcloud);
    if carried.spotify.is_null() {
        return;
    }
    c.toast("Signing in with your computer. If Spotify asks, tap Continue.", false);
    c.spawn(
        async move { tokio::task::spawn_blocking(move || crate::android_web::import_session(&carried.spotify)).await? },
        |c, r: anyhow::Result<()>| match r {
            Ok(()) => {
                // Spotify's player is signed in now. Liquify's own authorisation follows on
                // Spotify's page, which comes up only if Spotify wants a tap there (seen: it
                // can ask the person to confirm even with the session in place).
                log::info!("signed in with the computer's session; finishing the sign-in");
                sign_in(c, SignInVia::Window);
            }
            Err(e) => {
                log::warn!("sign in with your computer: {e:#}");
                c.error(e);
            }
        },
    );
}
