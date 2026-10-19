// Qwen LiveTranslate Flash realtime translation provider — backend WS bridge.
//
// Mirrors `my-translator-mobile` v0.4.3 client (see
// my-translator-mobile/src/engines/qwen-realtime-client.ts).
//
// Key facts (qwen3.8, Beijing region — probed with a real key 2026-10-15):
//   - WS URL: dashscope.aliyuncs.com (Beijing) + ?model=qwen3.8-livetranslate-flash-realtime.
//     A Beijing key is rejected by the dashscope-intl (Singapore) endpoint.
//   - Audio in: pcm16 @ 16kHz mono (no resampling — Soniox pipeline native rate)
//   - Server-side turn detection; one response spans a whole speech turn.
//   - Text-only output (`output_modalities`). `voice` must still be a valid
//     preset — the session default "Chelsie" errors out on the first turn.
//   - Source language optional: omitted → model auto-detects.
//   - Source transcript is free and streamed alongside the translation.
//
// Event mapping (qwen3.8 — deltas, not snapshots):
//   conversation.item.input_audio_transcription.delta → appended; Source(text=pending source)
//   response.text.delta → appended; Transcript(is_final=false, text=pending)
//   response.text.done  → Transcript(is_final=true, text=rest of turn, source)
//   A long turn (continuous lecture) is cut into finals at sentence ends so
//   captions and the session log don't wait for the speaker to pause.
//   error               → Error

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use futures_util::{SinkExt, StreamExt};
use http::Request;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::ipc::Channel;
use tauri::State;
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const QWEN_REALTIME_HOST: &str = "dashscope.aliyuncs.com";
const QWEN_REALTIME_URL: &str =
    "wss://dashscope.aliyuncs.com/api-ws/v1/realtime?model=qwen3.8-livetranslate-flash-realtime";
/// Pending translation at least this many chars that ends a sentence is
/// emitted as a final segment without waiting for the turn to end.
const SENTENCE_CUT_CHARS: usize = 60;
/// WebSocket handshake budget. Without it a black-holed connect hangs forever and
/// the UI keeps saying "connecting".
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
/// Stall watchdog: the server emits events (VAD, transcription deltas) while speech
/// flows in. Audible audio for this long without a single server event means the
/// stream is dead although TCP looks open: end the session so the client reconnects.
const STALL_AFTER: Duration = Duration::from_secs(45);
/// Batch peak (16-bit) above which a 200 ms batch counts as "audible".
const LOUD_PEAK: u64 = 600;

#[derive(Debug, Deserialize)]
pub struct QwenRealtimeConfig {
    pub api_key: String,
    /// BCP-47-ish code (e.g. "en", "ja"). "auto" or empty → model auto-detects.
    pub source_language: String,
    /// BCP-47-ish code (e.g. "vi"). Sent as `translation.language`.
    pub target_language: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum QwenEvent {
    Status {
        state: String,
        message: Option<String>,
    },
    Transcript {
        text: String,
        is_final: bool,
        /// Source-language text heard since the previous final (finals only).
        source: Option<String>,
    },
    /// Source-language text heard since the previous final (live, not final).
    Source {
        text: String,
    },
    Error {
        code: String,
        message: String,
    },
    Closed {
        reason: String,
    },
}

struct Session {
    audio_tx: mpsc::UnboundedSender<Vec<u8>>,
    stop_tx: mpsc::UnboundedSender<()>,
}

#[derive(Default)]
pub struct QwenState {
    sessions: Arc<Mutex<HashMap<u64, Session>>>,
    next_id: Mutex<u64>,
}

#[tauri::command]
pub async fn qwen_realtime_start(
    config: QwenRealtimeConfig,
    on_event: Channel<QwenEvent>,
    state: State<'_, QwenState>,
) -> Result<u64, String> {
    if config.api_key.trim().is_empty() {
        return Err("Qwen (DashScope) API key is empty".into());
    }

    let session_id = {
        let mut id = state.next_id.lock().unwrap();
        *id += 1;
        *id
    };

    let (audio_tx, audio_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (stop_tx, stop_rx) = mpsc::unbounded_channel::<()>();

    let session = Session { audio_tx, stop_tx };
    state.sessions.lock().unwrap().insert(session_id, session);

    let event_ch = on_event.clone();
    let sessions = state.sessions.clone();

    tokio::spawn(async move {
        let _ = event_ch.send(QwenEvent::Status {
            state: "connecting".into(),
            message: None,
        });

        let result = run_session(config, audio_rx, stop_rx, event_ch.clone()).await;

        // A finished session must leave the registry: a leaked entry keeps the
        // audio sender alive and later audio is silently swallowed by a dead task.
        if let Ok(mut map) = sessions.lock() {
            map.remove(&session_id);
        }

        // Exactly ONE Closed per session. (Two used to be sent - one with the real
        // reason, one "session_ended" - and the client reconnected twice, leaking a
        // live session on every drop until the account hit its connection limit.)
        let reason = match result {
            Ok(reason) => reason,
            Err(e) => {
                super::speech_diagnostics::trace_note("socket_error", 0, 0, &format!("qwen session failed: {e}"));
                let _ = event_ch.send(QwenEvent::Error {
                    code: "session_failed".into(),
                    message: e.clone(),
                });
                format!("error: {e}")
            }
        };
        super::speech_diagnostics::trace_note("socket_close", 0, 0, &format!("qwen session ended: {reason}"));
        let _ = event_ch.send(QwenEvent::Closed { reason });
    });

    Ok(session_id)
}

#[tauri::command]
pub async fn qwen_realtime_send_audio(
    session_id: u64,
    pcm: Vec<u8>,
    state: State<'_, QwenState>,
) -> Result<(), String> {
    let sessions = state.sessions.lock().unwrap();
    let session = sessions
        .get(&session_id)
        .ok_or_else(|| format!("Session {} not found", session_id))?;

    session
        .audio_tx
        .send(pcm)
        .map_err(|e| format!("send audio failed: {}", e))?;
    Ok(())
}

#[tauri::command]
pub async fn qwen_realtime_stop(
    session_id: u64,
    state: State<'_, QwenState>,
) -> Result<(), String> {
    let mut sessions = state.sessions.lock().unwrap();
    if let Some(session) = sessions.remove(&session_id) {
        let _ = session.stop_tx.send(());
    }
    Ok(())
}

async fn run_session(
    cfg: QwenRealtimeConfig,
    mut audio_rx: mpsc::UnboundedReceiver<Vec<u8>>,
    mut stop_rx: mpsc::UnboundedReceiver<()>,
    event_ch: Channel<QwenEvent>,
) -> Result<String, String> {
    let request = build_request(&cfg.api_key)?;

    let connection = tokio::select! {
        _ = stop_rx.recv() => return Ok("client_stop".into()),
        result = tokio::time::timeout(CONNECT_TIMEOUT, connect_async(request)) => result
            .map_err(|_| "websocket connect timed out".to_string())?
            .map_err(|e| format!("websocket connect: {}", e))?,
    };
    let (ws_stream, _) = connection;

    let (mut ws_sink, mut ws_stream) = ws_stream.split();

    let session_update = build_session_update(&cfg);
    ws_sink
        .send(Message::Text(session_update.into()))
        .await
        .map_err(|e| format!("send session.update: {}", e))?;

    super::speech_diagnostics::trace_note("socket_open", 1, 0, "qwen websocket open");
    let _ = event_ch.send(QwenEvent::Status {
        state: "ready".into(),
        message: None,
    });

    let mut turn = Turn::default();
    let mut sent_batches = 0u64;
    let mut events_seen = 0u64;
    let mut last_event = tokio::time::Instant::now();
    let (mut loud, mut batches) = (0u32, 0u32);
    let mut watchdog = tokio::time::interval(Duration::from_secs(5));

    loop {
        tokio::select! {
            biased;

            _ = stop_rx.recv() => {
                let _ = ws_sink.send(Message::Close(None)).await;
                return Ok("client_stop".into());
            }

            Some(pcm) = audio_rx.recv() => {
                sent_batches += 1;
                batches = batches.saturating_add(1);
                let peak = super::speech_diagnostics::peak(&pcm);
                if peak >= LOUD_PEAK { loud = loud.saturating_add(1); }
                if sent_batches <= 3 || sent_batches % 50 == 0 {
                    super::speech_diagnostics::trace("socket_audio", sent_batches, pcm.len() as u64, peak);
                }
                let b64 = B64.encode(&pcm);
                let evt = serde_json::json!({
                    "type": "input_audio_buffer.append",
                    "audio": b64,
                });
                if let Err(e) = ws_sink.send(Message::Text(evt.to_string().into())).await {
                    return Err(format!("send audio: {}", e));
                }
            }

            _ = watchdog.tick() => {
                let silent_for = last_event.elapsed();
                if silent_for > STALL_AFTER && loud >= 40 && loud * 100 >= batches * 30 {
                    super::speech_diagnostics::trace_note("stall", sent_batches, events_seen, &format!("qwen: {}s without a server event while audible audio is being sent", silent_for.as_secs()));
                    return Err(format!("qwen stalled: no server event for {}s while audio is flowing", silent_for.as_secs()));
                }
            }

            msg = ws_stream.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        events_seen += 1;
                        last_event = tokio::time::Instant::now();
                        loud = 0;
                        batches = 0;
                        for evt in turn.handle(&text) {
                            if let QwenEvent::Error { code, message } = &evt {
                                super::speech_diagnostics::trace_note("socket_error", events_seen, 0, &format!("qwen server error {code}: {message}"));
                            }
                            let _ = event_ch.send(evt);
                        }
                    }
                    Some(Ok(Message::Binary(_))) => {}
                    Some(Ok(Message::Close(frame))) => {
                        let reason = frame
                            .map(|f| format!("{}: {}", f.code, f.reason))
                            .unwrap_or_else(|| "remote_close".into());
                        return Ok(format!("server close {reason}"));
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Err(format!("ws error: {}", e)),
                    None => return Ok("stream ended without close frame".into()),
                }
            }
        }
    }
}

fn build_request(api_key: &str) -> Result<Request<()>, String> {
    Request::builder()
        .uri(QWEN_REALTIME_URL)
        .header("Authorization", format!("Bearer {}", api_key))
        .header("Host", QWEN_REALTIME_HOST)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header(
            "Sec-WebSocket-Key",
            tokio_tungstenite::tungstenite::handshake::client::generate_key(),
        )
        .body(())
        .map_err(|e| format!("build request: {}", e))
}

fn build_session_update(cfg: &QwenRealtimeConfig) -> String {
    let mut session = serde_json::json!({
        "output_modalities": ["text"],
        "voice": "Tina",
        "translation": { "language": cfg.target_language },
    });
    let source = cfg.source_language.trim();
    if !source.is_empty() && source != "auto" {
        session["input_audio_transcription"] = serde_json::json!({ "language": source });
    }

    serde_json::json!({
        "type": "session.update",
        "session": session,
    })
    .to_string()
}

/// Accumulates qwen3.8 delta events for the current speech turn.
#[derive(Default)]
struct Turn {
    /// Source-language text not yet attached to a final segment.
    source: String,
    /// Translation text not yet emitted as final.
    pending: String,
    /// Translation of the current response already emitted as finals.
    emitted: String,
}

impl Turn {
    fn final_segment(&mut self, text: String) -> QwenEvent {
        let source = std::mem::take(&mut self.source).trim().to_string();
        QwenEvent::Transcript {
            text,
            is_final: true,
            source: (!source.is_empty()).then_some(source),
        }
    }

    fn handle(&mut self, text: &str) -> Vec<QwenEvent> {
        let value: serde_json::Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(_) => return vec![],
        };
        let evt_type = value.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let field = |name: &str| value.get(name).and_then(|v| v.as_str()).unwrap_or("").to_string();

        match evt_type {
            "conversation.item.input_audio_transcription.delta" => {
                self.source.push_str(&field("delta"));
                let text = self.source.trim().to_string();
                if text.is_empty() {
                    return vec![];
                }
                vec![QwenEvent::Source { text }]
            }

            "response.text.delta" => {
                self.pending.push_str(&field("delta"));
                let ends_sentence = self
                    .pending
                    .trim_end()
                    .ends_with(['。', '！', '？', '.', '!', '?']);
                if ends_sentence && self.pending.chars().count() >= SENTENCE_CUT_CHARS {
                    let seg = std::mem::take(&mut self.pending);
                    self.emitted.push_str(&seg);
                    return vec![self.final_segment(seg)];
                }
                if self.pending.is_empty() {
                    return vec![];
                }
                vec![QwenEvent::Transcript {
                    text: self.pending.clone(),
                    is_final: false,
                    source: None,
                }]
            }

            "response.text.done" => {
                // `text` is the whole turn; drop what was already cut off.
                let full = field("text");
                let rest = match full.strip_prefix(self.emitted.as_str()) {
                    Some(r) if !full.is_empty() => r.to_string(),
                    _ => std::mem::take(&mut self.pending),
                };
                self.pending.clear();
                self.emitted.clear();
                let rest = rest.trim().to_string();
                if rest.is_empty() {
                    return vec![];
                }
                eprintln!(
                    "[qwen-livetranslate] DONE: {}",
                    rest.chars().take(120).collect::<String>()
                );
                vec![self.final_segment(rest)]
            }

            "error" => {
                let err = value.get("error");
                let get = |k: &str| {
                    err.and_then(|e| e.get(k))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string()
                };
                let code = get("code");
                vec![QwenEvent::Error {
                    code: if code.is_empty() { "unknown".into() } else { code },
                    message: get("message"),
                }]
            }

            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(turn: &mut Turn, events: &[serde_json::Value]) -> Vec<QwenEvent> {
        events.iter().flat_map(|e| turn.handle(&e.to_string())).collect()
    }

    fn finals(out: &[QwenEvent]) -> Vec<(String, Option<String>)> {
        out.iter()
            .filter_map(|e| match e {
                QwenEvent::Transcript { text, is_final: true, source } => Some((text.clone(), source.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn short_turn_emits_one_final_with_source() {
        let mut t = Turn::default();
        let out = feed(&mut t, &[
            serde_json::json!({"type": "conversation.item.input_audio_transcription.delta", "delta": "Next week "}),
            serde_json::json!({"type": "response.text.delta", "delta": "下周，"}),
            serde_json::json!({"type": "conversation.item.input_audio_transcription.delta", "delta": "we prove it."}),
            serde_json::json!({"type": "response.text.delta", "delta": "我们证明它。"}),
            serde_json::json!({"type": "response.text.done", "text": "下周，我们证明它。"}),
        ]);
        assert_eq!(finals(&out), vec![("下周，我们证明它。".into(), Some("Next week we prove it.".into()))]);
        let live_source: Vec<&str> = out
            .iter()
            .filter_map(|e| match e { QwenEvent::Source { text } => Some(text.as_str()), _ => None })
            .collect();
        assert_eq!(live_source, vec!["Next week", "Next week we prove it."]);
    }

    #[test]
    fn long_turn_is_cut_at_sentence_end_and_done_keeps_only_the_rest() {
        let mut t = Turn::default();
        let long = "导数用来衡量函数变化的快慢".repeat(5) + "。";
        let out = feed(&mut t, &[
            serde_json::json!({"type": "response.text.delta", "delta": long}),
            serde_json::json!({"type": "response.text.delta", "delta": "下周证明中值定理。"}),
            serde_json::json!({"type": "response.text.done", "text": format!("{}下周证明中值定理。", long)}),
        ]);
        let texts: Vec<String> = finals(&out).into_iter().map(|(t, _)| t).collect();
        assert_eq!(texts, vec![long, "下周证明中值定理。".to_string()]);
    }

    #[test]
    fn empty_turn_emits_nothing() {
        let mut t = Turn::default();
        let out = feed(&mut t, &[serde_json::json!({"type": "response.text.done", "text": ""})]);
        assert!(finals(&out).is_empty());
    }

    #[test]
    fn auto_source_is_omitted_from_session_update() {
        let cfg = |src: &str| QwenRealtimeConfig {
            api_key: "k".into(),
            source_language: src.into(),
            target_language: "zh".into(),
        };
        assert!(!build_session_update(&cfg("auto")).contains("input_audio_transcription"));
        assert!(build_session_update(&cfg("en")).contains(r#""language":"en""#));
    }

    /// Real-service smoke test (skipped by default):
    /// QWEN_API_KEY=… QWEN_TEST_WAV=english-16k-mono.wav cargo test --lib qwen_live -- --ignored
    #[tokio::test]
    #[ignore]
    async fn qwen_live_translates_english_wav() {
        let key = std::env::var("QWEN_API_KEY").expect("QWEN_API_KEY");
        let wav = std::fs::read(std::env::var("QWEN_TEST_WAV").expect("QWEN_TEST_WAV")).unwrap();
        let cfg = QwenRealtimeConfig { api_key: key.clone(), source_language: "en".into(), target_language: "zh".into() };
        let (ws, _) = connect_async(build_request(&key).unwrap()).await.unwrap();
        let (mut sink, mut stream) = ws.split();
        sink.send(Message::Text(build_session_update(&cfg).into())).await.unwrap();
        for chunk in wav[44..].chunks(3200) {
            let evt = serde_json::json!({"type": "input_audio_buffer.append", "audio": B64.encode(chunk)});
            sink.send(Message::Text(evt.to_string().into())).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        sink.send(Message::Text(r#"{"type":"session.finish"}"#.into())).await.unwrap();

        let mut turn = Turn::default();
        let mut out = vec![];
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(40);
        while let Ok(Some(Ok(Message::Text(t)))) = tokio::time::timeout_at(deadline, stream.next()).await {
            if t.contains("session.finished") { break; }
            if t.contains("\"error\"") { panic!("server error: {}", t); }
            out.extend(turn.handle(&t));
        }
        let got = finals(&out);
        for (text, source) in &got { println!("FINAL {:?} <- {:?}", text, source); }
        assert!(got.iter().any(|(t, _)| t.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))));
        assert!(got.iter().any(|(_, s)| s.is_some()));
    }
}
