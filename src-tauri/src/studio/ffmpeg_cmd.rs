use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use super::ffmpeg_fetch::configure_no_window;
use super::probe::{HdrKind, LadderRung};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoProfile {
    #[serde(rename = "sdr", alias = "sdr")]
    Sdr,
    #[serde(rename = "hdr_to_sdr", alias = "hdr_to_sdr")]
    HdrToSdr,
    #[serde(rename = "anime_10bit", alias = "anime10_bit")]
    Anime10Bit,
    #[serde(rename = "hevc", alias = "hevc")]
    Hevc,
    #[serde(rename = "fast_preview", alias = "fast_preview")]
    FastPreview,
    #[serde(rename = "single_1080p", alias = "single1080p")]
    Single1080p,
}

impl VideoProfile {
    #[allow(dead_code)]
    pub fn is_hevc(&self) -> bool {
        matches!(self, Self::Hevc)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoEncoder {
    Libx264,
    H264Nvenc,
    H264Qsv,
    H264Amf,
    Libx265,
    HevcNvenc,
    HevcQsv,
    HevcAmf,
}

impl VideoEncoder {
    pub fn from_str_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "h264_nvenc" => Self::H264Nvenc,
            "h264_qsv" => Self::H264Qsv,
            "h264_amf" => Self::H264Amf,
            "libx265" => Self::Libx265,
            "hevc_nvenc" => Self::HevcNvenc,
            "hevc_qsv" => Self::HevcQsv,
            "hevc_amf" => Self::HevcAmf,
            _ => Self::Libx264,
        }
    }

    pub fn as_ffmpeg_name(&self) -> &'static str {
        match self {
            Self::Libx264 => "libx264",
            Self::H264Nvenc => "h264_nvenc",
            Self::H264Qsv => "h264_qsv",
            Self::H264Amf => "h264_amf",
            Self::Libx265 => "libx265",
            Self::HevcNvenc => "hevc_nvenc",
            Self::HevcQsv => "hevc_qsv",
            Self::HevcAmf => "hevc_amf",
        }
    }

    pub fn is_hevc(&self) -> bool {
        matches!(
            self,
            Self::Libx265 | Self::HevcNvenc | Self::HevcQsv | Self::HevcAmf
        )
    }

    #[allow(dead_code)]
    pub fn codec_family(&self) -> &'static str {
        if self.is_hevc() { "hevc" } else { "h264" }
    }

    pub fn tag(&self) -> &'static str {
        if self.is_hevc() { "hvc1" } else { "avc1" }
    }
}

#[derive(Debug, Clone)]
pub struct VideoEncodeParams {
    pub input_path: String,
    pub out_dir: String,
    pub rung: LadderRung,
    pub encoder: VideoEncoder,
    pub profile: VideoProfile,
    pub hdr_kind: HdrKind,
    pub cfr_rational: String,
    pub segment_duration_sec: u32,
    pub has_zscale: bool,
    pub keep_10bit_hevc: bool,
    pub cpu_preset: String,
    pub src_is_10bit: bool,
}

/// Compute GOP frame count `ceil(fps * seg_sec)` aligned strictly to segment boundaries.
pub fn compute_gop_frames(cfr_rational: &str, segment_duration_sec: u32) -> u32 {
    let seg = segment_duration_sec.clamp(2, 12).max(1);
    let fps = super::probe::parse_frame_rate(cfr_rational).unwrap_or(24.0);
    (fps * seg as f64).ceil().max(1.0) as u32
}

/// Validate an FFmpeg frame-rate rational string (`24`, `24000/1001`) against filtergraph injection.
pub fn validate_cfr_rational(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Частота кадров (CFR) не задана".to_string());
    }
    let valid_uint = |s: &str, max_len: usize| -> Option<u32> {
        if s.is_empty() || s.len() > max_len || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u32>().ok().filter(|&v| v > 0)
    };
    if let Some((num_s, den_s)) = trimmed.split_once('/') {
        if valid_uint(num_s, 6).is_some() && valid_uint(den_s, 6).is_some() {
            return Ok(format!("{}/{}", num_s, den_s));
        }
        return Err(format!("Некорректное значение CFR: {raw}"));
    }
    if let Some(val) = valid_uint(trimmed, 6) {
        return Ok(val.to_string());
    }
    Err(format!("Некорректное значение CFR: {raw}"))
}

/// Build the exact `-vf` filtergraph for a video rung according to `spec-hls-compiler.md` §2.2.
pub fn build_video_filtergraph(params: &VideoEncodeParams) -> Result<String, String> {
    let w = params.rung.width;
    let h = params.rung.height;
    let cfr = validate_cfr_rational(&params.cfr_rational)?;
    let is_qsv = matches!(params.encoder, VideoEncoder::H264Qsv | VideoEncoder::HevcQsv);
    let is_hevc = params.encoder.is_hevc();

    let target_pix_fmt = if is_qsv {
        "nv12"
    } else if is_hevc && params.keep_10bit_hevc {
        if matches!(params.encoder, VideoEncoder::HevcNvenc) {
            "p010le"
        } else {
            "yuv420p10le"
        }
    } else {
        "yuv420p"
    };

    match params.profile {
        VideoProfile::HdrToSdr => {
            if !params.has_zscale {
                return Err(
                    "Для профиля HDR10 → SDR необходим FFmpeg с фильтром zscale (libzimg). Переустановите полную сборку FFmpeg."
                        .to_string(),
                );
            }
            let tin = match params.hdr_kind {
                HdrKind::Hlg => "arib-std-b67",
                _ => "smpte2084",
            };
            Ok(format!(
                "fps={cfr},zscale=w={w}:h={h}:filter=lanczos:tin={tin}:pin=bt2020:min=bt2020nc:rin=limited:t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=mobius:param=0.3:desat=2,zscale=t=bt709:m=bt709:p=bt709:r=tv:dither=ordered,format={target_pix_fmt},setsar=1"
            ))
        }
        VideoProfile::Anime10Bit => {
            let deband_part = if h <= 480 {
                "deband=1thr=0.022:2thr=0.022:3thr=0.022:4thr=0.022:range=20:blur=1:coupling=0.5,"
            } else {
                "deband=1thr=0.015:2thr=0.015:3thr=0.015:4thr=0.015:range=16:blur=1:coupling=0.5,"
            };

            if params.has_zscale {
                let dither = if params.keep_10bit_hevc && is_hevc {
                    ""
                } else {
                    ":dither=error_diffusion"
                };
                Ok(format!(
                    "fps={cfr},{deband_part}zscale=w={w}:h={h}:filter=lanczos:min=709:pin=709:tin=709:rin=limited:m=709:p=709:t=709:r=tv{dither},format={target_pix_fmt},setsar=1"
                ))
            } else {
                Ok(format!(
                    "fps={cfr},{deband_part}scale=w={w}:h={h}:flags=lanczos+accurate_rnd:in_color_matrix=auto:out_color_matrix=bt709:in_range=auto:out_range=tv,format={target_pix_fmt},setsar=1"
                ))
            }
        }
        VideoProfile::Sdr
        | VideoProfile::Hevc
        | VideoProfile::FastPreview
        | VideoProfile::Single1080p => {
            // Fast path for standard 8-bit SDR sources: SIMD swscale is 5–10x faster on CPU
            // than zscale + error_diffusion while producing identical BT.709 yuv420p output.
            if params.src_is_10bit && params.has_zscale {
                let dither = if params.keep_10bit_hevc && is_hevc {
                    ""
                } else {
                    ":dither=ordered"
                };
                Ok(format!(
                    "fps={cfr},zscale=w={w}:h={h}:filter=lanczos:min=709:pin=709:tin=709:rin=limited:m=709:p=709:t=709:r=tv{dither},format={target_pix_fmt},setsar=1"
                ))
            } else {
                Ok(format!(
                    "fps={cfr},scale=w={w}:h={h}:flags=lanczos+accurate_rnd+full_chroma_int:in_color_matrix=auto:out_color_matrix=bt709:in_range=auto:out_range=tv,format={target_pix_fmt},setsar=1"
                ))
            }
        }
    }
}

/// Build exact argv for encoding one video rung into fMP4 HLS v7 (video-only, timescale=90000).
pub fn build_video_hls_args(params: &VideoEncodeParams) -> Result<Vec<String>, String> {
    let filtergraph = build_video_filtergraph(params)?;
    let seg = params.segment_duration_sec.clamp(2, 12);
    let gop = compute_gop_frames(&params.cfr_rational, seg);
    let rung = &params.rung;
    let encoder = params.encoder;

    let level_str = compute_level(rung.height, &params.cfr_rational, encoder.is_hevc());

    let mut args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-nostdin".into(),
        "-i".into(),
        params.input_path.clone(),
        "-map".into(),
        "0:v:0".into(),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-vf".into(),
        filtergraph,
        "-fps_mode".into(),
        "cfr".into(),
        "-video_track_timescale".into(),
        "90000".into(),
        "-c:v".into(),
        encoder.as_ffmpeg_name().into(),
    ];

    match encoder {
        VideoEncoder::Libx264 => {
            let preset = if params.cpu_preset.is_empty() {
                "medium"
            } else {
                params.cpu_preset.as_str()
            };
            args.extend([
                "-profile:v".into(),
                "high".into(),
                "-level:v".into(),
                level_str,
                "-preset".into(),
                preset.into(),
            ]);
            if params.profile == VideoProfile::Anime10Bit {
                args.extend([
                    "-x264-params".into(),
                    "aq-mode=3:aq-strength=0.9:psy-rd=0.4,0:deblock=-1,-1".into(),
                ]);
            } else {
                args.extend([
                    "-x264-params".into(),
                    "aq-mode=3:aq-strength=0.9:deblock=-1,-1".into(),
                ]);
            }
            args.extend([
                "-b:v".into(),
                format!("{}k", rung.avg_kbps),
                "-maxrate".into(),
                format!("{}k", rung.maxrate_kbps),
                "-bufsize".into(),
                format!("{}k", rung.bufsize_kbps),
                "-g".into(),
                gop.to_string(),
                "-keyint_min".into(),
                gop.to_string(),
                "-sc_threshold".into(),
                "40".into(),
                "-bf".into(),
                "3".into(),
            ]);
        }
        VideoEncoder::H264Nvenc => {
            args.extend([
                "-profile:v".into(),
                "high".into(),
                "-level:v".into(),
                level_str,
                "-preset".into(),
                "p6".into(),
                "-tune".into(),
                "hq".into(),
                "-rc".into(),
                "vbr".into(),
                "-multipass".into(),
                "fullres".into(),
                "-cq".into(),
                "19".into(),
                "-b:v".into(),
                format!("{}k", rung.avg_kbps),
                "-maxrate".into(),
                format!("{}k", rung.maxrate_kbps),
                "-bufsize".into(),
                format!("{}k", rung.bufsize_kbps),
                "-spatial-aq".into(),
                "1".into(),
                "-temporal-aq".into(),
                "1".into(),
                "-aq-strength".into(),
                "8".into(),
                "-rc-lookahead".into(),
                "32".into(),
                "-g".into(),
                gop.to_string(),
                "-forced-idr".into(),
                "1".into(),
                "-bf".into(),
                "3".into(),
                "-b_ref_mode".into(),
                "middle".into(),
            ]);
        }
        VideoEncoder::H264Qsv => {
            args.extend([
                "-profile:v".into(),
                "high".into(),
                "-level:v".into(),
                level_str,
                "-preset".into(),
                "medium".into(),
                "-look_ahead".into(),
                "1".into(),
                "-b:v".into(),
                format!("{}k", rung.avg_kbps),
                "-maxrate".into(),
                format!("{}k", rung.maxrate_kbps),
                "-bufsize".into(),
                format!("{}k", rung.bufsize_kbps),
                "-g".into(),
                gop.to_string(),
                "-forced_idr".into(),
                "1".into(),
            ]);
        }
        VideoEncoder::H264Amf => {
            args.extend([
                "-profile:v".into(),
                "high".into(),
                "-level:v".into(),
                level_str,
                "-quality".into(),
                "quality".into(),
                "-rc".into(),
                "vbr_peak".into(),
                "-b:v".into(),
                format!("{}k", rung.avg_kbps),
                "-maxrate".into(),
                format!("{}k", rung.maxrate_kbps),
                "-bufsize".into(),
                format!("{}k", rung.bufsize_kbps),
                "-g".into(),
                gop.to_string(),
                "-header_insertion_mode".into(),
                "idr".into(),
                "-aud".into(),
                "1".into(),
            ]);
        }
        VideoEncoder::Libx265 => {
            let preset = if params.cpu_preset.is_empty() {
                "medium"
            } else {
                params.cpu_preset.as_str()
            };
            let hevc_prof = if params.keep_10bit_hevc {
                "main10"
            } else {
                "main"
            };
            let pix = if params.keep_10bit_hevc {
                "yuv420p10le"
            } else {
                "yuv420p"
            };
            args.extend([
                "-profile:v".into(),
                hevc_prof.into(),
                "-level-idc".into(),
                level_str,
                "-preset".into(),
                preset.into(),
                "-b:v".into(),
                format!("{}k", rung.avg_kbps),
                "-maxrate".into(),
                format!("{}k", rung.maxrate_kbps),
                "-bufsize".into(),
                format!("{}k", rung.bufsize_kbps),
                "-x265-params".into(),
                format!("keyint={gop}:min-keyint={gop}:scenecut=40:open-gop=0:repeat-headers=1:aq-mode=3:aq-strength=0.9:psy-rd=2.0,0.7:log-level=error"),
                "-pix_fmt".into(),
                pix.into(),
            ]);
        }
        VideoEncoder::HevcNvenc => {
            let hevc_prof = if params.keep_10bit_hevc {
                "main10"
            } else {
                "main"
            };
            let nvenc_pix = if params.keep_10bit_hevc {
                "p010le"
            } else {
                "yuv420p"
            };
            args.extend([
                "-profile:v".into(),
                hevc_prof.into(),
                "-tier".into(),
                "main".into(),
                "-level".into(),
                level_str,
                "-preset".into(),
                "p6".into(),
                "-tune".into(),
                "hq".into(),
                "-rc".into(),
                "vbr".into(),
                "-multipass".into(),
                "fullres".into(),
                "-cq".into(),
                "19".into(),
                "-b:v".into(),
                format!("{}k", rung.avg_kbps),
                "-maxrate".into(),
                format!("{}k", rung.maxrate_kbps),
                "-bufsize".into(),
                format!("{}k", rung.bufsize_kbps),
                "-spatial-aq".into(),
                "1".into(),
                "-temporal-aq".into(),
                "1".into(),
                "-aq-strength".into(),
                "9".into(),
                "-rc-lookahead".into(),
                "32".into(),
                "-g".into(),
                gop.to_string(),
                "-forced-idr".into(),
                "1".into(),
                "-bf".into(),
                "3".into(),
                "-b_ref_mode".into(),
                "middle".into(),
                "-pix_fmt".into(),
                nvenc_pix.into(),
            ]);
        }
        VideoEncoder::HevcQsv => {
            args.extend([
                "-profile:v".into(),
                "main".into(),
                "-level:v".into(),
                level_str,
                "-preset".into(),
                "medium".into(),
                "-look_ahead".into(),
                "1".into(),
                "-b:v".into(),
                format!("{}k", rung.avg_kbps),
                "-maxrate".into(),
                format!("{}k", rung.maxrate_kbps),
                "-bufsize".into(),
                format!("{}k", rung.bufsize_kbps),
                "-g".into(),
                gop.to_string(),
                "-forced_idr".into(),
                "1".into(),
                "-pix_fmt".into(),
                "nv12".into(),
            ]);
        }
        VideoEncoder::HevcAmf => {
            args.extend([
                "-profile:v".into(),
                "main".into(),
                "-level:v".into(),
                level_str,
                "-quality".into(),
                "quality".into(),
                "-rc".into(),
                "vbr_peak".into(),
                "-b:v".into(),
                format!("{}k", rung.avg_kbps),
                "-maxrate".into(),
                format!("{}k", rung.maxrate_kbps),
                "-bufsize".into(),
                format!("{}k", rung.bufsize_kbps),
                "-g".into(),
                gop.to_string(),
                "-header_insertion_mode".into(),
                "idr".into(),
                "-aud".into(),
                "1".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
            ]);
        }
    }

    let pix_fmt = match encoder {
        VideoEncoder::H264Qsv | VideoEncoder::HevcQsv => "nv12",
        VideoEncoder::HevcNvenc => {
            if params.keep_10bit_hevc { "p010le" } else { "yuv420p" }
        }
        VideoEncoder::Libx265 => {
            if params.keep_10bit_hevc { "yuv420p10le" } else { "yuv420p" }
        }
        _ => "yuv420p",
    };

    // Force BT.709 VUI (primaries/transfer/matrix/limited range) into fMP4 init.mp4;
    // without this bitstream filter FFmpeg drops color_primaries and color_transfer on fMP4 HLS.
    let vui_bsf = if encoder.is_hevc() {
        "hevc_metadata=colour_primaries=1:transfer_characteristics=1:matrix_coefficients=1:video_full_range_flag=0"
    } else {
        "h264_metadata=colour_primaries=1:transfer_characteristics=1:matrix_coefficients=1:video_full_range_flag=0"
    };

    args.extend([
        "-pix_fmt".into(),
        pix_fmt.into(),
        "-force_key_frames".into(),
        format!("expr:gte(t,n_forced*{seg})"),
        "-tag:v".into(),
        encoder.tag().into(),
        "-colorspace".into(),
        "bt709".into(),
        "-color_primaries".into(),
        "bt709".into(),
        "-color_trc".into(),
        "bt709".into(),
        "-color_range".into(),
        "tv".into(),
        "-bsf:v".into(),
        vui_bsf.into(),
        "-progress".into(),
        "pipe:1".into(),
        "-nostats".into(),
        "-f".into(),
        "hls".into(),
        "-hls_segment_type".into(),
        "fmp4".into(),
        "-hls_time".into(),
        seg.to_string(),
        "-hls_playlist_type".into(),
        "vod".into(),
        "-hls_flags".into(),
        "independent_segments".into(),
        "-hls_fmp4_init_filename".into(),
        "init.mp4".into(),
        "-hls_segment_filename".into(),
        Path::new(&params.out_dir)
            .join("seg_%05d.m4s")
            .to_string_lossy()
            .into_owned(),
        Path::new(&params.out_dir)
            .join("index.m3u8")
            .to_string_lossy()
            .into_owned(),
    ]);

    Ok(args)
}

fn compute_level(height: u32, cfr_rational: &str, hevc: bool) -> String {
    let fps = super::probe::parse_frame_rate(cfr_rational).unwrap_or(24.0);
    if hevc {
        match height {
            0..=240 => "3.0".to_string(),
            241..=480 => "3.1".to_string(),
            481..=720 => "4.0".to_string(),
            721..=1080 => {
                if fps > 31.0 { "4.2".to_string() } else { "4.1".to_string() }
            }
            1081..=1440 => "5.0".to_string(),
            _ => "5.1".to_string(),
        }
    } else {
        match height {
            0..=240 => "3.0".to_string(),
            241..=480 => "3.1".to_string(),
            481..=720 => "4.0".to_string(),
            721..=1080 => {
                if fps > 31.0 { "4.2".to_string() } else { "4.1".to_string() }
            }
            1081..=1440 => "5.0".to_string(),
            _ => "5.1".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioEncodeParams {
    pub input_path: String,
    pub audio_stream_index: usize,
    pub out_dir: String,
    pub target_duration_sec: f64,
    pub bitrate_kbps: u32,
    pub segment_duration_sec: u32,
    pub offset_ms: i32,
}

/// Build exact argv for an audio-only fMP4 HLS v7 track aligned to `target_duration_sec`.
/// Note: `params.audio_stream_index` MUST be the 0-based audio-only ordinal (`0:a:N`).
pub fn build_audio_hls_args(params: &AudioEncodeParams) -> Vec<String> {
    let dur = if params.target_duration_sec.is_finite() && params.target_duration_sec > 0.1 {
        params.target_duration_sec
    } else {
        1.0
    };
    let seg = params.segment_duration_sec.clamp(2, 30);
    let bitrate = params.bitrate_kbps.clamp(64, 320);

    let mut af_parts = Vec::new();
    if params.offset_ms > 0 {
        af_parts.push(format!("adelay={}:all=1", params.offset_ms));
        af_parts.push("aresample=async=1:first_pts=0".to_string());
    } else if params.offset_ms < 0 {
        let start_sec = (-params.offset_ms) as f64 / 1000.0;
        af_parts.push(format!("atrim=start={start_sec:.6}"));
        af_parts.push("asetpts=PTS-STARTPTS".to_string());
        af_parts.push("aresample=async=1:first_pts=0".to_string());
    } else {
        af_parts.push("aresample=async=1:first_pts=0".to_string());
    }
    af_parts.push(format!("apad=whole_dur={dur:.6}"));
    af_parts.push(format!("atrim=0:{dur:.6}"));

    vec![
        "-y".into(),
        "-hide_banner".into(),
        "-nostdin".into(),
        "-i".into(),
        params.input_path.clone(),
        "-map".into(),
        format!("0:a:{}", params.audio_stream_index),
        "-vn".into(),
        "-sn".into(),
        "-dn".into(),
        "-max_muxing_queue_size".into(),
        "2048".into(),
        "-af".into(),
        af_parts.join(","),
        "-ac".into(),
        "2".into(),
        "-ar".into(),
        "48000".into(),
        "-c:a".into(),
        "aac".into(),
        "-profile:a".into(),
        "aac_low".into(),
        "-b:a".into(),
        format!("{bitrate}k"),
        "-video_track_timescale".into(),
        "90000".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-nostats".into(),
        "-f".into(),
        "hls".into(),
        "-hls_segment_type".into(),
        "fmp4".into(),
        "-hls_time".into(),
        seg.to_string(),
        "-hls_playlist_type".into(),
        "vod".into(),
        "-hls_flags".into(),
        "independent_segments".into(),
        "-hls_fmp4_init_filename".into(),
        "init.mp4".into(),
        "-hls_segment_filename".into(),
        Path::new(&params.out_dir)
            .join("seg_%05d.m4s")
            .to_string_lossy()
            .into_owned(),
        Path::new(&params.out_dir)
            .join("index.m3u8")
            .to_string_lossy()
            .into_owned(),
    ]
}

/// Normalized progress sample parsed from FFmpeg `-progress pipe:1`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FfmpegProgressSample {
    pub out_time_sec: f64,
    pub frame: u64,
    pub fps: f64,
    pub speed: f64,
    pub bitrate_kbps: f64,
    pub done: bool,
}

/// Incremental parser for FFmpeg `-progress pipe:1` key=value lines.
/// Strictly prefers `out_time_us` (microseconds) over `out_time` to avoid legacy `out_time_ms` unit bugs.
#[derive(Debug, Default, Clone)]
pub struct ProgressPipeParser {
    current: FfmpegProgressSample,
}

impl ProgressPipeParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one line from stdout. Returns `Some(sample)` when a `progress=...` boundary is reached.
    pub fn feed_line(&mut self, line: &str) -> Option<FfmpegProgressSample> {
        let trimmed = line.trim();
        let (key, val) = trimmed.split_once('=')?;
        match key {
            "out_time_us" => {
                if let Ok(us) = val.trim().parse::<i64>() {
                    if us >= 0 {
                        self.current.out_time_sec = us as f64 / 1_000_000.0;
                    }
                }
            }
            "out_time" => {
                // Fallback only if out_time_us hasn't already populated a positive value
                if self.current.out_time_sec <= 0.0 {
                    if let Some(sec) = parse_hhmmss_micros(val.trim()) {
                        self.current.out_time_sec = sec;
                    }
                }
            }
            "fps" => {
                if let Ok(v) = val.trim().parse::<f64>() {
                    if v.is_finite() && v >= 0.0 {
                        self.current.fps = v;
                    }
                }
            }
            "speed" => {
                let cleaned = val.trim().trim_end_matches('x');
                if let Ok(v) = cleaned.parse::<f64>() {
                    if v.is_finite() && v >= 0.0 {
                        self.current.speed = v;
                    }
                }
            }
            "bitrate" => {
                self.current.bitrate_kbps = parse_bitrate_kbps(val.trim());
            }
            "frame" => {
                if let Ok(f) = val.trim().parse::<u64>() {
                    self.current.frame = f;
                }
            }
            "progress" => {
                let done = val.trim() == "end";
                self.current.done = done;
                let snapshot = self.current.clone();
                if done {
                    self.current = FfmpegProgressSample::default();
                }
                return Some(snapshot);
            }
            _ => {}
        }
        None
    }
}

pub fn parse_hhmmss_micros(s: &str) -> Option<f64> {
    let mut parts = s.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let sec: f64 = parts.next()?.parse().ok()?;
    if h < 0.0 || m < 0.0 || sec < 0.0 {
        return None;
    }
    Some(h * 3600.0 + m * 60.0 + sec)
}

fn parse_bitrate_kbps(s: &str) -> f64 {
    if s.is_empty() || s.eq_ignore_ascii_case("N/A") {
        return 0.0;
    }
    if let Some(num) = s.strip_suffix("kbits/s").or_else(|| s.strip_suffix("kbits")) {
        return num.trim().parse::<f64>().unwrap_or(0.0);
    }
    if let Some(num) = s.strip_suffix("Mbits/s").or_else(|| s.strip_suffix("Mbits")) {
        return num.trim().parse::<f64>().unwrap_or(0.0) * 1000.0;
    }
    0.0
}

/// Kill a running ffmpeg process and its entire child process tree (essential on Windows).
pub fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_no_window(&mut cmd);
        let _ = cmd.status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_parser_prefers_out_time_us_and_handles_end() {
        let mut parser = ProgressPipeParser::new();
        assert!(parser.feed_line("frame=240").is_none());
        assert!(parser.feed_line("fps=119.8").is_none());
        assert!(parser.feed_line("bitrate=5120.4kbits/s").is_none());
        assert!(parser.feed_line("out_time_us=10000000").is_none());
        assert!(parser.feed_line("out_time=00:00:10.000000").is_none());
        assert!(parser.feed_line("speed=4.99x").is_none());

        let sample = parser.feed_line("progress=continue").unwrap();
        assert_eq!(sample.frame, 240);
        assert!((sample.out_time_sec - 10.0).abs() < 1e-6);
        assert!((sample.fps - 119.8).abs() < 1e-3);
        assert!((sample.speed - 4.99).abs() < 1e-3);
        assert!((sample.bitrate_kbps - 5120.4).abs() < 1e-3);
        assert!(!sample.done);

        let end = parser.feed_line("progress=end").unwrap();
        assert!(end.done);
    }

    #[test]
    fn builds_valid_fmp4_hls_v7_argv_for_all_profiles() {
        let rung = LadderRung {
            name: "1080p".to_string(),
            width: 1920,
            height: 1080,
            avg_kbps: 5000,
            maxrate_kbps: 6250,
            bufsize_kbps: 10000,
            codec_family: "h264",
        };

        // SDR NVENC (8-bit SDR uses fast SIMD scale path)
        let sdr_args = build_video_hls_args(&VideoEncodeParams {
            input_path: "C:/video.mkv".into(),
            out_dir: "C:/tmp/v/1080p".into(),
            rung: rung.clone(),
            encoder: VideoEncoder::H264Nvenc,
            profile: VideoProfile::Sdr,
            hdr_kind: HdrKind::Sdr,
            cfr_rational: "24000/1001".into(),
            segment_duration_sec: 8,
            has_zscale: true,
            keep_10bit_hevc: false,
            cpu_preset: "medium".into(),
            src_is_10bit: false,
        })
        .unwrap();
        assert!(sdr_args.windows(2).any(|w| w == ["-hls_segment_type", "fmp4"]));
        assert!(sdr_args.windows(2).any(|w| w == ["-hls_fmp4_init_filename", "init.mp4"]));
        assert!(sdr_args.windows(2).any(|w| w == ["-video_track_timescale", "90000"]));
        assert!(sdr_args.windows(2).any(|w| w == ["-tag:v", "avc1"]));
        assert!(sdr_args.windows(2).any(|w| w == ["-fps_mode", "cfr"]));
        assert!(sdr_args.windows(2).any(|w| w == ["-progress", "pipe:1"]));
        let sdr_vf = &sdr_args[sdr_args.iter().position(|a| a == "-vf").unwrap() + 1];
        assert!(!sdr_vf.contains("zscale"), "8-bit SDR should use fast SIMD scale filter");

        // HDR -> SDR fails cleanly without zscale
        let hdr_err = build_video_hls_args(&VideoEncodeParams {
            input_path: "C:/hdr.mkv".into(),
            out_dir: "C:/tmp/v/1080p".into(),
            rung: rung.clone(),
            encoder: VideoEncoder::H264Nvenc,
            profile: VideoProfile::HdrToSdr,
            hdr_kind: HdrKind::Hdr10,
            cfr_rational: "24".into(),
            segment_duration_sec: 4,
            has_zscale: false,
            keep_10bit_hevc: false,
            cpu_preset: "medium".into(),
            src_is_10bit: true,
        });
        assert!(hdr_err.is_err());

        // HDR -> SDR includes mobius tonemap
        let hdr_ok = build_video_hls_args(&VideoEncodeParams {
            input_path: "C:/hdr.mkv".into(),
            out_dir: "C:/tmp/v/1080p".into(),
            rung: rung.clone(),
            encoder: VideoEncoder::H264Nvenc,
            profile: VideoProfile::HdrToSdr,
            hdr_kind: HdrKind::Hdr10,
            cfr_rational: "24".into(),
            segment_duration_sec: 4,
            has_zscale: true,
            keep_10bit_hevc: false,
            cpu_preset: "medium".into(),
            src_is_10bit: true,
        })
        .unwrap();
        let vf_idx = hdr_ok.iter().position(|a| a == "-vf").unwrap();
        assert!(hdr_ok[vf_idx + 1].contains("tonemap=tonemap=mobius:param=0.3:desat=2"));
        assert!(hdr_ok[vf_idx + 1].contains("tin=smpte2084"));

        // Anime 10-bit includes deband + error_diffusion
        let anime_ok = build_video_hls_args(&VideoEncodeParams {
            input_path: "C:/anime.mkv".into(),
            out_dir: "C:/tmp/v/1080p".into(),
            rung: rung.clone(),
            encoder: VideoEncoder::Libx264,
            profile: VideoProfile::Anime10Bit,
            hdr_kind: HdrKind::Sdr,
            cfr_rational: "24000/1001".into(),
            segment_duration_sec: 4,
            has_zscale: true,
            keep_10bit_hevc: false,
            cpu_preset: "medium".into(),
            src_is_10bit: true,
        })
        .unwrap();
        let vf_anime = &anime_ok[anime_ok.iter().position(|a| a == "-vf").unwrap() + 1];
        assert!(vf_anime.contains("deband=1thr=0.015"));
        assert!(vf_anime.contains("dither=error_diffusion"));
        assert!(anime_ok.contains(&"-x264-params".to_string()));

        // HEVC uses hvc1 tag and hevc_metadata VUI bitstream filter
        let hevc_rung = LadderRung {
            name: "1080p".to_string(),
            width: 1920,
            height: 1080,
            avg_kbps: 8000,
            maxrate_kbps: 11000,
            bufsize_kbps: 16000,
            codec_family: "hevc",
        };
        let hevc_ok = build_video_hls_args(&VideoEncodeParams {
            input_path: "C:/movie.mkv".into(),
            out_dir: "C:/tmp/v/1080p".into(),
            rung: hevc_rung.clone(),
            encoder: VideoEncoder::Libx265,
            profile: VideoProfile::Hevc,
            hdr_kind: HdrKind::Sdr,
            cfr_rational: "24".into(),
            segment_duration_sec: 8,
            has_zscale: true,
            keep_10bit_hevc: false,
            cpu_preset: "medium".into(),
            src_is_10bit: false,
        })
        .unwrap();
        assert!(hevc_ok.windows(2).any(|w| w == ["-tag:v", "hvc1"]));
        assert!(hevc_ok.windows(2).any(|w| w == ["-c:v", "libx265"]));
        assert!(hevc_ok.iter().any(|a| a.contains("hevc_metadata=colour_primaries=1")));
        assert!(hevc_ok.windows(2).any(|w| w == ["-pix_fmt", "yuv420p"]));

        // HEVC NVENC 8-bit uses main / yuv420p, enables -cq, omits -no-scenecut, writes BT.709 VUI
        let nvenc_hevc_8bit = build_video_hls_args(&VideoEncodeParams {
            input_path: "C:/movie.mkv".into(),
            out_dir: "C:/tmp/v/1080p".into(),
            rung: hevc_rung,
            encoder: VideoEncoder::HevcNvenc,
            profile: VideoProfile::Hevc,
            hdr_kind: HdrKind::Sdr,
            cfr_rational: "24000/1001".into(),
            segment_duration_sec: 8,
            has_zscale: true,
            keep_10bit_hevc: false,
            cpu_preset: "medium".into(),
            src_is_10bit: false,
        })
        .unwrap();
        assert!(nvenc_hevc_8bit.windows(2).any(|w| w == ["-profile:v", "main"]));
        assert!(nvenc_hevc_8bit.windows(2).any(|w| w == ["-pix_fmt", "yuv420p"]));
        assert!(nvenc_hevc_8bit.windows(2).any(|w| w == ["-cq", "19"]));
        assert!(!nvenc_hevc_8bit.iter().any(|a| a == "-no-scenecut"));
        assert!(nvenc_hevc_8bit.iter().any(|a| a.contains("hevc_metadata=colour_primaries=1")));
    }

    #[test]
    fn builds_audio_only_hls_args_with_offset_and_apad() {
        let args = build_audio_hls_args(&AudioEncodeParams {
            input_path: "C:/dub.flac".into(),
            audio_stream_index: 0,
            out_dir: "C:/tmp/a/ru_dub".into(),
            target_duration_sec: 1421.482,
            bitrate_kbps: 160,
            segment_duration_sec: 4,
            offset_ms: 250,
        });
        assert!(args.windows(2).any(|w| w == ["-map", "0:a:0"]));
        assert!(args.contains(&"-vn".to_string()));
        let af = &args[args.iter().position(|a| a == "-af").unwrap() + 1];
        assert!(af.contains("adelay=250:all=1"));
        assert!(af.contains("apad=whole_dur=1421.482000"));
        assert!(af.contains("atrim=0:1421.482000"));
        assert!(args.windows(2).any(|w| w == ["-hls_segment_type", "fmp4"]));
    }

    #[test]
    fn validates_cfr_rational_against_filtergraph_injection() {
        assert_eq!(validate_cfr_rational("24").unwrap(), "24");
        assert_eq!(validate_cfr_rational(" 24000/1001 ").unwrap(), "24000/1001");
        assert!(validate_cfr_rational("").is_err());
        assert!(validate_cfr_rational("0").is_err());
        assert!(validate_cfr_rational("24,scale=9999").is_err());
        assert!(validate_cfr_rational("24/0").is_err());
        assert!(validate_cfr_rational("24:evil").is_err());
    }

    #[test]
    fn deserializes_all_video_profile_variants_including_single_1080p_and_anime_10bit() {
        assert_eq!(serde_json::from_str::<VideoProfile>(r#""sdr""#).unwrap(), VideoProfile::Sdr);
        assert_eq!(serde_json::from_str::<VideoProfile>(r#""hdr_to_sdr""#).unwrap(), VideoProfile::HdrToSdr);
        assert_eq!(serde_json::from_str::<VideoProfile>(r#""anime_10bit""#).unwrap(), VideoProfile::Anime10Bit);
        assert_eq!(serde_json::from_str::<VideoProfile>(r#""anime10_bit""#).unwrap(), VideoProfile::Anime10Bit);
        assert_eq!(serde_json::from_str::<VideoProfile>(r#""hevc""#).unwrap(), VideoProfile::Hevc);
        assert_eq!(serde_json::from_str::<VideoProfile>(r#""fast_preview""#).unwrap(), VideoProfile::FastPreview);
        assert_eq!(serde_json::from_str::<VideoProfile>(r#""single_1080p""#).unwrap(), VideoProfile::Single1080p);
        assert_eq!(serde_json::from_str::<VideoProfile>(r#""single1080p""#).unwrap(), VideoProfile::Single1080p);
        assert_eq!(serde_json::to_string(&VideoProfile::Single1080p).unwrap(), r#""single_1080p""#);
        assert_eq!(serde_json::to_string(&VideoProfile::Anime10Bit).unwrap(), r#""anime_10bit""#);
    }
}
