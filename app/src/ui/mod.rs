//! Root GPUI window for Loudnorm Live (`04-live-ui-spec.md`).

mod layout;
mod meter_view;
mod next_row;
mod now_playing;
mod popovers;
mod set_area;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::TitleBar;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use loudnorm_live::settings::ViewMode;
use loudnorm_live::types::{Direction, Intent, JumpTo, TrackId};

use crate::backend::{BannerAction, LiveBackend};
use crate::drop_fix;
use crate::keys::{HeldKeyGuard, pad_index_for_key};
use crate::platform;
use crate::theme::{
    bg_popover, bg_top, button_bg, button_hover, format_lufs_int, text_dim, text_primary, warn,
};
use crate::ui::meter_view::MeterBallistics;
use crate::waveform_img::WaveformImageCache;

const SUPPORTED_AUDIO_EXTS: &[&str] = &[
    "mp3", "wav", "aiff", "aif", "flac", "m4a", "aac", "ogg", "opus", "wma",
];

#[derive(Debug, Clone)]
pub enum RenameTarget {
    Set,
    Track(TrackId),
}

#[derive(Debug, Clone)]
pub enum OpenPopover {
    OutputPicker,
    Settings,
    SetMenu,
    SongMenu {
        track_id: TrackId,
        position: Point<Pixels>,
    },
    Rename {
        target: RenameTarget,
    },
}

/// Root GPUI view for Loudnorm Live.
pub struct LiveApp {
    pub(crate) backend: LiveBackend,
    pub(crate) focus: FocusHandle,
    pub(crate) wf_cache: WaveformImageCache,
    pub(crate) held_keys: HeldKeyGuard,
    pub(crate) open_popover: Option<OpenPopover>,
    pub(crate) rename_input: Entity<InputState>,
    pub(crate) jump_hint_until: Option<Instant>,
    pub(crate) main_wf_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    pub(crate) next_wf_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    pub(crate) meter_ballistics: MeterBallistics,
    /// Keeps macOS App Nap & idle sleep disabled while audio is actively playing (`03` §3.4).
    app_nap_guard: Option<ActivityGuard>,
    idle_sleep_guard: Option<ActivityGuard>,
    idle_sleep_task: Option<Task<()>>,
}

impl LiveApp {
    pub fn new(
        backend: LiveBackend,
        exit_after: Option<Duration>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("Enter name…"));
        cx.subscribe_in(
            &rename_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. })
                    && matches!(this.open_popover, Some(OpenPopover::Rename { .. }))
                {
                    this.commit_rename(cx);
                    this.focus_root(window, cx);
                    cx.notify();
                }
            },
        )
        .detach();

        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                if !matches!(this.open_popover, Some(OpenPopover::Rename { .. })) {
                    this.focus_root(window, cx);
                }
            } else {
                this.held_keys.clear();
            }
        })
        .detach();

        // Smooth 60 Hz tick while playing/previewing (silky meter ballistics + playhead);
        // zero idle redraws when stopped and meter has settled (`04` §5).
        cx.spawn(async move |this, cx| {
            let mut ticks: u64 = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                ticks += 1;
                let keep_going = this.update(cx, |app, cx| {
                    let changed = app.backend.poll();
                    // Refresh audio devices every ~2 s when a device was lost.
                    if ticks.is_multiple_of(120) && app.backend.last_disconnected_main.is_some() {
                        app.backend.refresh_devices();
                    }
                    let snap = app.backend.snapshot();
                    app.meter_ballistics.update(snap.meter);
                    let meter_decaying = app.meter_ballistics.hold_l_db > -59.5
                        || app.meter_ballistics.hold_r_db > -59.5
                        || app.meter_ballistics.display_l_db > -59.5
                        || app.meter_ballistics.display_r_db > -59.5;
                    let hint_expired = app.jump_hint_until.is_some_and(|u| Instant::now() >= u);
                    if hint_expired {
                        app.jump_hint_until = None;
                    }
                    let active_audio =
                        (snap.main_playing && !snap.main_paused) || snap.preview_playing;
                    app.sync_power_guards(active_audio, cx);
                    let active_motion = snap.main_playing || snap.preview_playing || meter_decaying;
                    if changed || active_motion || hint_expired {
                        cx.notify();
                    }
                });
                if keep_going.is_err() {
                    break;
                }
            }
        })
        .detach();

        if let Some(delay) = exit_after {
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(delay).await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        }

        Self {
            backend,
            focus,
            wf_cache: WaveformImageCache::default(),
            held_keys: HeldKeyGuard::default(),
            open_popover: None,
            rename_input,
            jump_hint_until: None,
            main_wf_bounds: Rc::new(RefCell::new(None)),
            next_wf_bounds: Rc::new(RefCell::new(None)),
            meter_ballistics: MeterBallistics::default(),
            app_nap_guard: None,
            idle_sleep_guard: None,
            idle_sleep_task: None,
        }
    }

    /// Acquires `prevent_app_nap` and `prevent_idle_sleep` while audio plays, and releases
    /// both as soon as playback pauses or stops (`03` §3.4 rule 4).
    fn sync_power_guards(&mut self, playing: bool, cx: &mut Context<Self>) {
        if playing {
            if self.app_nap_guard.is_none() {
                self.app_nap_guard = Some(
                    cx.background_executor()
                        .prevent_app_nap("Loudnorm Live playback"),
                );
            }
            if self.idle_sleep_guard.is_none() && self.idle_sleep_task.is_none() {
                let fut = cx.prevent_idle_sleep("Loudnorm Live playback");
                self.idle_sleep_task = Some(cx.spawn(async move |this, cx| {
                    let res = fut.await;
                    let _ = this.update(cx, |app, _| {
                        app.idle_sleep_task = None;
                        if let Ok(guard) = res {
                            let snap = app.backend.snapshot();
                            let still_playing =
                                (snap.main_playing && !snap.main_paused) || snap.preview_playing;
                            if still_playing {
                                app.idle_sleep_guard = Some(guard);
                            }
                        }
                    });
                }));
            }
        } else if self.app_nap_guard.is_some()
            || self.idle_sleep_guard.is_some()
            || self.idle_sleep_task.is_some()
        {
            self.app_nap_guard = None;
            self.idle_sleep_guard = None;
            self.idle_sleep_task = None;
        }
    }

    pub fn focus_root(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    pub fn toggle_popover(&mut self, pop: OpenPopover) {
        let same = matches!(
            (&self.open_popover, &pop),
            (Some(OpenPopover::OutputPicker), OpenPopover::OutputPicker)
                | (Some(OpenPopover::Settings), OpenPopover::Settings)
                | (Some(OpenPopover::SetMenu), OpenPopover::SetMenu)
        );
        if same {
            self.open_popover = None;
        } else {
            if matches!(pop, OpenPopover::OutputPicker | OpenPopover::Settings) {
                self.backend.refresh_devices();
            }
            if matches!(pop, OpenPopover::SetMenu) {
                self.backend.refresh_set_summaries();
            }
            self.open_popover = Some(pop);
        }
    }

    pub fn close_popovers(&mut self) {
        self.open_popover = None;
    }

    pub fn start_rename_set(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cur_name = self
            .backend
            .session
            .current_set()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Untitled set".into());
        self.start_rename(RenameTarget::Set, cur_name, window, cx);
    }

    pub fn start_rename(
        &mut self,
        target: RenameTarget,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_popover = Some(OpenPopover::Rename { target });
        self.rename_input.update(cx, |input, cx| {
            input.set_value(initial, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    pub fn commit_rename(&mut self, cx: &App) {
        let Some(OpenPopover::Rename { target }) = self.open_popover.take() else {
            return;
        };
        let name = self.rename_input.read(cx).value().trim().to_owned();
        match target {
            RenameTarget::Set => {
                let final_name = if name.is_empty() {
                    "Untitled set".to_owned()
                } else {
                    name
                };
                self.backend.rename_open_set(&final_name);
            }
            RenameTarget::Track(tid) => {
                if !name.is_empty() {
                    self.backend.dispatch(Intent::RenameTrack(tid, name));
                }
            }
        }
    }

    pub fn show_settings(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_popover(OpenPopover::Settings);
        cx.notify();
    }

    pub fn trigger_new_set(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.backend.dispatch(Intent::NewSet);
        self.start_rename_set(window, cx);
        cx.notify();
    }

    pub fn trigger_duplicate_set(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.backend.dispatch(Intent::DuplicateSet);
        self.start_rename_set(window, cx);
        cx.notify();
    }

    pub fn prompt_add_files(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Add audio files or folders".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let expanded = expand_audio_paths(&paths);
                if !expanded.is_empty() {
                    let _ = this.update(cx, |app, cx| {
                        app.backend.dispatch(Intent::AddFiles(expanded));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub fn prompt_open_from_disk(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open set folder (.loudnormset)".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    app.backend.dispatch(Intent::OpenFromDisk(folder));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn prompt_locate_track(
        &mut self,
        track_id: TrackId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Locate missing audio file".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    app.backend.dispatch(Intent::Locate(track_id, path));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn shutdown(&mut self) {
        self.app_nap_guard = None;
        self.idle_sleep_guard = None;
        self.idle_sleep_task = None;
        self.backend.shutdown();
    }

    fn handle_key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        let mods = e.keystroke.modifiers;

        // 1. Native `Input` handles all text editing (Cmd+A, arrows, selection, copy/paste,
        //    word jump, IME, Return submit) while Rename is open (`02` §4.2, `04` §5).
        //    Only Esc (cancel) and ⇧Esc (emergency stop, `04` §6) are intercepted here.
        if matches!(self.open_popover, Some(OpenPopover::Rename { .. })) {
            if key == "escape" {
                if mods.shift {
                    // ⇧Esc ALWAYS stops playback immediately, even during rename (`04` §6).
                    self.backend.dispatch(Intent::Stop);
                } else {
                    self.close_popovers();
                    self.focus_root(window, cx);
                }
                cx.notify();
            }
            return;
        }

        // 2. Held-key filter across all OSes including X11 (`03` §7, D-57).
        // Unmodified navigation arrow keys are exempt so users can smoothly scan a list/grid;
        // launch, transport, pad, and modified jump (`⌥←`/`⌥→`) keys strictly block repeats.
        let is_nav_arrow = matches!(key, "up" | "down" | "left" | "right")
            && !mods.alt
            && !mods.control
            && !mods.platform;
        if !is_nav_arrow && !self.held_keys.on_key_down(key, e.is_held) {
            return;
        }

        // 3. ⇧Esc ALWAYS stops playback at once, whatever popover is open (`04` §6).
        if key == "escape" && mods.shift {
            self.backend.dispatch(Intent::Stop);
            cx.notify();
            return;
        }

        // 4. Plain Esc closes an open popover first; only fades out when nothing is open (`04` §6).
        if key == "escape" {
            if self.open_popover.is_some() {
                self.close_popovers();
            } else {
                self.backend.dispatch(Intent::FadeOut);
            }
            cx.notify();
            return;
        }

        // 5. Platform shortcuts (⌘ on macOS, Ctrl on Linux/Windows)
        let cmd_mod = if cfg!(target_os = "macos") {
            mods.platform
        } else {
            mods.control
        };
        if cmd_mod {
            match key.to_ascii_lowercase().as_str() {
                "i" => {
                    self.prompt_add_files(window, cx);
                    return;
                }
                "n" => {
                    self.trigger_new_set(window, cx);
                    return;
                }
                "d" => {
                    self.trigger_duplicate_set(window, cx);
                    return;
                }
                "o" => {
                    self.prompt_open_from_disk(window, cx);
                    return;
                }
                "," => {
                    self.toggle_popover(OpenPopover::Settings);
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        // 6. Jump 5 s: ⌥← / ⌥→ on macOS, Ctrl← / Ctrl→ on Linux/Windows (`04` §6).
        let jump_mod = if cfg!(target_os = "macos") {
            mods.alt
        } else {
            mods.control
        };
        if jump_mod {
            if key == "left" {
                self.backend
                    .dispatch(Intent::Jump(JumpTo::RelativeSecs(-5.0)));
                cx.notify();
                return;
            }
            if key == "right" {
                self.backend
                    .dispatch(Intent::Jump(JumpTo::RelativeSecs(5.0)));
                cx.notify();
                return;
            }
        }

        // Ignore modified keys for bare transport/pad shortcuts (`04` §6).
        if mods.control || mods.platform || mods.alt {
            return;
        }

        // 7. Transport, navigation, and pad keys (`02` §4.4, `04` §6).
        match key.to_ascii_lowercase().as_str() {
            "space" => {
                self.backend.dispatch(Intent::PauseResume);
                cx.notify();
            }
            "enter" => {
                self.backend.dispatch(Intent::LaunchNext);
                cx.notify();
            }
            "up" => {
                let dir = match self.backend.settings.view_mode {
                    ViewMode::List => Direction::Left,
                    ViewMode::Pads => Direction::Up,
                };
                self.backend.dispatch(Intent::MoveSelection(dir));
                cx.notify();
            }
            "down" => {
                let dir = match self.backend.settings.view_mode {
                    ViewMode::List => Direction::Right,
                    ViewMode::Pads => Direction::Down,
                };
                self.backend.dispatch(Intent::MoveSelection(dir));
                cx.notify();
            }
            "left" => {
                if self.backend.settings.view_mode == ViewMode::Pads {
                    self.backend
                        .dispatch(Intent::MoveSelection(Direction::Left));
                    cx.notify();
                }
            }
            "right" => {
                if self.backend.settings.view_mode == ViewMode::Pads {
                    self.backend
                        .dispatch(Intent::MoveSelection(Direction::Right));
                    cx.notify();
                }
            }
            "l" => {
                if let Some(tid) = self
                    .backend
                    .session
                    .current_set()
                    .and_then(|s| s.next.clone())
                {
                    self.backend.dispatch(Intent::ToggleContinue(tid));
                    cx.notify();
                }
            }
            "p" => {
                self.backend.dispatch(Intent::TogglePreview);
                cx.notify();
            }
            other => {
                if let Some(slot) = pad_index_for_key(other) {
                    self.backend.dispatch(Intent::PadKey(slot));
                    cx.notify();
                }
            }
        }
    }

    fn render_toolbar(
        &mut self,
        layout: &layout::LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let house = format!(
            "{} LUFS",
            format_lufs_int(self.backend.settings.house_level_lufs)
        );
        let output_label = self
            .backend
            .settings
            .main_output
            .as_ref()
            .and_then(|id| self.backend.devices.iter().find(|d| &d.id == id))
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "No output".into());

        TitleBar::new()
            .h(px(layout.toolbar_h))
            .bg(bg_top())
            .border_0()
            .when(layout.is_fullscreen && cfg!(target_os = "macos"), |t| {
                t.pl(px(layout.side_pad))
            })
            .on_close_window(cx.listener(|this, _, window, _cx| {
                this.shutdown();
                window.remove_window();
            }))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .pr(px(layout.side_pad))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(text_primary())
                            .child("Loudnorm Live"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .id("toolbar-house")
                                    .px(px(10.))
                                    .h(px(28.))
                                    .rounded(px(7.))
                                    .bg(button_bg())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(button_hover()))
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.))
                                    .text_color(text_dim())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_popover(OpenPopover::Settings);
                                        this.focus_root(window, cx);
                                        cx.notify();
                                    }))
                                    .child(house),
                            )
                            .child(
                                div()
                                    .id("toolbar-output")
                                    .px(px(10.))
                                    .h(px(28.))
                                    .rounded(px(7.))
                                    .bg(button_bg())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(button_hover()))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_popover(OpenPopover::OutputPicker);
                                        this.focus_root(window, cx);
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(text_primary())
                                            .child(output_label),
                                    )
                                    .child(
                                        div().text_size(px(11.)).text_color(text_dim()).child("▾"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("toolbar-settings")
                                    .px(px(10.))
                                    .h(px(28.))
                                    .rounded(px(7.))
                                    .bg(button_bg())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(button_hover()))
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.))
                                    .text_color(text_primary())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_popover(OpenPopover::Settings);
                                        this.focus_root(window, cx);
                                        cx.notify();
                                    }))
                                    .child("Settings"),
                            ),
                    ),
            )
    }

    fn render_banner(
        &mut self,
        layout: &layout::LayoutMetrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let Some(banner) = self.backend.banner.clone() else {
            return div().into_any_element();
        };
        let action_label = banner.action.as_ref().map(|a| match a {
            BannerAction::ChooseOutput => "Choose output",
            BannerAction::Resume => "Resume",
            BannerAction::RetrySave => "Try again",
            BannerAction::ShowSetFolder => "Show",
        });
        let action_kind = banner.action.clone();

        div()
            .px(px(layout.side_pad))
            .py(px(8.))
            .bg(bg_popover())
            .border_y_1()
            .border_color(rgba(0xFFC47133))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_size(px(13.)).text_color(warn()).child("▲"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(text_primary())
                            .child(banner.text),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when_some(action_label, |d, lbl| {
                        let act = action_kind.clone();
                        d.child(
                            div()
                                .id("banner-action")
                                .px(px(10.))
                                .py(px(4.))
                                .rounded(px(6.))
                                .bg(button_hover())
                                .cursor_pointer()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(text_primary())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    match act {
                                        Some(BannerAction::ChooseOutput) => {
                                            this.toggle_popover(OpenPopover::OutputPicker);
                                        }
                                        Some(BannerAction::Resume) => {
                                            if let Some((id, _)) =
                                                this.backend.last_disconnected_main.take()
                                            {
                                                this.backend.reconnect_and_resume_main(id);
                                            } else {
                                                this.backend.dispatch(Intent::PauseResume);
                                            }
                                            this.backend.banner = None;
                                        }
                                        Some(BannerAction::RetrySave) => {
                                            let open_id = this.backend.session.open_set.clone();
                                            this.backend.banner = None;
                                            this.backend.save_set_now(&open_id);
                                        }
                                        Some(BannerAction::ShowSetFolder) => {
                                            if let Some(p) = this.backend.open_set_folder_path() {
                                                platform::reveal_in_file_manager(&p);
                                            }
                                            this.backend.banner = None;
                                        }
                                        None => {}
                                    }
                                    this.focus_root(window, cx);
                                    cx.notify();
                                }))
                                .child(lbl),
                        )
                    })
                    .child(
                        div()
                            .id("banner-dismiss")
                            .px(px(6.))
                            .py(px(2.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(text_dim())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.backend.banner = None;
                                this.focus_root(window, cx);
                                cx.notify();
                            }))
                            .child("✕"),
                    ),
            )
            .into_any_element()
    }
}

impl Render for LiveApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let renaming = matches!(self.open_popover, Some(OpenPopover::Rename { .. }));
        if window.is_window_active() && !renaming && !self.focus.is_focused(window) {
            window.focus(&self.focus, cx);
        }

        let track_count = self
            .backend
            .session
            .current_set()
            .map(|s| s.tracks.len())
            .unwrap_or(0);
        let layout = layout::LayoutMetrics::compute(
            window.viewport_size(),
            window.scale_factor(),
            window.is_fullscreen(),
            track_count,
            self.backend.banner.is_some(),
        );

        let toolbar = self.render_toolbar(&layout, cx);
        let now_playing = self.render_now_playing(&layout, cx);
        let next_row = self.render_next_row(&layout, cx);
        let banner = self.render_banner(&layout, cx);
        let set_area = self.render_set_area(&layout, cx);
        let popover = self.render_popover_layer(&layout, cx);

        div()
            .id("live-root")
            .relative()
            .track_focus(&self.focus)
            .size_full()
            .bg(bg_top())
            .text_color(text_primary())
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_key_up(cx.listener(|this, e: &KeyUpEvent, _, _| {
                this.held_keys.on_key_up(e.keystroke.key.as_str());
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !matches!(this.open_popover, Some(OpenPopover::Rename { .. })) {
                        this.focus_root(window, cx);
                    }
                }),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let expanded = expand_audio_paths(paths.paths());
                if !expanded.is_empty() {
                    this.backend.dispatch(Intent::AddFiles(expanded));
                    this.focus_root(window, cx);
                    cx.notify();
                }
            }))
            // Top half (`bg.top = #151517`)
            .child(
                div()
                    .bg(bg_top())
                    .flex()
                    .flex_col()
                    .child(toolbar)
                    .child(now_playing)
                    .child(next_row),
            )
            .child(banner)
            // Bottom half (`bg.set = #1C1C1E`)
            .child(set_area)
            // Popovers / context menus
            .child(popover)
            // D-42 drop-after-key-press fix
            .child(drop_fix::external_drag_fix())
    }
}

/// Expands dropped files and folders recursively into supported audio file paths (`02` §4.1).
pub fn expand_audio_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in paths {
        collect_audio(p, &mut out);
    }
    out
}

fn collect_audio(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        out.push(path.to_path_buf());
    } else if path.is_dir()
        && let Ok(entries) = std::fs::read_dir(path)
    {
        let mut children: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        children.sort();
        for c in children {
            if c.is_dir() {
                collect_audio(&c, out);
            } else if c.is_file()
                && c.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| SUPPORTED_AUDIO_EXTS.contains(&ext.to_lowercase().as_str()))
            {
                out.push(c);
            }
        }
    }
}
