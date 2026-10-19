// Local diagnostics only: no audio, transcript, API key or network config.
// Every line: "YYYY-MM-DD HH:MM:SS stage count=N bytes=N peak=N [detail=\"...\"]".
// Lifecycle stages (socket_close / socket_error / record_stop / ...) carry a short
// sanitized `detail` so a dropped session can be explained afterwards.
use std::io::Write;

fn write_line(line: &str) {
    let Some(base) = dirs::data_dir() else { return };
    let path = base.join("com.personal.translator").join("speech-diagnostics.log");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{}", line);
    }
}

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn trace(stage: &str, count: u64, bytes: u64, peak: u64) {
    write_line(&format!("{} {} count={} bytes={} peak={}", now(), stage, count, bytes, peak));
}

/// One-line, length-capped, secret-scrubbed free text (close reasons, errors).
pub fn sanitize(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let scrubbed: Vec<String> = flat
        .split_whitespace()
        .map(|word| {
            // Long opaque tokens (API keys, request ids with secrets) never go to disk.
            let token_like = word.len() >= 28
                && word.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').count() * 10 >= word.len() * 9;
            if token_like || word.starts_with("sk-") { "***".to_string() } else { word.to_string() }
        })
        .collect();
    scrubbed.join(" ").chars().take(200).collect::<String>().replace('"', "'")
}

pub fn trace_note(stage: &str, count: u64, bytes: u64, detail: &str) {
    write_line(&format!(
        "{} {} count={} bytes={} peak=0 detail=\"{}\"",
        now(), stage, count, bytes, sanitize(detail)
    ));
}

pub fn peak(pcm: &[u8]) -> u64 {
    pcm.chunks_exact(2).map(|b| i16::from_le_bytes([b[0],b[1]]).unsigned_abs() as u64).max().unwrap_or(0)
}

const FRONTEND_STAGES: [&str; 14] = [
    "frontend_audio", "frontend_response", "frontend_response_error", "frontend_original", "frontend_translation",
    "record_start", "record_stop", "socket_close", "socket_error", "reconnect", "reconnect_giveup",
    "stall", "audio_silent", "audio_reacquire",
];

#[tauri::command]
pub fn speech_diagnostic(stage: String, count: u64, bytes: u64, detail: Option<String>) {
    if !FRONTEND_STAGES.contains(&stage.as_str()) {
        return;
    }
    match detail {
        Some(d) if !d.is_empty() => trace_note(&stage, count, bytes, &d),
        _ => trace(&stage, count, bytes, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_flattens_scrubs_and_caps() {
        assert_eq!(sanitize("a\nb\tc"), "a b c");
        assert_eq!(sanitize("key sk-abcdefghijklmnopqrstuvwxyz0123 end"), "key *** end");
        assert_eq!(sanitize(&"x ".repeat(300)).chars().count(), 200);
        assert!(!sanitize("say \"hi\"").contains('"'));
    }

    #[test]
    fn peak_of_silence_is_zero() {
        assert_eq!(peak(&[0u8; 640]), 0);
        assert_eq!(peak(&[0x10, 0x00, 0xF0, 0xFF]), 16);
    }
}
