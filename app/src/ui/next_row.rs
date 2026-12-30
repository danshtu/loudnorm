//! Next row (`04` §1, §4): 68 px strip under Now Playing showing the lined-up
//! next track, its 40 px waveform (plain-click scrub during preview), optional
//! Preview button (only when a second output is configured), Continue (L), and
//! the bright Launch next button (Return).

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use loudnorm_core::engine::{LoudnormParams, Measurement, plan_gain};
use loudnorm_live::session::TrackStatus;
use loudnorm_live::types::Intent;

use crate::theme::{
    self, bg_scope, border_subtle, button_bg, button_hover, button_main_bg, button_main_text,
    continue_on_bg, continue_on_border, format_signed_db, format_time, keycap_bg, neon_cyan,
    preview_accent, text_dim, text_primary, warn,
};
use crate::ui::LiveApp;
use crate::ui::layout::LayoutMetrics;
use crate::waveform_img::WaveformStyle;

impl LiveApp {
    pub(crate) fn render_next_row(
        &mut self,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let snap = self.backend.snapshot();
        let has_preview_out = self.backend.session.has_preview_output;
        let preview_state = self.backend.session.preview.clone();
        let open_set_id = self.backend.session.open_set.clone();

        let preview_dev_name = self
            .backend
            .settings
            .preview_output
            .as_ref()
            .and_then(|id| self.backend.devices.iter().find(|d| &d.id == id))
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "Headphones".into());

        let mut next_name = "Nothing lined up".to_owned();
        let mut status_line = "Click a pad to line it up".to_owned();
        let mut status_color = text_dim();
        let mut can_launch = false;
        let mut can_continue = false;
        let mut continue_is_on = false;
        let mut next_track_id = None;
        let mut next_dur_secs = 0.0f64;
        let mut is_previewing_this = false;
        let mut wf_img: Option<Arc<RenderImage>> = None;

        if let Some(set) = self.backend.session.sets.get(&open_set_id)
            && let Some(ref nid) = set.next
            && let Some(idx) = set.index_of(nid)
        {
            let st = &set.tracks[idx];
            next_track_id = Some(nid.clone());
            next_name = st.track.name.clone();
            next_dur_secs = (st.track.duration_ms.unwrap_or(0) as f64) / 1000.0;
            can_launch = st.is_ready();
            can_continue = idx + 1 < set.tracks.len() && !set.read_only;
            continue_is_on = st.track.continues;

            is_previewing_this = preview_state
                .as_ref()
                .is_some_and(|p| p.set_id == open_set_id && &p.track_id == nid);

            let mut gain_db = 0.0f64;
            let mut capped_shortfall: Option<f64> = None;
            if let Some(loud) = st.track.loudness {
                let plan = plan_gain(
                    &Measurement {
                        input_i: loud.integrated,
                        input_tp: loud.true_peak,
                        ..Measurement::default()
                    },
                    &LoudnormParams {
                        i: self.backend.settings.house_level_lufs,
                        tp: self.backend.settings.peak_ceiling_db,
                        lra: 11.0,
                    },
                );
                gain_db = plan.gain_db;
                if plan.limited_by_peak {
                    capped_shortfall =
                        Some((self.backend.settings.house_level_lufs - plan.expected_i).abs());
                }
            }

            if is_previewing_this {
                status_line = format!(
                    "Previewing {} · {preview_dev_name}",
                    format_time(snap.preview_position.as_secs_f64())
                );
                status_color = preview_accent();
            } else if let Some(ref other_prev) = preview_state {
                let other_name = self
                    .backend
                    .session
                    .sets
                    .get(&other_prev.set_id)
                    .and_then(|s| s.get(&other_prev.track_id))
                    .map(|t| t.track.name.clone())
                    .unwrap_or_else(|| "Track".into());
                status_line = format!(
                    "Previewing {other_name} {}",
                    format_time(snap.preview_position.as_secs_f64())
                );
                status_color = preview_accent();
            } else if !st.is_ready() {
                status_line = "Not ready to play".into();
                status_color = text_dim();
            } else {
                let len_s = format_time(next_dur_secs);
                if let Some(low) = capped_shortfall {
                    status_line = format!("{len_s} · plays {low:.1} dB low, to avoid clipping");
                    status_color = warn();
                } else {
                    let mut parts = vec![len_s, format!("leveled {}", format_signed_db(gain_db))];
                    if st.track.continues
                        && let Some(after) = set.tracks.get(idx + 1)
                    {
                        if after.is_ready() {
                            parts.push(format!("then {}", after.track.name));
                        } else {
                            let reason = match after.status {
                                TrackStatus::Missing => "is missing",
                                TrackStatus::Failed(_) => "can’t play",
                                _ => "isn’t ready",
                            };
                            parts.push(format!("stops after: {} {reason}", after.track.name));
                            status_color = warn();
                        }
                    }
                    status_line = parts.join(" · ");
                }
            }

            if let Some(wf) = self.backend.waveforms.get(nid) {
                let (img_w, img_h) = layout.next_wf_img_size();
                wf_img = Some(self.wf_cache.get_or_render(
                    nid,
                    wf,
                    WaveformStyle::Compact,
                    img_w,
                    img_h,
                    gain_db,
                    self.backend.settings.house_level_lufs,
                ));
            }
        }

        let preview_progress = if is_previewing_this && next_dur_secs > 0.01 {
            (snap.preview_position.as_secs_f64() / next_dur_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let next_wf_bounds = self.next_wf_bounds.clone();
        let next_waveform = div()
            .id("next-waveform")
            .relative()
            .flex_1()
            .h(px(layout.next_wf_h))
            .rounded(px(6.))
            .bg(bg_scope())
            .border_1()
            .border_color(border_subtle())
            .overflow_hidden()
            .when(is_previewing_this, |d| d.cursor_pointer())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.focus_root(window, cx);
                    // Plain click scrubs Next waveform ONLY during preview (`02` §4.3, `04` §4).
                    if is_previewing_this
                        && next_dur_secs > 0.0
                        && let Some(bounds) = *this.next_wf_bounds.borrow()
                    {
                        let w = f32::from(bounds.size.width).max(1.0);
                        let rel_x = (f32::from(e.position.x - bounds.origin.x) / w).clamp(0.0, 1.0);
                        let target = Duration::from_secs_f64(next_dur_secs * f64::from(rel_x));
                        this.backend.dispatch(Intent::PreviewJump(target));
                        cx.notify();
                    }
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| {
                        *next_wf_bounds.borrow_mut() = Some(bounds);
                    },
                    move |bounds, (), window, _| {
                        if let Some(ref img) = wf_img {
                            let _ = window.paint_image(
                                bounds,
                                bounds,
                                Corners::default(),
                                Arc::clone(img),
                                0,
                                false,
                            );
                        }
                        if is_previewing_this {
                            let x = bounds.origin.x + bounds.size.width * preview_progress;
                            let head = Bounds::new(
                                point(x, bounds.origin.y),
                                size(px(2.), bounds.size.height),
                            );
                            window.paint_quad(fill(head, preview_accent()));
                        }
                    },
                )
                .size_full(),
            );

        let continue_tid = next_track_id.clone();
        let show_sc = layout.show_next_shortcuts;

        div()
            .h(px(layout.next_row_h))
            .px(px(layout.side_pad))
            .border_t_1()
            .border_color(rgba(0xFFFFFF0D))
            .flex()
            .items_center()
            .gap(px(16.))
            // Left: Next name & status (responsive 220..324 px)
            .child(
                div()
                    .w(px(layout.next_info_w))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(theme::hex_alpha(0x00E5FF, 0.16))
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(neon_cyan())
                                    .child("NEXT"),
                            )
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(text_primary())
                                    .truncate()
                                    .child(next_name),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(status_color)
                            .truncate()
                            .child(status_line),
                    ),
            )
            // Center: 40 px waveform
            .child(next_waveform)
            // Right: [Preview], Continue, Launch next
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(has_preview_out, |d| {
                        let preview_active = preview_state.is_some();
                        d.child(
                            div()
                                .id("btn-preview")
                                .px(px(12.))
                                .h(px(34.))
                                .rounded(px(8.))
                                .bg(if preview_active {
                                    theme::hex_alpha(0x7CC4FF, 0.22)
                                } else {
                                    button_bg()
                                })
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(can_launch || preview_active, |b| {
                                    b.cursor_pointer().hover(|s| s.bg(button_hover())).on_click(
                                        cx.listener(|this, _, window, cx| {
                                            this.backend.dispatch(Intent::TogglePreview);
                                            this.focus_root(window, cx);
                                            cx.notify();
                                        }),
                                    )
                                })
                                .when(!can_launch && !preview_active, |b| b.opacity(0.4))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if preview_active {
                                            preview_accent()
                                        } else {
                                            text_primary()
                                        })
                                        .child(if preview_active {
                                            "Stop preview"
                                        } else {
                                            "Preview"
                                        }),
                                )
                                .when(show_sc, |b| {
                                    b.child(
                                        div().text_size(px(11.)).text_color(text_dim()).child("P"),
                                    )
                                }),
                        )
                    })
                    .child(
                        div()
                            .id("btn-continue")
                            .px(px(12.))
                            .h(px(34.))
                            .rounded(px(8.))
                            .bg(if continue_is_on {
                                continue_on_bg()
                            } else {
                                button_bg()
                            })
                            .border_1()
                            .border_color(if continue_is_on {
                                continue_on_border()
                            } else {
                                border_subtle()
                            })
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(can_continue, |b| {
                                b.cursor_pointer().hover(|s| s.bg(button_hover())).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        if let Some(ref tid) = continue_tid {
                                            this.backend
                                                .dispatch(Intent::ToggleContinue(tid.clone()));
                                        }
                                        this.focus_root(window, cx);
                                        cx.notify();
                                    }),
                                )
                            })
                            .when(!can_continue, |b| b.opacity(0.38))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(text_primary())
                                    .child("Continue"),
                            )
                            .when(show_sc, |b| {
                                b.child(
                                    div()
                                        .px(px(5.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(keycap_bg())
                                        .text_size(px(10.))
                                        .text_color(text_dim())
                                        .child("L"),
                                )
                            }),
                    )
                    // The ONE bright neon primary CTA: Launch next
                    .child(
                        div()
                            .id("btn-launch-next")
                            .px(px(16.))
                            .h(px(34.))
                            .rounded(px(8.))
                            .bg(button_main_bg())
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(can_launch, |b| {
                                b.cursor_pointer()
                                    .hover(|s| s.opacity(0.90))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.backend.dispatch(Intent::LaunchNext);
                                        this.focus_root(window, cx);
                                        cx.notify();
                                    }))
                            })
                            .when(!can_launch, |b| b.opacity(0.35))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(button_main_text())
                                    .child("Launch next"),
                            )
                            .when(show_sc, |b| {
                                b.child(
                                    div()
                                        .px(px(5.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(rgba(0x00000024))
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(button_main_text())
                                        .child("↵"),
                                )
                            }),
                    ),
            )
    }
}
