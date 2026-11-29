//! The main screen (§4.1): the drop target, notices, the queue with its
//! summary and batch actions, or the app-level engine error.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{EngineState, LoudnormApp, widgets};
use crate::view_model::{self, ENGINE_ERROR};

/// Shown under the drop target; the same list the queue accepts (D-05).
const FORMATS: &str = "WAV · AIFF · FLAC · MP3 · M4A · AAC · Ogg · Opus · WMA";

impl LoudnormApp {
    pub(super) fn main_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let working = !self.vm.is_empty();
        let theme = cx.theme().clone();
        let broken = match &self.engine {
            EngineState::Broken { detail } => Some(detail.clone()),
            _ => None,
        };

        v_flex()
            .relative()
            .flex_1()
            .min_h_0()
            .px_4()
            .pt_3()
            .pb_3()
            .gap_3()
            .when_some(self.load_warning.clone(), |d, warning| {
                d.child(widgets::notice(
                    "load-warning",
                    IconName::TriangleAlert,
                    theme.warning,
                    warning,
                    Vec::new(),
                    cx.listener(|this, _, _, cx| {
                        this.load_warning = None;
                        cx.notify();
                    }),
                    cx,
                ))
            })
            .when(
                !self.settings.defaults_note_dismissed && broken.is_none(),
                |d| {
                    d.child(widgets::notice(
                        "defaults-note",
                        IconName::Info,
                        theme.info,
                        "Works on the first drop",
                        vec![view_model::DEFAULTS_NOTE.to_owned()],
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(cx, |s| s.defaults_note_dismissed = true);
                        }),
                        cx,
                    ))
                },
            )
            .map(|d| match broken {
                Some(detail) => d.child(self.engine_error(detail, working, cx)),
                None => d.child(self.drop_zone(working, window, cx)),
            })
            .when(working, |d| d.child(self.queue_section(window, cx)))
            // The drop notice floats over the bottom of the screen, so the
            // rows never move when it comes and goes.
            .when_some(self.drop_notice.clone(), |d, notice| {
                d.child(
                    div()
                        .id("drop-notice-layer")
                        .absolute()
                        .left_4()
                        .right_4()
                        .bottom_3()
                        .occlude()
                        .rounded(theme.radius)
                        .bg(theme.popover)
                        .shadow_lg()
                        .child(widgets::notice(
                            "drop-notice",
                            IconName::Info,
                            theme.muted_foreground,
                            notice.title,
                            notice.lines,
                            cx.listener(|this, _, _, cx| {
                                this.drop_notice = None;
                                cx.notify();
                            }),
                            cx,
                        )),
                )
            })
    }

    /// The drop target: the whole window accepts drops, this is where the
    /// eye goes. Click (or Enter / Space when focused) opens the picker.
    fn drop_zone(
        &self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let focused = self.drop_focus.is_focused(window);
        let zone = div()
            .id("drop-zone")
            .track_focus(&self.drop_focus)
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius_lg)
            .border_2()
            .border_dashed()
            .border_color(if focused { theme.ring } else { theme.border })
            .when(focused, |d| d.bg(theme.muted.opacity(0.5)))
            .cursor_pointer()
            .hover(|s| s.bg(theme.muted.opacity(0.5)))
            .drag_over::<ExternalPaths>(|style, _, _, cx| {
                style
                    .bg(cx.theme().drop_target)
                    .border_color(cx.theme().primary)
            })
            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.browse(window, cx);
                }
            }));
        if compact {
            zone.flex_none()
                .h(px(72.))
                .gap_3()
                .child(widgets::meter_mark(0.6, cx))
                .child(
                    div()
                        .text_sm()
                        .child("Drop more files here, or click to choose"),
                )
        } else {
            zone.flex_1().min_h(px(180.)).child(
                v_flex()
                    .items_center()
                    .gap_2()
                    .child(div().mb_2().child(widgets::meter_mark(1.0, cx)))
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Drop audio files here"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("or click to choose files"),
                    )
                    .child(
                        div()
                            .mt_3()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(FORMATS),
                    ),
            )
        }
    }

    /// The app-level engine error (§4.4), in place of the drop target.
    fn engine_error(&self, detail: String, compact: bool, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let open = self.engine_details_open;
        v_flex()
            .when(!compact, |d| d.flex_1().justify_center())
            .items_center()
            .gap_3()
            .p_6()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.danger.opacity(0.4))
            .bg(theme.danger.opacity(0.06))
            .child(
                div()
                    .text_color(theme.danger)
                    .child(gpui_kit::component::Icon::new(IconName::TriangleAlert).large()),
            )
            .child(
                div()
                    .max_w(px(420.))
                    .text_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(ENGINE_ERROR),
            )
            .when(compact, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("No new files will start. Finished copies are kept."),
                )
            })
            .child(
                Button::new("engine-details")
                    .small()
                    .ghost()
                    .label(if open { "Hide details" } else { "Show details" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.engine_details_open = !this.engine_details_open;
                        cx.notify();
                    })),
            )
            .when(open, |d| {
                d.child(super::rows::detail_box(
                    "engine",
                    detail,
                    self.mono_font.clone(),
                    cx,
                ))
            })
    }

    /// The summary line, the batch actions and the rows.
    fn queue_section(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let vm = &self.vm;
        let busy = vm.can_cancel_all() && !self.closing;
        let output_folder = vm.last_output_folder().map(ToOwned::to_owned);
        let engine_broken = matches!(self.engine, EngineState::Broken { .. });
        let rows: Vec<AnyElement> = vm
            .rows()
            .iter()
            .map(|row| {
                self.render_row(row, engine_broken, window, cx)
                    .into_any_element()
            })
            .collect();

        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(vm.summary_text()),
                    )
                    .when(vm.has_held() && !engine_broken, |d| {
                        d.child(
                            Button::new("start")
                                .small()
                                .primary()
                                .icon(IconName::Play)
                                .label("Start")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(q) = &this.queue {
                                        log::info!("start pressed");
                                        q.start();
                                        this.vm.release_held();
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("cancel-all")
                            .small()
                            .outline()
                            .label("Cancel all")
                            .disabled(!busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(q) = &this.queue {
                                    log::info!("cancel all");
                                    q.cancel_all();
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("clear-completed")
                            .small()
                            .outline()
                            .label("Clear completed")
                            .disabled(!vm.can_clear_completed())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(q) = &this.queue {
                                    log::info!("clear completed");
                                    q.clear_completed();
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("open-folder")
                            .small()
                            .outline()
                            .icon(IconName::FolderOpen)
                            .label("Open output folder")
                            .disabled(output_folder.is_none())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                if let Some(dir) = &output_folder {
                                    log::info!("open folder {:?}", dir.display().to_string());
                                    cx.open_with_system(dir);
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .id("queue-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.colors.list)
                    .children(rows),
            )
    }
}
