//! Small pieces shared by the screens.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::LoudnormApp;

/// Follows the system light or dark appearance, with a focus ring that
/// stands out in both. gpui-kit's ring is a mid gray at half opacity, too
/// faint on the gray settings panels; the theme's blue is used instead,
/// lightened on dark backgrounds.
pub fn apply_theme(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
    Theme::update(cx, |theme| {
        let blue = theme.colors.blue;
        // gpui-kit draws the ring at half opacity, which halves it on a
        // near-black background: a pale blue still shows there.
        theme.colors.ring = if theme.is_dark() {
            Hsla {
                s: 0.9,
                l: 0.9,
                a: 1.0,
                ..blue
            }
        } else {
            blue
        };
    });
}

/// The title bar's Settings / Done button.
pub fn settings_toggle(on_settings: bool, cx: &mut Context<LoudnormApp>) -> Button {
    let button = Button::new("toggle-settings").small().ghost();
    if on_settings {
        button
            .label("Done")
            .tooltip("Back to files (Esc)")
            .on_click(cx.listener(|this, _, window, cx| this.close_settings(window, cx)))
    } else {
        button
            .icon(IconName::Settings)
            .label("Settings")
            .on_click(cx.listener(|this, _, window, cx| this.show_settings(window, cx)))
    }
}

/// The level-meter mark used as the drop target's picture.
pub fn meter_mark(scale: f32, cx: &App) -> impl IntoElement {
    let color = cx.theme().primary;
    h_flex().items_center().gap(px(3. * scale)).children(
        [0.4, 0.75, 1.0, 0.75, 0.4].into_iter().map(move |h| {
            div()
                .w(px(4. * scale))
                .h(px(30. * scale * h))
                .rounded_full()
                .bg(color)
        }),
    )
}

/// A quiet notice: an icon, a title, optional lines, and a close button.
pub fn notice(
    id: &'static str,
    icon: IconName,
    tint: Hsla,
    title: impl Into<SharedString>,
    lines: Vec<String>,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .flex_none()
        .items_start()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(tint.opacity(0.35))
        .bg(tint.opacity(0.08))
        .text_sm()
        .child(
            div()
                .pt(px(2.))
                .text_color(tint)
                .child(gpui_kit::component::Icon::new(icon).small()),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().font_weight(FontWeight::MEDIUM).child(title.into()))
                .children(
                    lines
                        .into_iter()
                        .map(|l| div().text_xs().text_color(theme.muted_foreground).child(l)),
                ),
        )
        .child(
            Button::new((id, 1usize))
                .xsmall()
                .ghost()
                .icon(IconName::Close)
                .tooltip("Dismiss")
                .on_click(on_close),
        )
}

/// Covers the window while the queue stops at exit.
pub fn closing_overlay(cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .id("closing")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.background.opacity(0.85))
        .occlude()
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Stopping files in progress…"),
        )
}

/// A labelled settings field: the label and a hint above the control.
pub fn field(
    label: &'static str,
    hint: Option<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .gap_1p5()
        .child(
            v_flex()
                .gap_0p5()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
                .when_some(hint, |d, hint| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(hint),
                    )
                }),
        )
        .child(control)
}

/// A settings section with a heading.
pub fn section(title: &'static str, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .gap_4()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.group_box)
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(title.to_uppercase()),
        )
}
