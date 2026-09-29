//! Standalone, local-only recording. PCM is streamed to disk, never held for the
//! whole session. Checkpointed WAV headers keep recordings usable after a crash.
//!
//! 「仅录音（不联网）」模式只用这里：不连接任何服务器。每段连续录音记一条 span
//! （墙钟开始时间 + 在 WAV 里的起点），课后转写靠它把音频偏移换回上课时刻，
//! 生成与实时转录相同的 Chunk / 时间戳结构。
use super::audio::AudioState;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, State};

#[derive(Default)]
pub struct RecordingState(pub Mutex<Option<ActiveRecording>>);

impl RecordingState {
    /// Id of the recording currently being written, if any.
    pub fn active_id(&self) -> Option<String> {
        self.0.lock().ok()?.as_ref().map(|r| r.item.id.clone())
    }
}

pub struct ActiveRecording {
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    bytes: Arc<AtomicU64>,
    error: Arc<Mutex<Option<String>>>,
    worker: Option<JoinHandle<Result<(), String>>>,
    item: RecordingItem,
    /// Shared with the writer thread, which splits a span after an audio gap.
    spans: Arc<Mutex<Vec<RecordingSpan>>>,
}

/// No audio for this long while not paused means the Mac slept (lid closed) or
/// the device stalled: the WAV continues seamlessly, so a new span keeps later
/// audio mapped to the real class time.
const GAP_SPLIT: Duration = Duration::from_secs(3);

/// One continuous stretch of recording (between start/resume and pause/stop).
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct RecordingSpan {
    /// Wall-clock start, RFC 3339 UTC (same shape as JS `toISOString()`).
    pub started_at: String,
    /// Wall-clock end; None while the span is still open (or after a crash).
    #[serde(default)]
    pub ended_at: Option<String>,
    /// Where this span begins inside the WAV data, in milliseconds.
    pub audio_offset_ms: u64,
}

/// Recording lifecycle as shown in the UI.
pub mod status {
    pub const RECORDING: &str = "recording";
    pub const PENDING: &str = "pending"; // 待转写
    pub const TRANSCRIBING: &str = "transcribing";
    pub const DONE: &str = "done";
    pub const FAILED: &str = "failed";
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn bytes_to_ms(bytes: u64) -> u64 {
    bytes / 32
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RecordingItem {
    pub id: String,
    pub title: String,
    pub school: String,
    pub course: String,
    pub source: String,
    pub created_at: String,
    pub duration_sec: f64,
    pub path: String,
    /// "" for files written before 2026-09-30; see [`status`].
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub spans: Vec<RecordingSpan>,
    /// Course-library session produced by 课后转写.
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub transcribe_provider: Option<String>,
    #[serde(default)]
    pub transcribe_error: Option<String>,
    #[serde(default)]
    pub transcribed_at: Option<String>,
}

#[derive(Serialize)]
pub struct RecordingStatus {
    pub active: bool,
    pub paused: bool,
    pub duration_sec: f64,
    pub error: Option<String>,
}

pub fn directory(app: &AppHandle) -> Result<PathBuf, String> {
    let path = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings");
    fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

pub(crate) fn wav_header(bytes: u32) -> [u8; 44] {
    let mut h = [0; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + bytes).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&16000u32.to_le_bytes());
    h[28..32].copy_from_slice(&32000u32.to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&bytes.to_le_bytes());
    h
}

fn checkpoint(file: &mut File, bytes: u64) -> Result<(), String> {
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    file.write_all(&wav_header(bytes as u32))
        .map_err(|e| e.to_string())?;
    file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    file.sync_data().map_err(|e| e.to_string())
}

pub fn validate_recording_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 80 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("Invalid recording id".into());
    }
    Ok(())
}

/// Atomic metadata write (tmp + rename) so a crash never leaves half a JSON.
pub fn write_meta(item: &RecordingItem) -> Result<(), String> {
    let meta = PathBuf::from(&item.path).with_extension("json");
    let tmp = meta.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(item).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    fs::rename(tmp, meta).map_err(|e| e.to_string())
}

/// Reads a recording's metadata, filling in what older / crashed files lack.
pub fn load_item(dir: &std::path::Path, id: &str) -> Result<RecordingItem, String> {
    validate_recording_id(id)?;
    let path = dir.join(format!("{}.wav", id));
    if !path.exists() {
        return Err("录音文件不存在".into());
    }
    let mut item = fs::read(path.with_extension("json"))
        .ok()
        .and_then(|s| serde_json::from_slice::<RecordingItem>(&s).ok())
        .unwrap_or(RecordingItem {
            id: id.to_string(),
            title: "恢复的录音".into(),
            school: String::new(),
            course: String::new(),
            source: String::new(),
            created_at: String::new(),
            duration_sec: 0.0,
            path: String::new(),
            status: String::new(),
            spans: Vec::new(),
            session_id: None,
            transcribe_provider: None,
            transcribe_error: None,
            transcribed_at: None,
        });
    let bytes = fs::metadata(&path)
        .map_err(|e| e.to_string())?
        .len()
        .saturating_sub(44);
    item.duration_sec = bytes as f64 / 32000.0;
    item.path = path.to_string_lossy().into();
    normalize(&mut item);
    Ok(item)
}

/// Legacy / interrupted recordings become 「待转写」; missing spans are derived
/// from created_at so every recording can be mapped back to wall-clock time.
fn normalize(item: &mut RecordingItem) {
    if item.status.is_empty() || item.status == status::RECORDING {
        item.status = status::PENDING.into();
    }
    if item.spans.is_empty() {
        let started = chrono::DateTime::parse_from_rfc3339(&item.created_at)
            .map(|d| d.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_else(|_| {
                // Fall back to the id's local timestamp: 20260923-012848-<uuid>.
                chrono::NaiveDateTime::parse_from_str(item.id.get(..15).unwrap_or(""), "%Y%m%d-%H%M%S")
                    .ok()
                    .and_then(|n| n.and_local_timezone(chrono::Local).single())
                    .map(|d| d.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                    .unwrap_or_else(now_iso)
            });
        item.spans.push(RecordingSpan { started_at: started, ended_at: None, audio_offset_ms: 0 });
    }
}

#[tauri::command]
pub fn start_recording(
    app: AppHandle,
    audio: State<'_, AudioState>,
    state: State<'_, RecordingState>,
    source: String,
    school: String,
    course: String,
    title: String,
) -> Result<RecordingItem, String> {
    let mut active = state.0.lock().map_err(|e| e.to_string())?;
    if active.is_some() {
        return Err("已有录音进行中，请先保存。".into());
    }
    if audio
        .active_receiver
        .lock()
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err("请先暂停实时翻译，再开始录音。".into());
    }
    if source != "microphone" && source != "system" {
        return Err("请选择麦克风或系统声音。".into());
    }
    let dir = directory(&app)?;
    let id = format!(
        "{}-{}",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        uuid::Uuid::new_v4()
    );
    let path = dir.join(format!("{}.wav", id));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    checkpoint(&mut file, 0)?;
    let rx = if source == "microphone" {
        let mut mic = audio.microphone.lock().map_err(|e| e.to_string())?;
        match mic.start() {
            Ok(rx) => Ok(rx),
            Err(e) => {
                mic.stop();
                Err(e)
            }
        }
    } else {
        audio
            .system_audio
            .lock()
            .map_err(|e| e.to_string())?
            .start()
    };
    let rx = match rx {
        Ok(rx) => rx,
        Err(e) => {
            let _ = fs::remove_file(path);
            return Err(e);
        }
    };
    let item = RecordingItem {
        id,
        title: title.trim().chars().take(200).collect(),
        school,
        course,
        source,
        created_at: chrono::Local::now().to_rfc3339(),
        duration_sec: 0.0,
        path: path.to_string_lossy().into(),
        status: status::RECORDING.into(),
        spans: vec![RecordingSpan { started_at: now_iso(), ended_at: None, audio_offset_ms: 0 }],
        session_id: None,
        transcribe_provider: None,
        transcribe_error: None,
        transcribed_at: None,
    };
    // Write metadata before starting the worker; WAV remains discoverable if this fails.
    if let Err(e) = fs::write(
        path.with_extension("json"),
        serde_json::to_vec_pretty(&item).map_err(|e| e.to_string())?,
    ) {
        if item.source == "microphone" {
            if let Ok(mut mic) = audio.microphone.lock() {
                mic.stop();
            }
        } else if let Ok(sys) = audio.system_audio.lock() {
            sys.stop();
        }
        return Err(e.to_string());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(false));
    let bytes = Arc::new(AtomicU64::new(0));
    let error = Arc::new(Mutex::new(None));
    let spans = Arc::new(Mutex::new(item.spans.clone()));
    let (s, p, b, e, sp) = (stop.clone(), paused.clone(), bytes.clone(), error.clone(), spans.clone());
    let worker = std::thread::spawn(move || {
        let result = (|| {
            let mut last_sync = Instant::now();
            // Wall clock (SystemTime keeps running during sleep; Instant does not on macOS).
            let mut last_arrival = std::time::SystemTime::now();
            loop {
                let data = if s.load(Ordering::SeqCst) {
                    rx.try_recv().ok()
                } else {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(data) => Some(data),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) if s.load(Ordering::SeqCst) => break,
                        Err(_) => {
                            return Err("音频设备已断开；已收到的录音仍保存在本机。".to_string());
                        }
                    }
                };
                let Some(data) = data else {
                    break;
                };
                let arrived = std::time::SystemTime::now();
                let gap = arrived.duration_since(last_arrival).unwrap_or_default();
                last_arrival = arrived;
                if gap >= GAP_SPLIT && !p.load(Ordering::SeqCst) {
                    if let Ok(mut spans) = sp.lock() {
                        split_after_gap(&mut spans, arrived - gap, arrived, bytes_to_ms(b.load(Ordering::SeqCst)));
                    }
                }
                if !p.load(Ordering::SeqCst) {
                    let len = data.len() - data.len() % 2;
                    if b.load(Ordering::SeqCst) + len as u64 > (u32::MAX - 36) as u64 {
                        return Err("录音达到 WAV 大小上限，请保存后新开一段。".into());
                    }
                    file.write_all(&data[..len]).map_err(|e| e.to_string())?;
                    b.fetch_add(len as u64, Ordering::SeqCst);
                }
                if last_sync.elapsed() >= Duration::from_secs(1) {
                    checkpoint(&mut file, b.load(Ordering::SeqCst))?;
                    last_sync = Instant::now();
                }
            }
            Ok(())
        })();
        let result = result.and(checkpoint(&mut file, b.load(Ordering::SeqCst)));
        if let Err(ref message) = result {
            if let Ok(mut error) = e.lock() {
                *error = Some(message.clone());
            }
        }
        result
    });
    *active = Some(ActiveRecording {
        stop,
        paused,
        bytes,
        error,
        worker: Some(worker),
        item: item.clone(),
        spans,
    });
    Ok(item)
}

#[tauri::command]
pub fn recording_status(state: State<'_, RecordingState>) -> Result<RecordingStatus, String> {
    let active = state.0.lock().map_err(|e| e.to_string())?;
    Ok(match active.as_ref() {
        Some(r) => RecordingStatus {
            active: true,
            paused: r.paused.load(Ordering::SeqCst),
            duration_sec: r.bytes.load(Ordering::SeqCst) as f64 / 32000.0,
            error: r.error.lock().map_err(|e| e.to_string())?.clone(),
        },
        None => RecordingStatus {
            active: false,
            paused: false,
            duration_sec: 0.0,
            error: None,
        },
    })
}

#[tauri::command]
pub fn pause_recording(state: State<'_, RecordingState>, paused: bool) -> Result<(), String> {
    let mut active = state.0.lock().map_err(|e| e.to_string())?;
    let r = active.as_mut().ok_or("没有进行中的录音")?;
    let was_paused = r.paused.swap(paused, Ordering::SeqCst);
    if was_paused == paused {
        return Ok(());
    }
    let offset = bytes_to_ms(r.bytes.load(Ordering::SeqCst));
    let mut spans = r.spans.lock().map_err(|e| e.to_string())?;
    mark_span(&mut spans, paused, offset);
    // Best effort: spans also reach disk on stop; this keeps them after a crash.
    let mut item = r.item.clone();
    item.spans = spans.clone();
    let _ = write_meta(&item);
    Ok(())
}

/// Closes the open span where audio stopped and opens a new one where it resumed.
fn split_after_gap(spans: &mut Vec<RecordingSpan>, stopped: std::time::SystemTime, resumed: std::time::SystemTime, offset_ms: u64) {
    let iso = |t: std::time::SystemTime| {
        chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    if let Some(last) = spans.last_mut() {
        if last.ended_at.is_none() {
            last.ended_at = Some(iso(stopped));
        }
    }
    spans.push(RecordingSpan { started_at: iso(resumed), ended_at: None, audio_offset_ms: offset_ms });
}

/// Pausing closes the open span; resuming opens a new one at the current WAV offset.
fn mark_span(spans: &mut Vec<RecordingSpan>, paused: bool, offset_ms: u64) {
    if paused {
        if let Some(last) = spans.last_mut() {
            if last.ended_at.is_none() {
                last.ended_at = Some(now_iso());
            }
        }
    } else {
        spans.push(RecordingSpan { started_at: now_iso(), ended_at: None, audio_offset_ms: offset_ms });
    }
}

pub fn finish(audio: &AudioState, state: &RecordingState) -> Result<Option<RecordingItem>, String> {
    let mut active = state.0.lock().map_err(|e| e.to_string())?;
    let Some(mut r) = active.take() else {
        return Ok(None);
    };
    r.stop.store(true, Ordering::SeqCst);
    if r.item.source == "microphone" {
        if let Ok(mut mic) = audio.microphone.lock() {
            mic.stop();
        }
    } else if let Ok(sys) = audio.system_audio.lock() {
        sys.stop();
    }
    let result = r
        .worker
        .take()
        .unwrap()
        .join()
        .map_err(|_| "录音写入线程退出异常".to_string())?;
    r.item.duration_sec = r.bytes.load(Ordering::SeqCst) as f64 / 32000.0;
    r.item.spans = r.spans.lock().map(|s| s.clone()).unwrap_or_else(|p| p.into_inner().clone());
    if let Some(last) = r.item.spans.last_mut() {
        if last.ended_at.is_none() {
            last.ended_at = Some(now_iso());
        }
    }
    // A span opened by a resume that recorded nothing is noise.
    let total_ms = bytes_to_ms(r.bytes.load(Ordering::SeqCst));
    if r.item.spans.len() > 1 {
        r.item.spans.retain(|s| s.audio_offset_ms < total_ms || s.audio_offset_ms == 0);
    }
    r.item.status = status::PENDING.into();
    write_meta(&r.item)?;
    result?;
    Ok(Some(r.item))
}

#[tauri::command]
pub fn stop_recording(
    audio: State<'_, AudioState>,
    state: State<'_, RecordingState>,
) -> Result<Option<RecordingItem>, String> {
    finish(&audio, &state)
}

#[tauri::command]
pub fn list_recordings(
    app: AppHandle,
    state: State<'_, RecordingState>,
    transcribe: State<'_, super::offline_transcribe::TranscribeState>,
) -> Result<Vec<RecordingItem>, String> {
    let active_id = state
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .as_ref()
        .map(|r| r.item.id.clone());
    let dir = directory(&app)?;
    let mut items = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("wav") {
            continue;
        }
        let id = path.file_stem().unwrap().to_string_lossy().to_string();
        if active_id.as_ref() == Some(&id) || validate_recording_id(&id).is_err() {
            continue;
        }
        let mut item = load_item(&dir, &id)?;
        let bytes = (item.duration_sec * 32000.0).round() as u64;
        // Recover the last partial second after an interrupted process.
        if bytes <= (u32::MAX - 36) as u64 {
            let mut f = OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(|e| e.to_string())?;
            checkpoint(&mut f, bytes)?;
        }
        if item.status == status::TRANSCRIBING && !transcribe.is_running(&id) {
            item.status = status::FAILED.into();
            item.transcribe_error = Some("上次转写被中断，可点「重试」（已完成的分段不会重传）。".into());
        }
        items.push(item);
    }
    items.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(items)
}

/// Called by the frontend after it saved the transcribed session to the course library.
#[tauri::command]
pub fn mark_recording_transcribed(
    app: AppHandle,
    id: String,
    session_id: String,
    provider: String,
) -> Result<RecordingItem, String> {
    let dir = directory(&app)?;
    let mut item = load_item(&dir, &id)?;
    item.status = status::DONE.into();
    item.session_id = Some(session_id);
    item.transcribe_provider = Some(provider);
    item.transcribe_error = None;
    item.transcribed_at = Some(now_iso());
    write_meta(&item)?;
    Ok(item)
}

#[tauri::command]
pub fn open_recording(app: AppHandle, id: Option<String>) -> Result<(), String> {
    let dir = directory(&app)?;
    let path = if let Some(id) = id {
        validate_recording_id(&id)?;
        dir.join(format!("{}.wav", id))
    } else {
        dir
    };
    if !path.exists() {
        return Err("录音文件不存在".into());
    }
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("open")
            .arg(path)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("无法打开录音".into());
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        use tauri_plugin_opener::OpenerExt;
        app.opener()
            .open_path(path.to_string_lossy(), None::<&str>)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checkpoint_keeps_audio_and_repairs_header() {
        let path = std::env::temp_dir().join(format!("recorder-{}.wav", uuid::Uuid::new_v4()));
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        checkpoint(&mut f, 0).unwrap();
        f.write_all(&vec![42; 32000]).unwrap();
        checkpoint(&mut f, 32000).unwrap();
        f.write_all(&[1, 2, 3, 4]).unwrap();
        checkpoint(&mut f, 32004).unwrap();
        let data = fs::read(&path).unwrap();
        assert_eq!(data.len(), 32048);
        assert_eq!(&data[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(data[40..44].try_into().unwrap()), 32004);
        assert_eq!(&data[44..48], &[42; 4]);
        assert_eq!(&data[data.len() - 4..], &[1, 2, 3, 4]);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn pause_resume_opens_and_closes_spans() {
        let mut spans = vec![RecordingSpan { started_at: now_iso(), ended_at: None, audio_offset_ms: 0 }];
        mark_span(&mut spans, true, 60_000);
        assert!(spans[0].ended_at.is_some());
        mark_span(&mut spans, false, 60_000);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[1].audio_offset_ms, 60_000);
        assert!(spans[1].ended_at.is_none());
    }

    #[test]
    fn sleep_gap_starts_a_new_span_at_the_same_audio_offset() {
        let t0 = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_000_000);
        let mut spans = vec![RecordingSpan { started_at: "2026-09-21T12:53:20.000Z".into(), ended_at: None, audio_offset_ms: 0 }];
        split_after_gap(&mut spans, t0, t0 + Duration::from_secs(600), 120_000);
        assert_eq!(spans.len(), 2);
        assert!(spans[0].ended_at.is_some());
        assert_eq!(spans[1].audio_offset_ms, 120_000);
        let a = chrono::DateTime::parse_from_rfc3339(spans[0].ended_at.as_ref().unwrap()).unwrap();
        let b = chrono::DateTime::parse_from_rfc3339(&spans[1].started_at).unwrap();
        assert_eq!((b - a).num_seconds(), 600);
    }

    #[test]
    fn legacy_metadata_becomes_pending_with_a_span() {
        // Exactly the shape written on 2026-09-23 (no status / spans).
        let legacy = r#"{"id":"20260923-012848-ab261080-dc0f-4ba7-86f4-bf59d75f9b7a","title":"","school":"BNBU","course":"数据结构与算法","source":"microphone","created_at":"2026-09-23T01:28:48.123+08:00","duration_sec":7.4,"path":"/x.wav"}"#;
        let mut item: RecordingItem = serde_json::from_str(legacy).unwrap();
        normalize(&mut item);
        assert_eq!(item.status, status::PENDING);
        assert_eq!(item.spans.len(), 1);
        assert_eq!(item.spans[0].started_at, "2026-09-22T17:28:48.123Z");
        assert_eq!(item.spans[0].audio_offset_ms, 0);
    }
}
