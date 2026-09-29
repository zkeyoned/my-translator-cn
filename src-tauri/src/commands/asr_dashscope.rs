//! 国内直连：阿里云百炼（DashScope 北京地域）录音文件识别适配器。
//!
//! ⚠️ 按官方文档实现，尚未用真实 key 跑通（2026-09-30 写时无 key）。唯一文档没直接写明的点：
//! 临时存储 getPolicy 的 model 参数填 ASR 模型名（fun-asr 等）是否被接受——官方上传页只举了
//! qwen-vl-plus 的例子，但录音识别 API 页写明 REST 方式支持 oss:// 临时 URL。先用一小段录音冒烟。
//!
//! 官方文档（2026-09-30 核对）：
//! - 录音文件识别 REST：https://help.aliyun.com/zh/model-studio/fun-asr-recorded-speech-recognition-restful-api
//!   POST /api/v1/services/audio/asr/transcription（头 X-DashScope-Async: enable）→ output.task_id；
//!   GET /api/v1/tasks/{task_id} → task_status PENDING/RUNNING/SUCCEEDED/FAILED，
//!   results[0].transcription_url（24 小时内有效）→ transcripts[].sentences[].begin_time/end_time（ms）
//! - 临时存储：https://help.aliyun.com/zh/model-studio/get-temporary-file-url
//!   GET /api/v1/uploads?action=getPolicy&model=… → 表单直传 OSS → oss://<key>，48 小时有效，
//!   ≤ 1 GB，调用时加头 X-DashScope-OssResourceResolve: enable；上传与调用须同一主账号的 key
//! - 限制与模型：https://help.aliyun.com/zh/model-studio/asr-model —— 单文件 ≤ 2 GB、≤ 12 小时
//! - 价格：https://help.aliyun.com/zh/model-studio/model-pricing —— fun-asr 0.00022 元/秒（≈0.79 元/小时），
//!   paraformer-v2 0.00008 元/秒（≈0.29 元/小时）；新开通每个模型 10 小时免费额度（北京地域）
//!
//! 用旧域名 dashscope.aliyuncs.com（官方写明仍可用），省去让用户再填 WorkspaceId。
use super::offline_transcribe::{error_text, multipart_body, AsrToken, Hooks, Http, PartState};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

pub const DEFAULT_MODEL: &str = "fun-asr";
/// Models documented for 录音文件识别 with sentence timestamps (same result shape).
pub const MODELS: &[&str] = &["fun-asr", "paraformer-v2", "qwen-audio-3.1-asr-flash-filetrans"];
const BASE: &str = "https://dashscope.aliyuncs.com/api/v1";
const MAX_WAIT: Duration = Duration::from_secs(90 * 60);
/// Temporary OSS files live 48 h; re-upload well before that.
const OSS_REUSE_SECS: i64 = 40 * 3600;

pub struct Config {
    pub key: String,
    /// Empty → DEFAULT_MODEL.
    pub model: String,
    pub language: String,
}

impl Config {
    pub fn model_or_default(&self) -> &str {
        if MODELS.contains(&self.model.as_str()) {
            &self.model
        } else {
            DEFAULT_MODEL
        }
    }
}

fn auth(c: &Config) -> String {
    format!("Bearer {}", c.key)
}

pub fn request_body(c: &Config, file_url: &str) -> Value {
    let mut parameters = json!({ "channel_id": [0], "diarization_enabled": true });
    if c.language == "en" || c.language == "zh" {
        parameters["language_hints"] = json!([c.language]);
    }
    json!({
        "model": c.model_or_default(),
        "input": { "file_urls": [file_url] },
        "parameters": parameters,
    })
}

/// Result JSON (transcription_url) → one standalone token per sentence.
pub fn parse_result(v: &Value, offset_ms: u64) -> Vec<AsrToken> {
    let mut out = Vec::new();
    for transcript in v["transcripts"].as_array().into_iter().flatten() {
        for s in transcript["sentences"].as_array().into_iter().flatten() {
            let Some(text) = s["text"].as_str() else { continue };
            if text.trim().is_empty() {
                continue;
            }
            let speaker = match &s["speaker_id"] {
                Value::Number(n) => Some(n.to_string()),
                Value::String(x) => Some(x.clone()),
                _ => None,
            };
            out.push(AsrToken {
                text: text.trim().to_string(),
                start_ms: s["begin_time"].as_u64().map(|x| x + offset_ms),
                end_ms: s["end_time"].as_u64().map(|x| x + offset_ms),
                speaker,
                language: None,
                is_translation: false,
                standalone: true,
            });
        }
    }
    out.sort_by_key(|t| t.start_ms.unwrap_or(0));
    out
}

async fn upload(c: &Config, http: &Http, audio: Vec<u8>, name: &str, hooks: &Hooks<'_>) -> Result<String, String> {
    let model = c.model_or_default().to_string();
    let resp = http
        .send(hooks, "获取百炼上传凭证", |client| {
            client
                .get(format!("{BASE}/uploads"))
                .query(&[("action", "getPolicy"), ("model", model.as_str())])
                .header("Authorization", auth(c))
                .timeout(Duration::from_secs(30))
        })
        .await?;
    if !resp.status().is_success() {
        return Err(error_text(resp, "获取百炼上传凭证").await);
    }
    let v: Value = resp.json().await.map_err(|e| format!("百炼返回格式异常：{e}"))?;
    let d = &v["data"];
    let field = |k: &str| d[k].as_str().map(str::to_string).ok_or_else(|| format!("百炼上传凭证缺少 {k}"));
    let (host, dir) = (field("upload_host")?, field("upload_dir")?);
    let key = format!("{}/{}", dir.trim_end_matches('/'), name);
    let fields = [
        ("OSSAccessKeyId", field("oss_access_key_id")?),
        ("Signature", field("signature")?),
        ("policy", field("policy")?),
        ("x-oss-object-acl", field("x_oss_object_acl")?),
        ("x-oss-forbid-overwrite", field("x_oss_forbid_overwrite")?),
        ("key", key.clone()),
        ("success_action_status", "200".to_string()),
    ];
    let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let boundary = format!("mytranslator-{}", uuid::Uuid::new_v4().simple());
    let body = multipart_body(&boundary, &fields, ("file", name, "audio/wav"), &audio);
    drop(audio);
    let resp = http
        .send(hooks, "上传录音到百炼临时存储", |client| {
            client
                .post(&host)
                .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
                .timeout(Duration::from_secs(20 * 60))
                .body(body.clone())
        })
        .await?;
    if !resp.status().is_success() {
        return Err(error_text(resp, "上传录音到百炼临时存储").await);
    }
    Ok(format!("oss://{key}"))
}

pub async fn run_part(
    c: &Config,
    http: &Http,
    audio: Vec<u8>,
    name: &str,
    part: &mut PartState,
    hooks: &Hooks<'_>,
) -> Result<Vec<AsrToken>, String> {
    let now = chrono::Utc::now().timestamp();
    if part.remote_job.is_none() {
        let fresh = part.remote_file_at.is_some_and(|t| now - t < OSS_REUSE_SECS);
        if part.remote_file.is_none() || !fresh {
            (hooks.progress)("upload", &format!("正在上传（{:.0} MB）…", audio.len() as f64 / 1_048_576.0));
            part.remote_file = Some(upload(c, http, audio, name, hooks).await?);
            part.remote_file_at = Some(now);
            (hooks.save)(part);
        }
        let body = request_body(c, part.remote_file.as_deref().unwrap());
        let resp = http
            .send(hooks, "提交百炼录音识别", |client| {
                client
                    .post(format!("{BASE}/services/audio/asr/transcription"))
                    .header("Authorization", auth(c))
                    .header("X-DashScope-Async", "enable")
                    .header("X-DashScope-OssResourceResolve", "enable")
                    .timeout(Duration::from_secs(60))
                    .json(&body)
            })
            .await?;
        if !resp.status().is_success() {
            return Err(error_text(resp, "提交百炼录音识别").await);
        }
        let v: Value = resp.json().await.map_err(|e| format!("百炼返回格式异常：{e}"))?;
        part.remote_job = Some(v["output"]["task_id"].as_str().ok_or("百炼没有返回 task_id")?.to_string());
        (hooks.save)(part);
    }

    let task = part.remote_job.clone().unwrap();
    let started = Instant::now();
    let mut delay = 3u64;
    let result_url = loop {
        hooks.check_cancel()?;
        let resp = http
            .send(hooks, "查询百炼识别进度", |client| {
                client
                    .get(format!("{BASE}/tasks/{task}"))
                    .header("Authorization", auth(c))
                    .timeout(Duration::from_secs(30))
            })
            .await?;
        if resp.status().as_u16() == 404 {
            part.remote_job = None;
            (hooks.save)(part);
            return Err("百炼上找不到这段识别任务（任务只保留 24 小时），点「重试」会重新提交。".into());
        }
        if !resp.status().is_success() {
            return Err(error_text(resp, "查询百炼识别进度").await);
        }
        let v: Value = resp.json().await.map_err(|e| format!("百炼返回格式异常：{e}"))?;
        let out = &v["output"];
        match out["task_status"].as_str().unwrap_or("") {
            "SUCCEEDED" => {
                let r = &out["results"][0];
                if r["subtask_status"].as_str() == Some("SUCCEEDED") {
                    if let Some(url) = r["transcription_url"].as_str() {
                        break url.to_string();
                    }
                }
                let message = r["message"].as_str().or(r["code"].as_str()).unwrap_or("结果为空").to_string();
                part.remote_job = None;
                (hooks.save)(part);
                return Err(format!("百炼识别失败：{message}"));
            }
            "FAILED" | "CANCELED" | "UNKNOWN" => {
                let message = out["message"].as_str().or(out["code"].as_str()).unwrap_or("未知错误").to_string();
                part.remote_job = None;
                (hooks.save)(part);
                return Err(format!("百炼识别失败：{message}"));
            }
            "PENDING" => (hooks.progress)("queued", "百炼排队中…"),
            _ => (hooks.progress)("processing", "百炼识别中…"),
        }
        if started.elapsed() > MAX_WAIT {
            return Err("百炼超过 90 分钟仍未完成；稍后点「重试」会接着查（任务保留 24 小时）。".into());
        }
        tokio::time::sleep(Duration::from_secs(delay)).await;
        delay = (delay + 2).min(10);
    };

    // Pre-signed OSS URL: no Authorization header (the key must not go to OSS).
    let resp = http
        .send(hooks, "下载百炼识别结果", |client| client.get(&result_url).timeout(Duration::from_secs(120)))
        .await?;
    if !resp.status().is_success() {
        return Err(error_text(resp, "下载百炼识别结果").await);
    }
    let v: Value = resp.json().await.map_err(|e| format!("百炼结果格式异常：{e}"))?;
    Ok(parse_result(&v, part.start_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_uses_oss_url_and_language_hint() {
        let c = Config { key: "k".into(), model: String::new(), language: "en".into() };
        let b = request_body(&c, "oss://dashscope-instant/x/a.wav");
        assert_eq!(b["model"], DEFAULT_MODEL);
        assert_eq!(b["input"]["file_urls"][0], "oss://dashscope-instant/x/a.wav");
        assert_eq!(b["parameters"]["language_hints"], json!(["en"]));
        let auto = Config { key: "k".into(), model: "paraformer-v2".into(), language: "auto".into() };
        let b = request_body(&auto, "u");
        assert_eq!(b["model"], "paraformer-v2");
        assert!(b["parameters"].get("language_hints").is_none());
        let bad = Config { key: "k".into(), model: "not-a-model".into(), language: "auto".into() };
        assert_eq!(bad.model_or_default(), DEFAULT_MODEL);
    }

    #[test]
    fn sentences_become_offset_standalone_tokens() {
        // Shape from the official result example.
        let v = json!({"transcripts": [{"channel_id": 0, "text": "…", "sentences": [
            {"begin_time": 3000, "end_time": 5000, "text": "Second sentence.", "sentence_id": 2, "speaker_id": 1},
            {"begin_time": 100, "end_time": 2820, "text": "Hello world, 这里是语音实验室。", "sentence_id": 1, "speaker_id": 0,
             "words": [{"begin_time": 100, "end_time": 596, "text": "Hello ", "punctuation": ""}]}
        ]}]});
        let t = parse_result(&v, 60_000);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].text, "Hello world, 这里是语音实验室。");
        assert_eq!(t[0].start_ms, Some(60_100));
        assert_eq!(t[1].speaker.as_deref(), Some("1"));
        assert!(t.iter().all(|x| x.standalone && !x.is_translation));
    }
}
