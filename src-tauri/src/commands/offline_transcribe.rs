//! 课后转写：把「仅录音（不联网）」录下的 WAV 转成课程库里的文字。
//!
//! 流程：recordings/<id>.wav → 在静音处切成若干段（默认 30 分钟）→ 逐段交给文件转写服务
//! （Soniox 异步接口，或国内服务适配器）→ 每段结果缓存在 recordings/<id>.transcribe/
//! → 全部完成后拼成与实时转录完全相同的 SessionData：一段连续录音 = 一个 Chunk，
//! Segment 时间戳 = 上课时的墙钟时间。前端再用原有 SessionStore 写 transcripts/session-*.md/json，
//! 所以课程库、导出、夜间课堂总结读到的格式与实时模式一致。
//!
//! 断点续传：已完成的分段不会重传；进行中的分段记着服务端 file / job id，重试时先接着查。
//! 密钥只在 Rust 侧从设置读取，不经前端传递，也不写进任何日志或缓存文件。

use super::recording::{self, RecordingItem, RecordingSpan, RecordingState};
use super::session_store::{Chunk, Segment, SessionData};
use crate::settings::{Settings, SettingsState};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{ipc::Channel, AppHandle, State};

/// 默认每段 30 分钟：失败重试只重传这一段；也在各家文件接口的大小/时长上限之内。
const DEFAULT_SEGMENT_MIN: u32 = 30;
/// 最后一段不足 5 分钟就并进上一段，避免出现几秒的碎段。
const MIN_TAIL_MS: u64 = 5 * 60 * 1000;
/// 在目标切点前后各 20 秒内找最安静的 200 ms 下刀，尽量不把一个词切成两半。
const CUT_SEARCH_MS: u64 = 20_000;
const CUT_FRAME_MS: u64 = 200;
const BYTES_PER_MS: u64 = 32; // 16 kHz × 16 bit × mono

// ─── Shared types for providers ──────────────────────────────────────────

/// Provider-neutral recognition result. `start_ms` / `end_ms` are absolute
/// offsets inside the whole WAV (the part offset is already added).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct AsrToken {
    pub text: String,
    #[serde(default)]
    pub start_ms: Option<u64>,
    #[serde(default)]
    pub end_ms: Option<u64>,
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    /// Translation text (Soniox `translation_status == "translation"`); has no timestamps.
    #[serde(default)]
    pub is_translation: bool,
    /// True for whole words/sentences (sentence-level providers) that need a space
    /// between them in Latin scripts. Soniox sub-word tokens carry their own spaces.
    #[serde(default)]
    pub standalone: bool,
}

/// Resume state of one part, persisted after every remote step.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct PartState {
    pub index: usize,
    pub start_ms: u64,
    pub end_ms: u64,
    #[serde(default)]
    pub remote_file: Option<String>,
    /// Unix seconds when `remote_file` was uploaded (temporary storage expires).
    #[serde(default)]
    pub remote_file_at: Option<i64>,
    #[serde(default)]
    pub remote_job: Option<String>,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct TranscribeProgress {
    /// prepare | upload | queued | processing | part_done | merge
    pub stage: String,
    /// 1-based part number (0 before planning).
    pub part: usize,
    pub parts: usize,
    pub message: String,
}

/// Callbacks a provider uses while working on one part.
pub struct Hooks<'a> {
    pub cancel: &'a AtomicBool,
    pub save: &'a (dyn Fn(&PartState) + Send + Sync),
    pub progress: &'a (dyn Fn(&str, &str) + Send + Sync),
}

impl Hooks<'_> {
    pub fn check_cancel(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::SeqCst) {
            Err("已取消转写；已完成的分段会保留，下次接着转。".into())
        } else {
            Ok(())
        }
    }
}

/// HTTP helper: honours the macOS system proxy (VPN) first, falls back to a direct
/// connection when that proxy is unreachable (a stale proxy setting has bitten this
/// app before, see 变更记录 2026-09-24), and retries transient failures.
pub struct Http {
    system: reqwest::Client,
    direct: reqwest::Client,
}

impl Http {
    pub fn new() -> Result<Self, String> {
        let build = |direct: bool| {
            let mut b = reqwest::Client::builder().connect_timeout(Duration::from_secs(15));
            if direct {
                b = b.no_proxy();
            }
            b.build().map_err(|e| format!("无法创建网络客户端：{e}"))
        };
        Ok(Self { system: build(false)?, direct: build(true)? })
    }

    /// Sends the request built by `build`, retrying 5xx / 429 / network errors.
    /// `build` may be called several times (once per attempt).
    pub async fn send(
        &self,
        hooks: &Hooks<'_>,
        what: &str,
        build: impl Fn(&reqwest::Client) -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, String> {
        let mut last = String::new();
        for attempt in 0..4u32 {
            hooks.check_cancel()?;
            if attempt > 0 {
                tokio::time::sleep(Duration::from_secs([0, 5, 15, 30][attempt as usize])).await;
                hooks.check_cancel()?;
            }
            let result = match build(&self.system).send().await {
                Err(e) if e.is_connect() => build(&self.direct).send().await,
                other => other,
            };
            match result {
                Ok(resp) if resp.status().is_server_error() || resp.status().as_u16() == 429 => {
                    last = format!("{what}失败（HTTP {}）", resp.status().as_u16());
                }
                Ok(resp) => return Ok(resp),
                Err(e) => {
                    last = format!("{what}失败：{}", describe_reqwest(&e));
                    if !(e.is_connect() || e.is_timeout() || e.is_request()) {
                        return Err(last);
                    }
                }
            }
        }
        Err(format!("{last}（已重试 3 次，请检查网络 / VPN 后点「重试」）"))
    }
}

fn describe_reqwest(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "网络超时".into()
    } else if e.is_connect() {
        "连不上服务器（需要 VPN 的服务请先打开 VPN）".into()
    } else {
        // reqwest errors never contain headers, so the API key cannot leak here.
        e.to_string().chars().take(200).collect()
    }
}

/// Reads an API error body into one short line, never echoing request headers.
pub async fn error_text(resp: reqwest::Response, what: &str) -> String {
    let code = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| {
            ["error_message", "message", "Message", "error_type", "code", "Code"]
                .iter()
                .find_map(|k| v.get(*k).and_then(|x| x.as_str()).map(str::to_string))
        })
        .unwrap_or_else(|| body.chars().take(160).collect());
    match code {
        401 | 403 => format!("{what}被拒绝（HTTP {code}）：密钥无效或没有开通该服务。{detail}"),
        _ => format!("{what}失败（HTTP {code}）：{detail}"),
    }
}

/// multipart/form-data: plain text fields first, then one file field (OSS
/// requires the file to be last). Built by hand so no extra reqwest features are needed.
pub fn multipart_body(boundary: &str, fields: &[(&str, &str)], file: (&str, &str, &str), data: &[u8]) -> Vec<u8> {
    let (field, filename, content_type) = file;
    let mut body = Vec::with_capacity(data.len() + 1024);
    for (name, value) in fields {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

// ─── Providers ──────────────────────────────────────────────────────────

#[derive(Deserialize, Clone, Debug)]
pub struct TranscribeOptions {
    /// "soniox" | "dashscope"
    pub provider: String,
    /// "auto" | "en" | "zh"
    #[serde(default = "default_language")]
    pub language: String,
    /// Some("zh") → also produce a translation track (Soniox only).
    #[serde(default)]
    pub translate_to: Option<String>,
    #[serde(default)]
    pub segment_minutes: Option<u32>,
}

fn default_language() -> String {
    "auto".into()
}

pub enum Provider {
    Soniox(super::asr_soniox_async::Config),
    Dashscope(super::asr_dashscope::Config),
    #[cfg(test)]
    Fake(Arc<tests::FakeProvider>),
}

impl Provider {
    fn from_options(options: &TranscribeOptions, settings: &Settings, course: &str) -> Result<Self, String> {
        match options.provider.as_str() {
            "soniox" => {
                let key = settings.soniox_api_key.trim().to_string();
                if key.is_empty() {
                    return Err("请先在设置里填写 Soniox 密钥（和实时翻译用的是同一个）。".into());
                }
                Ok(Provider::Soniox(super::asr_soniox_async::Config {
                    key,
                    language: options.language.clone(),
                    translate_to: options.translate_to.clone().filter(|t| !t.is_empty()),
                    course: course.to_string(),
                }))
            }
            "dashscope" => {
                let key = settings.cn_asr_api_key.trim().to_string();
                if key.is_empty() {
                    return Err("请先在「课后转写设置」里填写阿里云百炼（北京地域）API Key。".into());
                }
                if options.translate_to.as_deref().is_some_and(|t| !t.is_empty()) {
                    return Err("国内转写暂只出原文，请取消「同时译成中文」。".into());
                }
                Ok(Provider::Dashscope(super::asr_dashscope::Config {
                    key,
                    model: settings.cn_asr_model.trim().to_string(),
                    language: options.language.clone(),
                }))
            }
            other => Err(format!("未知的转写服务：{other}")),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Provider::Soniox(_) => "soniox",
            Provider::Dashscope(_) => "dashscope",
            #[cfg(test)]
            Provider::Fake(_) => "fake",
        }
    }

    fn model(&self) -> String {
        match self {
            Provider::Soniox(_) => super::asr_soniox_async::MODEL.into(),
            Provider::Dashscope(c) => c.model_or_default().into(),
            #[cfg(test)]
            Provider::Fake(_) => "fake".into(),
        }
    }

    async fn run_part(&self, http: &Http, audio: Vec<u8>, name: &str, part: &mut PartState, hooks: &Hooks<'_>) -> Result<Vec<AsrToken>, String> {
        match self {
            Provider::Soniox(c) => super::asr_soniox_async::run_part(c, http, audio, name, part, hooks).await,
            Provider::Dashscope(c) => super::asr_dashscope::run_part(c, http, audio, name, part, hooks).await,
            #[cfg(test)]
            Provider::Fake(f) => f.run_part(audio, part),
        }
    }

    /// Best-effort removal of uploaded audio / finished jobs on the provider side.
    async fn cleanup(&self, http: &Http, part: &PartState, hooks: &Hooks<'_>) {
        match self {
            Provider::Soniox(c) => super::asr_soniox_async::cleanup(c, http, part, hooks).await,
            Provider::Dashscope(_) => {}
            #[cfg(test)]
            Provider::Fake(_) => {}
        }
    }
}

// ─── WAV handling ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WavInfo {
    pub data_offset: u64,
    pub data_bytes: u64,
}

impl WavInfo {
    pub fn total_ms(&self) -> u64 {
        self.data_bytes / BYTES_PER_MS
    }
}

/// Validates a 16 kHz / mono / 16-bit PCM WAV and locates its sample data.
/// The data length is taken from the file size, not the header, so a WAV whose
/// header was last checkpointed before a crash is still read completely.
pub fn inspect_wav(path: &Path) -> Result<WavInfo, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("打不开录音：{e}"))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut head = [0u8; 12];
    f.read_exact(&mut head).map_err(|_| "录音文件太短或已损坏".to_string())?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return Err("不是 WAV 录音文件".into());
    }
    let mut pos = 12u64;
    let mut fmt_ok = false;
    while pos + 8 <= len {
        let mut ch = [0u8; 8];
        f.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
        f.read_exact(&mut ch).map_err(|e| e.to_string())?;
        let size = u32::from_le_bytes(ch[4..8].try_into().unwrap()) as u64;
        if &ch[0..4] == b"fmt " {
            let mut fmt = [0u8; 16];
            f.read_exact(&mut fmt).map_err(|e| e.to_string())?;
            let format = u16::from_le_bytes(fmt[0..2].try_into().unwrap());
            let channels = u16::from_le_bytes(fmt[2..4].try_into().unwrap());
            let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
            let bits = u16::from_le_bytes(fmt[14..16].try_into().unwrap());
            if format != 1 || channels != 1 || rate != 16000 || bits != 16 {
                return Err(format!("只支持 16 kHz 单声道 16 位录音（此文件：{rate} Hz / {channels} 声道 / {bits} 位）"));
            }
            fmt_ok = true;
        } else if &ch[0..4] == b"data" {
            if !fmt_ok {
                return Err("WAV 缺少格式信息".into());
            }
            let offset = pos + 8;
            let bytes = (len - offset) & !1;
            return Ok(WavInfo { data_offset: offset, data_bytes: bytes });
        }
        pos += 8 + size + (size & 1);
    }
    Err("WAV 里找不到音频数据".into())
}

fn read_samples(f: &mut fs::File, info: &WavInfo, start_ms: u64, end_ms: u64) -> Result<Vec<i16>, String> {
    let start = (start_ms * BYTES_PER_MS).min(info.data_bytes);
    let end = (end_ms * BYTES_PER_MS).min(info.data_bytes);
    let mut buf = vec![0u8; (end - start) as usize];
    f.seek(SeekFrom::Start(info.data_offset + start)).map_err(|e| e.to_string())?;
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect())
}

/// Start (ms, relative to `samples`) of the 200 ms frame with the least energy.
pub fn quietest_frame_ms(samples: &[i16]) -> u64 {
    let frame = (CUT_FRAME_MS * 16) as usize;
    let mut best = (u64::MAX, 0usize);
    for (i, chunk) in samples.chunks(frame).enumerate() {
        if chunk.len() < frame {
            break;
        }
        let energy: u64 = chunk.iter().map(|&s| (s as i64 * s as i64) as u64).sum();
        if energy < best.0 {
            best = (energy, i);
        }
    }
    best.1 as u64 * CUT_FRAME_MS
}

/// Plans [start, end) parts. `quiet(target)` returns the cut point to use near `target`.
pub fn plan_parts(total_ms: u64, segment_ms: u64, mut quiet: impl FnMut(u64) -> u64) -> Vec<(u64, u64)> {
    let mut parts = Vec::new();
    let mut start = 0;
    while total_ms.saturating_sub(start) > segment_ms + MIN_TAIL_MS {
        let target = start + segment_ms;
        let cut = quiet(target).clamp(target.saturating_sub(CUT_SEARCH_MS).max(start + 1), target + CUT_SEARCH_MS);
        parts.push((start, cut));
        start = cut;
    }
    parts.push((start, total_ms));
    parts
}

fn plan_for_file(path: &Path, info: &WavInfo, segment_ms: u64) -> Result<Vec<(u64, u64)>, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut failure = None;
    let parts = plan_parts(info.total_ms(), segment_ms, |target| {
        let from = target.saturating_sub(CUT_SEARCH_MS);
        match read_samples(&mut f, info, from, target + CUT_SEARCH_MS) {
            Ok(samples) => from + quietest_frame_ms(&samples) + CUT_FRAME_MS / 2,
            Err(e) => {
                failure = Some(e);
                target
            }
        }
    });
    match failure {
        Some(e) => Err(e),
        None => Ok(parts),
    }
}

/// A standalone WAV for one part (header + that slice of PCM).
fn part_wav(path: &Path, info: &WavInfo, start_ms: u64, end_ms: u64) -> Result<Vec<u8>, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let start = (start_ms * BYTES_PER_MS).min(info.data_bytes);
    let end = (end_ms * BYTES_PER_MS).min(info.data_bytes);
    let len = end - start;
    let mut out = Vec::with_capacity(44 + len as usize);
    out.extend_from_slice(&recording::wav_header(len as u32));
    out.resize(44 + len as usize, 0);
    f.seek(SeekFrom::Start(info.data_offset + start)).map_err(|e| e.to_string())?;
    f.read_exact(&mut out[44..]).map_err(|e| format!("读取录音失败：{e}"))?;
    Ok(out)
}

// ─── Job cache (resume) ─────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct JobKey {
    provider: String,
    model: String,
    language: String,
    translate_to: Option<String>,
    segment_ms: u64,
    data_bytes: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct JobPlan {
    key: JobKey,
    parts: Vec<(u64, u64)>,
}

fn write_json_atomic(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

fn state_path(job_dir: &Path, i: usize) -> PathBuf {
    job_dir.join(format!("part-{:03}.state.json", i + 1))
}

fn tokens_path(job_dir: &Path, i: usize) -> PathBuf {
    job_dir.join(format!("part-{:03}.tokens.json", i + 1))
}

// ─── Building the course-library session ────────────────────────────────

pub struct SessionMeta<'a> {
    pub session_id: String,
    pub title: String,
    pub school: String,
    pub course: String,
    pub engine: String,
    pub source_lang: String,
    pub target_lang: String,
    pub spans: &'a [RecordingSpan],
    pub total_ms: u64,
}

/// 20260930-090012-ab261080-… → 260930-090012-rec-ab261080 (sorts by class time,
/// fits session_store's id rules, stable so a re-transcription overwrites itself).
pub fn session_id_for(recording_id: &str) -> String {
    let parts: Vec<&str> = recording_id.splitn(3, '-').collect();
    if parts.len() == 3 && parts[0].len() == 8 && parts[1].len() == 6 {
        let tail: String = parts[2].chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
        return format!("{}-{}-rec-{}", &parts[0][2..], parts[1], tail);
    }
    let clean: String = recording_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(56).collect();
    format!("rec-{clean}")
}

fn parse_utc(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&chrono::Utc))
}

fn iso(d: chrono::DateTime<chrono::Utc>) -> String {
    d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn ends_sentence(text: &str) -> bool {
    text.trim_end().ends_with(['.', '?', '!', '。', '？', '！', '…'])
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3000..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

fn join_text(dst: &mut String, text: &str, standalone: bool) {
    if dst.is_empty() {
        dst.push_str(text.trim_start());
        return;
    }
    let needs_space = standalone
        && !dst.ends_with(char::is_whitespace)
        && !text.starts_with(char::is_whitespace)
        && !(dst.chars().last().is_some_and(is_cjk) && text.chars().next().is_some_and(is_cjk));
    if needs_space {
        dst.push(' ');
    }
    dst.push_str(text);
}

/// Paragraphing, mirroring what the live transcription produces from endpoint
/// (<end>) tokens: a new segment on speaker change, on a pause ≥ 1.5 s, after a
/// sentence once the paragraph is long enough, and never across a pause/resume.
pub fn build_session(meta: &SessionMeta, tokens: &[AsrToken]) -> SessionData {
    const GAP_MS: u64 = 1500;
    const SOFT_CHARS: usize = 80;
    const SOFT_MS: u64 = 12_000;
    const HARD_CHARS: usize = 600;

    let fallback = chrono::Utc::now();
    let spans: Vec<(chrono::DateTime<chrono::Utc>, u64, u64, Option<String>)> = meta
        .spans
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let end = meta.spans.get(i + 1).map(|n| n.audio_offset_ms).unwrap_or(meta.total_ms);
            (parse_utc(&s.started_at).unwrap_or(fallback), s.audio_offset_ms, end.max(s.audio_offset_ms), s.ended_at.clone())
        })
        .collect();
    let span_of = |ms: u64| spans.iter().rposition(|s| s.1 <= ms).unwrap_or(0);
    let wall = |ms: u64| {
        let s = &spans[span_of(ms)];
        s.0 + chrono::Duration::milliseconds(ms.saturating_sub(s.1) as i64)
    };
    let mut chunks: Vec<Chunk> = spans
        .iter()
        .map(|s| Chunk {
            started_at: iso(s.0),
            ended_at: Some(
                s.3.clone()
                    .filter(|e| parse_utc(e).is_some())
                    .unwrap_or_else(|| iso(s.0 + chrono::Duration::milliseconds((s.2 - s.1) as i64))),
            ),
            segments: Vec::new(),
        })
        .collect();

    // (chunk index, segment index, segment start ms)
    let mut current: Option<(usize, usize, u64)> = None;
    let mut prev_end = 0u64;
    let mut prev_sentence_end = false;
    let mut speaker: Option<String> = None;
    for token in tokens {
        if token.is_translation {
            if let Some((c, s, _)) = current {
                join_text(&mut chunks[c].segments[s].tgt, &token.text, token.standalone);
            }
            continue;
        }
        let text = token.text.as_str();
        if text.is_empty() || text == "<end>" || text == "<fin>" {
            continue;
        }
        let start = token.start_ms.unwrap_or(prev_end);
        let chunk = span_of(start);
        let speaker_changed = matches!((&speaker, &token.speaker), (Some(a), Some(b)) if a != b);
        let new_segment = match current {
            None => true,
            Some((c, s, seg_start)) => {
                let len = chunks[c].segments[s].src.chars().count();
                c != chunk
                    || speaker_changed
                    || start.saturating_sub(prev_end) >= GAP_MS
                    || (prev_sentence_end && (len >= SOFT_CHARS || start.saturating_sub(seg_start) >= SOFT_MS))
                    || (len >= HARD_CHARS && (text.starts_with(char::is_whitespace) || token.standalone || text.chars().next().is_some_and(is_cjk)))
            }
        };
        if new_segment {
            if text.trim().is_empty() {
                continue;
            }
            let ts = wall(start).with_timezone(&chrono::Local).format("%H:%M:%S").to_string();
            chunks[chunk].segments.push(Segment { ts, src: String::new(), tgt: String::new() });
            current = Some((chunk, chunks[chunk].segments.len() - 1, start));
        }
        let (c, s, _) = current.unwrap();
        join_text(&mut chunks[c].segments[s].src, text, token.standalone);
        if token.speaker.is_some() {
            speaker = token.speaker.clone();
        }
        prev_end = token.end_ms.unwrap_or(start).max(start);
        prev_sentence_end = ends_sentence(text);
    }
    for chunk in &mut chunks {
        for seg in &mut chunk.segments {
            seg.src = seg.src.trim().to_string();
            seg.tgt = seg.tgt.trim().to_string();
        }
    }
    chunks.retain(|c| !c.segments.is_empty());
    let duration_sec = chunks
        .iter()
        .filter_map(|c| {
            let start = parse_utc(&c.started_at)?;
            let end = parse_utc(c.ended_at.as_deref()?)?;
            Some((end - start).num_seconds().max(0) as u64)
        })
        .sum();
    SessionData {
        id: meta.session_id.clone(),
        created_at: spans.first().map(|s| iso(s.0)).unwrap_or_else(|| iso(fallback)),
        ended_at: chunks.last().and_then(|c| c.ended_at.clone()),
        title: meta.title.clone(),
        engine: meta.engine.clone(),
        source_lang: meta.source_lang.clone(),
        target_lang: meta.target_lang.clone(),
        school: meta.school.clone(),
        course: meta.course.clone(),
        duration_sec,
        chunks,
        qa: Vec::new(),
        summary: String::new(),
        highlights: Vec::new(),
    }
}

// ─── State & commands ───────────────────────────────────────────────────

/// Running transcriptions: recording id → cancel flag.
#[derive(Default)]
pub struct TranscribeState(Mutex<HashMap<String, Arc<AtomicBool>>>);

impl TranscribeState {
    pub fn is_running(&self, id: &str) -> bool {
        self.0.lock().map(|m| m.contains_key(id)).unwrap_or(false)
    }
    fn begin(&self, id: &str) -> Result<Arc<AtomicBool>, String> {
        let mut map = self.0.lock().map_err(|e| e.to_string())?;
        if map.contains_key(id) {
            return Err("这段录音正在转写中。".into());
        }
        let flag = Arc::new(AtomicBool::new(false));
        map.insert(id.to_string(), flag.clone());
        Ok(flag)
    }
}

struct RunGuard<'a>(&'a TranscribeState, String);
impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut map) = self.0 .0.lock() {
            map.remove(&self.1);
        }
    }
}

#[derive(Serialize)]
pub struct TranscribeResult {
    pub session: SessionData,
    pub provider: String,
    pub parts: usize,
}

#[tauri::command]
pub fn cancel_transcription(state: State<'_, TranscribeState>, id: String) -> Result<bool, String> {
    let map = state.0.lock().map_err(|e| e.to_string())?;
    Ok(match map.get(&id) {
        Some(flag) => {
            flag.store(true, Ordering::SeqCst);
            true
        }
        None => false,
    })
}

#[tauri::command]
pub async fn transcribe_recording(
    app: AppHandle,
    state: State<'_, TranscribeState>,
    settings: State<'_, SettingsState>,
    recording_state: State<'_, RecordingState>,
    id: String,
    options: TranscribeOptions,
    on_progress: Channel<TranscribeProgress>,
) -> Result<TranscribeResult, String> {
    recording::validate_recording_id(&id)?;
    if recording_state.active_id().as_deref() == Some(id.as_str()) {
        return Err("这段还在录音，请先结束录音再转写。".into());
    }
    let cancel = state.begin(&id)?;
    let _guard = RunGuard(&state, id.clone());
    let dir = recording::directory(&app)?;
    let mut item = recording::load_item(&dir, &id)?;
    let settings = settings.0.lock().map_err(|e| e.to_string())?.clone();
    let provider = Provider::from_options(&options, &settings, &item.course)?;
    item.status = recording::status::TRANSCRIBING.into();
    item.transcribe_error = None;
    recording::write_meta(&item)?;

    let emit = |stage: &str, part: usize, parts: usize, message: &str| {
        let _ = on_progress.send(TranscribeProgress { stage: stage.into(), part, parts, message: message.into() });
    };
    let result = run(&dir, &item, &provider, &options, &cancel, &emit).await;
    match result {
        Ok((session, parts)) => {
            // Stays "failed" until the frontend confirms the session is saved
            // (mark_recording_transcribed). Retrying from here reuses the cache.
            item.status = recording::status::FAILED.into();
            item.transcribe_error = Some("文字已转好但还没存进课程库，点「重试」即可（不会重新上传）。".into());
            recording::write_meta(&item)?;
            Ok(TranscribeResult { session, provider: provider.name().into(), parts })
        }
        Err(e) => {
            item.status = recording::status::FAILED.into();
            item.transcribe_error = Some(e.clone());
            let _ = recording::write_meta(&item);
            Err(e)
        }
    }
}

async fn run(
    dir: &Path,
    item: &RecordingItem,
    provider: &Provider,
    options: &TranscribeOptions,
    cancel: &AtomicBool,
    emit: &(dyn Fn(&str, usize, usize, &str) + Send + Sync),
) -> Result<(SessionData, usize), String> {
    let wav = PathBuf::from(&item.path);
    let info = inspect_wav(&wav)?;
    if info.total_ms() < 1000 {
        return Err("录音不到 1 秒，没有可转写的内容。".into());
    }
    let segment_ms = options.segment_minutes.unwrap_or(DEFAULT_SEGMENT_MIN).clamp(5, 240) as u64 * 60_000;
    let key = JobKey {
        provider: provider.name().into(),
        model: provider.model(),
        language: options.language.clone(),
        translate_to: options.translate_to.clone().filter(|t| !t.is_empty()),
        segment_ms,
        data_bytes: info.data_bytes,
    };
    let job_dir = dir.join(format!("{}.transcribe", item.id));
    let plan_path = job_dir.join("job.json");
    let plan = match read_json::<JobPlan>(&plan_path) {
        Some(plan) if plan.key == key => plan,
        _ => {
            emit("prepare", 0, 0, "正在按静音处分段…");
            if job_dir.exists() {
                // Different provider / options / audio: old results do not apply.
                fs::remove_dir_all(&job_dir).map_err(|e| format!("清理旧的转写缓存失败：{e}"))?;
            }
            fs::create_dir_all(&job_dir).map_err(|e| e.to_string())?;
            let plan = JobPlan { key, parts: plan_for_file(&wav, &info, segment_ms)? };
            write_json_atomic(&plan_path, &plan)?;
            plan
        }
    };
    let http = Http::new()?;
    let total = plan.parts.len();
    let mut all = Vec::new();
    for (i, &(start_ms, end_ms)) in plan.parts.iter().enumerate() {
        if let Some(tokens) = read_json::<Vec<AsrToken>>(&tokens_path(&job_dir, i)) {
            emit("part_done", i + 1, total, "已完成（缓存）");
            all.extend(tokens);
            continue;
        }
        let mut part = read_json::<PartState>(&state_path(&job_dir, i)).unwrap_or(PartState {
            index: i,
            start_ms,
            end_ms,
            ..Default::default()
        });
        part.error = None;
        let state_file = state_path(&job_dir, i);
        let save = |p: &PartState| {
            let _ = write_json_atomic(&state_file, p);
        };
        let progress = |stage: &str, message: &str| emit(stage, i + 1, total, message);
        let hooks = Hooks { cancel, save: &save, progress: &progress };
        hooks.check_cancel()?;
        let audio = part_wav(&wav, &info, start_ms, end_ms)?;
        let name = format!("{}-part{:03}.wav", item.id, i + 1);
        match provider.run_part(&http, audio, &name, &mut part, &hooks).await {
            Ok(tokens) => {
                write_json_atomic(&tokens_path(&job_dir, i), &tokens)?;
                part.done = true;
                save(&part);
                provider.cleanup(&http, &part, &hooks).await;
                emit("part_done", i + 1, total, "完成");
                all.extend(tokens);
            }
            Err(e) => {
                part.error = Some(e.clone());
                save(&part);
                return Err(if total > 1 { format!("第 {}/{} 段：{e}", i + 1, total) } else { e });
            }
        }
    }
    emit("merge", total, total, "正在整理成课堂记录…");
    let spans: Vec<RecordingSpan> = item.spans.clone();
    let meta = SessionMeta {
        session_id: session_id_for(&item.id),
        title: item.title.trim().to_string(),
        school: item.school.clone(),
        course: item.course.clone(),
        engine: format!("offline-{}", provider.name()),
        source_lang: options.language.clone(),
        target_lang: options.translate_to.clone().unwrap_or_default(),
        spans: &spans,
        total_ms: info.total_ms(),
    };
    Ok((build_session(&meta, &all), total))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Offline stand-in for a transcription service: fails once on `fail_part`.
    #[derive(Default)]
    pub struct FakeProvider {
        pub fail_part: Mutex<Option<usize>>,
        pub calls: Mutex<Vec<usize>>,
    }

    impl FakeProvider {
        pub fn run_part(&self, audio: Vec<u8>, part: &mut PartState) -> Result<Vec<AsrToken>, String> {
            self.calls.lock().unwrap().push(part.index);
            assert_eq!(audio.len() as u64, 44 + (part.end_ms - part.start_ms) * BYTES_PER_MS);
            if self.fail_part.lock().unwrap().take_if(|p| *p == part.index).is_some() {
                part.remote_job = Some("job-that-failed".into());
                return Err("模拟网络中断".into());
            }
            Ok(vec![AsrToken {
                text: format!("Part {}.", part.index + 1),
                start_ms: Some(part.start_ms + 500),
                end_ms: Some(part.start_ms + 900),
                ..Default::default()
            }])
        }
    }

    /// Real-service smoke test, opt-in only (needs network, a key, and a SHORT 16 kHz mono WAV):
    /// MYTRANSLATOR_TEST_PROVIDER=soniox|dashscope MYTRANSLATOR_TEST_ASR_KEY=… MYTRANSLATOR_TEST_WAV=/path/clip.wav \
    ///   cargo test --lib live_provider_smoke -- --ignored --nocapture
    /// The key is read from the environment only for this run and never written anywhere.
    #[test]
    #[ignore]
    fn live_provider_smoke() {
        let provider_name = std::env::var("MYTRANSLATOR_TEST_PROVIDER").expect("MYTRANSLATOR_TEST_PROVIDER");
        let key = std::env::var("MYTRANSLATOR_TEST_ASR_KEY").expect("MYTRANSLATOR_TEST_ASR_KEY");
        let src = PathBuf::from(std::env::var("MYTRANSLATOR_TEST_WAV").expect("MYTRANSLATOR_TEST_WAV"));
        let language = std::env::var("MYTRANSLATOR_TEST_LANG").unwrap_or_else(|_| "en".into());
        let mut settings = Settings::default();
        settings.soniox_api_key = key.clone();
        settings.cn_asr_api_key = key;
        let options = TranscribeOptions { provider: provider_name, language, translate_to: None, segment_minutes: None };
        let provider = Provider::from_options(&options, &settings, "Smoke test").unwrap();
        let dir = std::env::temp_dir().join(format!("offline-smoke-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let id = "20260930-090000-00000000-smoke";
        let wav = dir.join(format!("{id}.wav"));
        fs::copy(&src, &wav).unwrap();
        let item = RecordingItem {
            id: id.into(), title: "smoke".into(), school: "BNBU".into(), course: "Smoke test".into(),
            source: "microphone".into(), created_at: String::new(), duration_sec: 0.0,
            path: wav.to_string_lossy().into(), status: recording::status::PENDING.into(),
            spans: vec![RecordingSpan { started_at: recording::now_iso(), ended_at: None, audio_offset_ms: 0 }],
            session_id: None, transcribe_provider: None, transcribe_error: None, transcribed_at: None,
        };
        let cancel = AtomicBool::new(false);
        let emit = |stage: &str, part: usize, parts: usize, message: &str| println!("[{stage}] {part}/{parts} {message}");
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (session, _) = rt.block_on(run(&dir, &item, &provider, &options, &cancel, &emit)).unwrap();
        for seg in session.chunks.iter().flat_map(|c| c.segments.iter()) {
            println!("[{}] {}", seg.ts, seg.src);
        }
        assert!(session.chunks.iter().any(|c| !c.segments.is_empty()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_part_is_retried_without_redoing_finished_parts() {
        let dir = std::env::temp_dir().join(format!("offline-job-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let id = "20260930-090000-ab261080-0000-0000-0000-000000000000";
        let wav = dir.join(format!("{id}.wav"));
        let minutes = 16u64;
        let data = (minutes * 60_000 * BYTES_PER_MS) as u32;
        let mut bytes = recording::wav_header(data).to_vec();
        bytes.resize(44 + data as usize, 0);
        fs::write(&wav, &bytes).unwrap();
        let item = RecordingItem {
            id: id.into(),
            title: String::new(),
            school: "BNBU".into(),
            course: "常微分方程".into(),
            source: "microphone".into(),
            created_at: String::new(),
            duration_sec: (minutes * 60) as f64,
            path: wav.to_string_lossy().into(),
            status: recording::status::PENDING.into(),
            spans: vec![RecordingSpan { started_at: "2026-09-30T01:00:00.000Z".into(), ended_at: None, audio_offset_ms: 0 }],
            session_id: None,
            transcribe_provider: None,
            transcribe_error: None,
            transcribed_at: None,
        };
        let fake = Arc::new(FakeProvider { fail_part: Mutex::new(Some(1)), ..Default::default() });
        let provider = Provider::Fake(fake.clone());
        let mut options = TranscribeOptions { provider: "fake".into(), language: "en".into(), translate_to: None, segment_minutes: Some(5) };
        let cancel = AtomicBool::new(false);
        let emit = |_: &str, _: usize, _: usize, _: &str| {};
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

        let err = rt.block_on(run(&dir, &item, &provider, &options, &cancel, &emit)).unwrap_err();
        assert!(err.starts_with("第 2/3 段"), "{err}");
        let job = dir.join(format!("{id}.transcribe"));
        assert!(tokens_path(&job, 0).exists());
        let failed: PartState = read_json(&state_path(&job, 1)).unwrap();
        assert_eq!(failed.error.as_deref(), Some("模拟网络中断"));
        assert_eq!(failed.remote_job.as_deref(), Some("job-that-failed"));

        let (session, parts) = rt.block_on(run(&dir, &item, &provider, &options, &cancel, &emit)).unwrap();
        assert_eq!(parts, 3);
        assert_eq!(*fake.calls.lock().unwrap(), vec![0, 1, 1, 2]); // part 1 retried, part 0 not re-sent
        let texts: Vec<&str> = session.chunks[0].segments.iter().map(|s| s.src.as_str()).collect();
        assert_eq!(texts, ["Part 1.", "Part 2.", "Part 3."]);
        assert_eq!(session.id, "260930-090000-rec-ab261080");
        assert_eq!(session.engine, "offline-fake");

        // Different options invalidate the cache instead of mixing results.
        options.language = "zh".into();
        rt.block_on(run(&dir, &item, &provider, &options, &cancel, &emit)).unwrap();
        assert_eq!(fake.calls.lock().unwrap().len(), 7);

        // Cancellation stops before any part is sent.
        options.language = "auto".into();
        cancel.store(true, Ordering::SeqCst);
        let err = rt.block_on(run(&dir, &item, &provider, &options, &cancel, &emit)).unwrap_err();
        assert!(err.contains("已取消"));
        assert_eq!(fake.calls.lock().unwrap().len(), 7);
        fs::remove_dir_all(dir).unwrap();
    }

    fn tok(text: &str, start: u64, end: u64) -> AsrToken {
        AsrToken { text: text.into(), start_ms: Some(start), end_ms: Some(end), ..Default::default() }
    }

    fn meta(spans: &[RecordingSpan]) -> SessionMeta<'_> {
        SessionMeta {
            session_id: "260930-090000-rec-abcdef12".into(),
            title: String::new(),
            school: "BNBU".into(),
            course: "常微分方程".into(),
            engine: "offline-soniox".into(),
            source_lang: "en".into(),
            target_lang: String::new(),
            spans,
            total_ms: 3_600_000,
        }
    }

    fn local_hms(iso_utc: &str, plus_ms: i64) -> String {
        (parse_utc(iso_utc).unwrap() + chrono::Duration::milliseconds(plus_ms))
            .with_timezone(&chrono::Local)
            .format("%H:%M:%S")
            .to_string()
    }

    #[test]
    fn session_ids_sort_by_class_time_and_pass_validation() {
        let id = session_id_for("20260930-090012-ab261080-dc0f-4ba7-86f4-bf59d75f9b7a");
        assert_eq!(id, "260930-090012-rec-ab261080");
        assert!(id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        assert!(session_id_for("weird id").starts_with("rec-"));
    }

    #[test]
    fn tokens_become_timestamped_paragraphs_on_the_class_clock() {
        let spans = [RecordingSpan { started_at: "2026-09-30T01:00:00.000Z".into(), ended_at: Some("2026-09-30T02:00:00.000Z".into()), audio_offset_ms: 0 }];
        let tokens = vec![
            tok("Good", 1_000, 1_200),
            tok(" morn", 1_200, 1_400),
            tok("ing.", 1_400, 1_600),
            // 3 s pause → new paragraph
            tok(" Today", 4_600, 4_900),
            tok(" we", 4_900, 5_000),
            tok(" start.", 5_000, 5_400),
        ];
        let s = build_session(&meta(&spans), &tokens);
        assert_eq!(s.chunks.len(), 1);
        let segs = &s.chunks[0].segments;
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].src, "Good morning.");
        assert_eq!(segs[1].src, "Today we start.");
        assert_eq!(segs[0].ts, local_hms("2026-09-30T01:00:00.000Z", 1_000));
        assert_eq!(segs[1].ts, local_hms("2026-09-30T01:00:00.000Z", 4_600));
        assert!(segs.iter().all(|x| x.tgt.is_empty()));
        assert_eq!(s.created_at, "2026-09-30T01:00:00.000Z");
        assert_eq!(s.engine, "offline-soniox");
    }

    #[test]
    fn pause_resume_spans_become_chunks_with_real_wall_clock() {
        // Recorded 10 min, paused 20 min, recorded again.
        let spans = [
            RecordingSpan { started_at: "2026-09-30T01:00:00.000Z".into(), ended_at: Some("2026-09-30T01:10:00.000Z".into()), audio_offset_ms: 0 },
            RecordingSpan { started_at: "2026-09-30T01:30:00.000Z".into(), ended_at: None, audio_offset_ms: 600_000 },
        ];
        let tokens = vec![tok("Before.", 5_000, 6_000), tok("After.", 601_000, 602_000)];
        let mut m = meta(&spans);
        m.total_ms = 1_200_000;
        let s = build_session(&m, &tokens);
        assert_eq!(s.chunks.len(), 2);
        assert_eq!(s.chunks[1].started_at, "2026-09-30T01:30:00.000Z");
        assert_eq!(s.chunks[1].ended_at.as_deref(), Some("2026-09-30T01:40:00.000Z"));
        assert_eq!(s.chunks[1].segments[0].ts, local_hms("2026-09-30T01:30:00.000Z", 1_000));
        assert_eq!(s.duration_sec, 1_200);
    }

    #[test]
    fn speaker_change_and_translation_tokens() {
        let spans = [RecordingSpan { started_at: "2026-09-30T01:00:00.000Z".into(), ended_at: None, audio_offset_ms: 0 }];
        let mut a = tok("Question?", 1_000, 1_500);
        a.speaker = Some("1".into());
        let mut b = tok(" Answer.", 1_600, 2_000);
        b.speaker = Some("2".into());
        let t = AsrToken { text: "回答。".into(), is_translation: true, ..Default::default() };
        let s = build_session(&meta(&spans), &[a, b, t]);
        let segs = &s.chunks[0].segments;
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[1].src, "Answer.");
        assert_eq!(segs[1].tgt, "回答。");
    }

    #[test]
    fn sentence_level_tokens_get_spaces_but_cjk_does_not() {
        let spans = [RecordingSpan { started_at: "2026-09-30T01:00:00.000Z".into(), ended_at: None, audio_offset_ms: 0 }];
        let mut en1 = tok("First part", 1_000, 2_000);
        en1.standalone = true;
        let mut en2 = tok("continues here", 2_100, 3_000);
        en2.standalone = true;
        let mut zh1 = tok("我们先看", 3_100, 4_000);
        zh1.standalone = true;
        let mut zh2 = tok("第一题。", 4_100, 5_000);
        zh2.standalone = true;
        let s = build_session(&meta(&spans), &[en1, en2, zh1, zh2]);
        assert_eq!(s.chunks[0].segments[0].src, "First part continues here 我们先看第一题。");
    }

    #[test]
    fn quiet_cut_lands_in_silence_and_parts_cover_everything() {
        // 2 s of noise, 0.4 s silence, 2 s noise.
        let mut samples = vec![8000i16; 32_000];
        samples.extend(vec![0i16; 6_400]);
        samples.extend(vec![8000i16; 32_000]);
        assert_eq!(quietest_frame_ms(&samples), 2_000);

        let total = 95 * 60_000;
        let parts = plan_parts(total, 30 * 60_000, |t| t + 7_000);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], (0, 30 * 60_000 + 7_000));
        assert_eq!(parts[1].0, parts[0].1);
        assert_eq!(parts.last().unwrap().1, total);
        // A short tail is merged, never split off.
        assert_eq!(plan_parts(33 * 60_000, 30 * 60_000, |t| t).len(), 1);
        // Cut search is clamped to ±20 s of the target.
        assert_eq!(plan_parts(70 * 60_000, 30 * 60_000, |_| 0)[0].1, 30 * 60_000 - CUT_SEARCH_MS);
    }

    #[test]
    fn wav_slices_are_valid_and_crash_truncated_headers_are_ignored() {
        let path = std::env::temp_dir().join(format!("offline-{}.wav", uuid::Uuid::new_v4()));
        let pcm: Vec<u8> = (0..64_000u32).flat_map(|i| (i as i16).to_le_bytes()).collect(); // 4 s
        let mut bytes = recording::wav_header(32_000).to_vec(); // header says 1 s (stale checkpoint)
        bytes.extend_from_slice(&pcm);
        fs::write(&path, &bytes).unwrap();
        let info = inspect_wav(&path).unwrap();
        assert_eq!(info, WavInfo { data_offset: 44, data_bytes: 128_000 });
        assert_eq!(info.total_ms(), 4_000);
        let part = part_wav(&path, &info, 1_000, 3_000).unwrap();
        assert_eq!(part.len(), 44 + 64_000);
        assert_eq!(u32::from_le_bytes(part[40..44].try_into().unwrap()), 64_000);
        assert_eq!(&part[44..46], &16_000i16.to_le_bytes());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn multipart_body_shape() {
        let body = multipart_body("XYZ", &[], ("file", "a.wav", "audio/wav"), b"RIFF");
        let text = String::from_utf8(body).unwrap();
        assert!(text.starts_with("--XYZ\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n"));
        assert!(text.ends_with("RIFF\r\n--XYZ--\r\n"));
        let oss = String::from_utf8(multipart_body("B", &[("key", "dir/a.wav"), ("success_action_status", "200")], ("file", "a.wav", "audio/wav"), b"x")).unwrap();
        assert!(oss.starts_with("--B\r\nContent-Disposition: form-data; name=\"key\"\r\n\r\ndir/a.wav\r\n--B\r\n"));
        assert!(oss.find("success_action_status").unwrap() < oss.find("name=\"file\"").unwrap());
    }
}
