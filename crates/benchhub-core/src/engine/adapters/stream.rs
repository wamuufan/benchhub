//! STREAM memory bandwidth OpenMP compilation adapter.

use super::{compile_c_source, BenchmarkAdapter, BoxFuture};
use crate::engine::platform_env::is_dynamically_broken;
use anyhow::{bail, Result};
use std::collections::BTreeMap;
use std::path::Path;

/// Records the macros of a customized build; absent for the build made during installation.
const BUILD_STAMP: &str = ".stream-build";

/// Adapter that builds `stream` from `stream.c` when missing, dynamically broken, or when the
/// chosen settings require other compile-time macros.
pub struct StreamAdapter;

impl BenchmarkAdapter for StreamAdapter {
    fn prepare_runner_dir<'a>(&'a self, dir: &'a Path) -> BoxFuture<'a, Result<()>> {
        Box::pin(ensure_stream_runner(dir))
    }

    fn prepare_configured_run<'a>(
        &'a self,
        work_dir: &'a Path,
        env: &'a BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(ensure_stream_build(work_dir, env))
    }
}

/// Returns the `STREAM_ARRAY_SIZE` macro value matching the version directory name.
pub fn stream_array_size_for_dir(runner_dir: &Path) -> &'static str {
    let dir_name = runner_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if dir_name.contains("compact") {
        "20000000"
    } else if dir_name.contains("extended") {
        "160000000"
    } else {
        "80000000"
    }
}

/// Returns the Flatpak prebuilt STREAM binary path matching the version directory name.
pub fn flatpak_prebuilt_stream_for_dir(runner_dir: &Path) -> &'static str {
    match stream_array_size_for_dir(runner_dir) {
        "20000000" => "/app/bin/stream-compact",
        "160000000" => "/app/bin/stream-extended",
        _ => "/app/bin/stream-standard",
    }
}

/// Compile-time macros for the values in `env`, falling back to the defaults of `runner_dir`.
fn build_macros(runner_dir: &Path, env: &BTreeMap<String, String>) -> [String; 4] {
    let value = |key: &str, default: &str| {
        let value = env.get(key).map_or(default, String::as_str);
        // The values end up in C source, so only accept what the settings form can produce.
        let is_plain = !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric());
        if is_plain { value } else { default }.to_string()
    };
    [
        format!(
            "-DSTREAM_ARRAY_SIZE={}",
            value("STREAM_ARRAY_SIZE", stream_array_size_for_dir(runner_dir))
        ),
        format!("-DNTIMES={}", value("STREAM_NTIMES", "10")),
        format!("-DOFFSET={}", value("STREAM_OFFSET", "0")),
        format!("-DSTREAM_TYPE={}", value("STREAM_TYPE", "double")),
    ]
}

/// Rebuilds `stream` when the binary was compiled with other macros than the settings ask for.
async fn ensure_stream_build(runner_dir: &Path, env: &BTreeMap<String, String>) -> Result<()> {
    let default_macros = build_macros(runner_dir, &BTreeMap::new());
    let wanted = build_macros(runner_dir, env);
    let stamp_path = runner_dir.join(BUILD_STAMP);
    let current = tokio::fs::read_to_string(&stamp_path)
        .await
        .unwrap_or_else(|_| default_macros.join(" "));
    if current == wanted.join(" ") {
        return Ok(());
    }

    // Compile next to the working binary so that a failed build leaves it untouched.
    let new_binary = runner_dir.join("stream.new");
    let _ = tokio::fs::remove_file(&new_binary).await;
    let mut args = vec!["-O3", "-fopenmp", "-mcmodel=medium"];
    args.extend(wanted.iter().map(String::as_str));
    args.extend(["stream.c", "-o", "stream.new"]);
    compile_c_source(runner_dir, &args).await;
    if !tokio::fs::try_exists(&new_binary).await.unwrap_or(false) {
        bail!("These STREAM settings require rebuilding it with gcc (including OpenMP), which failed. Install gcc or restore the default array size, iterations, data type and offset.");
    }
    tokio::fs::rename(&new_binary, runner_dir.join("stream")).await?;
    if wanted == default_macros {
        let _ = tokio::fs::remove_file(&stamp_path).await;
    } else {
        tokio::fs::write(&stamp_path, wanted.join(" ")).await?;
    }
    Ok(())
}

/// Ensures `stream` exists and links cleanly in `runner_dir`, recompiling `stream.c` with OpenMP if needed.
pub async fn ensure_stream_runner(runner_dir: &Path) -> Result<()> {
    if !tokio::fs::try_exists(runner_dir).await.unwrap_or(false) {
        return Ok(());
    }

    let source_file = runner_dir.join("stream.c");
    let bin_path = runner_dir.join("stream");
    if !tokio::fs::try_exists(&source_file).await.unwrap_or(false) {
        return Ok(());
    }

    let needs_rebuild = if tokio::fs::try_exists(&bin_path).await.unwrap_or(false) {
        is_dynamically_broken(&bin_path)
    } else {
        true
    };

    if needs_rebuild {
        let macros = build_macros(runner_dir, &BTreeMap::new());
        tracing::info!(
            "Rebuilding stream runner in {:?} ({})",
            runner_dir,
            macros.join(" ")
        );
        let _ = tokio::fs::remove_file(runner_dir.join(BUILD_STAMP)).await;
        let mut args = vec!["-O3", "-fopenmp", "-mcmodel=medium"];
        args.extend(macros.iter().map(String::as_str));
        args.extend(["stream.c", "-o", "stream"]);
        compile_c_source(runner_dir, &args).await;

        if !tokio::fs::try_exists(&bin_path).await.unwrap_or(false)
            || is_dynamically_broken(&bin_path)
        {
            let prebuilt = Path::new(flatpak_prebuilt_stream_for_dir(runner_dir));
            if prebuilt.is_file() {
                tokio::fs::copy(prebuilt, &bin_path).await?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mut perms = tokio::fs::metadata(&bin_path).await?.permissions();
                    perms.set_mode(0o755);
                    tokio::fs::set_permissions(&bin_path, perms).await?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rebuilds_only_when_compile_time_settings_change() {
        if std::process::Command::new("gcc")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("stream");
        let stamp = dir.path().join(BUILD_STAMP);
        std::fs::write(
            dir.path().join("stream.c"),
            "#include <stdio.h>\nint main(void){printf(\"%d %d\", STREAM_ARRAY_SIZE, NTIMES);return 0;}\n",
        )
        .unwrap();
        std::fs::write(&bin, "installed").unwrap();

        let mut env = BTreeMap::from([("STREAM_ARRAY_SIZE".to_string(), "80000000".to_string())]);
        ensure_stream_build(dir.path(), &env).await.unwrap();
        assert_eq!(std::fs::read(&bin).unwrap(), b"installed");

        env.insert("STREAM_NTIMES".into(), "5".into());
        ensure_stream_build(dir.path(), &env).await.unwrap();
        let output = std::process::Command::new(&bin).output().unwrap();
        assert_eq!(output.stdout, b"80000000 5");
        assert!(stamp.exists());

        // Returning to the defaults rebuilds once more and forgets the customization.
        ensure_stream_build(dir.path(), &BTreeMap::new())
            .await
            .unwrap();
        let output = std::process::Command::new(&bin).output().unwrap();
        assert_eq!(output.stdout, b"80000000 10");
        assert!(!stamp.exists());

        // A failed build reports an error and keeps the previous binary.
        std::fs::write(dir.path().join("stream.c"), "broken").unwrap();
        assert!(ensure_stream_build(dir.path(), &env).await.is_err());
        assert!(bin.exists());
    }
}
