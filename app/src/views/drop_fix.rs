//! Works around a defect in GPUI (`gpui` 0.3.0, also present in `gpui-pre`
//! 0.3.14): after any key press, files dragged in from the file manager are
//! ignored.
//!
//! GPUI tracks the last input modality and treats nothing as hovered while
//! it is "keyboard" (`HitboxId::is_hovered`), so that keyboard navigation
//! hides hover effects. A key press sets that modality; a real pointer move
//! resets it. But `Window::dispatch_event` derives the modality from the raw
//! platform event, and a `FileDrop` event keeps the previous one, although
//! GPUI then turns it into pointer moves and a pointer release. So after a
//! Tab, an Esc or a shortcut, a drag shows no hover state and its drop is
//! discarded, because drop handlers only fire on a hovered element
//! (`elements/div.rs`, the `MouseUpEvent` listener of `on_drop`). The same
//! code runs on every OS.
//!
//! [`external_drag_fix`] watches the window's pointer moves. When one comes
//! from a drag while the modality is "keyboard", it replays the same position
//! as an ordinary pointer move, through the public `Window::dispatch_event`,
//! which switches the modality back to "mouse". Hover, `drag_over` styles and
//! `on_drop` then work as after any real pointer move. Nothing else changes:
//! keyboard focus and the focus ring stay where they are.
//!
//! A key pressed **during** a drag sets the modality to "keyboard" too, and
//! a release right after it, with no pointer move in between, would be lost
//! the same way (P5 re-review; seen on X11 with synthetic key events). So a
//! key event during a file drag also replays the drag's last position.

use std::cell::Cell;

use gpui_kit::*;

thread_local! {
    /// Where the current file drag was last seen (UI thread only).
    static LAST_DRAG: Cell<Option<Point<Pixels>>> = const { Cell::new(None) };
}

/// An invisible element; render it once anywhere in the window.
pub fn external_drag_fix() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, _, window, _| {
            window.on_mouse_event(|e: &MouseMoveEvent, phase, window, cx| {
                // A file drag arrives as pointer moves with the left button
                // down and an active drag (`FileDropEvent::Entered/Pending`).
                if phase != DispatchPhase::Capture
                    || e.pressed_button != Some(MouseButton::Left)
                    || !cx.has_active_drag()
                {
                    return;
                }
                LAST_DRAG.set(Some(e.position));
                if window.last_input_was_keyboard() {
                    replay_pointer(e.position, window, cx);
                }
            });
            window.on_mouse_event(|_: &MouseUpEvent, phase, _, _| {
                if phase == DispatchPhase::Bubble {
                    LAST_DRAG.set(None);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// The key half of the fix: a keystroke during a file drag (any window)
/// replays the drag's last position after the keystroke has been handled.
/// App-level, because GPUI gives key events only to elements on the focus
/// path. Install once; the subscription lives as long as the app.
pub fn install(cx: &mut App) -> Subscription {
    cx.intercept_keystrokes(|_, window, cx| {
        if cx.has_active_drag()
            && let Some(position) = LAST_DRAG.get()
        {
            replay_pointer(position, window, cx);
        }
    })
}

/// Replays `position` as a pointer move once the current dispatch has
/// finished, if the modality is still "keyboard" then.
fn replay_pointer(position: Point<Pixels>, window: &Window, cx: &mut App) {
    let handle = window.window_handle();
    cx.defer(move |cx| {
        handle
            .update(cx, |_, window, cx| {
                if window.last_input_was_keyboard() {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: Some(MouseButton::Left),
                            modifiers: Modifiers::default(),
                        }),
                        cx,
                    );
                }
            })
            .ok();
    });
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    use gpui_kit::prelude::FluentBuilder as _;
    use gpui_kit::{
        Context, ExternalPaths, FileDropEvent, FocusHandle, InteractiveElement as _, IntoElement,
        ParentElement as _, Render, Styled as _, TestAppContext, Window, div, point, px,
    };

    use super::external_drag_fix;

    /// A window that is one drop target, like the app's.
    struct Target {
        focus: FocusHandle,
        with_fix: bool,
        dropped: Rc<RefCell<Vec<PathBuf>>>,
    }

    impl Render for Target {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let dropped = Rc::clone(&self.dropped);
            div()
                .id("target")
                .track_focus(&self.focus)
                .size_full()
                .on_drop(move |paths: &ExternalPaths, _, _| {
                    dropped.borrow_mut().extend(paths.paths().iter().cloned());
                })
                .when(self.with_fix, |d| d.child(external_drag_fix()))
        }
    }

    /// A file drag with no pointer move before it, after a key press or
    /// not. Returns what was dropped.
    fn drag_in(cx: &mut TestAppContext, with_fix: bool, key_first: bool) -> Vec<PathBuf> {
        drag_with_keys(cx, with_fix, key_first, false)
    }

    /// As `drag_in`, optionally with a key press between the last drag
    /// position and the release (no pointer move after it).
    fn drag_with_keys(
        cx: &mut TestAppContext,
        with_fix: bool,
        key_first: bool,
        key_during: bool,
    ) -> Vec<PathBuf> {
        let dropped = Rc::new(RefCell::new(Vec::new()));
        let shared = Rc::clone(&dropped);
        let (_, cx) = cx.add_window_view(|window, cx| {
            if with_fix {
                super::install(cx).detach();
            }
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Target {
                focus,
                with_fix,
                dropped: shared,
            }
        });
        if key_first {
            cx.simulate_keystrokes("tab");
        }
        let position = point(px(40.), px(40.));
        let paths = ExternalPaths(vec![PathBuf::from("/music/tést 音楽.wav")].into());
        cx.simulate_event(FileDropEvent::Entered { position, paths });
        cx.simulate_event(FileDropEvent::Pending { position });
        if key_during {
            // A modifier alone, and an ordinary key.
            cx.simulate_keystrokes("shift");
            cx.simulate_keystrokes("a");
        }
        cx.simulate_event(FileDropEvent::Submit { position });
        dropped.take()
    }

    fn dropped() -> Vec<PathBuf> {
        vec![PathBuf::from("/music/tést 音楽.wav")]
    }

    #[gpui_kit::test]
    fn without_a_key_press_gpui_delivers_the_drop(cx: &mut TestAppContext) {
        // The control: the harness itself drops files.
        assert_eq!(drag_in(cx, false, false), dropped());
    }

    #[gpui_kit::test]
    fn gpui_ignores_a_drop_after_a_key_press(cx: &mut TestAppContext) {
        // The defect itself. If this starts failing, GPUI has fixed it and
        // `external_drag_fix` can go.
        assert!(drag_in(cx, false, true).is_empty());
    }

    #[gpui_kit::test]
    fn the_fix_delivers_a_drop_after_a_key_press(cx: &mut TestAppContext) {
        assert_eq!(drag_in(cx, true, true), dropped());
    }

    #[gpui_kit::test]
    fn gpui_ignores_a_drop_after_a_key_press_during_the_drag(cx: &mut TestAppContext) {
        // The residual gap of the P5 re-review, as GPUI has it.
        assert!(drag_with_keys(cx, false, false, true).is_empty());
    }

    #[gpui_kit::test]
    fn the_fix_delivers_a_drop_after_a_key_press_during_the_drag(cx: &mut TestAppContext) {
        assert_eq!(drag_with_keys(cx, true, false, true), dropped());
        // And with keys both before and during.
        assert_eq!(drag_with_keys(cx, true, true, true), dropped());
    }

    #[gpui_kit::test]
    fn the_fix_changes_nothing_without_a_key_press(cx: &mut TestAppContext) {
        assert_eq!(drag_in(cx, true, false), dropped());
    }
}
