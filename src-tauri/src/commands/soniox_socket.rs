// Native TLS transport for Soniox. WebKit's system HTTP proxy can stall WSS;
// keep speech transport independent of that proxy, as with the Qwen bridge.
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{ipc::Channel, State};
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const ENDPOINT: &str = "wss://stt-rt.soniox.com/transcribe-websocket";
/// Soniox answers every ~1 s while audio flows (token-less frames during silence).
/// Audio going out for this long with nothing coming back means the stream is dead
/// even though TCP still looks open: surface it as 1006 so the client reconnects.
const STALL_AFTER: Duration = Duration::from_secs(25);
#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SocketEvent {
    Open,
    Message { data: String },
    Closed { code: u16, reason: String },
}
struct Session {
    send: mpsc::Sender<Message>,
    stop: mpsc::Sender<()>,
}
#[derive(Default)]
pub struct SonioxSocketState(Arc<Mutex<HashMap<String, Session>>>);

async fn run_socket(
    mut rx: mpsc::Receiver<Message>,
    mut stop: mpsc::Receiver<()>,
    emit: impl Fn(SocketEvent) + Send,
) -> Result<(), String> {
    let connection = tokio::select! {
        _ = stop.recv() => return Ok(()),
        result = tokio::time::timeout(Duration::from_secs(10), connect_async(ENDPOINT)) =>
            result.map_err(|_| "翻译服务连接超时，请检查网络后重试".to_string())?
                .map_err(|e| format!("翻译服务连接失败：{e}"))?,
    };
    let (mut sink, mut stream) = connection.0.split();
    emit(SocketEvent::Open);
    super::speech_diagnostics::trace("socket_open", 1, 0, 0);
    let mut sent = 0u64;
    let mut received = 0u64;
    let mut last_rx = tokio::time::Instant::now();
    let mut last_audio_tx: Option<tokio::time::Instant> = None;
    let mut watchdog = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            _ = watchdog.tick() => {
                let audio_flowing = last_audio_tx.map(|t| t.elapsed() < Duration::from_secs(5)).unwrap_or(false);
                if audio_flowing && last_rx.elapsed() > STALL_AFTER {
                    super::speech_diagnostics::trace_note("stall", sent, received, &format!("soniox: {}s without any server frame while audio is being sent", last_rx.elapsed().as_secs()));
                    return Err(format!("翻译服务 {} 秒没有响应", last_rx.elapsed().as_secs()));
                }
            }
            _ = stop.recv() => {
                let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
                return Ok(());
            }
            Some(message) = rx.recv() => {
                sent += 1;
                if matches!(&message, Message::Binary(d) if !d.is_empty()) {
                    last_audio_tx = Some(tokio::time::Instant::now());
                }
                if sent <= 4 || sent % 50 == 0 {
                    match &message {
                        Message::Binary(data) => super::speech_diagnostics::trace("socket_audio", sent, data.len() as u64, super::speech_diagnostics::peak(data)),
                        _ => super::speech_diagnostics::trace("socket_control", sent, 0, 0),
                    }
                }
                tokio::time::timeout(Duration::from_secs(5), sink.send(message)).await
                    .map_err(|_| "音频发送超时".to_string())?
                    .map_err(|e| format!("音频发送失败：{e}"))?;
            }
            message = stream.next() => match message {
                Some(Ok(Message::Text(data))) => {
                    received += 1;
                    last_rx = tokio::time::Instant::now();
                    if received <= 3 || received % 20 == 0 {
                        let count = serde_json::from_str::<serde_json::Value>(&data).ok().and_then(|v| v["tokens"].as_array().map(|a| a.len())).unwrap_or(0);
                        super::speech_diagnostics::trace("socket_response", received, count as u64, 0);
                    }
                    emit(SocketEvent::Message { data: data.to_string() });
                },
                Some(Ok(Message::Close(frame))) => {
                    let code = frame.as_ref().map(|f| u16::from(f.code)).unwrap_or(1000);
                    let reason = frame.map(|f| f.reason.to_string()).unwrap_or_default();
                    super::speech_diagnostics::trace_note("socket_close", sent, received, &format!("soniox server close code={code} reason={reason}"));
                    emit(SocketEvent::Closed { code, reason });
                    return Ok(());
                }
                Some(Err(e)) => return Err(format!("翻译连接中断：{e}")),
                None => return Err("翻译连接已断开".into()),
                Some(Ok(_)) => { last_rx = tokio::time::Instant::now(); }
            }
        }
    }
}

#[tauri::command]
pub fn soniox_socket_open(
    id: String,
    on_event: Channel<SocketEvent>,
    state: State<'_, SonioxSocketState>,
) -> Result<(), String> {
    let (send, rx) = mpsc::channel(128);
    let (stop, stop_rx) = mpsc::channel(1);
    let sessions = state.0.clone();
    {
        let mut map = sessions.lock().map_err(|e| e.to_string())?;
        if map.contains_key(&id) {
            return Err("连接 ID 重复".into());
        }
        map.insert(id.clone(), Session { send, stop });
    }
    tauri::async_runtime::spawn(async move {
        if let Err(reason) = run_socket(rx, stop_rx, |event| {
            let _ = on_event.send(event);
        })
        .await
        {
            super::speech_diagnostics::trace_note("socket_error", 0, 0, &format!("soniox transport error: {reason}"));
            let _ = on_event.send(SocketEvent::Closed { code: 1006, reason });
        }
        if let Ok(mut map) = sessions.lock() {
            map.remove(&id);
        }
    });
    Ok(())
}
#[tauri::command]
pub fn soniox_socket_send(
    id: String,
    text: Option<String>,
    pcm: Option<Vec<u8>>,
    state: State<'_, SonioxSocketState>,
) -> Result<(), String> {
    let map = state.0.lock().map_err(|e| e.to_string())?;
    let session = map.get(&id).ok_or("翻译连接已关闭")?;
    let message = match (text, pcm) {
        (Some(text), None) => Message::Text(text.into()),
        (None, Some(pcm)) => Message::Binary(pcm.into()),
        _ => return Err("无效的语音消息".into()),
    };
    session
        .send
        .try_send(message)
        .map_err(|_| "翻译连接繁忙或已关闭，请重试".into())
}
#[tauri::command]
pub fn soniox_socket_close(id: String, state: State<'_, SonioxSocketState>) -> Result<(), String> {
    if let Some(session) = state.0.lock().map_err(|e| e.to_string())?.remove(&id) {
        let _ = session.stop.try_send(());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cancellation_closes_pending_connection() {
        let (_send, rx) = mpsc::channel(1);
        let (stop, stop_rx) = mpsc::channel(1);
        stop.send(()).await.unwrap();
        let result =
            tokio::time::timeout(Duration::from_secs(1), run_socket(rx, stop_rx, |_| {})).await;
        assert!(result.unwrap().is_ok());
    }

    // Explicit opt-in: sends only a locally generated synthetic English fixture.
    #[tokio::test]
    #[ignore]
    async fn native_translation_smoke() {
        let key = std::env::var("MYTRANSLATOR_TEST_SONIOX_KEY").expect("test key");
        let pcm = std::fs::read(std::env::var("MYTRANSLATOR_TEST_PCM").expect("PCM path")).unwrap();
        let (send, rx) = mpsc::channel(128);
        let (stop, stop_rx) = mpsc::channel(1);
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_socket(rx, stop_rx, move |e| {
            let _ = events.send(e);
        }));
        assert!(matches!(event_rx.recv().await, Some(SocketEvent::Open)));
        send.send(Message::Text(
            serde_json::json!({
                "api_key":key,"model":"stt-rt-v5","audio_format":"pcm_s16le",
                "sample_rate":16000,"num_channels":1,"language_hints":["en"],
                "translation":{"type":"one_way","target_language":"zh"},
                "enable_endpoint_detection":true,"max_endpoint_delay_ms":1500
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        for chunk in pcm.chunks(6400) {
            send.send(Message::Binary(chunk.to_vec().into()))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        send.send(Message::Text("".into())).await.unwrap();
        let mut original = String::new();
        let mut translated = String::new();
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(event) = event_rx.recv().await {
                if let SocketEvent::Message { data } = event {
                    let v: serde_json::Value = serde_json::from_str(&data).unwrap();
                    assert!(v.get("error_code").is_none(), "service rejected test");
                    if let Some(tokens) = v["tokens"].as_array() {
                        for t in tokens {
                            if t["is_final"] == true {
                                let text = t["text"].as_str().unwrap_or("");
                                if !text.starts_with('<') {
                                    if t["translation_status"] == "translation" {
                                        translated.push_str(text);
                                    } else {
                                        original.push_str(text);
                                    }
                                }
                            }
                        }
                    }
                    if v["finished"] == true {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();
        stop.send(()).await.ok();
        task.await.unwrap().unwrap();
        println!("ORIGINAL: {original}\nTRANSLATION: {translated}");
        assert!(original.contains("mathematical"));
        assert!(translated.contains("数学") && translated.contains("导数"));
    }
}
