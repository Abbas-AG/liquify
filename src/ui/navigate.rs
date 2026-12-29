//! Going from page to page, back and forward.

use super::*;

impl Ctx {
    pub fn navigate(&mut self, page: Page, push: bool) {
        self.navigate_dir(page, push, 1);
    }

    pub fn navigate_dir(&mut self, page: Page, push: bool, dir: i32) {
        self.page_failed = false;
        if self.page != page && let Some(ui) = self.ui() {
            ui.global::<State>().set_menu_open(false);
            ui.global::<UiHearts>().set_card_open(false);
            ui.global::<UiHearts>().set_tip_shown(false);
        }
        if self.page == Page::Games && page != Page::Games {
            games::leave(self);
        }
        // Another page starts with its whole list, in its own order.
        if self.page != page && self.sort != Default::default() {
            self.set_sort(Default::default());
        }
        if self.page != page && !self.find.is_empty() {
            if let Some(ui) = self.ui() {
                ui.global::<State>().set_find(ss(""));
            }
            self.set_find("");
        }
        // A list (album, playlist, artist…) opening or closing slides in; tabs swap at once.
        let tab = |p: &Page| matches!(p, Page::Home | Page::Search | Page::Library | Page::Local | Page::Settings | Page::Wrapped | Page::Downloads | Page::Games);
        let slide = !(tab(&page) && tab(&self.page)) && !matches!((&page, &self.page), (Page::Liked(_), Page::Liked(_)));
        if push && self.page != page && phone::is_place(&page) && self.ui().is_some_and(|ui| ui.global::<State>().get_phone()) {
            // A phone's places aren't a trail: Back from any of them is Home, then out.
            self.back = if page == Page::Home { vec![] } else { vec![(Page::Home, Left::default())] };
            self.fwd.clear();
            self.page = page.clone();
        } else if push && self.page != page {
            let left = self.left();
            let prev = std::mem::replace(&mut self.page, page.clone());
            self.back.push((prev, left));
            if self.back.len() > 50 {
                self.back.remove(0);
            }
            self.fwd.clear();
        } else {
            self.page = page.clone();
        }
        self.nav_gen += 1;
        self.schedule_trim();
        let Some(ui) = self.ui() else { return };
        let s = ui.global::<State>();
        s.set_can_back(!self.back.is_empty());
        s.set_can_forward(!self.fwd.is_empty());
        s.set_error(ss(""));
        s.set_error_kind(ss(""));
        s.set_nav_dir(dir);
        s.set_np_expanded(false);
        // enter transition: jump to the "entering" pose, then animate in
        s.set_entering(slide);
        if page.slint_name() == "detail" {
            s.set_d_scroll(0.0);
            s.set_d_every(false);
            s.set_d_back_to(0.0);
        }
        s.set_page(ss(page.slint_name()));
        slint::Timer::single_shot(std::time::Duration::from_millis(16), || {
            on(|c| {
                if let Some(ui) = c.ui() {
                    ui.global::<State>().set_entering(false);
                }
            });
        });
        if page != Page::Search {
            ui.invoke_focus_root();
        }
        pages::load(self, page);
        show_starting(self);
    }

    pub fn go_back(&mut self) {
        if let Some((p, left)) = self.back.pop() {
            let here = self.left();
            let cur = std::mem::replace(&mut self.page, p.clone());
            self.fwd.push((cur, here));
            self.navigate_dir(p, false, -1);
            self.return_to(left);
        }
    }

    pub fn go_forward(&mut self) {
        if let Some((p, left)) = self.fwd.pop() {
            let here = self.left();
            let cur = std::mem::replace(&mut self.page, p.clone());
            self.back.push((cur, here));
            self.navigate(p, false);
            self.return_to(left);
        }
    }

    pub fn reload(&mut self) {
        let (p, left) = (self.page.clone(), self.left());
        self.navigate(p, false);
        self.return_to(left);
    }

    /// Where the open list stands, to find it like that again.
    pub(super) fn left(&self) -> Left {
        let Some(ui) = self.ui().filter(|_| self.page.slint_name() == "detail") else { return Left::default() };
        let s = ui.global::<State>();
        Left { scroll: -s.get_d_scroll(), every: s.get_d_every() }
    }

    pub(super) fn return_to(&self, left: Left) {
        let Some(ui) = self.ui() else { return };
        let s = ui.global::<State>();
        s.set_d_every(left.every);
        s.set_d_back_to(left.scroll);
    }
}
