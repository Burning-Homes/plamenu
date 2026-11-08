//! One bounded encoder, independently failing muxer outputs. No filesystem
//! pathname is interpolated into `FFmpeg`'s tee mini-language.
use super::InputFormat;
use crate::{config::Config, media_limits::FileSizeLimit, storage::LiveReplicaWriter};
use std::{io, path::Path};

#[expect(
    clippy::too_many_lines,
    reason = "Input and output FFmpeg options are order-sensitive"
)]
pub(super) fn encoder(
    config: &Config,
    output: &Path,
    format: InputFormat,
    segment_seconds: i32,
    list_size: i32,
    studio: plamenu_db::native_live::StudioOptions,
    replica: Option<&std::fs::File>,
) -> io::Result<tokio::process::Command> {
    let limit = FileSizeLimit {
        launcher: crate::media_limits::running_executable()?,
        bytes: config.native_video.max_upload_bytes(),
    };
    let mut command = crate::media_limits::command(Path::new(&config.ffmpeg_path), Some(&limit));
    command.current_dir(output);
    command.args(["-hide_banner", "-loglevel", "error", "-fflags", "+genpts"]);
    let transcode = studio.output_height > 0 || matches!(format, InputFormat::BrowserWebm);
    let demuxer = match format {
        InputFormat::Flv | InputFormat::HttpFlv => "flv",
        InputFormat::BrowserWebm => "matroska",
        InputFormat::BrowserMp4 => "mp4",
    };
    let threads = (std::thread::available_parallelism().map_or(1, usize::from)
        / (config.native_video.jobs * 2).max(1))
    .clamp(1, 8)
    .to_string();
    if transcode || studio.rendition_mask != 0 {
        command.args(["-filter_threads", "1", "-threads", &threads]);
    }
    if matches!(format, InputFormat::BrowserWebm) {
        command.args(["-re", "-analyzeduration", "1000000", "-probesize", "262144"]);
    }
    command.args([
        "-f", demuxer, "-i", "pipe:0", "-map", "0:v:0?", "-map", "0:a:0?",
    ]);
    if transcode {
        let (width, height, bitrate, buffer) = match studio.output_height {
            480 => (854, 480, "1200k", "2400k"),
            1080 => (1920, 1080, "4500k", "9000k"),
            _ => (1280, 720, "2500k", "5000k"),
        };
        let scale = format!(
            "scale=w='min({width},iw)':h='min({height},ih)':force_original_aspect_ratio=decrease:force_divisible_by=2"
        );
        command.args([
            "-vf",
            &scale,
            "-r",
            "30",
            "-fps_mode",
            "cfr",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-tune",
            "zerolatency",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &(segment_seconds * 30).to_string(),
            "-b:v",
            bitrate,
            "-maxrate",
            bitrate,
            "-bufsize",
            buffer,
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-threads",
            &threads,
        ]);
    } else {
        command.args(["-c", "copy"]);
    }
    let failure = if replica.is_some() {
        ":onfail=ignore"
    } else {
        ""
    };
    // Cover both committed windows and a bounded checkpoint/drain interval.
    // FFmpeg must not delete a segment still named by the durable snapshot.
    let deletion = if replica.is_some() {
        (list_size * 2).max(30 / segment_seconds + 3)
    } else {
        1
    };
    let slave = |prefix: &str| {
        let hls = format!(
            "hls_time={segment_seconds}:hls_list_size={list_size}:hls_delete_threshold={deletion}:hls_flags=delete_segments+omit_endlist+independent_segments+temp_file"
        );
        // The tee receives already-encoded packets. A video-only publisher
        // has no matching audio packets and FFmpeg drops just that slave.
        let mut outputs = format!(
            "[f=hls{failure}:{hls}:hls_segment_filename={prefix}segment%06d.ts]{prefix}index.m3u8|[select=a:f=hls:onfail=ignore:{hls}:hls_segment_filename={prefix}audio-segment%06d.ts]{prefix}audio.m3u8"
        );
        if studio.save_replay {
            use std::fmt::Write as _;
            write!(outputs, "|[f=mp4{failure}:movflags=+frag_keyframe+empty_moov+default_base_moof]{prefix}replay.mp4").expect("String write");
        }
        outputs
    };
    let mut tee = slave("");
    #[cfg(target_os = "linux")]
    if let Some(directory) = replica {
        use std::os::fd::AsRawFd;
        // Parent-owned descriptor, not /proc/self/fd: no unsafe pre-exec hook
        // or CLOEXEC race. Same-UID children resolve this immutable directory
        // handle; kernel parent-death protection stops them when it disappears.
        let alias = format!("/proc/{}/fd/{}/", std::process::id(), directory.as_raw_fd());
        tee.push('|');
        tee.push_str(&slave(&alias));
    }
    command.args(["-flags", "+global_header", "-f", "tee", &tee]);
    rendition_outputs(
        &mut command,
        studio.rendition_mask,
        &threads,
        segment_seconds,
        list_size,
        deletion,
        failure,
        replica,
    );
    Ok(command)
}

#[allow(clippy::too_many_arguments)]
fn rendition_outputs(
    command: &mut tokio::process::Command,
    mask: i32,
    threads: &str,
    segment_seconds: i32,
    list_size: i32,
    deletion: i32,
    failure: &str,
    replica: Option<&std::fs::File>,
) {
    for height in plamenu_db::native_live::rendition_heights(mask) {
        let (width, rate, buffer) = match height {
            360 => (640, "700k", "1400k"),
            480 => (854, "1200k", "2400k"),
            _ => (1280, "2500k", "5000k"),
        };
        let scale = format!(
            "scale={width}:{height}:force_original_aspect_ratio=decrease:force_divisible_by=2,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1"
        );
        command.args([
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-vf",
            &scale,
            "-r",
            "30",
            "-fps_mode",
            "cfr",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-tune",
            "zerolatency",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &(segment_seconds * 30).to_string(),
            "-sc_threshold",
            "0",
            "-b:v",
            rate,
            "-maxrate",
            rate,
            "-bufsize",
            buffer,
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-threads",
            threads,
        ]);
        let hls = |prefix: &str| {
            format!(
                "[f=hls{failure}:hls_time={segment_seconds}:hls_list_size={list_size}:hls_delete_threshold={deletion}:hls_flags=delete_segments+omit_endlist+independent_segments+temp_file:hls_segment_filename={prefix}{height}p-segment%06d.ts]{prefix}{height}p.m3u8"
            )
        };
        let mut outputs = hls("");
        #[cfg(target_os = "linux")]
        if let Some(dir) = replica {
            use std::os::fd::AsRawFd;
            outputs.push('|');
            outputs.push_str(&hls(&format!(
                "/proc/{}/fd/{}/",
                std::process::id(),
                dir.as_raw_fd()
            )));
        }
        command.args(["-flags", "+global_header", "-f", "tee", &outputs]);
    }
}

pub(super) async fn resource_state(
    config: &Config,
    primary: &Path,
    replica: Option<&LiveReplicaWriter>,
) -> (bool, bool, u64) {
    let floor =
        config.native_video.min_free_gib * crate::config::NativeVideoConfig::GIB + 8 * 1024 * 1024;
    let cap = config.native_video.max_upload_bytes();
    let ceiling = cap.saturating_sub((cap / 4).min(8 * 1024 * 1024));
    let mut healthy = false;
    let mut bytes = 0;
    for (directory, required) in std::iter::once((primary, floor))
        .chain(replica.map(|target| (target.directory.as_path(), floor.max(target.min_free_bytes))))
    {
        if replica.is_some_and(|target| target.directory == directory && !same_directory(target)) {
            continue;
        }
        healthy |=
            matches!(crate::storage::available_bytes(directory), Ok(free) if free >= required);
        if let Ok(meta) = tokio::fs::symlink_metadata(directory.join("replay.mp4")).await
            && meta.is_file()
        {
            bytes = bytes.max(meta.len());
        }
    }
    (!healthy, bytes >= ceiling, bytes)
}

fn same_directory(target: &LiveReplicaWriter) -> bool {
    let Ok(current) = std::fs::symlink_metadata(&target.directory) else {
        return false;
    };
    let Ok(opened) = target.directory_handle.metadata() else {
        return false;
    };
    if !current.is_dir() || current.file_type().is_symlink() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        current.dev() == opened.dev() && current.ino() == opened.ino()
    }
    #[cfg(not(unix))]
    {
        false
    }
}
