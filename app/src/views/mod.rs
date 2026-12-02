//! The window. [`LoudnormApp`] is the root view: it owns the view model,
//! the settings and the queue handle, and finishes the launch sequence
//! (steps 5–8). Each screen renders in its own module.

mod already_running;
mod drop_fix;
mod main_screen;
mod rows;
mod settings_screen;
mod widgets;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::{ActiveTheme as _, TitleBar, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use loudnorm_core::engine::{EngineError, EngineInfo};
use loudnorm_core::queue::{Event, Queue};
use loudnorm_core::settings::{LoadOutcome, Settings, SettingsStore};
use tokio::sync::mpsc::UnboundedReceiver;

pub use already_running::AlreadyRunning;
use settings_screen::SettingsForm;

use crate::autosave::{Autosave, SaveResult};
use crate::backend::Backend;
use crate::view_model::{self, DropNotice, Effect, ViewModel};
use crate::{CloseSettings, KEY_CONTEXT, START, notify, platform};

/// How long the queue may take to stop its engines and delete partial
/// files when the app closes (§4.4).
const CLOSE_GRACE: Duration = Duration::from_secs(3);
/// Redraws per event burst: about 30 a second with a GPU, at most 2 with a
/// software renderer (reduced motion).
const EVENT_THROTTLE: Duration = Duration::from_millis(33);
const REDUCED_EVENT_THROTTLE: Duration = Duration::from_millis(500);
/// How long a duplicate drop highlights the existing row.
const HIGHLIGHT_FOR: Duration = Duration::from_millis(1600);
/// How long a drop notice stays.
const NOTICE_FOR: Duration = Duration::from_secs(10);
/// How long launch waits for the settings file before using defaults.
const SETTINGS_LOAD_WAIT: Duration = Duration::from_secs(3);
/// The UI latency probe's period while a batch runs.
const LATENCY_TICK: Duration = Duration::from_millis(50);

/// How late the UI thread ran its timers during a batch: a stall shows as
/// a late tick (§7 "the window stays responsive", measured in the real app).
#[derive(Debug, Default, Clone, Copy)]
struct Latency {
    ticks: u64,
    longest: Duration,
    over_100ms: u64,
}

struct LatencyProbe {
    started: Instant,
    stats: Rc<Cell<Latency>>,
    _task: Task<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Main,
    Settings,
}

/// The engine, as far as the app knows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EngineState {
    /// The launch self-check is running.
    Checking,
    Ready,
    /// The app-level error (§4.4), with the technical detail.
    Broken {
        detail: String,
    },
}

/// Files to queue, with the settings in effect when they were dropped.
struct PendingDrop {
    paths: Vec<PathBuf>,
    source: &'static str,
    /// The X11 window of a drop, to read its whole URI list.
    x11_window: Option<u32>,
    snapshot: Arc<Settings>,
}

pub struct LoudnormApp {
    focus: FocusHandle,
    /// The drop target is one tab stop: Enter or Space opens the picker.
    drop_focus: FocusHandle,
    screen: Screen,
    backend: Backend,
    queue: Option<Arc<Queue>>,
    engine: EngineState,
    engine_details_open: bool,
    vm: ViewModel,
    /// Drops that arrived before the queue existed (the self-check runs
    /// for a moment at launch).
    pending_drops: Vec<PendingDrop>,
    drop_notice: Option<DropNotice>,
    notice_generation: u64,
    scroll: ScrollHandle,
    /// No GPU: no spinner, elapsed counters instead, fewer redraws.
    reduced_motion: bool,
    /// A named monospace family for technical details.
    mono_font: SharedString,
    first_frame_seen: bool,
    elapsed_ticker: Option<Task<()>>,

    // Settings (§4.1, §4.2): the current values, autosaved.
    settings: Settings,
    autosave: Autosave,
    save_debounce: Option<Task<()>>,
    save_error: Option<String>,
    load_warning: Option<String>,
    form: SettingsForm,

    // Closing (§4.4).
    close_prompt_open: bool,
    closing: bool,

    /// Measures UI-thread stalls while a batch runs.
    latency: Option<LatencyProbe>,

    _subscriptions: Vec<Subscription>,
}

impl LoudnormApp {
    pub fn new(
        backend: Backend,
        exit_after: Option<Duration>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        widgets::apply_theme(window, cx);

        // Read on a thread since the start of launch (backend.rs); normally
        // done long before this.
        let loaded = match backend.settings.recv_timeout(SETTINGS_LOAD_WAIT) {
            Ok(loaded) => loaded,
            Err(_) => {
                log::warn!(
                    "settings: not read within {} s; using defaults",
                    SETTINGS_LOAD_WAIT.as_secs()
                );
                LoadOutcome {
                    settings: Settings::default(),
                    warnings: Vec::new(),
                }
            }
        };
        let store = SettingsStore::at_default_location();
        for w in &loaded.warnings {
            log::warn!("settings: {w} ({w:?})");
        }
        let load_warning = (!loaded.warnings.is_empty()).then(|| {
            let texts: Vec<String> = loaded.warnings.iter().map(ToString::to_string).collect();
            capitalize(&texts.join("; "))
        });
        let settings = loaded.settings;
        log::info!("settings loaded: {settings:?}");
        let (autosave, save_results) = Autosave::start(store);

        let mut subscriptions = vec![
            cx.observe_window_appearance(window, |_, window, cx| {
                log::info!("appearance {:?}", window.appearance());
                widgets::apply_theme(window, cx);
            }),
            // Drops after a key pressed during the drag (drop_fix).
            drop_fix::install(cx),
        ];
        // A click on the batch notification brings the window back.
        cx.on_system_notification_response(|response, cx| {
            log::info!("notification clicked ({})", response.tag);
            cx.activate(true);
        });
        let form = SettingsForm::new(&settings, &mut subscriptions, window, cx);

        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let this = Self {
            focus,
            // A tracked handle carries its own tab-stop flag (the element's
            // `tab_index` only applies to handles the element creates).
            drop_focus: cx.focus_handle().tab_stop(true),
            screen: Screen::Main,
            backend,
            queue: None,
            engine: EngineState::Checking,
            engine_details_open: false,
            vm: ViewModel::new(),
            pending_drops: Vec::new(),
            drop_notice: None,
            notice_generation: 0,
            scroll: ScrollHandle::new(),
            reduced_motion: false,
            mono_font: mono_font(cx),
            first_frame_seen: false,
            elapsed_ticker: None,
            settings,
            autosave,
            save_debounce: None,
            save_error: None,
            load_warning,
            form,
            close_prompt_open: false,
            closing: false,
            latency: None,
            _subscriptions: subscriptions,
        };
        this.listen_for_saves(save_results, window, cx);
        this.check_engine(window, cx);
        if let Some(delay) = exit_after {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(delay).await;
                log::info!("exit after {} s (--exit-after)", delay.as_secs());
                this.update_in(cx, |this, window, cx| this.quit_requested(window, cx))
                    .ok();
            })
            .detach();
        }
        this
    }

    // ---- launch steps 5–7 -----------------------------------------------------

    /// Step 5: the engine self-check, on the app's runtime.
    fn check_engine(&self, window: &mut Window, cx: &mut Context<Self>) {
        let engine = Arc::clone(&self.backend.engine);
        let check = self
            .backend
            .runtime
            .spawn(async move { engine.self_check().await });
        cx.spawn_in(window, async move |this, cx| {
            let result = check.await;
            this.update_in(cx, |this, window, cx| {
                this.engine_checked(result, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn engine_checked(
        &mut self,
        result: Result<Result<EngineInfo, EngineError>, tokio::task::JoinError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let error = match result {
            Ok(Ok(info)) => {
                log::info!(
                    "engine ok: ffmpeg {} at {}, ffprobe {} at {}",
                    info.ffmpeg_version,
                    info.ffmpeg.display(),
                    info.ffprobe_version,
                    info.ffprobe.display()
                );
                log::info!("engine launch check: {}", info.checks);
                None
            }
            Ok(Err(e)) => Some(self.backend.engine_error_detail(&e)),
            Err(e) => Some(self.backend.engine_error_detail(&e)),
        };
        if let Some(detail) = error {
            log::error!("engine broken: {detail}");
            self.engine = EngineState::Broken { detail };
            self.pending_drops.clear();
            cx.notify();
            return;
        }
        // Step 6: the queue, inside the app's runtime. Step 7: its events,
        // forwarded to this thread.
        let (queue, events) = self.backend.start_queue();
        self.queue = Some(Arc::clone(&queue));
        self.engine = EngineState::Ready;
        self.forward_events(events, window, cx);
        // Quits that bypass the close prompt (the macOS Dock and menu bar
        // quit, logout): GPUI gives this handler's future only 200 ms
        // (`SHUTDOWN_TIMEOUT`), too little for the queue to stop its engines
        // and delete partial files. So it waits here, blocking the UI
        // thread of an app that is quitting anyway, up to the close grace.
        // Whatever is still left (a hard kill, a logout that does not wait)
        // the journal sweep removes at the next launch (a10 acceptance
        // tests).
        let runtime = self.backend.runtime.handle().clone();
        cx.on_app_quit(move |this, _| {
            let started = Instant::now();
            let (done_tx, done) = std::sync::mpsc::channel();
            let queue = Arc::clone(&queue);
            runtime.spawn(async move {
                let _ = done_tx.send(queue.close(CLOSE_GRACE).await);
            });
            let clean = done.recv_timeout(CLOSE_GRACE + Duration::from_millis(500));
            log::info!(
                "quit: queue closed clean={} in {} ms",
                clean.unwrap_or(false),
                started.elapsed().as_millis()
            );
            this.flush_settings();
            async {}
        })
        .detach();
        for drop in std::mem::take(&mut self.pending_drops) {
            self.add_with(drop, window, cx);
        }
        cx.notify();
    }

    /// Step 7: applies queue events on the UI thread, a burst at a time.
    fn forward_events(
        &self,
        mut events: UnboundedReceiver<Event>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            // tokio's channels work on any executor.
            while let Some(first) = events.recv().await {
                let mut burst = vec![first];
                while let Ok(more) = events.try_recv() {
                    burst.push(more);
                }
                let Ok(throttle) =
                    this.update_in(cx, |this, window, cx| this.apply_events(burst, window, cx))
                else {
                    break;
                };
                cx.background_executor().timer(throttle).await;
            }
        })
        .detach();
    }

    fn apply_events(
        &mut self,
        events: Vec<Event>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Duration {
        let now = Instant::now();
        for event in events {
            log_event(&event);
            match self.vm.apply(event, now) {
                Some(Effect::Highlight {
                    id,
                    index,
                    generation,
                }) => {
                    self.scroll.scroll_to_item(index);
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(HIGHLIGHT_FOR).await;
                        this.update(cx, |this, cx| {
                            if this.vm.end_highlight(id, generation) {
                                cx.notify();
                            }
                        })
                        .ok();
                    })
                    .detach();
                }
                Some(Effect::EngineBroken) => {
                    let detail = self.vm.engine_broken().unwrap_or_default().to_owned();
                    self.engine = EngineState::Broken { detail };
                }
                Some(Effect::BatchFinished(summary)) => self.batch_finished(&summary, window, cx),
                None => {}
            }
        }
        if self.latency.is_none() && self.vm.rows().iter().any(|r| r.is_running()) {
            self.start_latency_probe(cx);
        }
        self.ensure_elapsed_ticker(window, cx);
        cx.notify();
        if self.reduced_motion {
            REDUCED_EVENT_THROTTLE
        } else {
            EVENT_THROTTLE
        }
    }

    /// The end of a batch: the latency numbers for the log, and the
    /// notification when it is due (§3 step 6).
    fn batch_finished(
        &mut self,
        summary: &loudnorm_core::queue::Summary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(probe) = self.latency.take() {
            let l = probe.stats.get();
            log::info!(
                "ui latency during the batch: {} ticks over {:.1} s, longest stall {} ms, \
                 {} over 100 ms",
                l.ticks,
                probe.started.elapsed().as_secs_f64(),
                l.longest.as_millis(),
                l.over_100ms
            );
        }
        let active = window.is_window_active();
        let notification = view_model::batch_notification(
            summary,
            self.settings.notify_on_complete,
            active,
            self.vm.engine_broken().is_some(),
            self.closing,
        );
        match notification {
            Some((title, body)) => notify::send(cx, title, &body),
            None => log::info!(
                "no notification (setting={}, window active={active}, engine broken={}, \
                 closing={})",
                self.settings.notify_on_complete,
                self.vm.engine_broken().is_some(),
                self.closing
            ),
        }
    }

    /// Ticks every 50 ms on the UI thread while a batch runs and records how
    /// late each tick ran: any stall of the UI thread shows up as a late
    /// tick.
    fn start_latency_probe(&mut self, cx: &mut Context<Self>) {
        if self.settings.notify_on_complete {
            // A batch is starting: on macOS, ask for notification permission
            // now, so the answer is in when it ends.
            notify::prepare();
        }
        let stats = Rc::new(Cell::new(Latency::default()));
        let shared = Rc::clone(&stats);
        let task = cx.spawn(async move |_, cx| {
            loop {
                let t0 = Instant::now();
                cx.background_executor().timer(LATENCY_TICK).await;
                let late = t0.elapsed().saturating_sub(LATENCY_TICK);
                let mut l = shared.get();
                l.ticks += 1;
                l.longest = l.longest.max(late);
                if late > Duration::from_millis(100) {
                    l.over_100ms += 1;
                }
                shared.set(l);
            }
        });
        self.latency = Some(LatencyProbe {
            started: Instant::now(),
            stats,
            _task: task,
        });
    }

    /// In reduced-motion mode, measuring rows show elapsed seconds: redraw
    /// once a second while any is on screen. (With a GPU, the spinner
    /// animates itself.)
    fn ensure_elapsed_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.reduced_motion || !self.vm.has_elapsed_counters() || self.elapsed_ticker.is_some()
        {
            return;
        }
        self.elapsed_ticker = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let more = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.vm.has_elapsed_counters()
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
            this.update(cx, |this, _| this.elapsed_ticker = None).ok();
        }));
    }

    // ---- drops ----------------------------------------------------------------

    /// Files dropped on the window or chosen in the picker.
    fn add_paths(
        &mut self,
        paths: Vec<PathBuf>,
        source: &'static str,
        x11_window: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || self.closing {
            return;
        }
        if matches!(self.engine, EngineState::Broken { .. }) {
            // The engine error replaces the drop target; nothing new starts.
            log::info!(
                "{source}: {} paths ignored, the engine is broken",
                paths.len()
            );
            return;
        }
        let drop = PendingDrop {
            paths,
            source,
            x11_window,
            // Decision 9: the settings in effect now go with these files.
            snapshot: Arc::new(self.settings.clone()),
        };
        if self.queue.is_none() {
            self.pending_drops.push(drop);
            return;
        }
        self.add_with(drop, window, cx);
    }

    /// Queues a drop. The file-system checks, the X11 list read and
    /// `Queue::add` run on the app's runtime, never on the UI thread; the
    /// result comes back for the notice.
    fn add_with(&mut self, drop: PendingDrop, window: &mut Window, cx: &mut Context<Self>) {
        let Some(queue) = self.queue.clone() else {
            return;
        };
        let held = !drop.snapshot.start_on_drop;
        let adding = self.backend.runtime.spawn_blocking(move || {
            let PendingDrop {
                paths,
                source,
                x11_window,
                snapshot,
            } = drop;
            log::info!("{source}: {} paths", paths.len());
            let paths = platform::complete_x11_drop(paths, x11_window);
            for p in &paths {
                log::info!(
                    "{source} path={:?} exists={} is_file={}",
                    p.display().to_string(),
                    p.exists(),
                    p.is_file()
                );
            }
            let result = queue.add(paths, snapshot);
            log::info!(
                "added accepted={} rejected={} duplicates={}",
                result.accepted.len(),
                result.rejected.len(),
                result.duplicates.len()
            );
            for r in &result.rejected {
                log::info!(
                    "rejected {:?}: {}",
                    r.path.display().to_string(),
                    r.reason.message()
                );
            }
            result
        });
        self.close_settings(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = match adding.await {
                Ok(result) => result,
                Err(e) => {
                    log::error!("adding files failed: {e}");
                    return;
                }
            };
            this.update_in(cx, |this, window, cx| {
                if held {
                    this.vm.mark_held(&result.accepted);
                }
                this.show_notice(view_model::drop_notice(&result), window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show_notice(
        &mut self,
        notice: Option<DropNotice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice_generation += 1;
        self.drop_notice = notice;
        if self.drop_notice.is_none() {
            return;
        }
        let generation = self.notice_generation;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(NOTICE_FOR).await;
            this.update(cx, |this, cx| {
                if this.notice_generation == generation {
                    this.drop_notice = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Click-to-browse: the system file picker, several files at once.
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
                    this.add_paths(paths, "browse", None, window, cx)
                })
                .ok();
            }
            Ok(Ok(None)) => log::info!("browse cancelled"),
            Ok(Err(e)) => log::warn!("file picker failed: {e:#}"),
            Err(_) => log::warn!("file picker closed without an answer"),
        })
        .detach();
    }

    // ---- screens --------------------------------------------------------------

    pub fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != Screen::Settings {
            log::info!("settings opened");
            self.screen = Screen::Settings;
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen == Screen::Settings {
            self.settle_suffix(window, cx);
            log::info!("settings closed");
            self.screen = Screen::Main;
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    // ---- settings -------------------------------------------------------------

    /// Every change goes through here: validated by `sanitized()` (D-16),
    /// kept, and autosaved after a short pause.
    fn update_settings(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Settings)) {
        let next = view_model::edited(&self.settings, edit);
        if next == self.settings {
            return;
        }
        self.settings = next;
        self.save_debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(settings_screen::SAVE_DEBOUNCE)
                .await;
            this.update(cx, |this, _| {
                this.save_debounce = None;
                this.autosave.save(this.settings.clone());
            })
            .ok();
        }));
        cx.notify();
    }

    fn listen_for_saves(
        &self,
        mut results: UnboundedReceiver<SaveResult>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            while let Some(result) = results.recv().await {
                let ok = this
                    .update(cx, |this, cx| {
                        this.save_error = result.err();
                        cx.notify();
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();
    }

    /// Saves a change still waiting for its debounce, and waits for it
    /// (quit handler only: it blocks the calling thread up to 2 s).
    fn flush_settings(&mut self) {
        if self.save_debounce.take().is_some() {
            self.autosave.save(self.settings.clone());
        }
        if !self.autosave.flush(Duration::from_secs(2)) {
            log::warn!("settings save did not finish before exit");
        }
    }

    /// The same without blocking: the receiver answers once the last save
    /// is written.
    fn flush_settings_later(&mut self) -> Option<std::sync::mpsc::Receiver<()>> {
        if self.save_debounce.take().is_some() {
            self.autosave.save(self.settings.clone());
        }
        self.autosave.flush_later()
    }

    // ---- closing (§4.4) -------------------------------------------------------

    fn busy_count(&self) -> usize {
        let broken = matches!(self.engine, EngineState::Broken { .. });
        self.queue
            .as_ref()
            .map_or(0, |q| view_model::rows_still_to_run(&q.summary(), broken))
    }

    /// The window's close request (close button, Alt+F4, the window
    /// manager). Never lets the platform close the window directly: the
    /// queue must be closed first.
    pub fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.quit_requested(window, cx);
        false
    }

    /// Quit (Cmd+Q, Ctrl+Q) or close: asks first while files are active or
    /// waiting; otherwise quits at once.
    pub fn quit_requested(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        let busy = self.busy_count();
        log::info!("close requested, busy={busy}");
        if busy == 0 {
            self.shut_down(window, cx);
            return;
        }
        if self.close_prompt_open {
            return;
        }
        self.close_prompt_open = true;
        // Not from inside the platform callback.
        cx.defer_in(window, move |this, window, cx| {
            this.ask_to_close(busy, window, cx)
        });
    }

    /// "Files are still processing" → Cancel files and close / Keep working.
    /// macOS and Windows: the native alert (NSAlert, TaskDialog). Linux: a
    /// themed in-window dialog, because GPUI's Linux fallback prompt ignores
    /// the theme and the keyboard. Enter confirms, Esc keeps working.
    fn ask_to_close(&mut self, busy: usize, window: &mut Window, cx: &mut Context<Self>) {
        const TITLE: &str = "Files are still processing";
        const CLOSE: &str = "Cancel files and close";
        const KEEP: &str = "Keep working";
        let detail = format!(
            "Closing Loudnorm cancels {busy} unfinished {}. Finished copies are kept.",
            if busy == 1 { "file" } else { "files" }
        );
        if cfg!(target_os = "linux") {
            let weak = cx.weak_entity();
            window.open_alert_dialog(cx, move |alert, _, _| {
                let (on_ok, on_cancel) = (weak.clone(), weak.clone());
                alert
                    .title(TITLE)
                    .description(detail.clone())
                    .confirm()
                    .ok_text(CLOSE)
                    .ok_variant(ButtonVariant::Danger)
                    .cancel_text(KEEP)
                    .on_ok(move |_, window, cx| {
                        on_ok
                            .update(cx, |this, cx| this.close_answered(true, window, cx))
                            .ok();
                        true
                    })
                    .on_cancel(move |_, window, cx| {
                        on_cancel
                            .update(cx, |this, cx| this.close_answered(false, window, cx))
                            .ok();
                        true
                    })
            });
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            TITLE,
            Some(&detail),
            &[CLOSE, KEEP],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let close = answer.await.ok() == Some(0);
            this.update_in(cx, |this, window, cx| {
                this.close_answered(close, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn close_answered(&mut self, close: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_prompt_open = false;
        log::info!(
            "close prompt answer={}",
            if close {
                "cancel files and close"
            } else {
                "keep working"
            }
        );
        if close {
            self.shut_down(window, cx);
        }
        cx.notify();
    }

    /// Step 8: closes the queue (cancel, wait up to 3 s for cleanup) before
    /// the runtime ends, then closes the window, which quits the app.
    fn shut_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.closing = true;
        // The settings file is written on its own thread; this waits for it
        // without blocking the UI thread.
        let saved = self.flush_settings_later();
        let settings_saved = cx.background_executor().spawn(async move {
            saved.is_some_and(|done| done.recv_timeout(Duration::from_secs(2)).is_ok())
        });
        cx.notify();
        let closing = self.queue.clone().map(|queue| {
            self.backend
                .runtime
                .spawn(async move { queue.close(CLOSE_GRACE).await })
        });
        cx.spawn_in(window, async move |_, cx| {
            if let Some(closing) = closing {
                let clean = closing.await.unwrap_or(false);
                log::info!("queue closed, clean={clean}");
            }
            if !settings_saved.await {
                log::warn!("settings save did not finish before exit");
            }
            cx.update(|window, _| window.remove_window()).ok();
        })
        .detach();
    }

    // ---- first frame ------------------------------------------------------------

    fn on_first_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.first_frame_seen {
            return;
        }
        self.first_frame_seen = true;
        let this = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            platform::FIRST_FRAME_DONE.store(true, Ordering::SeqCst);
            let ms = START.get().map_or(0, |s| s.elapsed().as_millis());
            let specs = window.gpu_specs();
            log::info!("first frame after {ms} ms; gpu {specs:?}");
            let (reduced, reason) = platform::reduced_motion(specs.as_ref().map(|s| {
                (
                    s.device_name.as_str(),
                    s.driver_name.as_str(),
                    s.is_software_emulated,
                )
            }));
            log::info!("reduced_motion={reduced} ({reason})");
            if reduced {
                // gpui-kit's own transitions and spinners stop too.
                set_reduce_motion_preference(ReduceMotionPreference::Reduce, cx);
            }
            this.update(cx, |this, cx| {
                this.reduced_motion = reduced;
                cx.notify();
            })
            .ok();
        });
    }

    // ---- rendering ----------------------------------------------------------------

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let on_settings = self.screen == Screen::Settings;
        TitleBar::new()
            .on_close_window(cx.listener(|this, _, window, cx| {
                this.quit_requested(window, cx);
            }))
            .child(
                h_flex()
                    .flex_1()
                    .justify_between()
                    .pr_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if on_settings { "Settings" } else { "Loudnorm" }),
                    )
                    .child(widgets::settings_toggle(on_settings, cx)),
            )
    }

    /// The status line (§3): the target and where files are saved.
    fn status_line(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .flex_none()
            .px_4()
            .py_2()
            .gap_3()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.status_bar)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(view_model::status_line(&self.settings)),
            )
            .when_some(self.save_error.clone(), |d, e| {
                d.child(
                    div()
                        .id("save-error")
                        .flex_none()
                        .max_w(px(280.))
                        .truncate()
                        .text_color(theme.warning)
                        .child(format!("Settings not saved: {e}")),
                )
            })
    }
}

impl Focusable for LoudnormApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for LoudnormApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.on_first_frame(window, cx);
        let theme = cx.theme().clone();
        let body: AnyElement = match self.screen {
            Screen::Main => self.main_screen(window, cx).into_any_element(),
            Screen::Settings => self.settings_screen(window, cx).into_any_element(),
        };
        let accepts_drops = !matches!(self.engine, EngineState::Broken { .. }) && !self.closing;
        v_flex()
            .id("root")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(cx.listener(|this, _: &CloseSettings, window, cx| {
                this.close_settings(window, cx);
            }))
            // The whole window is the drop target (§3, §4.1).
            .when(accepts_drops, |d| {
                d.on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    let x11_window = platform::x11_window_id(window);
                    this.add_paths(paths.paths().to_vec(), "drop", x11_window, window, cx);
                }))
            })
            // GPUI ignores file drags after a key press; see drop_fix.
            .child(drop_fix::external_drag_fix())
            .child(self.title_bar(cx))
            .child(
                // Files hovering anywhere over the window: a ring round the
                // body (the border is transparent otherwise, so nothing moves).
                div()
                    .id("body")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .border_2()
                    .border_color(transparent_black())
                    .when(accepts_drops, |d| {
                        d.drag_over::<ExternalPaths>(|style, _, _, cx| {
                            style.border_color(cx.theme().primary.opacity(0.6))
                        })
                    })
                    .child(body),
            )
            .child(self.status_line(cx))
            .when(self.closing, |d| d.child(widgets::closing_overlay(cx)))
    }
}

/// Logs what matters for the log and the end-to-end checks.
fn log_event(event: &Event) {
    match event {
        Event::Queued { id, path } => {
            log::info!("row {id} queued {:?}", path.display().to_string());
        }
        Event::Normalizing { id, percent } => log::debug!("row {id} normalizing {percent:.1}%"),
        Event::Done {
            id,
            before_lufs,
            after_lufs,
            after_tp,
            after_is_estimate,
            limited_by_peak,
            output,
            warnings,
        } => log::info!(
            "row {id} done before={before_lufs:.2} after={after_lufs:.2} tp={after_tp:.2} \
             estimate={after_is_estimate} limited={limited_by_peak} output={:?} warnings={warnings:?}",
            output.display().to_string()
        ),
        // Every failure with its kind, message and full detail (decision
        // 10), tag values removed (no file contents in the log).
        Event::Failed { id, kind, detail } => log::info!(
            "row {id} failed kind={kind:?} message={:?} detail={:?}",
            kind.message(),
            loudnorm_core::log::redact_detail(detail)
        ),
        Event::Summary(s) => log::debug!("summary {}", view_model::summary_text(s)),
        Event::BatchFinished { summary } => {
            log::info!("batch finished: {}", view_model::summary_text(summary));
        }
        Event::EngineBroken { detail } => log::error!(
            "engine broken during the batch: {}",
            loudnorm_core::log::redact_detail(detail)
        ),
        other => log::info!("{other:?}"),
    }
}

/// The monospace family for technical details. gpui-kit picks a named,
/// installed one (Menlo, Consolas, DejaVu Sans Mono…) and falls back to the
/// UI font; on Linux, also try the other common monospace families.
fn mono_font(cx: &App) -> SharedString {
    let theme_font = cx.theme().mono_font_family.clone();
    if theme_font.as_ref() != ".SystemUIFont" {
        return theme_font;
    }
    let installed = cx.text_system().all_font_names();
    [
        "Adwaita Mono",
        "Noto Sans Mono",
        "Liberation Mono",
        "Ubuntu Mono",
        "Source Code Pro",
        "Hack",
        "Noto Sans Mono CJK SC",
    ]
    .into_iter()
    .find(|f| installed.iter().any(|name| name == f))
    .map_or(theme_font, SharedString::from)
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
