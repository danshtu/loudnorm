//! One queue row per file, in every state of §4.3.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{LoudnormApp, Screen};
use crate::view_model::{Row, RowAction, RowState, Tone};

impl LoudnormApp {
    pub(super) fn render_row(
        &self,
        row: &Row,
        engine_broken: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let id = row.id.0 as usize;
        let now = std::time::Instant::now();
        let tone = row.tone();
        let tone_color = match tone {
            Tone::Dimmed | Tone::Neutral => theme.muted_foreground,
            Tone::Active => theme.foreground,
            Tone::Success => theme.success,
            Tone::Danger => theme.danger,
        };

        let icon: AnyElement = match &row.state {
            RowState::Measuring | RowState::Verifying | RowState::Normalizing { .. }
                if !self.reduced_motion =>
            {
                Spinner::new()
                    .small()
                    .color(theme.primary)
                    .into_any_element()
            }
            state => {
                let name = match state {
                    RowState::Done(_) => IconName::CircleCheck,
                    RowState::Failed { .. } => IconName::CircleAlert,
                    RowState::Cancelled => IconName::Ban,
                    RowState::Skipped { .. } => IconName::Minus,
                    RowState::Waiting => IconName::Dash,
                    // Reduced motion: a still mark; the text moves instead.
                    _ => IconName::Play,
                };
                Icon::new(name)
                    .small()
                    .text_color(tone_color)
                    .into_any_element()
            }
        };

        let status_text = row.status(now, self.reduced_motion);
        let status: AnyElement = match row.progress() {
            Some(percent) => h_flex()
                .gap_2()
                .child(
                    div()
                        .w(px(96.))
                        .child(Progress::new(("progress", id)).small().value(percent)),
                )
                .child(div().text_sm().child(status_text))
                .into_any_element(),
            None => {
                let text = div()
                    .id(("status", id))
                    .text_sm()
                    .text_color(tone_color)
                    .when(tone == Tone::Success, |d| d.text_color(theme.foreground))
                    .child(status_text);
                match row.status_tooltip() {
                    Some(tip) => text
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                        .into_any_element(),
                    None => text.into_any_element(),
                }
            }
        };
        let hint = row.hint().map(|(hint, tip)| {
            div()
                .id(("hint", id))
                .text_xs()
                .text_color(theme.warning)
                .child(hint)
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        });

        // Cancel × has a slot of its own at the end of the row, empty once
        // the file is finished, so the Retry that replaces it never lands
        // under the pointer (a double click would cancel, then retry).
        let (cancel, actions): (Vec<_>, Vec<_>) = row
            .actions(engine_broken)
            .into_iter()
            .partition(|(action, _)| *action == RowAction::Cancel);
        let actions = actions
            .into_iter()
            .map(|(action, enabled)| self.action_button(row, action, enabled, cx))
            .collect::<Vec<_>>();
        let cancel = cancel
            .into_iter()
            .map(|(action, enabled)| self.action_button(row, action, enabled, cx))
            .collect::<Vec<_>>();

        let detail = row
            .detail()
            .filter(|_| row.details_open)
            .map(|d| detail_box(("detail", id), d.to_owned(), self.mono_font.clone(), cx));

        v_flex()
            .id(("row", id))
            .border_b_1()
            .border_color(theme.border)
            .when(row.highlighted, |d| d.bg(theme.drop_target))
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_3()
                    .when(tone == Tone::Dimmed, |d| d.opacity(0.6))
                    .child(h_flex().flex_none().w(px(16.)).justify_center().child(icon))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(row.file_name()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(row.subtitle()),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_none()
                            .items_end()
                            .gap_0p5()
                            .child(status)
                            .children(hint),
                    )
                    .child(h_flex().flex_none().gap_1().children(actions))
                    .child(
                        h_flex()
                            .flex_none()
                            .w(px(24.))
                            .justify_end()
                            .children(cancel),
                    ),
            )
            .children(detail)
    }

    fn action_button(
        &self,
        row: &Row,
        action: RowAction,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let id = row.id;
        let key = (id.0 as usize) * 8;
        match action {
            RowAction::Cancel => Button::new(("cancel", key))
                .xsmall()
                .ghost()
                .icon(IconName::Close)
                .tooltip("Cancel this file")
                .on_click(cx.listener(move |this, _, _, _| {
                    if let Some(q) = &this.queue {
                        log::info!("cancel row {id}");
                        q.cancel(id);
                    }
                })),
            RowAction::Reveal => {
                let output = match &row.state {
                    RowState::Done(d) => Some(d.output.clone()),
                    _ => None,
                };
                Button::new(("reveal", key + 1))
                    .xsmall()
                    .outline()
                    .label(if cfg!(target_os = "macos") {
                        "Show in Finder"
                    } else {
                        "Reveal"
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(path) = &output {
                            log::info!("reveal {:?}", path.display().to_string());
                            cx.reveal_path(path);
                        }
                    }))
            }
            RowAction::Details => Button::new(("details", key + 2))
                .xsmall()
                .ghost()
                .label(if row.details_open {
                    "Hide details"
                } else {
                    "Details"
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.vm.toggle_details(id);
                    cx.notify();
                })),
            RowAction::Retry => Button::new(("retry", key + 3))
                .xsmall()
                .outline()
                .icon(IconName::RotateCw)
                .label("Retry")
                .disabled(!enabled)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(q) = &this.queue {
                        let queued = q.retry(id);
                        log::info!("retry row {id}: queued={queued}");
                    }
                    cx.notify();
                })),
            RowAction::OpenSettings => Button::new(("open-settings", key + 4))
                .xsmall()
                .outline()
                .label("Open settings")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.screen = Screen::Settings;
                    window.focus(&this.focus, cx);
                    cx.notify();
                })),
        }
    }
}

/// The raw technical detail, in the theme's named monospace font (the
/// spike found no generic "monospace" alias on macOS), with a Copy button.
pub(super) fn detail_box(
    id: impl Into<ElementId>,
    detail: String,
    font: SharedString,
    cx: &mut Context<LoudnormApp>,
) -> Stateful<Div> {
    let theme = cx.theme();
    let copy = detail.clone();
    let id = id.into();
    div()
        .id(id)
        .relative()
        .mx_3()
        .mb_2()
        .p_2()
        .pr(px(64.))
        .rounded(theme.radius)
        .bg(theme.muted)
        .max_h(px(180.))
        .overflow_y_scroll()
        .text_xs()
        .font_family(font)
        .text_color(theme.foreground)
        .child(detail)
        .child(
            div().absolute().top_1().right_1().child(
                // Ids are scoped by the box's own id.
                Button::new("copy")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Copy)
                    .label("Copy")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    }),
            ),
        )
}
