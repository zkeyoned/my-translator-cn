//! Soniox 异步（文件）转写适配器。需要能访问 api.soniox.com（国内一般要开 VPN）。
//!
//! 官方文档（2026-09-30 核对）：
//! - https://soniox.com/docs/stt/async/async-transcription
//! - https://soniox.com/docs/stt/async/limits-and-quotas —— 单文件 ≤ 300 分钟；存储 10 GB / 1000 个文件；
//!   文件与任务 30 天后自动删除，官方要求取回结果后手动删除
//! - https://soniox.com/docs/stt/models —— 当前异步模型 stt-async-v5
//! - 价格 https://soniox.com/pricing —— 异步 $0.10/小时（实时 $0.12/小时），翻译不另收费
//!
//! 流程：POST /v1/files（multipart，字段 file）→ POST /v1/transcriptions（file_id）
//! → 轮询 GET /v1/transcriptions/{id} 直到 completed / error → GET …/transcript
//! → DELETE 任务与文件。
use super::offline_transcribe::{error_text, multipart_body, AsrToken, Hooks, Http, PartState};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

pub const MODEL: &str = "stt-async-v5";
const BASE: &str = "https://api.soniox.com/v1";
const MAX_WAIT: Duration = Duration::from_secs(90 * 60);

pub struct Config {
    pub key: String,
    /// "auto" | "en" | "zh" …
    pub language: String,
    pub translate_to: Option<String>,
    pub course: String,
}

fn auth(c: &Config) -> String {
    format!("Bearer {}", c.key)
}

/// Request body for POST /v1/transcriptions (pure, unit-tested).
pub fn request_body(c: &Config, file_id: &str, reference: &str) -> Value {
    let mut body = json!({
        "model": MODEL,
        "file_id": file_id,
        "enable_speaker_diarization": true,
        "enable_language_identification": true,
        "client_reference_id": reference,
    });
    if c.language != "auto" && !c.language.is_empty() {
        body["language_hints"] = json!([c.language]);
    }
    if let Some(target) = &c.translate_to {
        body["translation"] = json!({ "type": "one_way", "target_language": target });
    }
    let course = c.course.trim();
    if !course.is_empty() && course != "未分类课程" {
        body["context"] = json!({ "general": [
            { "key": "domain", "value": "University lecture" },
            { "key": "topic", "value": course },
        ]});
    }
    body
}

/// Transcript tokens → AsrToken with absolute offsets (pure, unit-tested).
pub fn parse_tokens(v: &Value, offset_ms: u64) -> Vec<AsrToken> {
    let Some(tokens) = v["tokens"].as_array() else {
        return Vec::new();
    };
    tokens
        .iter()
        .filter_map(|t| {
            let text = t["text"].as_str()?.to_string();
            let is_translation = t["translation_status"].as_str() == Some("translation");
            let at = |k: &str| if is_translation { None } else { t[k].as_u64().map(|x| x + offset_ms) };
            let speaker = match &t["speaker"] {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            };
            Some(AsrToken {
                text,
                start_ms: at("start_ms"),
                end_ms: at("end_ms"),
                speaker,
                language: t["language"].as_str().map(str::to_string),
                is_translation,
                standalone: false,
            })
        })
        .collect()
}

pub async fn run_part(
    c: &Config,
    http: &Http,
    audio: Vec<u8>,
    name: &str,
    part: &mut PartState,
    hooks: &Hooks<'_>,
) -> Result<Vec<AsrToken>, String> {
    if part.remote_job.is_none() {
        if part.remote_file.is_none() {
            (hooks.progress)("upload", &format!("正在上传（{:.0} MB）…", audio.len() as f64 / 1_048_576.0));
            let boundary = format!("mytranslator-{}", uuid::Uuid::new_v4().simple());
            let body = multipart_body(&boundary, &[], ("file", name, "audio/wav"), &audio);
            drop(audio);
            let resp = http
                .send(hooks, "上传录音到 Soniox", |client| {
                    client
                        .post(format!("{BASE}/files"))
                        .header("Authorization", auth(c))
                        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
                        .timeout(Duration::from_secs(20 * 60))
                        .body(body.clone())
                })
                .await?;
            if !resp.status().is_success() {
                return Err(error_text(resp, "上传录音到 Soniox").await);
            }
            let v: Value = resp.json().await.map_err(|e| format!("Soniox 返回格式异常：{e}"))?;
            part.remote_file = Some(v["id"].as_str().ok_or("Soniox 没有返回文件 id")?.to_string());
            (hooks.save)(part);
        }
        let file_id = part.remote_file.clone().unwrap();
        let body = request_body(c, &file_id, name);
        let resp = http
            .send(hooks, "提交 Soniox 转写", |client| {
                client
                    .post(format!("{BASE}/transcriptions"))
                    .header("Authorization", auth(c))
                    .timeout(Duration::from_secs(60))
                    .json(&body)
            })
            .await?;
        if resp.status().as_u16() == 404 {
            part.remote_file = None;
            (hooks.save)(part);
            return Err("Soniox 上的音频已过期或被删除，点「重试」会重新上传。".into());
        }
        if !resp.status().is_success() {
            return Err(error_text(resp, "提交 Soniox 转写").await);
        }
        let v: Value = resp.json().await.map_err(|e| format!("Soniox 返回格式异常：{e}"))?;
        part.remote_job = Some(v["id"].as_str().ok_or("Soniox 没有返回任务 id")?.to_string());
        (hooks.save)(part);
    }

    let job = part.remote_job.clone().unwrap();
    let started = Instant::now();
    let mut delay = 3u64;
    loop {
        hooks.check_cancel()?;
        let resp = http
            .send(hooks, "查询 Soniox 转写进度", |client| {
                client
                    .get(format!("{BASE}/transcriptions/{job}"))
                    .header("Authorization", auth(c))
                    .timeout(Duration::from_secs(30))
            })
            .await?;
        if resp.status().as_u16() == 404 {
            part.remote_job = None;
            (hooks.save)(part);
            return Err("Soniox 上找不到这段转写任务（可能已过期），点「重试」会重新提交。".into());
        }
        if !resp.status().is_success() {
            return Err(error_text(resp, "查询 Soniox 转写进度").await);
        }
        let v: Value = resp.json().await.map_err(|e| format!("Soniox 返回格式异常：{e}"))?;
        match v["status"].as_str().unwrap_or("") {
            "completed" => break,
            "error" | "failed" => {
                let message = v["error_message"].as_str().or(v["error_type"].as_str()).unwrap_or("未知错误").to_string();
                delete(c, http, hooks, "transcriptions", &job).await;
                part.remote_job = None;
                (hooks.save)(part);
                return Err(format!("Soniox 转写失败：{message}"));
            }
            "queued" => (hooks.progress)("queued", "Soniox 排队中…"),
            _ => (hooks.progress)("processing", "Soniox 识别中…"),
        }
        if started.elapsed() > MAX_WAIT {
            return Err("Soniox 超过 90 分钟仍未完成；任务仍保留在服务端，稍后点「重试」会接着查。".into());
        }
        tokio::time::sleep(Duration::from_secs(delay)).await;
        delay = (delay + 2).min(10);
    }

    let resp = http
        .send(hooks, "下载 Soniox 转写结果", |client| {
            client
                .get(format!("{BASE}/transcriptions/{job}/transcript"))
                .header("Authorization", auth(c))
                .timeout(Duration::from_secs(120))
        })
        .await?;
    if !resp.status().is_success() {
        return Err(error_text(resp, "下载 Soniox 转写结果").await);
    }
    let v: Value = resp.json().await.map_err(|e| format!("Soniox 结果格式异常：{e}"))?;
    Ok(parse_tokens(&v, part.start_ms))
}

async fn delete(c: &Config, http: &Http, hooks: &Hooks<'_>, kind: &str, id: &str) {
    let _ = http
        .send(hooks, "清理 Soniox 服务端文件", |client| {
            client
                .delete(format!("{BASE}/{kind}/{id}"))
                .header("Authorization", auth(c))
                .timeout(Duration::from_secs(30))
        })
        .await;
}

/// After the tokens are safely on disk: delete the job and the uploaded audio
/// (quota hygiene + the lecture audio does not linger on a third-party server).
pub async fn cleanup(c: &Config, http: &Http, part: &PartState, hooks: &Hooks<'_>) {
    if let Some(job) = &part.remote_job {
        delete(c, http, hooks, "transcriptions", job).await;
    }
    if let Some(file) = &part.remote_file {
        delete(c, http, hooks, "files", file).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(language: &str, translate: Option<&str>) -> Config {
        Config { key: "k".into(), language: language.into(), translate_to: translate.map(str::to_string), course: "常微分方程".into() }
    }

    #[test]
    fn body_matches_async_api() {
        let b = request_body(&cfg("en", None), "file-1", "ref");
        assert_eq!(b["model"], MODEL);
        assert_eq!(b["file_id"], "file-1");
        assert_eq!(b["language_hints"], json!(["en"]));
        assert!(b.get("translation").is_none());
        assert_eq!(b["context"]["general"][1]["value"], "常微分方程");
        let auto = request_body(&cfg("auto", Some("zh")), "f", "r");
        assert!(auto.get("language_hints").is_none());
        assert_eq!(auto["translation"], json!({"type": "one_way", "target_language": "zh"}));
        // The API key is sent only as a header, never in the body.
        assert!(!b.to_string().contains("\"k\""));
    }

    #[test]
    fn transcript_tokens_are_offset_and_translations_have_no_time() {
        let v = json!({"id": "x", "text": "Hi 你好", "tokens": [
            {"text": "Hi", "start_ms": 10, "end_ms": 90, "confidence": 0.9, "speaker": "1", "language": "en"},
            {"text": "你好", "translation_status": "translation", "language": "zh"}
        ]});
        let t = parse_tokens(&v, 1_800_000);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].start_ms, Some(1_800_010));
        assert_eq!(t[0].end_ms, Some(1_800_090));
        assert_eq!(t[0].speaker.as_deref(), Some("1"));
        assert!(!t[0].is_translation);
        assert!(t[1].is_translation);
        assert_eq!(t[1].start_ms, None);
    }
}
