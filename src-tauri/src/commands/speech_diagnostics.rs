// Local numeric diagnostics only: no audio, transcript, API key or network config.
use std::io::Write;
pub fn trace(stage: &str, count: u64, bytes: u64, peak: u64) {
    let Some(base) = dirs::data_dir() else { return };
    let path = base.join("com.personal.translator").join("speech-diagnostics.log");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{} {} count={} bytes={} peak={}", chrono::Local::now().format("%H:%M:%S"), stage, count, bytes, peak);
    }
}
pub fn peak(pcm: &[u8]) -> u64 {
    pcm.chunks_exact(2).map(|b| i16::from_le_bytes([b[0],b[1]]).unsigned_abs() as u64).max().unwrap_or(0)
}
#[tauri::command]
pub fn speech_diagnostic(stage: String, count: u64, bytes: u64) {
    if ["frontend_audio", "frontend_response", "frontend_response_error", "frontend_original", "frontend_translation"].contains(&stage.as_str()) {
        trace(&stage, count, bytes, 0);
    }
}
