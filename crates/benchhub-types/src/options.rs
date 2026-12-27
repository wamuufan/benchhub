//! Per-benchmark settings declared in the TOML manifests.
//!
//! A manifest lists its `[[options]]` and an `args_template`. The GUI renders the options as a form
//! and the daemon turns the chosen values into a command line, both through the functions below, so
//! the preview shown to the user is exactly what gets executed.
//!
//! Template elements:
//! - `{id}` alone expands to the arguments of that option (possibly none),
//! - `{extra}` alone expands to the user's additional raw arguments,
//! - `{id}` inside a longer element is replaced by the raw option value,
//! - `{id:w}` / `{id:h}` select one side of a `WIDTHxHEIGHT` value.

use crate::models::{validate_custom_arg, BenchmarkProfile};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TOGGLE_ON: &str = "true";
pub const TOGGLE_OFF: &str = "false";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OptionKind {
    /// One of `choices`.
    #[default]
    Select,
    /// Integer between `min` and `max`; may be left empty when the default is empty.
    Number,
    /// `true` or `false`.
    Toggle,
    /// `WIDTHxHEIGHT`, suggested by `choices` but freely editable.
    Resolution,
    /// Absolute path of an existing, writable directory; empty selects the runner directory.
    Directory,
    /// Fixed by the manifest (usually per version) and never shown or changed.
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, Default)]
pub struct OptionChoice {
    pub value: String,
    #[serde(default)]
    pub label: Option<String>,
    /// Arguments for this choice when they differ from the option's `args`.
    #[serde(default)]
    pub args: Option<Vec<String>>,
}

impl OptionChoice {
    pub fn display_label(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, Default)]
pub struct BenchmarkOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub help: Option<String>,
    #[serde(default)]
    pub kind: OptionKind,
    /// Default value; empty means "let the tool decide" and emits no arguments.
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub choices: Vec<OptionChoice>,
    #[serde(default)]
    pub min: Option<i64>,
    #[serde(default)]
    pub max: Option<i64>,
    #[serde(default)]
    pub unit: Option<String>,
    /// Arguments emitted for a non-empty value (for toggles: when enabled). Without any, the plain
    /// value is emitted.
    #[serde(default)]
    pub args: Vec<String>,
    /// Arguments emitted by a disabled toggle.
    #[serde(default)]
    pub args_off: Vec<String>,
    /// Environment variables set for a non-empty value.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// The option only applies while every listed option has one of the given values.
    #[serde(default)]
    pub when: BTreeMap<String, Vec<String>>,
    /// Rarely needed option, shown in a separate section.
    #[serde(default)]
    pub advanced: bool,
    /// The value is a run time in seconds, which the automatic timeout must allow for.
    #[serde(default)]
    pub is_run_time: bool,
}

impl BenchmarkOption {
    /// Checks whether `value` is acceptable for this option.
    pub fn validate(&self, value: &str) -> Result<(), &'static str> {
        if value.is_empty() {
            let selectable =
                self.default.is_empty() || self.choices.iter().any(|c| c.value.is_empty());
            return if selectable {
                Ok(())
            } else {
                Err("a value is required")
            };
        }
        match self.kind {
            OptionKind::Hidden => Err("the option cannot be changed"),
            OptionKind::Select if self.choices.iter().any(|c| c.value == value) => Ok(()),
            OptionKind::Select => Err("unknown choice"),
            OptionKind::Toggle if matches!(value, TOGGLE_ON | TOGGLE_OFF) => Ok(()),
            OptionKind::Toggle => Err("must be true or false"),
            OptionKind::Number => {
                let number: i64 = value.parse().map_err(|_| "must be a whole number")?;
                let in_range = self.min.is_none_or(|min| number >= min)
                    && self.max.is_none_or(|max| number <= max);
                if in_range {
                    Ok(())
                } else {
                    Err("out of range")
                }
            }
            OptionKind::Resolution => match parse_resolution(value) {
                Some((w, h)) if (64..=16384).contains(&w) && (64..=16384).contains(&h) => Ok(()),
                _ => Err("must look like 1920x1080"),
            },
            OptionKind::Directory => {
                let is_clean = value.starts_with('/')
                    && !value.split('/').any(|part| part == "..")
                    && !value.chars().any(|c| c.is_control() || c == ':');
                if is_clean {
                    Ok(())
                } else {
                    Err("must be an absolute path without ':' or '..'")
                }
            }
        }
    }

    /// Label shown for `value`, preferring the matching choice.
    pub fn value_label<'a>(&'a self, value: &'a str) -> &'a str {
        self.choices
            .iter()
            .find(|c| c.value == value)
            .map_or(value, OptionChoice::display_label)
    }

    /// Arguments emitted for `value`, with `{value}` already replaced.
    fn args_for(&self, value: &str) -> Vec<String> {
        let choice_args = self
            .choices
            .iter()
            .find(|c| c.value == value)
            .and_then(|c| c.args.as_ref());
        let templates = match choice_args {
            Some(args) => args,
            None if self.kind == OptionKind::Toggle && value != TOGGLE_ON => &self.args_off,
            None if value.is_empty() => return Vec::new(),
            None if self.kind != OptionKind::Toggle && self.args.is_empty() => {
                return vec![value.to_string()];
            }
            None => &self.args,
        };
        templates
            .iter()
            .map(|template| template.replace("{value}", value))
            .collect()
    }
}

fn parse_resolution(value: &str) -> Option<(u32, u32)> {
    let (w, h) = value.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Settings a user stored for one benchmark version.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct BenchmarkConfig {
    /// Option values that differ from the manifest defaults.
    pub options: BTreeMap<String, String>,
    /// Additional raw arguments, separated by whitespace.
    pub extra_args: String,
}

impl BenchmarkConfig {
    pub fn is_empty(&self) -> bool {
        self.options.is_empty() && self.extra_args.trim().is_empty()
    }
}

/// Fully expanded launch parameters of a configured run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedRun {
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Total run time requested through the `is_run_time` options.
    pub run_time_secs: Option<u64>,
    /// Short description of everything that deviates from the defaults.
    pub summary: String,
}

impl BenchmarkProfile {
    /// Version actually used when `version` is left empty.
    pub fn effective_version<'a>(&'a self, version: &'a str) -> &'a str {
        if version.is_empty() {
            self.default_version
                .as_deref()
                .or(self.version.as_deref())
                .unwrap_or("")
        } else {
            version
        }
    }

    /// Key under which settings of this benchmark version are stored.
    pub fn config_key(&self, version: &str) -> String {
        format!("{}::{}", self.id, self.effective_version(version))
    }

    /// Default of `option` for `version`.
    pub fn option_default<'a>(&'a self, version: &str, option: &'a BenchmarkOption) -> &'a str {
        let version = self.effective_version(version);
        self.versions
            .iter()
            .find(|v| v.version == version)
            .and_then(|v| v.option_defaults.get(&option.id))
            .unwrap_or(&option.default)
    }

    /// Values of all options, falling back to the default where `chosen` is missing or invalid
    /// (e.g. after a manifest update).
    pub fn option_values(
        &self,
        version: &str,
        chosen: &BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        self.options
            .iter()
            .map(|opt| {
                let value = chosen
                    .get(&opt.id)
                    .map(String::as_str)
                    .filter(|v| opt.kind != OptionKind::Hidden && opt.validate(v).is_ok())
                    .unwrap_or_else(|| self.option_default(version, opt));
                (opt.id.clone(), value.to_string())
            })
            .collect()
    }

    /// Whether `option` has any effect together with the other `values`.
    pub fn is_option_active(
        &self,
        option: &BenchmarkOption,
        values: &BTreeMap<String, String>,
    ) -> bool {
        option.when.iter().all(|(id, allowed)| {
            let is_met = values.get(id).is_some_and(|value| allowed.contains(value));
            let parent = self.options.iter().find(|o| &o.id == id);
            is_met && parent.is_some_and(|parent| self.is_option_active(parent, values))
        })
    }

    /// Whether additional raw arguments reach the tool: either the template places them or the
    /// manifest declares no settings at all, in which case they are appended.
    pub fn accepts_extra_args(&self) -> bool {
        self.args_template.iter().any(|arg| arg == "{extra}")
            || (self.args_template.is_empty() && self.options.is_empty())
    }

    /// Validates `config` strictly and removes values that equal the defaults.
    pub fn normalize_config(
        &self,
        version: &str,
        config: &BenchmarkConfig,
    ) -> Result<BenchmarkConfig, String> {
        let mut options = BTreeMap::new();
        for (id, value) in &config.options {
            let option = self
                .options
                .iter()
                .find(|o| &o.id == id && o.kind != OptionKind::Hidden)
                .ok_or_else(|| format!("Unknown setting '{}'", id))?;
            let value = value.trim();
            option
                .validate(value)
                .map_err(|reason| format!("Invalid value for '{}': {}", option.label, reason))?;
            if value != self.option_default(version, option) {
                options.insert(id.clone(), value.to_string());
            }
        }
        for token in config.extra_args.split_whitespace() {
            if !self.accepts_extra_args() {
                return Err("This benchmark does not accept additional arguments".to_string());
            }
            validate_custom_arg(token)
                .map_err(|reason| format!("Unsafe argument '{}': {}", token, reason))?;
        }
        Ok(BenchmarkConfig {
            options,
            extra_args: config
                .extra_args
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        })
    }

    /// Expands `config` into the command line for `version`.
    pub fn resolve_run(&self, version: &str, config: &BenchmarkConfig) -> ResolvedRun {
        let values = self.option_values(version, &config.options);
        let extra: Vec<String> = config
            .extra_args
            .split_whitespace()
            .filter(|token| self.accepts_extra_args() && validate_custom_arg(token).is_ok())
            .map(str::to_string)
            .collect();

        let mut args = Vec::new();
        if self.args_template.is_empty() {
            args = self.for_version(version).run_args;
            args.extend(extra.iter().cloned());
        }
        for element in &self.args_template {
            let sole_id = element
                .strip_prefix('{')
                .and_then(|rest| rest.strip_suffix('}'));
            if sole_id == Some("extra") {
                args.extend(extra.iter().cloned());
            } else if let Some(option) =
                sole_id.and_then(|id| self.options.iter().find(|o| o.id == id))
            {
                if self.is_option_active(option, &values) {
                    let expanded = option.args_for(&values[&option.id]);
                    args.extend(expanded.iter().map(|arg| expand_inline(arg, &values)));
                }
            } else {
                args.push(expand_inline(element, &values));
            }
        }

        let mut env = BTreeMap::new();
        let mut run_time_secs = None;
        let mut summary = Vec::new();
        for option in &self.options {
            let value = &values[&option.id];
            if !self.is_option_active(option, &values) {
                continue;
            }
            if !value.is_empty() && !(option.kind == OptionKind::Toggle && value == TOGGLE_OFF) {
                for (key, template) in &option.env {
                    env.insert(key.clone(), template.replace("{value}", value));
                }
            }
            if option.is_run_time {
                if let Ok(secs) = value.parse::<u64>() {
                    run_time_secs = Some(run_time_secs.unwrap_or(0) + secs);
                }
            }
            if value != self.option_default(version, option) {
                let shown = if value.is_empty() { "auto" } else { value };
                summary.push(format!("{}={}", option.id, shown));
            }
        }
        summary.extend((!extra.is_empty()).then(|| extra.join(" ")));

        ResolvedRun {
            args,
            env,
            run_time_secs,
            summary: summary.join(", "),
        }
    }
}

/// Replaces `{id}`, `{id:w}` and `{id:h}` inside `text` with option values.
fn expand_inline(text: &str, values: &BTreeMap<String, String>) -> String {
    if !text.contains('{') {
        return text.to_string();
    }
    let mut out = text.to_string();
    for (id, value) in values {
        out = out.replace(&format!("{{{id}}}"), value);
        if let Some((w, h)) = value.split_once('x') {
            out = out.replace(&format!("{{{id}:w}}"), w);
            out = out.replace(&format!("{{{id}:h}}"), h);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::BenchmarkVersion;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn config(options: &[(&str, &str)], extra: &str) -> BenchmarkConfig {
        BenchmarkConfig {
            options: options
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            extra_args: extra.to_string(),
        }
    }

    fn sample() -> BenchmarkProfile {
        let choice = |value: &str| OptionChoice {
            value: value.to_string(),
            ..Default::default()
        };
        BenchmarkProfile {
            id: "demo".into(),
            default_version: Some("1".into()),
            versions: vec![BenchmarkVersion {
                version: "big".into(),
                option_defaults: BTreeMap::from([("size".to_string(), "3840x2160".to_string())]),
                ..Default::default()
            }],
            args_template: strings(&[
                "-s",
                "{size}",
                "{codec}",
                "{crf}",
                "{threads}",
                "{extra}",
                "-",
            ]),
            options: vec![
                BenchmarkOption {
                    id: "size".into(),
                    kind: OptionKind::Resolution,
                    default: "1920x1080".into(),
                    args: strings(&["-w={size:w}", "-h={size:h}"]),
                    ..Default::default()
                },
                BenchmarkOption {
                    id: "codec".into(),
                    default: "a".into(),
                    choices: vec![choice("a"), choice("b")],
                    args: strings(&["-c", "{value}"]),
                    ..Default::default()
                },
                BenchmarkOption {
                    id: "crf".into(),
                    kind: OptionKind::Number,
                    default: "23".into(),
                    min: Some(0),
                    max: Some(51),
                    args: strings(&["-crf", "{value}"]),
                    when: BTreeMap::from([("codec".to_string(), strings(&["a"]))]),
                    ..Default::default()
                },
                BenchmarkOption {
                    id: "threads".into(),
                    kind: OptionKind::Number,
                    min: Some(1),
                    args: strings(&["-t", "{value}"]),
                    env: BTreeMap::from([("THREADS".to_string(), "{value}".to_string())]),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn expands_defaults_versions_conditions_and_extra_arguments() {
        let profile = sample();
        let run = profile.resolve_run("", &BenchmarkConfig::default());
        assert_eq!(
            run.args,
            strings(&["-s", "-w=1920", "-h=1080", "-c", "a", "-crf", "23", "-"])
        );
        assert!(run.env.is_empty() && run.summary.is_empty());

        let run = profile.resolve_run("big", &config(&[("codec", "b"), ("threads", "4")], "-x 1"));
        assert_eq!(
            run.args,
            strings(&["-s", "-w=3840", "-h=2160", "-c", "b", "-t", "4", "-x", "1", "-"])
        );
        assert_eq!(run.env["THREADS"], "4");
        assert_eq!(run.summary, "codec=b, threads=4, -x 1");
    }

    #[test]
    fn normalization_drops_defaults_and_rejects_bad_input() {
        let profile = sample();
        let normalized = profile
            .normalize_config(
                "",
                &config(&[("crf", "23"), ("threads", " 8 ")], "  -a   -b "),
            )
            .unwrap();
        assert_eq!(normalized, config(&[("threads", "8")], "-a -b"));

        for bad in [
            config(&[("crf", "99")], ""),
            config(&[("crf", "")], ""),
            config(&[("codec", "c; rm")], ""),
            config(&[("size", "10x10")], ""),
            config(&[("nope", "1")], ""),
            config(&[], "a;b"),
        ] {
            assert!(profile.normalize_config("", &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn stale_stored_values_fall_back_to_defaults() {
        let run = sample().resolve_run("", &config(&[("crf", "abc"), ("gone", "1")], "$(x)"));
        assert_eq!(run, sample().resolve_run("", &BenchmarkConfig::default()));
    }

    #[test]
    fn directories_must_be_absolute_and_clean() {
        let option = BenchmarkOption {
            kind: OptionKind::Directory,
            ..Default::default()
        };
        assert!(option.validate("").is_ok());
        assert!(option.validate("/mnt/My Disk").is_ok());
        for bad in ["relative", "/a/../b", "/a:b", "/a\n"] {
            assert!(option.validate(bad).is_err(), "{bad:?}");
        }
    }
}
