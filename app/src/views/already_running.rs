//! Shown when another copy holds the instance lock. Bringing the other
//! window forward would need a message channel between the two copies
//! (and Wayland forbids raising another client's window), so the second
//! copy says where to look and exits.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, TitleBar, h_flex, v_flex};
use gpui_kit::*;

pub struct AlreadyRunning {
    focus: FocusHandle,
}

impl AlreadyRunning {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        gpui_kit::component::Theme::sync_system_appearance(Some(window), cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // A drawn frame: the startup watchdog must not fire for this window.
        window.on_next_frame(|_, _| {
            crate::platform::FIRST_FRAME_DONE.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        Self { focus }
    }
}

impl Render for AlreadyRunning {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(TitleBar::new())
            .child(
                v_flex()
                    .flex_1()
                    .p_5()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Loudnorm is already running"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Switch to its window to add more files."),
                    )
                    .child(
                        h_flex().pt_3().justify_end().child(
                            Button::new("ok")
                                .primary()
                                .label("OK")
                                .on_click(|_, window, _| window.remove_window()),
                        ),
                    ),
            )
    }
}
