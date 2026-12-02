//! The settings screen (§4.1, §4.2): one screen, no tabs, no Save button.
//! Every change goes through [`LoudnormApp::update_settings`], which
//! sanitizes it (D-16) and autosaves after [`SAVE_DEBOUNCE`].

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, MaskPattern, NumberInput};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use loudnorm_core::settings::{
    Conflict, DEFAULT_SUFFIX, Naming, OutputFormat, SaveLocation, Settings, Target,
};

use super::{LoudnormApp, widgets};
use crate::view_model::{self, TARGET_CHOICES};

/// How long after the last change the settings are written.
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

/// The text fields of the settings screen. Their text is the user's draft;
/// the settings get the draft once it is valid.
pub struct SettingsForm {
    custom_lufs: Entity<InputState>,
    true_peak: Entity<InputState>,
    loudness_range: Entity<InputState>,
    suffix: Entity<InputState>,
    /// Why the suffix draft can't be used, shown in place of the preview.
    suffix_problem: Option<&'static str>,
    advanced_open: bool,
}

/// A number field's text: ASCII minus, no trailing ".0" (the field steps
/// and parses it).
fn number_text(v: f64) -> String {
    let s = format!("{v:.1}");
    s.strip_suffix(".0").map(str::to_owned).unwrap_or(s)
}

/// Characters a number field accepts while typing.
fn is_number_char(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, '-' | '−' | '.' | ',')
}

/// Keeps a number field and its setting in step: typing applies any
/// parseable value (a decimal comma counts as a dot and is shown as one);
/// on blur the field shows the value in effect, clamped by `sanitized()`.
fn watch_number(
    input: &Entity<InputState>,
    current: fn(&Settings) -> Option<f64>,
    apply: fn(&mut Settings, f64),
    subscriptions: &mut Vec<Subscription>,
    window: &mut Window,
    cx: &mut Context<LoudnormApp>,
) {
    subscriptions.push(
        cx.subscribe_in(input, window, move |this, state, e, window, cx| match e {
            InputEvent::Change => {
                let text = state.read(cx).value().to_string();
                let normalized = view_model::normalize_number_text(&text);
                if normalized != text {
                    state.update(cx, |st, cx| st.set_value(normalized.clone(), window, cx));
                }
                if let Some(v) = view_model::parse_number(&normalized) {
                    this.update_settings(cx, |s| apply(s, v));
                }
            }
            InputEvent::Blur => {
                if let Some(v) = current(&this.settings) {
                    state.update(cx, |st, cx| st.set_value(number_text(v), window, cx));
                }
            }
            _ => {}
        }),
    );
}

impl SettingsForm {
    pub fn new(
        s: &Settings,
        subscriptions: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<LoudnormApp>,
    ) -> Self {
        let custom = match s.target {
            Target::Custom(v) => v,
            other => other.lufs(),
        };
        let number = |value: f64,
                      step: f64,
                      min: f64,
                      max: f64,
                      window: &mut Window,
                      cx: &mut Context<LoudnormApp>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    // Not gpui-kit's number mask: it silently drops a decimal
                    // comma ("-18,5" became -185). Accept digits, signs and
                    // either separator; `watch_number` turns the comma into
                    // a dot as it is typed.
                    .mask_pattern(MaskPattern::None)
                    .validate(|text, _| text.chars().all(is_number_char))
                    .step(step)
                    .min(min)
                    .max(max)
                    .default_value(number_text(value))
            })
        };
        let custom_lufs = number(custom, 0.5, -70.0, -5.0, window, cx);
        let true_peak = number(s.true_peak_dbtp, 0.1, -9.0, 0.0, window, cx);
        let loudness_range = number(s.loudness_range, 1.0, 1.0, 50.0, window, cx);
        let suffix_text = match &s.naming {
            Naming::Suffix(x) => x.clone(),
            Naming::OverwriteOriginal => DEFAULT_SUFFIX.to_owned(),
        };
        let suffix = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(DEFAULT_SUFFIX)
                .default_value(suffix_text)
        });

        // Numbers: a parseable draft is applied (clamped by sanitized());
        // on blur the field shows the value in effect.
        watch_number(
            &custom_lufs,
            |s| match s.target {
                Target::Custom(v) => Some(v),
                _ => None,
            },
            |s, v| {
                if matches!(s.target, Target::Custom(_)) {
                    s.target = Target::Custom(v);
                }
            },
            subscriptions,
            window,
            cx,
        );
        watch_number(
            &true_peak,
            |s| Some(s.true_peak_dbtp),
            |s, v| s.true_peak_dbtp = v,
            subscriptions,
            window,
            cx,
        );
        watch_number(
            &loudness_range,
            |s| Some(s.loudness_range),
            |s, v| s.loudness_range = v,
            subscriptions,
            window,
            cx,
        );
        // The suffix: only a valid draft reaches the settings (D-19); on
        // blur an invalid draft gives way to the suffix in use, so the
        // field never shows something other than what is saved.
        subscriptions.push(cx.subscribe_in(
            &suffix,
            window,
            |this, state, e, window, cx| match e {
                InputEvent::Change => {
                    let draft = state.read(cx).value().to_string();
                    this.form.suffix_problem = view_model::suffix_problem(&draft);
                    if this.form.suffix_problem.is_none()
                        && matches!(this.settings.naming, Naming::Suffix(_))
                    {
                        this.update_settings(cx, |s| s.naming = Naming::Suffix(draft));
                    }
                    cx.notify();
                }
                InputEvent::Blur => this.settle_suffix(window, cx),
                _ => {}
            },
        ));

        Self {
            custom_lufs,
            true_peak,
            loudness_range,
            suffix,
            suffix_problem: None,
            advanced_open: false,
        }
    }
}

impl LoudnormApp {
    pub(super) fn settings_screen(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        div()
            .id("settings-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(600.))
                    .mx_auto()
                    .px_4()
                    .py_4()
                    .gap_4()
                    .child(self.loudness_section(cx))
                    .child(self.output_section(cx))
                    .child(self.behavior_section(cx))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        "Changes are saved as you make them and apply to files \
                                 dropped from now on.",
                    ))
                    .child(log_row(cx)),
            )
    }

    fn loudness_section(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.settings;
        let custom = matches!(s.target, Target::Custom(_));
        let advanced = self.form.advanced_open;
        widgets::section("Loudness", cx)
            .child(widgets::field(
                "Loudness target",
                Some("How loud every file is made, in LUFS.".into()),
                v_flex()
                    .gap_2()
                    .child(
                        RadioGroup::vertical("target")
                            .children(TARGET_CHOICES)
                            .selected_index(Some(view_model::target_index(&s.target)))
                            .on_change(cx.listener(|this, index: &usize, _, cx| {
                                let typed = view_model::parse_number(
                                    &this.form.custom_lufs.read(cx).value(),
                                );
                                let custom = typed.unwrap_or_else(|| this.settings.target.lufs());
                                let target = view_model::target_for_index(*index, custom);
                                this.update_settings(cx, |s| s.target = target);
                            })),
                    )
                    .when(custom, |d| {
                        d.child(number_row(&self.form.custom_lufs, "LUFS", "−70 to −5", cx))
                    }),
                cx,
            ))
            .child(
                h_flex().child(
                    Button::new("advanced")
                        .small()
                        .ghost()
                        .icon(if advanced {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .label("Advanced")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.form.advanced_open = !this.form.advanced_open;
                            cx.notify();
                        })),
                ),
            )
            .when(advanced, |d| {
                d.child(widgets::field(
                    "True peak ceiling",
                    Some("Peaks are kept at or below this level.".into()),
                    number_row(&self.form.true_peak, "dBTP", "−9 to 0", cx),
                    cx,
                ))
                .child(widgets::field(
                    "Loudness range",
                    Some("The target range passed to the loudness filter.".into()),
                    number_row(&self.form.loudness_range, "LU", "1 to 50", cx),
                    cx,
                ))
            })
    }

    fn output_section(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let s = &self.settings;
        let overwrite = s.naming == Naming::OverwriteOriginal;
        let folder = match &s.save_location {
            SaveLocation::Folder(f) => Some(f.clone()),
            SaveLocation::NextToOriginal => None,
        };
        let naming_hint: SharedString = match (overwrite, self.form.suffix_problem) {
            (false, Some(problem)) => problem.into(),
            _ => view_model::saved_as_preview(s).into(),
        };
        let naming_hint_color = if !overwrite && self.form.suffix_problem.is_some() {
            theme.warning
        } else {
            theme.muted_foreground
        };

        widgets::section("Output", cx)
            .child(widgets::field(
                "Save location",
                overwrite.then(|| "Replaced files stay where they are.".into()),
                v_flex()
                    .gap_2()
                    .child(
                        RadioGroup::vertical("save-location")
                            .children(["Next to the original", "In a folder"])
                            .selected_index(Some(usize::from(folder.is_some())))
                            .disabled(overwrite)
                            .on_change(cx.listener(|this, index: &usize, window, cx| {
                                if *index == 0 {
                                    this.update_settings(cx, |s| {
                                        s.save_location = SaveLocation::NextToOriginal;
                                    });
                                } else {
                                    this.choose_folder(window, cx);
                                }
                            })),
                    )
                    .when_some(folder, |d, folder| {
                        d.child(
                            h_flex()
                                .gap_2()
                                .pl_6()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(folder.display().to_string()),
                                )
                                .child(
                                    Button::new("choose-folder")
                                        .small()
                                        .outline()
                                        .icon(IconName::FolderOpen)
                                        .label("Choose…")
                                        .disabled(overwrite)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.choose_folder(window, cx);
                                        })),
                                ),
                        )
                    }),
                cx,
            ))
            .child(widgets::field(
                "File name",
                None,
                v_flex()
                    .gap_2()
                    .child(
                        RadioGroup::vertical("naming")
                            .children(["Add a suffix", "Replace the original"])
                            .selected_index(Some(usize::from(overwrite)))
                            .on_change(cx.listener(|this, index: &usize, window, cx| {
                                if *index == 0 {
                                    let draft = this.form.suffix.read(cx).value().to_string();
                                    let suffix = if view_model::suffix_problem(&draft).is_none() {
                                        draft
                                    } else {
                                        DEFAULT_SUFFIX.to_owned()
                                    };
                                    this.update_settings(cx, |s| s.naming = Naming::Suffix(suffix));
                                    this.settle_suffix(window, cx);
                                } else {
                                    this.confirm_overwrite(window, cx);
                                }
                            })),
                    )
                    .when(!overwrite, |d| {
                        d.child(
                            h_flex()
                                .pl_6()
                                .gap_3()
                                .child(div().w(px(200.)).child(Input::new(&self.form.suffix)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(naming_hint_color)
                                        .child(naming_hint.clone()),
                                ),
                        )
                    })
                    .when(overwrite, |d| {
                        d.child(
                            div()
                                .pl_6()
                                .text_xs()
                                .text_color(theme.warning)
                                .child(naming_hint),
                        )
                    }),
                cx,
            ))
            .child(widgets::field(
                "When the file already exists",
                view_model::conflict_hint(s).map(SharedString::from),
                RadioGroup::vertical("conflict")
                    .disabled(view_model::conflict_unused(s))
                    .child(Radio::new("counter").label(view_model::counter_choice(s)))
                    .child(Radio::new("overwrite").label("Overwrite it"))
                    .child(Radio::new("skip").label("Skip the file"))
                    .selected_index(Some(match s.on_conflict {
                        Conflict::RenameWithCounter => 0,
                        Conflict::Overwrite => 1,
                        Conflict::Skip => 2,
                    }))
                    .on_change(cx.listener(|this, index: &usize, _, cx| {
                        let c = match index {
                            1 => Conflict::Overwrite,
                            2 => Conflict::Skip,
                            _ => Conflict::RenameWithCounter,
                        };
                        this.update_settings(cx, |s| s.on_conflict = c);
                    })),
                cx,
            ))
            .child(widgets::field(
                "Format",
                Some("Lossy copies are never lower quality than the original.".into()),
                RadioGroup::vertical("format")
                    .children(["Same as the original", "Lossless (FLAC)"])
                    .selected_index(Some(usize::from(s.output_format == OutputFormat::Lossless)))
                    .on_change(cx.listener(|this, index: &usize, _, cx| {
                        let f = if *index == 1 {
                            OutputFormat::Lossless
                        } else {
                            OutputFormat::SameAsInput
                        };
                        this.update_settings(cx, |s| s.output_format = f);
                    })),
                cx,
            ))
    }

    fn behavior_section(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.settings;
        widgets::section("Behavior", cx)
            .child(switch_row(
                "start-on-drop",
                "Start on drop",
                "When off, dropped files wait until you press Start.",
                s.start_on_drop,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.update_settings(cx, |s| s.start_on_drop = on);
                }),
                cx,
            ))
            .child(switch_row(
                "notify",
                "Notify when a batch completes",
                "Only while Loudnorm is in the background.",
                s.notify_on_complete,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.update_settings(cx, |s| s.notify_on_complete = on);
                }),
                cx,
            ))
    }

    /// The folder picker for "In a folder". Cancelling keeps the old choice.
    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let chosen: Option<PathBuf> = match receiver.await {
                Ok(Ok(Some(mut paths))) if !paths.is_empty() => Some(paths.swap_remove(0)),
                Ok(Err(e)) => {
                    log::warn!("folder picker failed: {e:#}");
                    None
                }
                _ => None,
            };
            if let Some(folder) = chosen {
                log::info!("save folder {:?}", folder.display().to_string());
                this.update(cx, |this, cx| {
                    this.update_settings(cx, |s| s.save_location = SaveLocation::Folder(folder));
                })
                .ok();
            }
        })
        .detach();
    }

    /// "Replace the original" needs the D-35 warning confirmed first. The
    /// safe choice is the default: Enter and Esc keep the originals; only
    /// the "Replace originals" button switches the mode.
    fn confirm_overwrite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title(view_model::OVERWRITE_TITLE)
                .description(view_model::OVERWRITE_WARNING)
                // Enter (Confirm) only closes the dialog.
                .on_ok(|_, _, _| {
                    log::info!("overwrite original: kept the originals");
                    true
                })
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("keep-originals")
                                .primary()
                                .label(view_model::OVERWRITE_KEEP)
                                .on_click(|_, window, cx| {
                                    log::info!("overwrite original: kept the originals");
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("replace-originals")
                                .danger()
                                .label(view_model::OVERWRITE_CONFIRM)
                                .on_click(move |_, window, cx| {
                                    log::info!("overwrite original confirmed");
                                    this.update(cx, |this, cx| {
                                        this.update_settings(cx, |s| {
                                            s.naming = Naming::OverwriteOriginal;
                                        });
                                    })
                                    .ok();
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    /// An invalid suffix draft gives way to the suffix in use (on blur, and
    /// when the screen closes): the field shows what is saved.
    pub(super) fn settle_suffix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.suffix_problem.take().is_none() {
            return;
        }
        let saved = match &self.settings.naming {
            Naming::Suffix(x) => x.clone(),
            Naming::OverwriteOriginal => DEFAULT_SUFFIX.to_owned(),
        };
        self.form
            .suffix
            .update(cx, |st, cx| st.set_value(saved, window, cx));
        cx.notify();
    }
}

/// "Show log": the local log (decision 10) in the file manager, for bug
/// reports. The log stays on this computer.
fn log_row(cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let dir = crate::LOG_DIR.get().cloned().flatten();
    h_flex()
        .gap_2()
        .items_center()
        .child(
            Button::new("show-log")
                .small()
                .ghost()
                .icon(IconName::FolderOpen)
                .label("Show log")
                .disabled(dir.is_none())
                .on_click(move |_, _, cx| {
                    let Some(dir) = dir.clone() else {
                        return;
                    };
                    let file = dir.join(loudnorm_core::log::FILE_NAME);
                    log::info!("show log {:?}", file.display().to_string());
                    if file.is_file() {
                        cx.reveal_path(&file);
                    } else {
                        cx.open_with_system(&dir);
                    }
                }),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("A record of what the app did, kept on this computer only."),
        )
}

fn number_row(
    state: &Entity<InputState>,
    unit: &'static str,
    range: &'static str,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .gap_2()
        .child(div().w(px(150.)).child(NumberInput::new(state).small()))
        .child(div().text_sm().child(unit))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(range),
        )
}

fn switch_row(
    id: &'static str,
    label: &'static str,
    hint: &'static str,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .gap_4()
        .justify_between()
        .child(
            v_flex()
                .gap_0p5()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(hint),
                ),
        )
        .child(
            Switch::new(id)
                .checked(checked)
                .accessibility_label(label)
                .on_change(on_change),
        )
}
