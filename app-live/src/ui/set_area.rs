//! Set header, 6-column Pads grid, Continue connectors, and List view (`04` §1, §4).
//!
//! Critical product rule (`02` §4.2, owner decision):
//! **Mouse clicks or double-clicks in the pads or list NEVER start, stop, or
//! change playback.** They ONLY select the track as Next.

use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use loudnorm_core::engine::{LoudnormParams, Measurement, plan_gain};
use loudnorm_live::session::{GRID_COLUMNS, SessionTrack, TrackStatus};
use loudnorm_live::settings::ViewMode;
use loudnorm_live::types::{ImportError, Intent, TrackId, TrackSource};

use crate::keys::pad_key_label;
use crate::theme::{
    self, bg_popover, bg_set, border_subtle, button_bg, button_hover, empty_slot_bg,
    format_remaining, format_signed_db, format_time, key_chip_bg, link_arrow, link_pill, neon_cyan,
    preview_accent, segment_selected, tabular_nums, text_dim, text_primary, track_palette, warn,
};
use crate::ui::layout::LayoutMetrics;
use crate::ui::{LiveApp, OpenPopover};
use crate::waveform_img::WaveformStyle;

/// Drag payload for reordering pads/rows by dragging (`02` §4.2, `04` §4).
#[derive(Clone)]
struct DragTrack {
    id: TrackId,
    name: String,
}

impl Render for DragTrack {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(14.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(bg_popover())
            .border_1()
            .border_color(neon_cyan())
            .shadow_lg()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(text_primary())
            .child(div().text_color(neon_cyan()).child("⋮⋮"))
            .child(self.name.clone())
    }
}

impl LiveApp {
    pub(crate) fn render_set_area(
        &mut self,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let view_mode = self.backend.settings.view_mode;
        let header = self.render_set_header(layout, cx);
        let body = match view_mode {
            ViewMode::Pads => self.render_pads_grid(layout, cx).into_any_element(),
            ViewMode::List => self.render_list_view(layout, cx).into_any_element(),
        };

        div()
            .flex_1()
            .min_h_0()
            .bg(bg_set())
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id("set-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }

    fn render_set_header(
        &mut self,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open_id = self.backend.session.open_set.clone();
        let (set_name, summary_normal, summary_warn) =
            if let Some(set) = self.backend.session.sets.get(&open_id) {
                let total = set.tracks.len();
                let dur_ms: u64 = set
                    .tracks
                    .iter()
                    .map(|t| t.track.duration_ms.unwrap_or(0))
                    .sum();
                let mins = (dur_ms / 60_000).max(u64::from(dur_ms > 0));
                let measuring = set
                    .tracks
                    .iter()
                    .filter(|t| matches!(t.status, TrackStatus::Preparing { .. }))
                    .count();
                let missing = set
                    .tracks
                    .iter()
                    .filter(|t| matches!(t.status, TrackStatus::Missing))
                    .count();
                let failed = set
                    .tracks
                    .iter()
                    .filter(|t| matches!(t.status, TrackStatus::Failed(_)))
                    .count();
                let linked = set
                    .tracks
                    .iter()
                    .filter(|t| matches!(t.track.source, TrackSource::Linked(_)))
                    .count();

                let track_word = if total == 1 { "track" } else { "tracks" };
                let mut parts = vec![format!("{total} {track_word}, {mins} min")];
                if measuring > 0 {
                    parts.push(format!("measuring {measuring}"));
                } else if missing == 0 && failed == 0 && total > 0 {
                    parts.push("all ready".into());
                }
                if linked > 0 {
                    parts.push(format!("{linked} linked"));
                }
                let warn_part = if missing > 0 {
                    Some(format!(
                        "{missing} {} missing",
                        if missing == 1 { "file" } else { "files" }
                    ))
                } else if failed > 0 {
                    Some(format!("{failed} unreadable"))
                } else {
                    None
                };
                (set.name.clone(), parts.join(" · "), warn_part)
            } else {
                ("Untitled set".into(), "0 tracks".into(), None)
            };

        let view_mode = self.backend.settings.view_mode;

        div()
            .h(px(layout.set_header_h))
            .px(px(layout.side_pad))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .id("btn-set-menu")
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .hover(|s| s.bg(button_hover()))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_popover(OpenPopover::SetMenu);
                                this.focus_root(window, cx);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(text_primary())
                                    .child(set_name),
                            )
                            .child(div().text_size(px(12.)).text_color(text_dim()).child("▾")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .child(div().text_color(text_dim()).child(summary_normal))
                            .when_some(summary_warn, |d, w| {
                                d.child(div().text_color(text_dim()).child("·"))
                                    .child(div().text_color(warn()).child(w))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .id("btn-add-files")
                            .px(px(12.))
                            .h(px(30.))
                            .rounded(px(8.))
                            .bg(button_bg())
                            .cursor_pointer()
                            .hover(|s| s.bg(button_hover()))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.prompt_add_files(window, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(text_primary())
                                    .child("Add files"),
                            )
                            .child(div().text_size(px(11.)).text_color(text_dim()).child(
                                if cfg!(target_os = "macos") {
                                    "⌘I"
                                } else {
                                    "Ctrl+I"
                                },
                            )),
                    )
                    // Pads / List segmented switch
                    .child(
                        div()
                            .p(px(2.))
                            .rounded(px(8.))
                            .bg(button_bg())
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .id("seg-pads")
                                    .px(px(10.))
                                    .h(px(26.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .when(view_mode == ViewMode::Pads, |d| d.bg(segment_selected()))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.backend
                                            .update_settings(|s| s.view_mode = ViewMode::Pads);
                                        this.focus_root(window, cx);
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(text_primary())
                                            .child("Pads"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("seg-list")
                                    .px(px(10.))
                                    .h(px(26.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .when(view_mode == ViewMode::List, |d| d.bg(segment_selected()))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.backend
                                            .update_settings(|s| s.view_mode = ViewMode::List);
                                        this.focus_root(window, cx);
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(text_primary())
                                            .child("List"),
                                    ),
                            ),
                    ),
            )
    }

    fn render_pads_grid(
        &mut self,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open_id = self.backend.session.open_set.clone();
        let tracks: Vec<SessionTrack> = self
            .backend
            .session
            .sets
            .get(&open_id)
            .map(|s| s.tracks.clone())
            .unwrap_or_default();
        let next_id = self
            .backend
            .session
            .sets
            .get(&open_id)
            .and_then(|s| s.next.clone());
        let playing = self.backend.session.playing.clone();
        let preview = self.backend.session.preview.clone();
        let snap = self.backend.snapshot();

        let rows_count = layout.pad_rows;

        let mut rows_container = div()
            .px(px(layout.side_pad))
            .pb(px(layout.side_pad))
            .flex()
            .flex_col()
            .gap(px(layout.pad_gap));

        for r in 0..rows_count {
            let mut row = div()
                .relative()
                .w_full()
                .grid()
                .grid_cols(GRID_COLUMNS as u16)
                .gap(px(layout.pad_gap));
            for c in 0..GRID_COLUMNS {
                let idx = r * GRID_COLUMNS + c;
                if let Some(st) = tracks.get(idx) {
                    let is_playing_here = playing
                        .as_ref()
                        .is_some_and(|p| p.set_id == open_id && p.track_id == st.track.id);
                    let is_paused_here =
                        is_playing_here && playing.as_ref().is_some_and(|p| p.paused);
                    let is_previewing_here = preview
                        .as_ref()
                        .is_some_and(|p| p.set_id == open_id && p.track_id == st.track.id);
                    let is_next = next_id.as_ref() == Some(&st.track.id);

                    let follower_ready = tracks.get(idx + 1).is_some_and(SessionTrack::is_ready);
                    let show_right_connector = st.track.continues && idx + 1 < tracks.len();
                    let prev_continues_wrap = c == 0
                        && idx > 0
                        && tracks.get(idx - 1).is_some_and(|prev| prev.track.continues);

                    let pad = self.render_pad(
                        idx,
                        st,
                        layout,
                        is_playing_here,
                        is_paused_here,
                        is_previewing_here,
                        is_next,
                        snap.main_position.as_secs_f64(),
                        snap.preview_position.as_secs_f64(),
                        show_right_connector,
                        follower_ready,
                        prev_continues_wrap,
                        cx,
                    );
                    row = row.child(pad);
                } else {
                    let is_first_empty = idx == tracks.len();
                    let last_idx = tracks.len().saturating_sub(1);
                    row = row.child(
                        div()
                            .id(("empty-pad", idx))
                            .w_full()
                            .min_w_0()
                            .h(px(layout.pad_h))
                            .rounded(px(10.))
                            .bg(empty_slot_bg())
                            .border_1()
                            .border_color(rgba(0xFFFFFF08))
                            .drag_over::<DragTrack>(|style, _, _, _| {
                                style
                                    .border_2()
                                    .border_color(neon_cyan())
                                    .bg(theme::hex_alpha(0x00E5FF, 0.14))
                            })
                            .on_drop(cx.listener(move |this, dragged: &DragTrack, window, cx| {
                                this.backend
                                    .dispatch(Intent::Move(dragged.id.clone(), last_idx));
                                this.focus_root(window, cx);
                                cx.notify();
                            }))
                            .p(px(12.))
                            .flex()
                            .flex_col()
                            .justify_between()
                            .child(
                                div().flex().justify_end().child(
                                    div()
                                        .w(px(24.))
                                        .h(px(24.))
                                        .rounded(px(6.))
                                        .bg(rgba(0x00000022))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.))
                                        .text_color(rgba(0xFFFFFF44))
                                        .child(pad_key_label(idx)),
                                ),
                            )
                            .when(is_first_empty, |d| {
                                d.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(text_dim())
                                        .child("Drop audio here"),
                                )
                            }),
                    );
                }
            }
            rows_container = rows_container.child(row);
        }

        rows_container
    }

    #[allow(clippy::too_many_arguments)]
    fn render_pad(
        &mut self,
        idx: usize,
        st: &SessionTrack,
        layout: &LayoutMetrics,
        is_playing: bool,
        is_paused: bool,
        is_previewing: bool,
        is_next: bool,
        main_pos_secs: f64,
        preview_pos_secs: f64,
        show_right_connector: bool,
        follower_ready: bool,
        show_left_wrap_connector: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pal = track_palette(st.track.color);
        let dur_secs = (st.track.duration_ms.unwrap_or(0) as f64) / 1000.0;
        let tid = st.track.id.clone();

        let (capped_low, gain_db) = if let Some(loud) = st.track.loudness {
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
            let low = plan
                .limited_by_peak
                .then(|| (self.backend.settings.house_level_lufs - plan.expected_i).abs());
            (low, plan.gain_db)
        } else {
            (None, 0.0)
        };

        let bg_color: Hsla = match &st.status {
            TrackStatus::Ready { .. } => {
                if is_playing {
                    rgb(pal.playing_rest).into()
                } else {
                    rgb(pal.pad).into()
                }
            }
            TrackStatus::Preparing { .. } | TrackStatus::Missing | TrackStatus::Failed(_) => {
                bg_popover()
            }
        };

        let fill_fraction: Option<(f32, Hsla)> = match &st.status {
            TrackStatus::Ready { .. } if is_playing && dur_secs > 0.01 => Some((
                (main_pos_secs / dur_secs).clamp(0.0, 1.0) as f32,
                rgb(pal.playing_played).into(),
            )),
            TrackStatus::Ready { .. } if is_previewing && dur_secs > 0.01 => Some((
                (preview_pos_secs / dur_secs).clamp(0.0, 1.0) as f32,
                rgb(pal.previewed).into(),
            )),
            TrackStatus::Preparing { fraction } => {
                Some((fraction.unwrap_or(0.25), rgba(0xFFFFFF14).into()))
            }
            _ => None,
        };

        let (second_line, second_color) = match &st.status {
            TrackStatus::Ready { damaged, .. } => {
                if is_playing {
                    let rem = (dur_secs - main_pos_secs).max(0.0);
                    let badge = if is_paused {
                        "⏸ Paused"
                    } else {
                        "▶ Playing"
                    };
                    (
                        format!("{badge} · {}", format_remaining(rem)),
                        text_primary(),
                    )
                } else if is_previewing {
                    (
                        format!("previewing {}", format_time(preview_pos_secs)),
                        preview_accent(),
                    )
                } else if *damaged {
                    ("Damaged file, may skip".into(), warn())
                } else if is_next {
                    (
                        format!("Next · {}", format_time(dur_secs)),
                        rgba(0xFFFFFFDD).into(),
                    )
                } else if let Some(low) = capped_low {
                    (
                        format!("{} · {low:.1} dB low", format_time(dur_secs)),
                        warn(),
                    )
                } else {
                    (format_time(dur_secs), rgba(0xFFFFFFCC).into())
                }
            }
            TrackStatus::Preparing { .. } => {
                let label = if st.track.loudness.is_some() {
                    "Preparing…"
                } else {
                    "Measuring…"
                };
                (label.into(), text_dim())
            }
            TrackStatus::Missing => ("File missing".into(), warn()),
            TrackStatus::Failed(reason) => (format_import_error(reason).into(), warn()),
        };

        let (sil_w, sil_h) = layout.pad_sil_img_size();
        let silhouette = self.backend.waveforms.get(&tid).map(|wf| {
            self.wf_cache.get_or_render(
                &tid,
                wf,
                WaveformStyle::PadSilhouette,
                sil_w,
                sil_h,
                gain_db,
                self.backend.settings.house_level_lufs,
            )
        });

        let tid_click = tid.clone();
        let tid_rclick = tid.clone();
        let tid_locate = tid.clone();
        let drag_payload = DragTrack {
            id: tid.clone(),
            name: st.track.name.clone(),
        };

        let pad_card = div()
            .id(("pad", idx))
            .relative()
            .w_full()
            .h(px(layout.pad_h))
            .rounded(px(10.))
            .bg(bg_color)
            .overflow_hidden()
            .cursor_pointer()
            // Playing pad: bright lit neon accent outline so it unmistakably reads as Playing now
            .when(is_playing, |d| {
                d.border_2().border_color(rgb(pal.list_chip))
            })
            // Next pad: crisp neon cyan ring visually distinct from Playing
            .when(is_next && !is_playing, |d| {
                d.border_2().border_color(neon_cyan())
            })
            .when(!is_playing && !is_next, |d| {
                d.border_1().border_color(border_subtle())
            })
            .on_drag(drag_payload, |drag, _, _, cx| cx.new(|_| drag.clone()))
            .drag_over::<DragTrack>(|style, _, _, _| {
                style
                    .border_2()
                    .border_color(neon_cyan())
                    .bg(theme::hex_alpha(0x00E5FF, 0.24))
            })
            .on_drop(cx.listener(move |this, dragged: &DragTrack, window, cx| {
                this.backend.dispatch(Intent::Move(dragged.id.clone(), idx));
                this.focus_root(window, cx);
                cx.notify();
            }))
            // Click ONLY selects as Next — NEVER starts/stops playback (`02` §4.2).
            // Using `on_click` (down+up without drag) lets drag-to-reorder start cleanly!
            .on_click(cx.listener(move |this, _, window, cx| {
                this.close_popovers();
                this.backend.dispatch(Intent::Select(tid_click.clone()));
                this.focus_root(window, cx);
                cx.notify();
            }))
            // Right-click opens song context menu WITHOUT selecting (`04` §4)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.open_popover = Some(OpenPopover::SongMenu {
                        track_id: tid_rclick.clone(),
                        position: e.position,
                    });
                    this.focus_root(window, cx);
                    cx.notify();
                }),
            )
            // Progress / playing / preview fill from left to right (with crisp playhead edge while playing)
            .when_some(fill_fraction, |d, (frac, col)| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(relative(frac))
                        .bg(col)
                        .when(is_playing, |f| {
                            f.border_r_2().border_color(rgba(0xFFFFFF99))
                        }),
                )
            })
            // Bottom waveform silhouette
            .when_some(silhouette, |d, img| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(layout.pad_sil_h))
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, (), window, _| {
                                    let _ = window.paint_image(
                                        bounds,
                                        bounds,
                                        Corners::default(),
                                        Arc::clone(&img),
                                        0,
                                        false,
                                    );
                                },
                            )
                            .size_full(),
                        ),
                )
            })
            // Foreground content
            .child(
                div()
                    .relative()
                    .size_full()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(text_primary())
                                    .truncate()
                                    .child(st.track.name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(24.))
                                    .h(px(24.))
                                    .flex_shrink_0()
                                    .rounded(px(6.))
                                    .bg(key_chip_bg())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(text_primary())
                                    .child(pad_key_label(idx)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(px(12.))
                                    .text_color(second_color)
                                    .truncate()
                                    .child(second_line),
                            )
                            .when(matches!(st.status, TrackStatus::Missing), |d| {
                                d.child(
                                    div()
                                        .id(("locate-pad", idx))
                                        .px(px(8.))
                                        .py(px(3.))
                                        .rounded(px(6.))
                                        .bg(button_hover())
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(text_primary())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.prompt_locate_track(
                                                tid_locate.clone(),
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child("Locate…"),
                                )
                            }),
                    ),
            );

        // Wrapper holds pad + optional Continue connector pills (not clickable, `04` §4)
        let pill_top = (layout.pad_h - 22.0) * 0.5;
        let pill_offset = -(14.0 + layout.pad_gap * 0.5);
        div()
            .relative()
            .w_full()
            .min_w_0()
            .child(pad_card)
            .when(show_right_connector, |d| {
                let pill_col = if follower_ready { link_pill() } else { warn() };
                d.child(
                    div()
                        .absolute()
                        .right(px(pill_offset))
                        .top(px(pill_top))
                        .w(px(28.))
                        .h(px(22.))
                        .rounded(px(11.))
                        .bg(pill_col)
                        .border_2()
                        .border_color(bg_set())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(link_arrow())
                        .child("→"),
                )
            })
            .when(show_left_wrap_connector, |d| {
                let pill_col = if st.is_ready() { link_pill() } else { warn() };
                d.child(
                    div()
                        .absolute()
                        .left(px(pill_offset))
                        .top(px(pill_top))
                        .w(px(28.))
                        .h(px(22.))
                        .rounded(px(11.))
                        .bg(pill_col)
                        .border_2()
                        .border_color(bg_set())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(link_arrow())
                        .child("→"),
                )
            })
    }

    fn render_list_view(
        &mut self,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open_id = self.backend.session.open_set.clone();
        let tracks: Vec<SessionTrack> = self
            .backend
            .session
            .sets
            .get(&open_id)
            .map(|s| s.tracks.clone())
            .unwrap_or_default();
        let next_id = self
            .backend
            .session
            .sets
            .get(&open_id)
            .and_then(|s| s.next.clone());
        let playing = self.backend.session.playing.clone();
        let snap = self.backend.snapshot();

        let mut list = div()
            .px(px(layout.list_side_pad))
            .pb(px(layout.side_pad))
            .flex()
            .flex_col()
            .gap(px(2.))
            // Table header — shares the exact same border & column geometry as every row so
            // keys and titles stay laser-aligned across Playing, Next, and Idle states.
            .child(
                div()
                    .h(px(26.))
                    .px(px(12.))
                    .border_1()
                    .border_color(Hsla::transparent_black())
                    .flex()
                    .items_center()
                    .text_size(px(11.))
                    .text_color(text_dim())
                    .child(div().w(px(56.)).flex_shrink_0().pl(px(18.)).child("Key"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .child(div().w(relative(0.28)).child("Title"))
                            .child(div().w(relative(0.46)).child("Waveform"))
                            .child(div().w(relative(0.18)).child("Leveling"))
                            .child(div().w(relative(0.08)).flex().justify_end().child("Length")),
                    ),
            );

        for (idx, st) in tracks.iter().enumerate() {
            let pal = track_palette(st.track.color);
            let tid = st.track.id.clone();
            let is_playing = playing
                .as_ref()
                .is_some_and(|p| p.set_id == open_id && p.track_id == tid);
            let is_paused = is_playing && playing.as_ref().is_some_and(|p| p.paused);
            let is_next = next_id.as_ref() == Some(&tid);
            let dur_secs = (st.track.duration_ms.unwrap_or(0) as f64) / 1000.0;
            let time_col_text = if is_playing {
                let rem = (dur_secs - snap.main_position.as_secs_f64()).max(0.0);
                format_remaining(rem)
            } else {
                format_time(dur_secs)
            };

            let (leveling_str, leveling_col, gain_db) = match &st.status {
                TrackStatus::Ready { damaged, .. } => {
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
                        if *damaged {
                            ("Damaged file, may skip".into(), warn(), plan.gain_db)
                        } else if plan.limited_by_peak {
                            let low =
                                (self.backend.settings.house_level_lufs - plan.expected_i).abs();
                            (format!("{low:.1} dB low"), warn(), plan.gain_db)
                        } else {
                            (format_signed_db(plan.gain_db), text_dim(), plan.gain_db)
                        }
                    } else {
                        ("—".into(), text_dim(), 0.0)
                    }
                }
                TrackStatus::Preparing { .. } => ("Measuring…".into(), text_dim(), 0.0),
                TrackStatus::Missing => ("File missing".into(), warn(), 0.0),
                TrackStatus::Failed(reason) => (format_import_error(reason).into(), warn(), 0.0),
            };

            let wf_img = self.backend.waveforms.get(&tid).map(|wf| {
                self.wf_cache.get_or_render(
                    &tid,
                    wf,
                    WaveformStyle::Compact,
                    420,
                    28,
                    gain_db,
                    self.backend.settings.house_level_lufs,
                )
            });

            let follower_ready = tracks.get(idx + 1).is_some_and(SessionTrack::is_ready);
            let tid_click = tid.clone();
            let tid_rclick = tid.clone();
            let drag_payload = DragTrack {
                id: tid.clone(),
                name: st.track.name.clone(),
            };

            list = list.child(
                div()
                    .id(("list-row", idx))
                    .relative()
                    .h(px(layout.list_row_h))
                    .px(px(12.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    // Uniform 1 px border on every row prevents horizontal column shifting.
                    .border_1()
                    .border_color(if is_next && !is_playing {
                        theme::hex_alpha(0x00E5FF, 0.70)
                    } else {
                        Hsla::transparent_black()
                    })
                    .when(is_playing, |d| d.bg(rgb(pal.list_row_playing)))
                    .when(is_next && !is_playing, |d| d.bg(rgba(0xFFFFFF0E)))
                    .hover(|s| s.bg(rgba(0xFFFFFF0D)))
                    .on_drag(drag_payload, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .drag_over::<DragTrack>(|style, _, _, _| {
                        style
                            .border_t_2()
                            .border_color(neon_cyan())
                            .bg(theme::hex_alpha(0x00E5FF, 0.16))
                    })
                    .on_drop(cx.listener(move |this, dragged: &DragTrack, window, cx| {
                        this.backend.dispatch(Intent::Move(dragged.id.clone(), idx));
                        this.focus_root(window, cx);
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_popovers();
                        this.backend.dispatch(Intent::Select(tid_click.clone()));
                        this.focus_root(window, cx);
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            this.open_popover = Some(OpenPopover::SongMenu {
                                track_id: tid_rclick.clone(),
                                position: e.position,
                            });
                            this.focus_root(window, cx);
                            cx.notify();
                        }),
                    )
                    // Absolute Playing accent bar so it never pushes the Key/Title columns right.
                    .when(is_playing, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(4.))
                                .bottom(px(4.))
                                .w(px(3.))
                                .rounded_r(px(2.))
                                .bg(rgb(pal.list_chip)),
                        )
                    })
                    .flex()
                    .items_center()
                    // Key column: fixed width so every row's key badge aligns vertically
                    .child(
                        div()
                            .relative()
                            .w(px(56.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .w(px(12.))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_center()
                                    .text_size(px(11.))
                                    .text_color(rgba(0xFFFFFF33))
                                    .child("⋮⋮"),
                            )
                            .child(
                                div()
                                    .w(px(24.))
                                    .h(px(24.))
                                    .flex_shrink_0()
                                    .rounded(px(5.))
                                    .bg(rgb(pal.list_chip))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(text_primary())
                                    .child(pad_key_label(idx)),
                            )
                            .when(st.track.continues && idx + 1 < tracks.len(), |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .left(px(28.))
                                        .top(px(25.))
                                        .w(px(4.))
                                        .h(px(16.))
                                        .rounded(px(2.))
                                        .bg(if follower_ready { link_pill() } else { warn() }),
                                )
                            }),
                    )
                    // Remaining proportional columns (exact match with table header)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            // Title 28% (with clear Playing/Paused or Next badge)
                            .child(
                                div()
                                    .w(relative(0.28))
                                    .pr(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .when(is_playing, |d| {
                                        d.child(
                                            div()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(rgb(pal.list_chip))
                                                .text_size(px(10.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(text_primary())
                                                .flex_shrink_0()
                                                .child(if is_paused { "⏸" } else { "▶" }),
                                        )
                                    })
                                    .when(is_next && !is_playing, |d| {
                                        d.child(
                                            div()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(theme::hex_alpha(0x00E5FF, 0.20))
                                                .text_size(px(10.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(neon_cyan())
                                                .flex_shrink_0()
                                                .child("NEXT"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(13.))
                                            .font_weight(if is_playing || is_next {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(text_primary())
                                            .truncate()
                                            .child(st.track.name.clone()),
                                    ),
                            )
                            // Waveform 46%
                            .child(div().w(relative(0.46)).h(px(26.)).pr(px(12.)).when_some(
                                wf_img,
                                |d, img| {
                                    d.child(
                                        canvas(
                                            |_, _, _| {},
                                            move |bounds, (), window, _| {
                                                let _ = window.paint_image(
                                                    bounds,
                                                    bounds,
                                                    Corners::default(),
                                                    Arc::clone(&img),
                                                    0,
                                                    false,
                                                );
                                            },
                                        )
                                        .size_full(),
                                    )
                                },
                            ))
                            // Leveling 18%
                            .child(
                                div()
                                    .w(relative(0.18))
                                    .text_size(px(12.))
                                    .text_color(leveling_col)
                                    .truncate()
                                    .child(leveling_str),
                            )
                            // Length 8% (shows live remaining time when playing, tabular numerals)
                            .child(
                                div()
                                    .w(relative(0.08))
                                    .flex()
                                    .justify_end()
                                    .font_features(tabular_nums())
                                    .text_size(px(12.))
                                    .text_color(if is_playing {
                                        text_primary()
                                    } else {
                                        text_dim()
                                    })
                                    .child(time_col_text),
                            ),
                    ),
            );
        }

        if tracks.is_empty() {
            list = list.child(
                div()
                    .py(px(48.))
                    .flex()
                    .justify_center()
                    .text_size(px(13.))
                    .text_color(text_dim())
                    .child("Drop audio files here or click Add files"),
            );
        }

        list
    }
}

/// Human-readable short error shown on a failed pad or list row (`03` §4.1, §10).
fn format_import_error(err: &ImportError) -> &'static str {
    match err {
        ImportError::DiskFull => "Not enough disk space",
        ImportError::Silent => "Audio is silent",
        ImportError::TooShort => "Too short to measure",
        ImportError::Empty => "File is empty",
        ImportError::NotAudio(_)
        | ImportError::Unreadable(_)
        | ImportError::CutOff(_)
        | ImportError::Cancelled
        | ImportError::Other(_) => "Can’t read this file",
    }
}
