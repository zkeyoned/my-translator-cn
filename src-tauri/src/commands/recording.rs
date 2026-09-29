//! Standalone, local-only recording. PCM is streamed to disk, never held for the
//! whole session. Checkpointed WAV headers keep recordings usable after a crash.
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

pub struct ActiveRecording {
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    bytes: Arc<AtomicU64>,
    error: Arc<Mutex<Option<String>>>,
    worker: Option<JoinHandle<Result<(), String>>>,
    item: RecordingItem,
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
}

#[derive(Serialize)]
pub struct RecordingStatus {
    pub active: bool,
    pub paused: bool,
    pub duration_sec: f64,
    pub error: Option<String>,
}

fn directory(app: &AppHandle) -> Result<PathBuf, String> {
    let path = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings");
    fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

fn wav_header(bytes: u32) -> [u8; 44] {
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
    let (s, p, b, e) = (stop.clone(), paused.clone(), bytes.clone(), error.clone());
    let worker = std::thread::spawn(move || {
        let result = (|| {
            let mut last_sync = Instant::now();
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
    let active = state.0.lock().map_err(|e| e.to_string())?;
    let r = active.as_ref().ok_or("没有进行中的录音")?;
    r.paused.store(paused, Ordering::SeqCst);
    Ok(())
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
    let meta = PathBuf::from(&r.item.path).with_extension("json");
    let tmp = meta.with_extension("json.tmp");
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(&r.item).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    fs::rename(tmp, meta).map_err(|e| e.to_string())?;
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
) -> Result<Vec<RecordingItem>, String> {
    let active_id = state
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .as_ref()
        .map(|r| r.item.id.clone());
    let mut items = Vec::new();
    for entry in fs::read_dir(directory(&app)?)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("wav") {
            continue;
        }
        let id = path.file_stem().unwrap().to_string_lossy().to_string();
        if active_id.as_ref() == Some(&id) {
            continue;
        }
        let mut item = fs::read(path.with_extension("json"))
            .ok()
            .and_then(|s| serde_json::from_slice::<RecordingItem>(&s).ok())
            .unwrap_or(RecordingItem {
                id: id.clone(),
                title: "恢复的录音".into(),
                school: String::new(),
                course: String::new(),
                source: String::new(),
                created_at: String::new(),
                duration_sec: 0.0,
                path: String::new(),
            });
        let bytes = entry
            .metadata()
            .map_err(|e| e.to_string())?
            .len()
            .saturating_sub(44);
        item.duration_sec = bytes as f64 / 32000.0;
        item.path = path.to_string_lossy().into();
        // Recover the last partial second after an interrupted process.
        if bytes <= (u32::MAX - 36) as u64 {
            let mut f = OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(|e| e.to_string())?;
            checkpoint(&mut f, bytes)?;
        }
        items.push(item);
    }
    items.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(items)
}

#[tauri::command]
pub fn open_recording(app: AppHandle, id: Option<String>) -> Result<(), String> {
    let dir = directory(&app)?;
    let path = if let Some(id) = id {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err("Invalid recording id".into());
        }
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
}
