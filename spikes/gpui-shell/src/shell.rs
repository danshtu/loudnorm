//! The one window: drop target, queue, settings, status line.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, Theme, TitleBar, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::queue::{Queue, RowState};
use crate::sidecar::EngineStatus;
use crate::{Quit, START, motion, notify, sidecar, startup};

const PRESETS: [&str; 4] = [
    "Streaming (−14 LUFS)",
    "Podcast (−16 LUFS)",
    "Broadcast (−23 LUFS)",
    "Custom",
];

static HOVER_LOGGED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Main,
    Settings,
}

pub struct Options {
    pub demo: bool,
    /// Queue the demo files as a real, animated batch (CPU measurements).
    pub demo_batch: bool,
    pub exit_after_first_frame: bool,
}

pub struct ShellView {
    focus: FocusHandle,
    screen: Screen,
    queue: Queue,
    /// A timer task is running (it stops itself when nothing is pending).
    ticking: bool,
    notice: Option<String>,
    engine: Option<EngineStatus>,
    renderer: Option<String>,
    /// No GPU: no spinner, step text with elapsed seconds, fewer redraws.
    reduced_motion: bool,
    /// What the queue looked like at the last redraw (reduced motion only).
    last_queue_view: u64,
    first_frame_logged: bool,
    exit_after_first_frame: bool,
    close_confirmed: bool,
    close_prompt_open: bool,
    // Settings (memory only).
    preset: Entity<SelectState<Vec<&'static str>>>,
    preset_index: usize,
    custom_lufs: Entity<InputState>,
    custom_value: f32,
    /// Free text (output name suffix) to test keyboard layouts, dead keys and IME.
    suffix: Entity<InputState>,
    suffix_value: String,
    notify_enabled: bool,
    _subscriptions: Vec<Subscription>,
}

impl ShellView {
    pub fn new(options: Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Theme::sync_system_appearance(Some(window), cx);

        let preset =
            cx.new(|cx| SelectState::new(PRESETS.to_vec(), Some(IndexPath::default()), window, cx));
        let custom_lufs = cx.new(|cx| {
            InputState::new(window, cx)
                .step(0.5)
                .min(-70.0)
                .max(-5.0)
                .default_value("-14")
        });
        let suffix = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("_normalized")
                .default_value("_normalized")
        });

        let subscriptions = vec![
            cx.observe_window_appearance(window, |_, window, cx| {
                println!("APPEARANCE {:?}", window.appearance());
                Theme::sync_system_appearance(Some(window), cx);
            }),
            cx.subscribe_in(&preset, window, |this, _, event, _, cx| {
                let SelectEvent::Confirm(value) = event;
                if let Some(value) = value {
                    this.preset_index = PRESETS.iter().position(|p| p == value).unwrap_or(0);
                    println!("SETTING preset={value:?}");
                    cx.notify();
                }
            }),
            cx.subscribe_in(&custom_lufs, window, |this, state, event, _, cx| {
                if let InputEvent::Change = event
                    && let Ok(v) = state
                        .read(cx)
                        .value()
                        .trim()
                        .replace('−', "-")
                        .parse::<f32>()
                {
                    this.custom_value = v.clamp(-70.0, -5.0);
                    println!("SETTING custom_lufs={}", this.custom_value);
                    cx.notify();
                }
            }),
            cx.subscribe_in(&suffix, window, |this, state, event, _, cx| {
                if let InputEvent::Change = event {
                    this.suffix_value = state.read(cx).value().to_string();
                    // Code points show whether a dead key / compose / IME
                    // produced one precomposed character or a combining pair.
                    let points: Vec<String> = this
                        .suffix_value
                        .chars()
                        .map(|c| format!("U+{:04X}", c as u32))
                        .collect();
                    println!(
                        "SETTING suffix={:?} codepoints=[{}]",
                        this.suffix_value,
                        points.join(" ")
                    );
                    cx.notify();
                }
            }),
        ];

        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let mut this = Self {
            focus,
            screen: Screen::Main,
            queue: Queue::default(),
            ticking: false,
            notice: None,
            engine: None,
            renderer: None,
            reduced_motion: false,
            last_queue_view: 0,
            first_frame_logged: false,
            exit_after_first_frame: options.exit_after_first_frame,
            close_confirmed: false,
            close_prompt_open: false,
            preset,
            preset_index: 0,
            custom_lufs,
            custom_value: -14.0,
            suffix,
            suffix_value: "_normalized".to_string(),
            notify_enabled: true,
            _subscriptions: subscriptions,
        };

        // Resolve the sidecar off the UI thread.
        cx.spawn_in(window, async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async { sidecar::resolve_and_check() })
                .await;
            match &status {
                EngineStatus::Ok { version_line, path } => {
                    println!("ENGINE ok path={} version={version_line:?}", path.display())
                }
                EngineStatus::Missing { searched } => {
                    println!("ENGINE missing searched={searched:?}")
                }
                EngineStatus::Broken { path, error } => {
                    println!("ENGINE broken path={} error={error}", path.display())
                }
            }
            this.update(cx, |this, cx| {
                this.engine = Some(status);
                cx.notify();
            })
            .ok();
        })
        .detach();

        if options.demo {
            this.load_demo();
        } else if options.demo_batch {
            let paths = demo_files();
            this.add_paths(&paths, "DEMO_BATCH", window, cx);
        }
        this
    }

    fn target_lufs(&self) -> f32 {
        match self.preset_index {
            0 => -14.0,
            1 => -16.0,
            2 => -23.0,
            _ => self.custom_value,
        }
    }

    // ---- queue -----------------------------------------------------------

    fn add_paths(
        &mut self,
        paths: &[PathBuf],
        source: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        println!("{source} count={}", paths.len());
        for p in paths {
            println!(
                "{source} path={:?} exists={} is_file={}",
                p.display().to_string(),
                p.exists(),
                p.is_file()
            );
        }
        let r = self.queue.add_paths(paths, self.target_lufs());
        println!(
            "{source} added={} duplicates={} rejected={}",
            r.added, r.duplicates, r.rejected
        );
        let mut parts = Vec::new();
        if r.rejected > 0 {
            parts.push(format!("{} skipped (folders or not audio)", r.rejected));
        }
        if r.duplicates > 0 {
            parts.push(format!("{} already in the queue", r.duplicates));
        }
        self.notice = (!parts.is_empty()).then(|| parts.join(" · "));
        self.screen = Screen::Main;
        self.ensure_ticker(window, cx);
        cx.notify();
    }

    fn ensure_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ticking || !self.queue.needs_tick() {
            return;
        }
        self.ticking = true;
        let mut interval = self.tick_interval();
        cx.spawn_in(window, async move |this, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor().timer(interval).await;
                let now = Instant::now();
                let dt = now - last;
                last = now;
                match this
                    .update_in(cx, |this, window, cx| this.on_tick(dt, window, cx))
                    .ok()
                    .flatten()
                {
                    Some(next) => interval = next,
                    None => break,
                }
            }
            this.update(cx, |this, _| this.ticking = false).ok();
        })
        .detach();
    }

    /// Hash of what the rows display in reduced-motion mode.
    fn queue_view_hash(&self) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for row in self.queue.rows() {
            row.id.hash(&mut h);
            std::mem::discriminant(&row.state).hash(&mut h);
            match row.state {
                RowState::Normalizing { percent } => percent.hash(&mut h),
                RowState::Measuring => row.phase_elapsed().as_secs().hash(&mut h),
                _ => {}
            }
            row.highlight.is_zero().hash(&mut h);
        }
        h.finish()
    }

    fn tick_interval(&self) -> Duration {
        if self.reduced_motion {
            motion::REDUCED_TICK
        } else {
            motion::TICK
        }
    }

    /// Returns the next timer interval, or `None` to stop. When nothing is
    /// pending the timer stops, so an idle window does no work at all.
    fn on_tick(
        &mut self,
        dt: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        let result = self.queue.tick(dt);
        if result.batch_finished {
            let focused = window.is_window_active();
            let summary = self.queue.summary();
            println!(
                "BATCH finished summary={summary:?} window_active={focused} notify_enabled={}",
                self.notify_enabled
            );
            if self.notify_enabled && !focused {
                notify::batch_finished(summary, cx);
            }
        }
        if result.changed {
            if self.reduced_motion {
                // Redraw only when the visible text changes: each software
                // redraw of the window costs tens of milliseconds of CPU.
                let view = self.queue_view_hash();
                if view != self.last_queue_view {
                    self.last_queue_view = view;
                    cx.notify();
                }
            } else {
                cx.notify();
            }
        }
        self.queue.needs_tick().then(|| self.tick_interval())
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| match receiver.await {
            Ok(Ok(Some(paths))) => {
                this.update_in(cx, |this, window, cx| {
                    this.add_paths(&paths, "BROWSE", window, cx)
                })
                .ok();
            }
            Ok(Ok(None)) => println!("BROWSE cancelled"),
            Ok(Err(e)) => println!("BROWSE error={e:#}"),
            Err(_) => println!("BROWSE channel dropped"),
        })
        .detach();
    }

    fn open_output_folder(&mut self, cx: &mut Context<Self>) {
        // "Saving next to originals": the output folder is the folder of the
        // most recent file.
        if let Some(dir) = self.queue.rows().last().and_then(|r| r.path.parent()) {
            println!("OPEN_FOLDER path={:?}", dir.display().to_string());
            cx.open_with_system(dir);
        }
    }

    fn load_demo(&mut self) {
        let paths = demo_files();
        let (before, after) = crate::queue::fake_loudness(&paths[3], -14.0);
        self.queue
            .push_demo(paths[0].clone(), RowState::Waiting, false);
        self.queue
            .push_demo(paths[1].clone(), RowState::Measuring, false);
        self.queue.push_demo(
            paths[2].clone(),
            RowState::Normalizing { percent: 63 },
            false,
        );
        self.queue.push_demo(
            paths[3].clone(),
            RowState::Done {
                before_lufs: before,
                after_lufs: after,
            },
            false,
        );
        self.queue.push_demo(
            paths[4].clone(),
            RowState::Failed {
                reason: "Can't read this file",
                detail: format!(
                    "[in#0 @ 0x5581d2c4e5c0] Error opening input: Invalid data found when processing input\nError opening input file {}.",
                    paths[4].display()
                ),
            },
            true,
        );
        self.queue
            .push_demo(paths[5].clone(), RowState::Cancelled, false);
        println!("DEMO rows={}", self.queue.rows().len());
    }

    // ---- close confirmation ---------------------------------------------

    /// Called by the platform close request (title bar button, Alt+F4,
    /// WM_DELETE_WINDOW, Cmd+W) and by Quit. Returns whether to close now.
    pub fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let pending = self.queue.pending_count();
        if self.close_confirmed || pending == 0 {
            println!("CLOSE allowed pending={pending}");
            return true;
        }
        println!("CLOSE blocked pending={pending}, asking");
        if !self.close_prompt_open {
            self.close_prompt_open = true;
            // Defer: do not open a modal from inside the platform callback.
            cx.defer_in(window, move |_this, window, cx| {
                let detail = format!("Closing cancels {pending} unfinished file(s).");
                let answer = window.prompt(
                    PromptLevel::Warning,
                    "Files are still processing",
                    Some(&detail),
                    &["Cancel files and close", "Keep working"],
                    cx,
                );
                cx.spawn_in(window, async move |this, cx| {
                    let choice = answer.await.ok();
                    this.update_in(cx, |this, window, cx| {
                        this.close_prompt_open = false;
                        println!("CLOSE prompt answer={choice:?}");
                        if choice == Some(0) {
                            this.queue.cancel_all();
                            this.close_confirmed = true;
                            window.remove_window();
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            });
        }
        false
    }

    // ---- rendering -------------------------------------------------------

    fn status_line(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let target = format!(
            "Target: {} LUFS · Saving next to originals",
            fmt_target(self.target_lufs())
        );
        let (engine, engine_ok) = match &self.engine {
            Some(status) => (status.label(), status.is_ok()),
            None => ("Engine: checking…".to_string(), true),
        };
        v_flex()
            .px_4()
            .py_2()
            .gap_0p5()
            .border_t_1()
            .border_color(theme.border)
            .text_sm()
            .child(div().child(target))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(
                        div()
                            .when(!engine_ok, |d| d.text_color(theme.danger))
                            .child(engine),
                    )
                    .when_some(self.renderer.clone(), |d, r| d.child(r))
                    .when(self.reduced_motion, |d| d.child("Reduced motion (no GPU)")),
            )
    }

    fn drop_zone(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let compact = !self.queue.is_empty();
        div()
            .id("drop-zone")
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .mx_4()
            .mt_3()
            .rounded_lg()
            .border_2()
            .border_dashed()
            .border_color(theme.border)
            .cursor_pointer()
            .map(|d| if compact { d.h(px(96.)) } else { d.flex_1() })
            .hover(|s| s.bg(theme.muted))
            .drag_over::<ExternalPaths>(|style, _, _, cx| {
                style
                    .bg(cx.theme().drop_target)
                    .border_color(cx.theme().primary)
            })
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Drop audio files here"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("or click to browse"),
            )
            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx)))
    }

    fn queue_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let has_done = self
            .queue
            .rows()
            .iter()
            .any(|r| matches!(r.state, RowState::Done { .. }));
        let has_pending = self.queue.pending_count() > 0;

        let rows = self
            .queue
            .rows()
            .iter()
            .map(|row| {
                let id = row.id;
                let dimmed = row.state == RowState::Waiting;
                let state: AnyElement = match &row.state {
                    RowState::Waiting => div().child("Waiting").into_any_element(),
                    // Without a GPU the spinner would redraw ~60 times a
                    // second on the CPU; show the step and elapsed time instead.
                    RowState::Measuring if self.reduced_motion => div()
                        .child(match row.phase_elapsed().as_secs() {
                            0 => "1/2 · Measuring…".to_string(),
                            _ => {
                                format!("1/2 · Measuring… {}", motion::elapsed(row.phase_elapsed()))
                            }
                        })
                        .into_any_element(),
                    RowState::Measuring => h_flex()
                        .gap_2()
                        .child(Spinner::new().small())
                        .child("1/2 · Measuring…")
                        .into_any_element(),
                    RowState::Normalizing { percent } => h_flex()
                        .gap_2()
                        .child(
                            div()
                                .w(px(80.))
                                .child(Progress::new(("progress", id)).value(*percent as f32)),
                        )
                        .child(format!("2/2 · Normalizing {percent}%"))
                        .into_any_element(),
                    RowState::Done {
                        before_lufs,
                        after_lufs,
                    } => div()
                        .text_color(theme.success)
                        .child(format!(
                            "Done · {} → {} LUFS",
                            fmt_lufs(*before_lufs),
                            fmt_lufs(*after_lufs)
                        ))
                        .into_any_element(),
                    RowState::Failed { reason, .. } => div()
                        .text_color(theme.danger)
                        .child(format!("Failed · {reason}"))
                        .into_any_element(),
                    RowState::Cancelled => div()
                        .text_color(theme.muted_foreground)
                        .child("Cancelled")
                        .into_any_element(),
                };

                let actions: AnyElement = match &row.state {
                    RowState::Done { .. } => Button::new(("reveal", id))
                        .small()
                        .outline()
                        .label("Reveal")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(row) = this.queue.row(id) {
                                println!("REVEAL path={:?}", row.path.display().to_string());
                                cx.reveal_path(&row.path);
                            }
                        }))
                        .into_any_element(),
                    RowState::Failed { .. } => h_flex()
                        .gap_1()
                        .child(
                            Button::new(("details", id))
                                .small()
                                .ghost()
                                .label(if row.details_open {
                                    "Hide details"
                                } else {
                                    "Details"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.queue.toggle_details(id);
                                    cx.notify();
                                })),
                        )
                        .child(retry_button(id, cx))
                        .into_any_element(),
                    RowState::Cancelled => retry_button(id, cx).into_any_element(),
                    _ => div().into_any_element(),
                };

                let detail = match &row.state {
                    RowState::Failed { detail, .. } if row.details_open => Some(detail.clone()),
                    _ => None,
                };

                v_flex()
                    .px_3()
                    .py_1p5()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .when(dimmed, |d| d.opacity(0.5))
                    .when(!row.highlight.is_zero(), |d| d.bg(theme.accent))
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .truncate()
                                            .child(row.file_name()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(row.path.display().to_string()),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .w(px(250.))
                                    .justify_end()
                                    .text_sm()
                                    .child(state),
                            )
                            .child(h_flex().flex_none().child(actions)),
                    )
                    .when_some(detail, |d, detail| {
                        d.child(
                            div()
                                .p_2()
                                .rounded_md()
                                .bg(theme.muted)
                                .text_xs()
                                .font_family("monospace")
                                .child(detail),
                        )
                    })
            })
            .collect::<Vec<_>>();

        v_flex()
            .flex_1()
            .min_h_0()
            .mx_4()
            .mt_3()
            .child(
                h_flex()
                    .gap_2()
                    .pb_2()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.queue.summary()),
                    )
                    .child(
                        Button::new("cancel-all")
                            .small()
                            .outline()
                            .label("Cancel all")
                            .disabled(!has_pending)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let n = this.queue.cancel_all();
                                println!("CANCEL_ALL cancelled={n}");
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("clear-completed")
                            .small()
                            .outline()
                            .label("Clear completed")
                            .disabled(!has_done)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.queue.clear_completed();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("open-folder")
                            .small()
                            .outline()
                            .label("Open output folder")
                            .on_click(cx.listener(|this, _, _, cx| this.open_output_folder(cx))),
                    ),
            )
            .child(
                div()
                    .id("queue-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .children(rows),
            )
    }

    fn settings_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let row = |label: &'static str, hint: &'static str| {
            v_flex()
                .gap_0p5()
                .child(div().font_weight(FontWeight::MEDIUM).child(label))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(hint),
                )
        };
        v_flex()
            .flex_1()
            .p_4()
            .gap_5()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Settings"))
            .child(
                h_flex()
                    .gap_4()
                    .justify_between()
                    .child(row("Loudness target", "Preset used for files dropped from now on."))
                    .child(div().w(px(240.)).child(Select::new(&self.preset))),
            )
            .child(
                h_flex()
                    .gap_4()
                    .justify_between()
                    .child(row("Custom target (LUFS)", "Used when the preset is Custom. −70 … −5."))
                    .child(div().w(px(160.)).child(NumberInput::new(&self.custom_lufs))),
            )
            .child(
                h_flex()
                    .gap_4()
                    .justify_between()
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(div().font_weight(FontWeight::MEDIUM).child("Name suffix"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("Saved as: song{}.wav", self.suffix_value)),
                            ),
                    )
                    .child(div().w(px(240.)).child(Input::new(&self.suffix))),
            )
            .child(
                h_flex()
                    .gap_4()
                    .justify_between()
                    .child(row(
                        "Notify when batch completes",
                        "Only when the window is not focused.",
                    ))
                    .child(
                        Switch::new("notify")
                            .checked(self.notify_enabled)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.notify_enabled = *checked;
                                println!("SETTING notify={checked}");
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Spike: values live in memory only. Changes apply immediately; there is no Save button."),
            )
    }
}

/// The demo files, created in the temp dir (they must exist for Reveal).
fn demo_files() -> Vec<PathBuf> {
    let dir = std::env::temp_dir().join("loudnorm-gpui-spike-demo");
    let names = [
        "tést 音楽 file (1).wav",
        "Ünïcödé — 日本語 mix.flac",
        "podcast episode 12.mp3",
        "привет мир.ogg",
        "broken recording.wav",
        "cancelled take.aiff",
    ];
    let _ = std::fs::create_dir_all(&dir);
    names
        .iter()
        .map(|n| {
            let p = dir.join(n);
            if !p.exists() {
                let _ = std::fs::write(&p, b"not audio, spike placeholder");
            }
            p
        })
        .collect()
}

fn retry_button(id: u64, cx: &mut Context<ShellView>) -> Button {
    Button::new(("retry", id))
        .small()
        .outline()
        .label("Retry")
        .on_click(cx.listener(move |this, _, window, cx| {
            let target = this.target_lufs();
            this.queue.retry(id, target);
            this.ensure_ticker(window, cx);
            cx.notify();
        }))
}

/// −14.0 with a real minus sign.
fn fmt_lufs(v: f32) -> String {
    let s = format!("{:.1}", v.abs());
    if v < 0.0 { format!("−{s}") } else { s }
}

/// Target for the status line: "−14", or "−18.5" when it has a fraction.
fn fmt_target(v: f32) -> String {
    let s = fmt_lufs(v);
    s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
}

impl Focusable for ShellView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.first_frame_logged {
            self.first_frame_logged = true;
            let exit = self.exit_after_first_frame;
            let this = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                startup::FIRST_FRAME_DONE.store(true, Ordering::SeqCst);
                let ms = START.get().map(|s| s.elapsed().as_millis()).unwrap_or(0);
                println!("FIRST_FRAME_MS={ms}");
                let specs = window.gpu_specs();
                let renderer = match &specs {
                    Some(s) => format!(
                        "Renderer: {} ({}{})",
                        s.device_name,
                        s.driver_name,
                        if s.is_software_emulated {
                            ", software"
                        } else {
                            ""
                        }
                    ),
                    None => "Renderer: n/a".to_string(),
                };
                println!("GPU {specs:?}");
                println!("APPEARANCE {:?}", window.appearance());
                let (reduced, reason) = motion::decide(specs.as_ref().map(|s| {
                    (
                        s.device_name.as_str(),
                        s.driver_name.as_str(),
                        s.is_software_emulated,
                    )
                }));
                println!("UI reduced_motion={reduced} ({reason})");
                this.update(cx, |this, cx| {
                    this.renderer = Some(renderer);
                    this.reduced_motion = reduced;
                    cx.notify();
                })
                .ok();
                if exit {
                    cx.quit();
                }
            });
        }

        let theme = cx.theme().clone();
        let on_settings = self.screen == Screen::Settings;
        let body: AnyElement = match self.screen {
            Screen::Settings => self.settings_view(cx).into_any_element(),
            Screen::Main => v_flex()
                .flex_1()
                .min_h_0()
                .child(self.drop_zone(cx))
                .when_some(self.notice.clone(), |d, notice| {
                    d.child(
                        div()
                            .mx_4()
                            .mt_2()
                            .text_sm()
                            .text_color(theme.warning)
                            .child(notice),
                    )
                })
                .when(!self.queue.is_empty(), |d| d.child(self.queue_view(cx)))
                .into_any_element(),
        };

        // gpui-component's Root already wraps this in `window_border()`
        // (client-side decorations on Wayland).
        v_flex()
            .id("root")
            .key_context("ShellView")
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            // Transparent until a file drag hovers, so the hover state
            // does not shift the layout.
            .border_2()
            .border_color(gpui_kit::transparent_black())
            .on_action(cx.listener(|this, _: &Quit, window, cx| {
                if this.request_close(window, cx) {
                    window.remove_window();
                }
            }))
            // The whole window is a drop target (handoff §3).
            .drag_over::<ExternalPaths>(|style, paths, _, cx| {
                if !HOVER_LOGGED.swap(true, Ordering::Relaxed) {
                    println!("HOVER paths={}", paths.paths().len());
                }
                style.border_color(cx.theme().primary)
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                HOVER_LOGGED.store(false, Ordering::Relaxed);
                this.add_paths(paths.paths(), "DROP", window, cx);
            }))
            .child(
                TitleBar::new()
                    .on_close_window(cx.listener(|this, _, window, cx| {
                        if this.request_close(window, cx) {
                            window.remove_window();
                        }
                    }))
                    .child(
                        h_flex()
                            .flex_1()
                            .justify_between()
                            .pr_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Loudnorm"),
                            )
                            .child(
                                Button::new("toggle-settings")
                                    .small()
                                    .ghost()
                                    .label(if on_settings { "Back" } else { "Settings" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.screen = match this.screen {
                                            Screen::Main => Screen::Settings,
                                            Screen::Settings => Screen::Main,
                                        };
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(body)
            .child(self.status_line(cx))
    }
}
