//! GPUI 0.3.0 drop-after-key-press workaround (D-42), reused from `app/src/views/drop_fix.rs`.

use std::cell::Cell;

use gpui_kit::*;

thread_local! {
    static LAST_DRAG: Cell<Option<Point<Pixels>>> = const { Cell::new(None) };
}

/// Render once anywhere in the window so drags work even after a key press.
pub fn external_drag_fix() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, _, window, _| {
            window.on_mouse_event(|e: &MouseMoveEvent, phase, window, cx| {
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

/// App-level key half of the workaround.
pub fn install(cx: &mut App) -> Subscription {
    cx.intercept_keystrokes(|_, window, cx| {
        if cx.has_active_drag()
            && let Some(position) = LAST_DRAG.get()
        {
            replay_pointer(position, window, cx);
        }
    })
}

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
