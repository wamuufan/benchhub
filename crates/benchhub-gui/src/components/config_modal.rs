//! Per-benchmark settings dialog.
//!
//! The form is generated from the options declared in the benchmark's manifest. Validation and the
//! command preview use the same code as the daemon, so the preview is what will be executed.

use super::icons::{Icon, IconKind};
use super::ModalShell;
use crate::i18n::{bench_name, t, translate_stress_version, Language};
use crate::option_i18n::option_text;
use crate::tauri_bridge;
use benchhub_types::{
    BenchmarkConfig, BenchmarkOption, BenchmarkProfile, OptionKind, ResolvedRun, TOGGLE_OFF,
    TOGGLE_ON,
};
use leptos::prelude::*;
use std::collections::BTreeMap;

/// Entry of the resolution preset list that stands for a freely typed value.
const CUSTOM_RESOLUTION: &str = "custom";

/// Benchmark version whose settings are being edited.
#[derive(Clone, Debug)]
pub struct ConfigTarget {
    pub profile: BenchmarkProfile,
    pub version: String,
}

/// Turns the raw form values into a config. Fields that are currently hidden by their conditions
/// cannot be corrected by the user, so invalid leftovers in them are dropped.
fn edited_config(
    profile: &BenchmarkProfile,
    values: &BTreeMap<String, String>,
    extra_args: &str,
) -> BenchmarkConfig {
    let options = profile
        .options
        .iter()
        .filter(|option| option.kind != OptionKind::Hidden)
        .filter_map(|option| {
            let value = values.get(&option.id)?.trim();
            let keep = profile.is_option_active(option, values) || option.validate(value).is_ok();
            keep.then(|| (option.id.clone(), value.to_string()))
        })
        .collect();
    BenchmarkConfig {
        options,
        extra_args: extra_args.to_string(),
    }
}

/// Formats a run as a shell-like command line.
fn command_preview(run_cmd: &str, run: &ResolvedRun) -> String {
    let quote = |text: &str| {
        let is_plain = !text.is_empty()
            && !text
                .chars()
                .any(|c| c.is_whitespace() || "'\"&|;<>()$`\\*?".contains(c));
        if is_plain {
            text.to_string()
        } else {
            format!("'{text}'")
        }
    };
    let env = run
        .env
        .iter()
        .map(|(key, value)| format!("{key}={}", quote(value)));
    env.chain([run_cmd.to_string()])
        .chain(run.args.iter().map(|arg| quote(arg)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Explains which values `option` accepts.
fn option_error_text(lang: Language, option: &BenchmarkOption) -> String {
    match option.kind {
        OptionKind::Number => match (option.min, option.max) {
            (Some(min), Some(max)) => {
                format!("{} ({min} – {max})", t(lang, "cfg_err_number"))
            }
            _ => t(lang, "cfg_err_number").to_string(),
        },
        OptionKind::Resolution => t(lang, "cfg_err_resolution").to_string(),
        OptionKind::Directory => t(lang, "cfg_err_directory").to_string(),
        _ => t(lang, "cfg_err_choice").to_string(),
    }
}

/// Default value as shown to the user.
fn default_label(lang: Language, option: &BenchmarkOption, default: &str) -> String {
    match option.kind {
        OptionKind::Toggle if default == TOGGLE_ON => t(lang, "cfg_on").to_string(),
        OptionKind::Toggle => t(lang, "cfg_off").to_string(),
        _ => match option.value_label(default) {
            "" => t(lang, "cfg_auto").to_string(),
            label => option_text(lang, label).to_string(),
        },
    }
}

#[component]
fn OptionField(
    lang: Language,
    option: BenchmarkOption,
    default: String,
    is_active: Memo<bool>,
    values: RwSignal<BTreeMap<String, String>>,
) -> impl IntoView {
    let id = StoredValue::new(option.id.clone());
    let value = Memo::new(move |_| {
        values.with(|all| id.with_value(|id| all.get(id).cloned().unwrap_or_default()))
    });
    let set_value = move |new_value: String| {
        values.update(|all| {
            all.insert(id.get_value(), new_value);
        });
    };

    let checked_option = option.clone();
    let has_error =
        Memo::new(move |_| is_active.get() && checked_option.validate(value.get().trim()).is_err());
    let error_text = option_error_text(lang, &option);
    let default_hint = format!(
        "{} {}",
        t(lang, "cfg_default"),
        default_label(lang, &option, &default)
    );
    let is_changed = Memo::new(move |_| value.get().trim() != default);

    let placeholder = match option.kind {
        OptionKind::Directory => t(lang, "cfg_dir_placeholder"),
        _ => t(lang, "cfg_auto"),
    };
    let choices: Vec<(String, String)> = option
        .choices
        .iter()
        .map(|choice| {
            let label = option_text(lang, choice.display_label()).to_string();
            (choice.value.clone(), label)
        })
        .collect();

    let text_input = move |class: &'static str, input_mode: &'static str| {
        view! {
            <input
                type="text"
                class=class
                inputmode=input_mode
                placeholder=placeholder
                class:invalid=move || has_error.get()
                prop:value=move || value.get()
                on:input=move |ev| set_value(event_target_value(&ev))
            />
        }
    };
    let control = match option.kind {
        OptionKind::Hidden => ().into_any(),
        OptionKind::Toggle => view! {
            <input
                type="checkbox"
                prop:checked=move || value.get() == TOGGLE_ON
                on:change=move |ev| {
                    let state = if event_target_checked(&ev) { TOGGLE_ON } else { TOGGLE_OFF };
                    set_value(state.to_string());
                }
            />
        }
        .into_any(),
        OptionKind::Select => view! {
            <select
                prop:value=move || value.get()
                on:change=move |ev| set_value(event_target_value(&ev))
            >
                {choices.into_iter().map(|(choice, label)| {
                    let is_selected = value.get_untracked() == choice;
                    view! { <option value=choice selected=is_selected>{label}</option> }
                }).collect_view()}
            </select>
        }
        .into_any(),
        OptionKind::Number => text_input("config-input-number", "numeric").into_any(),
        OptionKind::Directory => text_input("config-input-path", "text").into_any(),
        OptionKind::Resolution => {
            let presets: Vec<String> = choices.iter().map(|(choice, _)| choice.clone()).collect();
            let selected_preset = Memo::new(move |_| {
                let current = value.get();
                if presets.contains(&current) {
                    current
                } else {
                    CUSTOM_RESOLUTION.to_string()
                }
            });
            view! {
                <select
                    prop:value=move || selected_preset.get()
                    on:change=move |ev| {
                        let preset = event_target_value(&ev);
                        if preset != CUSTOM_RESOLUTION {
                            set_value(preset);
                        }
                    }
                >
                    {choices.into_iter().map(|(choice, label)| {
                        let own_value = choice.clone();
                        view! {
                            <option
                                value=choice
                                selected=move || selected_preset.get() == own_value
                            >
                                {label}
                            </option>
                        }
                    }).collect_view()}
                    <option
                        value=CUSTOM_RESOLUTION
                        selected=move || selected_preset.get() == CUSTOM_RESOLUTION
                    >
                        {t(lang, "cfg_custom_value")}
                    </option>
                </select>
                {text_input("config-input-resolution", "text")}
            }
            .into_any()
        }
    };

    view! {
        <div
            class="settings-row config-row"
            style:display=move || if is_active.get() { "" } else { "none" }
        >
            <div class="settings-info">
                <h4>{option_text(lang, &option.label).to_string()}</h4>
                {option.help.as_deref().map(|help| view! {
                    <p>{option_text(lang, help).to_string()}</p>
                })}
                {move || is_changed.get().then(|| view! {
                    <p class="config-default-hint">{default_hint.clone()}</p>
                })}
                {move || has_error.get().then(|| view! {
                    <p class="config-error">{error_text.clone()}</p>
                })}
            </div>
            <div class="inline-control">
                {control}
                {option.unit.as_deref().map(|unit| view! {
                    <span class="inline-control-label">{option_text(lang, unit).to_string()}</span>
                })}
            </div>
        </div>
    }
}

#[component]
fn ConfigForm(
    lang: Language,
    profile: BenchmarkProfile,
    version: String,
    target: RwSignal<Option<ConfigTarget>>,
    configs: RwSignal<BTreeMap<String, BenchmarkConfig>>,
    status_toast: RwSignal<Option<(String, bool)>>,
) -> impl IntoView {
    let saved = configs
        .with_untracked(|all| all.get(&profile.config_key(&version)).cloned())
        .unwrap_or_default();
    let values = RwSignal::new(profile.option_values(&version, &saved.options));
    let extra_args = RwSignal::new(saved.extra_args);
    let is_saving = RwSignal::new(false);
    let save_error = RwSignal::new(Option::<String>::None);

    let version_label = if profile.is_stress_test() {
        translate_stress_version(lang, &version)
    } else {
        version.clone()
    };
    let title = format!(
        "{} ({})",
        bench_name(lang, &profile.id, &profile.name),
        version_label
    );
    let accepts_extra_args = profile.accepts_extra_args();
    let run_cmd = profile.for_version(&version).run_cmd;

    let (advanced, basic): (Vec<_>, Vec<_>) = profile
        .options
        .iter()
        .filter(|option| option.kind != OptionKind::Hidden)
        .map(|option| {
            let default = profile.option_default(&version, option).to_string();
            (option.clone(), default)
        })
        .partition(|(option, _)| option.advanced);

    let profile = StoredValue::new(profile);
    let version = StoredValue::new(version);
    let render_fields = move |fields: Vec<(BenchmarkOption, String)>| {
        fields
            .into_iter()
            .map(|(option, default)| {
                let condition = option.clone();
                let is_active = Memo::new(move |_| {
                    values.with(|all| profile.with_value(|p| p.is_option_active(&condition, all)))
                });
                view! {
                    <OptionField
                        lang=lang
                        option=option
                        default=default
                        is_active=is_active
                        values=values
                    />
                }
            })
            .collect_view()
    };

    let checked_config = Memo::new(move |_| {
        profile.with_value(|p| {
            let edited = values.with(|all| extra_args.with(|extra| edited_config(p, all, extra)));
            version.with_value(|v| p.normalize_config(v, &edited))
        })
    });
    let preview = move || {
        checked_config.with(|config| {
            let config = config.as_ref().ok()?;
            let run = profile.with_value(|p| version.with_value(|v| p.resolve_run(v, config)));
            Some(command_preview(&run_cmd, &run))
        })
    };
    let forbidden_extra_arg = Memo::new(move |_| {
        extra_args.with(|extra| {
            extra
                .split_whitespace()
                .find(|token| !benchhub_types::is_safe_custom_arg(token))
                .map(|token| format!("{} '{}'", t(lang, "modal_args_forbidden"), token))
        })
    });

    let on_reset = move |_| {
        let defaults =
            profile.with_value(|p| version.with_value(|v| p.option_values(v, &BTreeMap::new())));
        values.set(defaults);
        extra_args.set(String::new());
        save_error.set(None);
    };
    let on_save = move |_| {
        let Ok(config) = checked_config.get_untracked() else {
            return;
        };
        is_saving.set(true);
        save_error.set(None);
        let id = profile.with_value(|p| p.id.clone());
        let key = profile.with_value(|p| version.with_value(|v| p.config_key(v)));
        let version = version.get_value();
        leptos::task::spawn_local(async move {
            match tauri_bridge::set_benchmark_config(&id, &version, &config).await {
                Ok(()) => {
                    configs.update(|all| {
                        if config.is_empty() {
                            all.remove(&key);
                        } else {
                            all.insert(key, config);
                        }
                    });
                    target.set(None);
                    status_toast.set(Some((t(lang, "custom_args_saved_msg").to_string(), false)));
                }
                Err(err) => {
                    is_saving.set(false);
                    save_error.set(Some(err));
                }
            }
        });
    };

    let header = view! { <h3>{t(lang, "modal_args_title")}</h3> }.into_any();
    let footer = view! {
        <button class="btn btn-secondary" on:click=on_reset>
            {t(lang, "cfg_reset")}
        </button>
        <div style="display: flex; gap: 0.75rem;">
            <button class="btn btn-secondary" on:click=move |_| target.set(None)>
                {t(lang, "modal_eula_cancel")}
            </button>
            <button
                class="btn btn-primary"
                disabled=move || is_saving.get() || checked_config.with(|config| config.is_err())
                on:click=on_save
            >
                {t(lang, "modal_args_apply")}
            </button>
        </div>
    }
    .into_any();
    let has_advanced = !advanced.is_empty();
    let advanced_open = saved_advanced_options(&advanced, &saved.options);

    view! {
        <ModalShell
            panel_class="modal-panel modal-panel-wide modal-panel-config"
            footer_style="justify-content: space-between;"
            header=header
            footer=footer
            on_close=Callback::new(move |_| target.set(None))
        >
            <div style="margin-bottom: 0.6rem;">
                <span class="badge badge-info">{title}</span>
            </div>
            <p class="config-intro">{t(lang, "modal_args_desc")}</p>

            <div class="config-section">{render_fields(basic)}</div>

            {has_advanced.then(|| view! {
                <details class="config-advanced" open=advanced_open>
                    <summary>{t(lang, "cfg_advanced")}</summary>
                    <div class="config-section">{render_fields(advanced)}</div>
                </details>
            })}

            {accepts_extra_args.then(|| view! {
                <div class="config-block">
                    <h4>{t(lang, "cfg_extra_label")}</h4>
                    <p>{t(lang, "cfg_extra_desc")}</p>
                    <input
                        type="text"
                        class="config-input-args"
                        placeholder=t(lang, "modal_args_placeholder")
                        class:invalid=move || forbidden_extra_arg.with(|err| err.is_some())
                        prop:value=move || extra_args.get()
                        on:input=move |ev| extra_args.set(event_target_value(&ev))
                    />
                    {move || forbidden_extra_arg.get().map(|err| view! {
                        <p class="config-error">{err}</p>
                    })}
                </div>
            })}

            <div class="config-block">
                <h4>{t(lang, "cfg_preview")}</h4>
                <code class="config-preview">
                    {move || preview().unwrap_or_else(|| t(lang, "cfg_preview_invalid").to_string())}
                </code>
            </div>

            {move || save_error.get().map(|err| view! {
                <div class="install-error-notice">
                    <Icon kind=IconKind::AlertTriangle size=14 />
                    " "
                    {err}
                </div>
            })}
        </ModalShell>
    }
}

/// Whether the advanced section contains a changed value and should therefore start unfolded.
fn saved_advanced_options(
    advanced: &[(BenchmarkOption, String)],
    saved: &BTreeMap<String, String>,
) -> bool {
    advanced
        .iter()
        .any(|(option, _)| saved.contains_key(&option.id))
}

/// Settings dialog for the benchmark version in `target`.
#[component]
pub fn BenchmarkConfigModal(
    target: RwSignal<Option<ConfigTarget>>,
    lang: RwSignal<Language>,
    configs: RwSignal<BTreeMap<String, BenchmarkConfig>>,
    status_toast: RwSignal<Option<(String, bool)>>,
) -> impl IntoView {
    view! {
        {move || target.get().map(|ConfigTarget { profile, version }| view! {
            <ConfigForm
                lang=lang.get()
                profile=profile
                version=version
                target=target
                configs=configs
                status_toast=status_toast
            />
        })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(id: &str, when: &[(&str, &str)]) -> BenchmarkOption {
        BenchmarkOption {
            id: id.into(),
            kind: OptionKind::Number,
            default: "5".into(),
            min: Some(1),
            max: Some(9),
            when: when
                .iter()
                .map(|(k, v)| (k.to_string(), vec![v.to_string()]))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn invalid_values_only_matter_in_visible_fields() {
        let profile = BenchmarkProfile {
            options: vec![number("mode", &[]), number("detail", &[("mode", "7")])],
            ..Default::default()
        };
        let values = |mode: &str| {
            BTreeMap::from([
                ("mode".to_string(), mode.to_string()),
                ("detail".to_string(), "x".to_string()),
            ])
        };
        let hidden = edited_config(&profile, &values("5"), "");
        assert!(profile.normalize_config("", &hidden).unwrap().is_empty());
        let visible = edited_config(&profile, &values("7"), "");
        assert!(profile.normalize_config("", &visible).is_err());
    }

    #[test]
    fn preview_quotes_arguments_and_shows_the_environment() {
        let run = ResolvedRun {
            args: vec!["--dir=/a b".into(), "zeta(3)".into(), "-t".into()],
            env: BTreeMap::from([("OMP_NUM_THREADS".to_string(), "4".to_string())]),
            ..Default::default()
        };
        assert_eq!(
            command_preview("./x", &run),
            "OMP_NUM_THREADS=4 ./x '--dir=/a b' 'zeta(3)' -t"
        );
    }
}
