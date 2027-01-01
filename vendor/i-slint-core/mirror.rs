// LIQUIFY-PATCH: right-to-left interfaces.
//
// Slint lays everything out from the left. Once `set` was called, each item sits mirrored
// inside its parent instead: `ItemRc::geometry` is the one place the renderer, the pointer and
// the window positions ask. Bindings in .slint files never notice: `x`, `mouse-x`,
// `content-x` and `absolute-position` all count from the right edge then.
//
// What keeps its direction whatever the language (a player's buttons, a time line, a picture
// drawn from rectangles) goes inside a `SwipeGestureHandler { enabled: false; handle-swipe-up:
// true; }`, which does nothing and which the app uses for nothing else (`Ltr` in ui/theme.slint).

use crate::input::MouseEvent;
use crate::item_tree::{ItemRc, ParentItemTraversalMode};
use crate::items::{SwipeGestureHandler, TextHorizontalAlignment};
use crate::lengths::{LogicalPoint, LogicalRect};
use alloc::borrow::Cow;
use core::cell::Cell;
use core::sync::atomic::{AtomicBool, Ordering};

static ON: AtomicBool = AtomicBool::new(false);

/// Right to left from now on (to be called before there is a window).
pub fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

#[inline]
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

std::thread_local! {
    /// While items are drawn: whether the one being drawn keeps its direction. (Drawing goes
    /// down the tree, so it's known there without looking at all its parents each time.)
    static DRAWING: Cell<Option<bool>> = const { Cell::new(None) };
}

fn is_island(item: &ItemRc) -> bool {
    item.downcast::<SwipeGestureHandler>().is_some_and(|h| !h.as_pin_ref().enabled() && h.as_pin_ref().handle_swipe_up())
}

/// Whether `item` lies inside something that keeps its direction.
fn kept(item: &ItemRc) -> bool {
    if let Some(known) = DRAWING.get() {
        return known;
    }
    let mut at = item.parent_item(ParentItemTraversalMode::StopAtPopups);
    while let Some(p) = at {
        if is_island(&p) {
            return true;
        }
        at = p.parent_item(ParentItemTraversalMode::StopAtPopups);
    }
    false
}

/// Whether `item`'s own left is its right.
pub fn flips(item: &ItemRc) -> bool {
    on() && !kept(item)
}

/// Draws `children` of `item` (None: the tree's root).
pub(crate) fn drawing<R>(item: &ItemRc, children: impl FnOnce() -> R) -> R {
    if !on() {
        return children();
    }
    let before = DRAWING.get();
    let inside = before.unwrap_or_else(|| kept(item)) || is_island(item);
    DRAWING.set(Some(inside));
    let r = children();
    DRAWING.set(before);
    r
}

/// Asks about some other item than the one being drawn.
fn aside<R>(f: impl FnOnce() -> R) -> R {
    let before = DRAWING.replace(None);
    let r = f();
    DRAWING.set(before);
    r
}

/// Where `item` is in its parent, given where its bindings say it is.
pub(crate) fn placed(item: &ItemRc, mut g: LogicalRect) -> LogicalRect {
    if flips(item)
        && let Some(parent) = item.parent_item(ParentItemTraversalMode::StopAtPopups)
    {
        g.origin.x = parent.unmirrored().width() - g.origin.x - g.width();
    }
    g
}

/// `absolute-position`, as an `x` at the top of the window puts something there.
pub fn absolute_position(item: &ItemRc) -> LogicalPoint {
    aside(|| {
        let g = item.geometry();
        let mut p = item.map_to_window(g.origin);
        if on() {
            let mut top = item.clone();
            while let Some(parent) = top.parent_item(ParentItemTraversalMode::StopAtPopups) {
                top = parent;
            }
            p.x = top.unmirrored().width() - p.x - g.width();
        }
        p
    })
}

/// A pointer event as `item`'s bindings count: from its right edge.
pub(crate) fn event<'a>(event: &'a MouseEvent, item: &ItemRc) -> Cow<'a, MouseEvent> {
    if !flips(item) {
        return Cow::Borrowed(event);
    }
    let width = item.unmirrored().width();
    let mut e = event.clone();
    match &mut e {
        MouseEvent::Pressed { position, .. } | MouseEvent::Released { position, .. } => {
            position.x = width - position.x
        }
        MouseEvent::Moved { position, history, .. } => {
            position.x = width - position.x;
            history.history.iter_mut().for_each(|(p, _)| p.x = width - p.x);
        }
        MouseEvent::Wheel { position, delta_x, .. } => {
            position.x = width - position.x;
            *delta_x = -*delta_x;
        }
        _ => {}
    }
    Cow::Owned(e)
}

/// (Nothing said is Slint's `Start`, which it takes for the left in every language.)
pub fn alignment(item: Option<&ItemRc>, a: TextHorizontalAlignment) -> TextHorizontalAlignment {
    use TextHorizontalAlignment::{Center, End, Left, Right, Start};
    match a {
        Center => a,
        _ if !item.is_some_and(flips) => a,
        Start | Left => Right,
        End | Right => Left,
    }
}
