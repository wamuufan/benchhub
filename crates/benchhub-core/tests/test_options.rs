//! Consistency checks for the settings declared in `benchmarks/*.toml`.

use benchhub_core::engine::BenchmarkEngine;
use benchhub_core::models::BenchmarkProfile;
use benchhub_types::{BenchmarkConfig, OptionKind, TOGGLE_OFF, TOGGLE_ON};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

fn manifests() -> Vec<BenchmarkProfile> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks");
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            toml::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        })
        .collect()
}

fn manifest(id: &str) -> BenchmarkProfile {
    manifests().into_iter().find(|p| p.id == id).unwrap()
}

fn config(options: &[(&str, &str)]) -> BenchmarkConfig {
    BenchmarkConfig {
        options: options
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        extra_args: String::new(),
    }
}

/// Validates `options` like the daemon does and returns the resulting command line.
fn command_line(id: &str, version: &str, options: &[(&str, &str)]) -> String {
    let profile = manifest(id);
    let config = profile.normalize_config(version, &config(options)).unwrap();
    profile.resolve_run(version, &config).args.join(" ")
}

#[test]
fn default_settings_reproduce_the_manifest_command() {
    let manifests = manifests();
    assert_eq!(manifests.len(), 12);
    for profile in &manifests {
        assert!(!profile.options.is_empty(), "{}", profile.id);
        assert!(!profile.versions.is_empty(), "{}", profile.id);
        let versions = profile.versions.iter().map(|v| v.version.as_str());
        for version in versions.chain([""]) {
            let run = profile.resolve_run(version, &BenchmarkConfig::default());
            assert_eq!(
                run.args,
                profile.for_version(version).run_args,
                "{} {version}",
                profile.id
            );
            assert_eq!(run.summary, "", "{} {version}", profile.id);
        }
    }
}

#[test]
fn option_definitions_are_consistent() {
    for profile in manifests() {
        let ids: HashSet<&str> = profile.options.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids.len(), profile.options.len(), "{}", profile.id);

        for option in &profile.options {
            let name = format!("{}.{}", profile.id, option.id);
            assert!(!option.label.is_empty(), "{name}");
            for (parent, values) in &option.when {
                let parent = profile.options.iter().find(|o| &o.id == parent);
                let parent = parent.unwrap_or_else(|| panic!("{name}: unknown parent"));
                for value in values.iter().filter(|_| parent.kind != OptionKind::Hidden) {
                    assert!(parent.validate(value).is_ok(), "{name}: {value}");
                }
            }
            if option.kind == OptionKind::Hidden {
                continue;
            }
            if option.kind == OptionKind::Toggle {
                assert!(!option.default.is_empty(), "{name} needs a default");
            }
            for version in &profile.versions {
                let default = profile.option_default(&version.version, option);
                assert!(option.validate(default).is_ok(), "{name}: '{default}'");
            }

            // Every option must reach the tool: on the command line or in the environment.
            let marker = format!("{{{}", option.id);
            let is_placed = profile
                .args_template
                .iter()
                .chain(profile.options.iter().flat_map(|o| {
                    let choice_args = o.choices.iter().filter_map(|c| c.args.as_ref()).flatten();
                    o.args.iter().chain(choice_args)
                }))
                .any(|arg| arg.contains(&marker));
            assert!(is_placed || !option.env.is_empty(), "{name} has no effect");
        }
        for version in &profile.versions {
            for id in version.option_defaults.keys() {
                assert!(ids.contains(id.as_str()), "{}: {id}", profile.id);
            }
        }
    }
}

#[test]
fn every_value_expands_without_leftover_placeholders() {
    for profile in manifests() {
        for option in &profile.options {
            let mut values: Vec<String> = option.choices.iter().map(|c| c.value.clone()).collect();
            match option.kind {
                OptionKind::Hidden => continue,
                OptionKind::Toggle => values.extend([TOGGLE_ON.into(), TOGGLE_OFF.into()]),
                OptionKind::Number => values.extend(
                    [option.min, option.max]
                        .iter()
                        .flatten()
                        .map(i64::to_string),
                ),
                OptionKind::Directory => values.push("/mnt/data disk".into()),
                OptionKind::Select | OptionKind::Resolution => {}
            }
            assert!(!values.is_empty(), "{}.{}", profile.id, option.id);

            // Satisfy the option's conditions so that its arguments are really produced.
            let mut chosen: BTreeMap<String, String> = option
                .when
                .iter()
                .filter(|(id, _)| {
                    let parent = profile.options.iter().find(|o| &o.id == *id);
                    parent.is_some_and(|parent| parent.kind != OptionKind::Hidden)
                })
                .map(|(id, allowed)| (id.clone(), allowed[0].clone()))
                .collect();
            for value in values {
                chosen.insert(option.id.clone(), value.clone());
                let config = BenchmarkConfig {
                    options: chosen.clone(),
                    extra_args: String::new(),
                };
                let name = format!("{}.{}={value}", profile.id, option.id);
                let config = profile
                    .normalize_config("", &config)
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
                let run = profile.resolve_run("", &config);
                for text in run.args.iter().chain(run.env.values()) {
                    assert!(
                        !text.is_empty() && !text.contains('{') && !text.contains('}'),
                        "{name}: {:?}",
                        run.args
                    );
                }
            }
        }
    }
}

/// Benchmark, version, chosen options and the expected command line.
type CommandCase = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
);

#[test]
fn settings_produce_the_expected_commands() {
    let cases: &[CommandCase] = &[
        (
            "7zip",
            "24.08",
            &[("threads", "4"), ("dictionary", "25"), ("passes", "3")],
            "b 3 -mmt=4 -md=25",
        ),
        (
            "ycruncher",
            "25M",
            &[("constant", "zeta(3)"), ("smt", "false"), ("threads", "8")],
            "pause:0 skip-warnings custom zeta(3) -dec:25m -hex:0 -noSMT -TD:8 -od:0",
        ),
        (
            "cray",
            "4K",
            &[("threads", "16"), ("scene", "scene")],
            "-i scene -s 3840x2160 -r 16 -t 16 -o /dev/null",
        ),
        (
            "ffmpeg",
            "",
            &[("codec", "libaom-av1"), ("source", "mandelbrot"), ("duration", "5")],
            "-y -f lavfi -i mandelbrot=size=1920x1080:rate=60 -t 5 -c:v libaom-av1 -cpu-used 6 -crf 30 -b:v 0 -row-mt 1 -f null -",
        ),
        (
            "fio",
            "Rand-Read-4K",
            &[("engine", "io_uring"), ("queue_depth", "32"), ("directory", "/mnt/My Disk")],
            "--name=rand_read_4k --size=256M --rw=randread --bs=4k --direct=1 --ioengine=io_uring --iodepth=32 --time_based --runtime=15 --directory=/mnt/My Disk --unlink=1 --filename=benchhub_fio_testfile",
        ),
        (
            "gravitymark",
            "opengl",
            &[("resolution", "2560x1440"), ("raytracing", "true")],
            "-temporal 1 -close 1 -sensors 1 -benchmark 1 -width 2560 -height 1440 -gl",
        ),
        (
            "geekbench",
            "",
            &[("test", "OpenCL"), ("gpu_device", "1")],
            "--gpu OpenCL --gpu-device-id 1 --upload",
        ),
        (
            "blender",
            "4.1 (LTS)",
            &[("scene", "classroom"), ("device", "CPU"), ("threads", "8")],
            "benchmark classroom --blender-version 4.1.0 --device-type CPU --threads 8 --json",
        ),
    ];
    for (id, version, options, expected) in cases {
        assert_eq!(command_line(id, version, options), *expected);
    }
}

#[test]
fn stream_settings_are_passed_through_the_environment() {
    let profile = manifest("stream");
    let config = config(&[("threads", "4"), ("iterations", "20")]);
    let run = profile.resolve_run("Compact", &config);
    assert!(run.args.is_empty());
    assert_eq!(run.env["OMP_NUM_THREADS"], "4");
    assert_eq!(run.env["STREAM_NTIMES"], "20");
    assert_eq!(run.env["STREAM_ARRAY_SIZE"], "20000000");
}

#[test]
fn fio_run_time_includes_the_warm_up() {
    let config = config(&[("runtime", "900"), ("ramp_time", "30")]);
    let run = manifest("fio").resolve_run("Seq-Read", &config);
    assert_eq!(run.run_time_secs, Some(930));
}

#[test]
fn llama_score_is_found_with_a_prefilled_context() {
    let output = "| llama | 1.12 MiB | 0.29 M | CPU | 8 | pp64 @ d256 | 14286.11 ± 0.00 |\n\
                  | llama | 1.12 MiB | 0.29 M | CPU | 8 | tg16 @ d256 | 4786.48 ± 0.00 |\n";
    let regex = manifest("llama-bench").score_regex.unwrap();
    assert_eq!(
        BenchmarkEngine::extract_score(&regex, output),
        Some(4786.48)
    );
}
