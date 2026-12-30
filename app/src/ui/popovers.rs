//! Popovers (`04` §4): Set switcher menu (372 px), Settings popover (348 px),
//! Output device picker, Song right-click context menu, and inline rename overlay.

use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use loudnorm_live::set::resolve_track_path;
use loudnorm_live::settings::HOUSE_LEVEL_PRESETS;
use loudnorm_live::types::{Intent, TrackId, TrackSource};

use crate::platform;
use crate::theme::{
    SELECTABLE_COLORS, bg_popover, button_bg, button_hover, format_lufs_int, segment_selected,
    text_dim, text_popover, text_primary, track_palette, warn,
};
use crate::ui::layout::LayoutMetrics;
use crate::ui::{LiveApp, OpenPopover, RenameTarget};

impl LiveApp {
    pub(crate) fn render_popover_layer(
        &mut self,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let Some(pop) = self.open_popover.clone() else {
            return div().into_any_element();
        };

        let content: AnyElement = match pop {
            OpenPopover::OutputPicker => self.render_output_picker(layout, cx).into_any_element(),
            OpenPopover::Settings => self.render_settings_popover(layout, cx).into_any_element(),
            OpenPopover::SetMenu => self.render_set_menu(layout, cx).into_any_element(),
            OpenPopover::SongMenu { track_id, position } => self
                .render_song_menu(track_id, position, layout, cx)
                .into_any_element(),
            OpenPopover::Rename { target } => self
                .render_rename_bar(target, layout, cx)
                .into_any_element(),
        };

        // Full-window backdrop closes popover on click outside (never starts/stops playback).
        div()
            .id("popover-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_popovers();
                    this.focus_root(window, cx);
                    cx.notify();
                }),
            )
            .child(content)
            .into_any_element()
    }

    fn render_output_picker(
        &mut self,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let current_main = self.backend.settings.main_output.clone();
        let devices = self.backend.devices.clone();

        let mut menu = div()
            .id("output-picker-popover")
            .absolute()
            .top(px(layout.popover_toolbar_top))
            .right(px(64.))
            .w(px(300.))
            .p(px(10.))
            .rounded(px(12.))
            .bg(bg_popover())
            .border_1()
            .border_color(rgba(0xFFFFFF1A))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(4.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(text_popover())
                    .child("MAIN OUTPUT"),
            );

        for (i, dev) in devices.into_iter().enumerate() {
            let selected = current_main.as_ref() == Some(&dev.id);
            let dev_id = dev.id.clone();
            menu =
                menu.child(
                    div()
                        .id(("out-dev", i))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(segment_selected()))
                        .hover(|s| s.bg(button_hover()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let id = dev_id.clone();
                            this.backend.update_settings(|s| s.main_output = Some(id));
                            this.close_popovers();
                            this.focus_root(window, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(text_primary())
                                        .child(dev.name),
                                )
                                .child(div().text_size(px(11.)).text_color(text_popover()).child(
                                    format!("{} Hz · {} ch", dev.sample_rate, dev.channels),
                                )),
                        )
                        .when(selected, |d| {
                            d.child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(text_primary())
                                    .child("✓"),
                            )
                        }),
                );
        }

        menu.child(
            div()
                .mt(px(4.))
                .pt(px(6.))
                .border_t_1()
                .border_color(rgba(0xFFFFFF14))
                .child(
                    div()
                        .id("btn-refresh-devs")
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(|s| s.bg(button_hover()))
                        .text_size(px(12.))
                        .text_color(text_popover())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.backend.refresh_devices();
                            cx.notify();
                        }))
                        .child("Refresh audio devices"),
                ),
        )
    }

    fn render_set_menu(
        &mut self,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open_id = self.backend.session.open_set.clone();
        let summaries = self.backend.set_summaries.clone();
        let linked_count = self
            .backend
            .session
            .sets
            .get(&open_id)
            .map(|s| {
                s.tracks
                    .iter()
                    .filter(|t| matches!(t.track.source, TrackSource::Linked(_)))
                    .count()
            })
            .unwrap_or(0);

        let mut list = div()
            .id("set-menu-list")
            .max_h(px(240.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.));

        for (i, s) in summaries.into_iter().enumerate() {
            let is_open = s.id == open_id;
            let mins = (s.total_duration_ms / 60_000).max(u64::from(s.total_duration_ms > 0));
            let detail = format!(
                "{} {} · {mins} min",
                s.track_count,
                if s.track_count == 1 {
                    "track"
                } else {
                    "tracks"
                }
            );
            let folder = s.folder.clone();
            list = list.child(
                div()
                    .id(("set-item", i))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(is_open, |d| d.bg(segment_selected()))
                    .hover(|st| st.bg(button_hover()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.backend.open_set_folder(&folder);
                        this.close_popovers();
                        this.focus_root(window, cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(text_primary())
                                    .truncate()
                                    .child(s.name),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .text_size(px(11.))
                                    .child(div().text_color(text_popover()).child(detail))
                                    .when(s.missing_count > 0, |d| {
                                        d.child(
                                            div()
                                                .text_color(warn())
                                                .child(format!("· {} missing", s.missing_count)),
                                        )
                                    }),
                            ),
                    )
                    .when(is_open, |d| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(text_primary())
                                .child("✓"),
                        )
                    }),
            );
        }

        div()
            .id("set-menu-popover")
            .absolute()
            .top(px(layout.popover_set_menu_top))
            .left(px(layout.side_pad))
            .w(px(372.))
            .p(px(12.))
            .rounded(px(12.))
            .bg(bg_popover())
            .border_1()
            .border_color(rgba(0xFFFFFF1A))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(8.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(list)
            .child(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(rgba(0xFFFFFF14))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(self.menu_action_row(
                        "set-new",
                        "New set",
                        if cfg!(target_os = "macos") {
                            "⌘N"
                        } else {
                            "Ctrl+N"
                        },
                        cx.listener(|this, _, window, cx| {
                            this.backend.dispatch(Intent::NewSet);
                            this.start_rename_set(window, cx);
                            cx.notify();
                        }),
                    ))
                    .child(self.menu_action_row(
                        "set-dup",
                        "Duplicate this set",
                        if cfg!(target_os = "macos") {
                            "⌘D"
                        } else {
                            "Ctrl+D"
                        },
                        cx.listener(|this, _, window, cx| {
                            this.backend.dispatch(Intent::DuplicateSet);
                            this.start_rename_set(window, cx);
                            cx.notify();
                        }),
                    ))
                    .when(linked_count > 0, |d| {
                        let label = format!(
                            "Copy {linked_count} linked {} into this set",
                            if linked_count == 1 { "file" } else { "files" }
                        );
                        d.child(self.menu_action_row(
                            "set-copy-linked",
                            &label,
                            "",
                            cx.listener(|this, _, window, cx| {
                                this.backend.dispatch(Intent::CopyLinkedIn);
                                this.close_popovers();
                                this.focus_root(window, cx);
                                cx.notify();
                            }),
                        ))
                    })
                    .child(self.menu_action_row(
                        "set-rename",
                        "Rename",
                        "",
                        cx.listener(|this, _, window, cx| {
                            this.start_rename_set(window, cx);
                            cx.notify();
                        }),
                    ))
                    .child(self.menu_action_row(
                        "set-open-disk",
                        "Open from disk…",
                        if cfg!(target_os = "macos") {
                            "⌘O"
                        } else {
                            "Ctrl+O"
                        },
                        cx.listener(|this, _, window, cx| {
                            this.close_popovers();
                            this.prompt_open_from_disk(window, cx);
                        }),
                    ))
                    .child(self.menu_action_row(
                        "set-reveal",
                        if cfg!(target_os = "macos") {
                            "Show in Finder"
                        } else {
                            "Show in file manager"
                        },
                        "",
                        cx.listener(|this, _, window, cx| {
                            if let Some(p) = this.backend.open_set_folder_path() {
                                platform::reveal_in_file_manager(&p);
                            }
                            this.close_popovers();
                            this.focus_root(window, cx);
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .px(px(8.))
                    .text_size(px(11.))
                    .text_color(text_popover())
                    .child("Sets save automatically. Opening another set never stops playback."),
            )
    }

    fn render_settings_popover(
        &mut self,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let s = self.backend.settings.clone();
        let main_id = s.main_output.clone();
        let preview_candidates: Vec<_> = self
            .backend
            .devices
            .iter()
            .filter(|d| main_id.as_ref() != Some(&d.id))
            .cloned()
            .collect();

        let crossfade_opts: [(f64, &str); 4] =
            [(0.0, "Off"), (1.0, "1 s"), (2.0, "2 s"), (4.0, "4 s")];
        let fadeout_opts: [(f64, &str); 4] =
            [(2.0, "2 s"), (3.0, "3 s"), (5.0, "5 s"), (8.0, "8 s")];

        let mut preview_list = div().flex().flex_col().gap(px(2.)).child(
            div()
                .id("prev-opt-off")
                .px(px(8.))
                .py(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(s.preview_output.is_none(), |d| d.bg(segment_selected()))
                .hover(|st| st.bg(button_hover()))
                .flex()
                .justify_between()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.backend.update_settings(|st| st.preview_output = None);
                    cx.notify();
                }))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(text_primary())
                        .child("Off"),
                )
                .when(s.preview_output.is_none(), |d| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(text_primary())
                            .child("✓"),
                    )
                }),
        );

        for (i, dev) in preview_candidates.into_iter().enumerate() {
            let active = s.preview_output.as_ref() == Some(&dev.id);
            let did = dev.id.clone();
            preview_list = preview_list.child(
                div()
                    .id(("prev-opt", i))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(segment_selected()))
                    .hover(|st| st.bg(button_hover()))
                    .flex()
                    .justify_between()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = did.clone();
                        this.backend
                            .update_settings(|st| st.preview_output = Some(id));
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(text_primary())
                            .child(dev.name),
                    )
                    .when(active, |d| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(text_primary())
                                .child("✓"),
                        )
                    }),
            );
        }

        div()
            .id("settings-popover")
            .absolute()
            .top(px(layout.popover_toolbar_top))
            .right(px(16.))
            .w(px(348.))
            .max_h(px(layout.settings_max_h))
            .overflow_y_scroll()
            .p(px(16.))
            .rounded(px(12.))
            .bg(bg_popover())
            .border_1()
            .border_color(rgba(0xFFFFFF1A))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(14.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // 1. House level
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text_primary())
                            .child("House level (LUFS)"),
                    )
                    .child(
                        div()
                            .p(px(2.))
                            .rounded(px(8.))
                            .bg(button_bg())
                            .flex()
                            .children(HOUSE_LEVEL_PRESETS.into_iter().enumerate().map(|(i, val)| {
                                let active = (s.house_level_lufs - val).abs() < 0.1;
                                div()
                                    .id(("house-lvl", i))
                                    .flex_1()
                                    .h(px(28.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(active, |d| d.bg(segment_selected()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.backend
                                            .update_settings(|st| st.house_level_lufs = val);
                                        this.wf_cache.clear();
                                        cx.notify();
                                    }))
                                    .text_size(px(12.))
                                    .text_color(text_primary())
                                    .child(format_lufs_int(val))
                            })),
                    ),
            )
            // 2. Crossfade when launching
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text_primary())
                            .child("Crossfade when launching"),
                    )
                    .child(
                        div()
                            .p(px(2.))
                            .rounded(px(8.))
                            .bg(button_bg())
                            .flex()
                            .children(crossfade_opts.into_iter().enumerate().map(|(i, (val, lbl))| {
                                let active = (s.crossfade_secs - val).abs() < 0.1;
                                div()
                                    .id(("xfade", i))
                                    .flex_1()
                                    .h(px(28.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(active, |d| d.bg(segment_selected()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.backend
                                            .update_settings(|st| st.crossfade_secs = val);
                                        cx.notify();
                                    }))
                                    .text_size(px(12.))
                                    .text_color(text_primary())
                                    .child(lbl)
                            })),
                    ),
            )
            // 3. The new song starts (disabled while crossfade is Off)
            .child({
                let xfade_on = s.crossfade_secs > 0.05;
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .when(!xfade_on, |d| d.opacity(0.45))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text_primary())
                            .child("The new song starts"),
                    )
                    .child(
                        div()
                            .p(px(2.))
                            .rounded(px(8.))
                            .bg(button_bg())
                            .flex()
                            .child(
                                div()
                                    .id("start-full")
                                    .flex_1()
                                    .h(px(28.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(!s.fade_in_on_launch, |d| d.bg(segment_selected()))
                                    .when(xfade_on, |d| {
                                        d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                                            this.backend
                                                .update_settings(|st| st.fade_in_on_launch = false);
                                            cx.notify();
                                        }))
                                    })
                                    .text_size(px(12.))
                                    .text_color(text_primary())
                                    .child("At full level"),
                            )
                            .child(
                                div()
                                    .id("start-fade")
                                    .flex_1()
                                    .h(px(28.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(s.fade_in_on_launch, |d| d.bg(segment_selected()))
                                    .when(xfade_on, |d| {
                                        d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                                            this.backend
                                                .update_settings(|st| st.fade_in_on_launch = true);
                                            cx.notify();
                                        }))
                                    })
                                    .text_size(px(12.))
                                    .text_color(text_primary())
                                    .child("Fading in"),
                            ),
                    )
            })
            // 4. Fade-out length
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text_primary())
                            .child("Fade-out length"),
                    )
                    .child(
                        div()
                            .p(px(2.))
                            .rounded(px(8.))
                            .bg(button_bg())
                            .flex()
                            .children(fadeout_opts.into_iter().enumerate().map(|(i, (val, lbl))| {
                                let active = (s.fade_out_secs - val).abs() < 0.1;
                                div()
                                    .id(("fadeout", i))
                                    .flex_1()
                                    .h(px(28.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(active, |d| d.bg(segment_selected()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.backend
                                            .update_settings(|st| st.fade_out_secs = val);
                                        cx.notify();
                                    }))
                                    .text_size(px(12.))
                                    .text_color(text_primary())
                                    .child(lbl)
                            })),
                    ),
            )
            // 5. When adding audio to a set
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text_primary())
                            .child("When adding audio to a set"),
                    )
                    .child(
                        div()
                            .p(px(2.))
                            .rounded(px(8.))
                            .bg(button_bg())
                            .flex()
                            .child(
                                div()
                                    .id("add-copy")
                                    .flex_1()
                                    .h(px(28.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(s.copy_audio_into_set, |d| d.bg(segment_selected()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.backend
                                            .update_settings(|st| st.copy_audio_into_set = true);
                                        cx.notify();
                                    }))
                                    .text_size(px(12.))
                                    .text_color(text_primary())
                                    .child("Copy into the set"),
                            )
                            .child(
                                div()
                                    .id("add-link")
                                    .flex_1()
                                    .h(px(28.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(!s.copy_audio_into_set, |d| d.bg(segment_selected()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.backend
                                            .update_settings(|st| st.copy_audio_into_set = false);
                                        cx.notify();
                                    }))
                                    .text_size(px(12.))
                                    .text_color(text_primary())
                                    .child("Leave in place"),
                            ),
                    ),
            )
            // 6. Peak ceiling (read-only in v1)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text_primary())
                            .child("Peak ceiling"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(text_popover())
                            .child("−1.0 dBTP"),
                    ),
            )
            // 7. Preview output
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text_primary())
                            .child("Preview output"),
                    )
                    .child(preview_list)
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(text_popover())
                            .child("Hear the next song in headphones first. Needs a second output, such as the headphone jack."),
                    ),
            )
            // 8. Diagnostic log file
            .when_some(self.backend.log_reveal_path(), |d, log_path| {
                d.child(
                    div()
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(rgba(0xFFFFFF14))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(self.menu_action_row(
                            "settings-show-logs",
                            if cfg!(target_os = "macos") {
                                "Show logs in Finder"
                            } else {
                                "Show logs in file manager"
                            },
                            "",
                            cx.listener(move |this, _, window, cx| {
                                platform::reveal_in_file_manager(&log_path);
                                this.close_popovers();
                                this.focus_root(window, cx);
                                cx.notify();
                            }),
                        ))
                        .child(
                            div()
                                .px(px(8.))
                                .text_size(px(11.))
                                .text_color(text_popover())
                                .child("Rotating local log (max 2 MB) for troubleshooting live playback."),
                        ),
                )
            })
    }

    fn render_song_menu(
        &mut self,
        track_id: TrackId,
        position: Point<Pixels>,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open_id = self.backend.session.open_set.clone();
        let Some((idx, total, continues, next_name, track_name, cur_color, audio_path)) =
            self.backend.session.sets.get(&open_id).and_then(|set| {
                let idx = set.index_of(&track_id)?;
                let st = &set.tracks[idx];
                let next_name = set.tracks.get(idx + 1).map(|n| n.track.name.clone());
                let folder = self.backend.open_set_folder_path()?;
                let p = resolve_track_path(&folder, &st.track.source);
                Some((
                    idx,
                    set.tracks.len(),
                    st.track.continues,
                    next_name,
                    st.track.name.clone(),
                    st.track.color,
                    p,
                ))
            })
        else {
            return div().into_any_element();
        };

        let continue_label = match next_name {
            Some(ref n) => {
                if continues {
                    format!("✓ Continue into {n}")
                } else {
                    format!("Continue into {n}")
                }
            }
            None => "Nothing follows this song".into(),
        };
        let can_continue = idx + 1 < total;
        let can_move_up = idx > 0;
        let can_move_down = idx + 1 < total;
        let tid_cont = track_id.clone();
        let tid_up = track_id.clone();
        let tid_down = track_id.clone();
        let tid_ren = track_id.clone();
        let tid_rem = track_id.clone();
        let tid_col = track_id.clone();

        let (menu_x, menu_y) = layout.clamp_song_menu(position);

        div()
            .id("song-context-menu")
            .absolute()
            .left(menu_x)
            .top(menu_y)
            .w(px(236.))
            .p(px(8.))
            .rounded(px(10.))
            .bg(bg_popover())
            .border_1()
            .border_color(rgba(0xFFFFFF1A))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("ctx-continue")
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .when(can_continue, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(button_hover()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.backend
                                    .dispatch(Intent::ToggleContinue(tid_cont.clone()));
                                this.close_popovers();
                                this.focus_root(window, cx);
                                cx.notify();
                            }))
                    })
                    .when(!can_continue, |d| d.opacity(0.45))
                    .text_size(px(13.))
                    .text_color(text_primary())
                    .child(continue_label),
            )
            .child(
                div()
                    .id("ctx-move-earlier")
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .when(can_move_up, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(button_hover()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.backend
                                    .dispatch(Intent::Move(tid_up.clone(), idx.saturating_sub(1)));
                                this.close_popovers();
                                this.focus_root(window, cx);
                                cx.notify();
                            }))
                    })
                    .when(!can_move_up, |d| d.opacity(0.45))
                    .text_size(px(13.))
                    .text_color(text_primary())
                    .child("Move earlier"),
            )
            .child(
                div()
                    .id("ctx-move-later")
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .when(can_move_down, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(button_hover()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.backend
                                    .dispatch(Intent::Move(tid_down.clone(), idx + 1));
                                this.close_popovers();
                                this.focus_root(window, cx);
                                cx.notify();
                            }))
                    })
                    .when(!can_move_down, |d| d.opacity(0.45))
                    .text_size(px(13.))
                    .text_color(text_primary())
                    .child("Move later"),
            )
            .child(self.menu_action_row(
                "ctx-rename",
                "Rename",
                "",
                cx.listener(move |this, _, window, cx| {
                    this.start_rename(
                        RenameTarget::Track(tid_ren.clone()),
                        track_name.clone(),
                        window,
                        cx,
                    );
                    cx.notify();
                }),
            ))
            // Colour swatches row (`04` §2: 5 spec track colours)
            .child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(text_popover())
                            .child("Colour"),
                    )
                    .child(
                        div().flex().gap(px(6.)).children(
                            SELECTABLE_COLORS
                                .into_iter()
                                .enumerate()
                                .map(|(i, (c, _))| {
                                    let pal = track_palette(c);
                                    let tid_c = tid_col.clone();
                                    div()
                                        .id(("swatch", i))
                                        .w(px(18.))
                                        .h(px(18.))
                                        .rounded(px(9.))
                                        .bg(rgb(pal.list_chip))
                                        .cursor_pointer()
                                        .when(c == cur_color, |d| {
                                            d.border_2().border_color(text_primary())
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.backend
                                                .dispatch(Intent::Recolor(tid_c.clone(), c));
                                            this.close_popovers();
                                            this.focus_root(window, cx);
                                            cx.notify();
                                        }))
                                }),
                        ),
                    ),
            )
            .child(self.menu_action_row(
                "ctx-reveal",
                if cfg!(target_os = "macos") {
                    "Show in Finder"
                } else {
                    "Show in file manager"
                },
                "",
                cx.listener(move |this, _, window, cx| {
                    platform::reveal_in_file_manager(&audio_path);
                    this.close_popovers();
                    this.focus_root(window, cx);
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .mt(px(4.))
                    .pt(px(4.))
                    .border_t_1()
                    .border_color(rgba(0xFFFFFF14))
                    .child(self.menu_action_row(
                        "ctx-remove",
                        "Remove",
                        "",
                        cx.listener(move |this, _, window, cx| {
                            this.backend.dispatch(Intent::Remove(tid_rem.clone()));
                            this.close_popovers();
                            this.focus_root(window, cx);
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }

    fn render_rename_bar(
        &mut self,
        target: RenameTarget,
        layout: &LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let heading = match target {
            RenameTarget::Set => "Rename set",
            RenameTarget::Track(_) => "Rename track",
        };
        let input = Input::new(&self.rename_input).cleanable(true);
        div()
            .id("rename-dialog")
            .absolute()
            .top(px(layout.rename_top))
            .left(px(layout.rename_left))
            .w(px(420.))
            .p(px(16.))
            .rounded(px(12.))
            .bg(bg_popover())
            .border_1()
            .border_color(rgba(0xFFFFFF24))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(text_primary())
                    .child(heading),
            )
            .child(input)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(text_dim())
                            .child("Return to save · Esc to cancel"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id("rename-cancel")
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(7.))
                                    .bg(button_bg())
                                    .cursor_pointer()
                                    .text_size(px(12.))
                                    .text_color(text_primary())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_popovers();
                                        this.focus_root(window, cx);
                                        cx.notify();
                                    }))
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("rename-ok")
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(7.))
                                    .bg(segment_selected())
                                    .cursor_pointer()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(text_primary())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.commit_rename(cx);
                                        this.focus_root(window, cx);
                                        cx.notify();
                                    }))
                                    .child("Save"),
                            ),
                    ),
            )
    }

    fn menu_action_row(
        &self,
        id: &'static str,
        label: &str,
        shortcut: &'static str,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .px(px(8.))
            .py(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(button_hover()))
            .flex()
            .items_center()
            .justify_between()
            .on_click(on_click)
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(text_primary())
                    .child(label.to_owned()),
            )
            .when(!shortcut.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(text_dim())
                        .child(shortcut),
                )
            })
    }
}
