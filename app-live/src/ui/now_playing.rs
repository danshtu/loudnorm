//! Now Playing section (`04` §1, §4): header (name, status, Pause/Fade out/Stop,
//! elapsed & remaining time), 132 px loudness-coloured waveform with ⌥/Ctrl-click
//! jump & played overlay, and 26 px post-limiter output meter.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use loudnorm_live::session::TrackStatus;
use loudnorm_live::types::{Intent, JumpTo};

use crate::theme::{
    self, bg_scope, border_subtle, format_remaining, format_signed_db, format_time, keycap_bg,
    neon_cyan, played_overlay, tabular_nums, text_dim, text_primary, warn,
};
use crate::ui::LiveApp;
use crate::ui::layout::LayoutMetrics;
use crate::waveform_img::WaveformStyle;

impl LiveApp {
    pub(crate) fn render_now_playing(
        &mut self,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let snap = self.backend.snapshot();
        let playing = self.backend.session.playing.clone();
        let open_set_id = self.backend.session.open_set.clone();

        // Resolve playing track info (works even when another set is open!).
        let mut title = "Nothing playing".to_owned();
        let mut status_text;
        let mut status_warn = false;
        let mut duration_secs = 0.0f64;
        let mut gain_db = 0.0f64;
        let mut wf_img: Option<Arc<RenderImage>> = None;

        if let Some(ref p) = playing {
            if let Some(set) = self.backend.session.sets.get(&p.set_id)
                && let Some(idx) = set.index_of(&p.track_id)
            {
                let st = &set.tracks[idx];
                title = st.track.name.clone();
                duration_secs = (st.track.duration_ms.unwrap_or(0) as f64) / 1000.0;
                if let Some(loud) = st.track.loudness {
                    gain_db = f64::from(self.backend.session.track_gain_db(loud));
                }

                let state_word = if p.paused {
                    "Paused"
                } else if !p.allow_continue {
                    "Fading out"
                } else {
                    "Playing"
                };

                let mut parts = vec![state_word.to_owned()];
                if p.set_id != open_set_id {
                    parts.push(format!("from {}", set.name));
                }
                if st.track.continues
                    && p.allow_continue
                    && let Some(next_t) = set.tracks.get(idx + 1)
                {
                    if next_t.is_ready() {
                        parts.push(format!("then {}", next_t.track.name));
                    } else {
                        let reason = match next_t.status {
                            TrackStatus::Missing => "is missing",
                            TrackStatus::Failed(_) => "can’t play",
                            _ => "isn’t ready",
                        };
                        parts.push(format!("stops after: {} {reason}", next_t.track.name));
                        status_warn = true;
                    }
                }
                if p.allow_continue || p.paused {
                    parts.push(format!("leveled {}", format_signed_db(gain_db)));
                }
                status_text = parts.join(" · ");

                if let Some(wf) = self.backend.waveforms.get(&p.track_id) {
                    let (img_w, img_h) = layout.main_wf_img_size();
                    let img = self.wf_cache.get_or_render(
                        &p.track_id,
                        wf,
                        WaveformStyle::Main,
                        img_w,
                        img_h,
                        gain_db,
                        self.backend.settings.house_level_lufs,
                    );
                    wf_img = Some(img);
                }
            } else {
                title = "Playing (removed from set)".to_owned();
                status_text = if p.paused {
                    "Paused".into()
                } else {
                    "Playing".into()
                };
            }
        } else {
            // Idle status line (`04` §4).
            status_text = match self.backend.session.current_set() {
                Some(set) if set.tracks.is_empty() => "This set is empty".into(),
                Some(set) => match set.next.as_ref().and_then(|id| set.get(id)) {
                    Some(next_t) => format!("Launch next starts {}", next_t.track.name),
                    None => "Click a pad to line it up".into(),
                },
                None => "This set is empty".into(),
            };
        }

        // Plain-click jump hint (shown for 2.5 s after clicking waveform without modifier).
        if let Some(until) = self.jump_hint_until
            && Instant::now() < until
        {
            let mod_key = if cfg!(target_os = "macos") {
                "⌥"
            } else {
                "Ctrl"
            };
            if !status_text.is_empty() {
                status_text.push_str(" · ");
            }
            status_text.push_str(&format!("Hold {mod_key} and click to jump"));
        }

        let is_playing = playing.is_some();
        let is_paused = playing.as_ref().is_some_and(|p| p.paused);
        let elapsed_secs = if is_playing {
            snap.main_position.as_secs_f64().min(duration_secs.max(0.0))
        } else {
            0.0
        };
        let remaining_secs = (duration_secs - elapsed_secs).max(0.0);
        let progress = if is_playing && duration_secs > 0.01 {
            (elapsed_secs / duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        // Header row (responsive height & spacing)
        let show_sc = layout.show_transport_shortcuts;
        let header = div()
            .mt(px(layout.np_header_mt))
            .h(px(layout.np_header_h))
            .px(px(layout.side_pad))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(layout.np_title_size))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_playing {
                                text_primary()
                            } else {
                                text_dim()
                            })
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(if status_warn { warn() } else { text_dim() })
                            .truncate()
                            .child(status_text),
                    ),
            )
            // Transport buttons: Pause/Resume, Fade out, Stop
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .child(self.transport_button(
                        "btn-pause",
                        if is_paused { "Resume" } else { "Pause" },
                        "Space",
                        show_sc,
                        is_playing,
                        cx.listener(|this, _, window, cx| {
                            this.backend.dispatch(Intent::PauseResume);
                            this.focus_root(window, cx);
                            cx.notify();
                        }),
                    ))
                    .child(self.transport_button(
                        "btn-fade-out",
                        "Fade out",
                        "Esc",
                        show_sc,
                        is_playing,
                        cx.listener(|this, _, window, cx| {
                            this.backend.dispatch(Intent::FadeOut);
                            this.focus_root(window, cx);
                            cx.notify();
                        }),
                    ))
                    .child(self.transport_button(
                        "btn-stop",
                        "Stop",
                        "⇧Esc",
                        show_sc,
                        is_playing,
                        cx.listener(|this, _, window, cx| {
                            this.backend.dispatch(Intent::Stop);
                            this.focus_root(window, cx);
                            cx.notify();
                        }),
                    )),
            )
            // Elapsed + Remaining time: tabular figures + fixed widths so transport buttons NEVER shift!
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .flex_shrink_0()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(54.))
                            .flex()
                            .justify_end()
                            .font_features(tabular_nums())
                            .text_size(px(12.))
                            .text_color(text_dim())
                            .child(if is_playing {
                                format_time(elapsed_secs)
                            } else {
                                "0:00".into()
                            }),
                    )
                    .child(
                        div()
                            .w(px(if remaining_secs >= 3600.0 { 138. } else { 112. }))
                            .flex()
                            .justify_end()
                            .font_features(tabular_nums())
                            .text_size(px(layout.np_rem_size))
                            .font_weight(FontWeight::LIGHT)
                            .text_color(if is_playing {
                                text_primary()
                            } else {
                                text_dim()
                            })
                            .child(if is_playing {
                                format_remaining(remaining_secs)
                            } else {
                                "−0:00".into()
                            }),
                    ),
            );

        // Responsive waveform scope + 28 px neon output meter (16 px gap)
        let wf_bounds_ref = self.main_wf_bounds.clone();
        let wf_area = div()
            .id("main-waveform")
            .relative()
            .flex_1()
            .h(px(layout.np_wf_h))
            .rounded(px(10.))
            .bg(bg_scope())
            .border_1()
            .border_color(border_subtle())
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.focus_root(window, cx);
                    if !is_playing || duration_secs <= 0.0 {
                        return;
                    }
                    let has_jump_mod = if cfg!(target_os = "macos") {
                        e.modifiers.alt
                    } else {
                        e.modifiers.control
                    };
                    if has_jump_mod {
                        if let Some(bounds) = *this.main_wf_bounds.borrow() {
                            let w = f32::from(bounds.size.width).max(1.0);
                            let rel_x =
                                (f32::from(e.position.x - bounds.origin.x) / w).clamp(0.0, 1.0);
                            let target = Duration::from_secs_f64(duration_secs * f64::from(rel_x));
                            this.backend
                                .dispatch(Intent::Jump(JumpTo::Absolute(target)));
                            this.jump_hint_until = None;
                            cx.notify();
                        }
                    } else {
                        // Plain click NEVER moves playback; shows 2.5 s hint (`02` §4.3, `04` §4).
                        this.jump_hint_until = Some(Instant::now() + Duration::from_millis(2500));
                        cx.notify();
                    }
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| {
                        *wf_bounds_ref.borrow_mut() = Some(bounds);
                    },
                    move |bounds, (), window, _| {
                        // Subtle pro-audio center zero-line
                        let mid = bounds.origin.y + bounds.size.height * 0.5;
                        let center_line = Bounds::new(
                            point(bounds.origin.x, mid),
                            size(bounds.size.width, px(1.)),
                        );
                        window.paint_quad(fill(center_line, rgba(0xFFFFFF10)));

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
                        if is_playing && progress > 0.0 {
                            let played_w = bounds.size.width * progress;
                            let dim_rect =
                                Bounds::new(bounds.origin, size(played_w, bounds.size.height));
                            window.paint_quad(fill(dim_rect, played_overlay()));
                            // Neon cyan playhead glow + crisp white core
                            let glow = Bounds::new(
                                point(bounds.origin.x + played_w - px(3.), bounds.origin.y),
                                size(px(8.), bounds.size.height),
                            );
                            window.paint_quad(fill(glow, theme::hex_alpha(0x00E5FF, 0.28)));
                            let head = Bounds::new(
                                point(bounds.origin.x + played_w, bounds.origin.y),
                                size(px(2.), bounds.size.height),
                            );
                            window.paint_quad(fill(head, text_primary()));
                        }
                    },
                )
                .size_full(),
            );

        // Output meter (26 px wide, 18 px away from waveform, scales with waveform height)
        let meter = render_output_meter(snap.meter, layout.np_wf_h);

        let wf_row = div()
            .mt(px(layout.np_wf_mt))
            .mb(px(layout.np_wf_mb))
            .px(px(layout.side_pad))
            .h(px(layout.np_wf_h))
            .flex()
            .items_center()
            .gap(px(18.))
            .child(wf_area)
            .child(meter);

        div().flex().flex_col().child(header).child(wf_row)
    }

    fn transport_button(
        &self,
        id: &'static str,
        label: &'static str,
        shortcut: &'static str,
        show_shortcut: bool,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .px(px(12.))
            .h(px(32.))
            .rounded(px(8.))
            .bg(theme::button_bg())
            .border_1()
            .border_color(border_subtle())
            .flex()
            .items_center()
            .gap(px(8.))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme::button_hover()).border_color(rgba(0x00E5FF55)))
                    .on_click(on_click)
            })
            .when(!enabled, |d| d.opacity(0.38))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(text_primary())
                    .child(label),
            )
            .when(show_shortcut, |d| {
                d.child(
                    div()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(keycap_bg())
                        .text_size(px(10.))
                        .text_color(text_dim())
                        .child(shortcut),
                )
            })
    }
}

fn render_output_meter(
    reading: loudnorm_live::player::meter::MeterReading,
    height: f32,
) -> impl IntoElement {
    let norm = |db: f32| -> f32 {
        if !db.is_finite() {
            0.0
        } else {
            ((db + 60.0) / 60.0).clamp(0.0, 1.0)
        }
    };
    let bar_color = |db: f32| -> Hsla {
        if db > -3.0 {
            rgb(0xFF3D71).into()
        } else if db > -14.0 {
            rgb(0xFFB800).into()
        } else {
            neon_cyan()
        }
    };
    let lh = norm(reading.peak_left_db);
    let rh = norm(reading.peak_right_db);
    let lufs_str = if reading.short_term_lufs.is_finite() {
        format!("−{:.0}", reading.short_term_lufs.abs())
    } else {
        "−∞".to_owned()
    };
    let bar_h = (height - 20.0).max(40.0);

    div()
        .w(px(30.))
        .h(px(height))
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .child(
            div()
                .w(px(22.))
                .h(px(bar_h))
                .flex()
                .items_end()
                .justify_between()
                .gap(px(4.))
                .child(
                    div()
                        .w(px(9.))
                        .h_full()
                        .rounded(px(4.))
                        .bg(bg_scope())
                        .border_1()
                        .border_color(border_subtle())
                        .flex()
                        .items_end()
                        .overflow_hidden()
                        .child(
                            div()
                                .w_full()
                                .h(relative(lh))
                                .bg(bar_color(reading.peak_left_db)),
                        ),
                )
                .child(
                    div()
                        .w(px(9.))
                        .h_full()
                        .rounded(px(4.))
                        .bg(bg_scope())
                        .border_1()
                        .border_color(border_subtle())
                        .flex()
                        .items_end()
                        .overflow_hidden()
                        .child(
                            div()
                                .w_full()
                                .h(relative(rh))
                                .bg(bar_color(reading.peak_right_db)),
                        ),
                ),
        )
        .child(
            div()
                .w(px(30.))
                .flex()
                .justify_center()
                .font_features(tabular_nums())
                .text_size(px(11.))
                .text_color(text_dim())
                .child(lufs_str),
        )
}
