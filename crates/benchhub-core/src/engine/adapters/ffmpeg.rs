//! FFmpeg score fallback for very short encodes.

use super::{BenchmarkAdapter, BoxFuture, FallbackResult};
use crate::models::BenchmarkProfile;
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

/// FFmpeg prints `fps=0.0` when encoding takes less than about half a second. The final progress
/// line still allows computing the rate: elapsed time is `time / speed`.
pub fn parse_ffmpeg_average_fps(output: &str) -> Option<f64> {
    static PROGRESS_RE: OnceLock<Regex> = OnceLock::new();
    let re = PROGRESS_RE.get_or_init(|| {
        Regex::new(r"frame=\s*(\d+) .*time=(\d+):(\d+):([\d.]+) .*speed=\s*([\d.e+]+)x")
            .expect("FFmpeg progress regex must compile")
    });
    let caps = re.captures_iter(output).last()?;
    let number = |index: usize| caps[index].parse::<f64>().ok();
    let clip_secs = number(2)? * 3600.0 + number(3)? * 60.0 + number(4)?;
    let fps = number(1)? * number(5)? / clip_secs;
    (fps.is_finite() && fps > 0.0).then_some(fps)
}

pub struct FfmpegAdapter;

impl BenchmarkAdapter for FfmpegAdapter {
    fn collect_fallback_output_with_context<'a>(
        &'a self,
        _runner_dir: &'a Path,
        captured_output: &'a str,
        _profile: &'a BenchmarkProfile,
        _version: &'a str,
        _regex: &'a Option<Regex>,
    ) -> BoxFuture<'a, FallbackResult> {
        Box::pin(async move {
            let Some(fps) = parse_ffmpeg_average_fps(captured_output) else {
                return FallbackResult::default();
            };
            FallbackResult {
                output_chunks: vec![format!(
                    "[BenchHub] The encode was too short for FFmpeg to report its speed; computed fps={:.1}. Use a longer clip for reliable results.\n",
                    fps
                )],
                score: Some(fps),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::BenchmarkEngine;

    #[test]
    fn short_encodes_get_a_computed_score() {
        let output = "frame=   30 fps=0.0 q=-1.0 Lsize=N/A time=00:00:01.00 bitrate=N/A speed=78.5x    \n[libx264] kb/s:1917.96\n";
        let fps = parse_ffmpeg_average_fps(output).unwrap();
        assert!((fps - 2355.0).abs() < 0.01, "{fps}");
        assert_eq!(parse_ffmpeg_average_fps("frame= 0 fps=0.0"), None);

        let manifest = include_str!("../../../../../benchmarks/ffmpeg.toml");
        let profile: BenchmarkProfile = toml::from_str(manifest).unwrap();
        let regex = profile.score_regex.unwrap();
        assert_eq!(BenchmarkEngine::extract_score(&regex, output), None);
        for (line, expected) in [
            ("fps=0.7 q=1", 0.7),
            ("fps= 22 q=1", 22.0),
            ("fps=103 q", 103.0),
        ] {
            assert_eq!(BenchmarkEngine::extract_score(&regex, line), Some(expected));
        }
    }
}
