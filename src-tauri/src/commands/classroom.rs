use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::process::Command;
use std::time::Duration;

const CODEX: &str = "/Users/kongke/Desktop/ChatGPT.app/Contents/Resources/codex";
const LARK: &str = "/opt/homebrew/bin/lark-cli";
const CLASSROOM_PARENT: &str = "Z5c9waLPXiYnMnkXo24cOR0Inwc";
const PERSONAL_SPACE: &str = "7666388492632476614";

#[derive(Serialize)]
pub struct AssistantReply {
    pub answer: String,
    pub provider: String,
}

#[derive(Deserialize)]
struct OllamaResponse {
    response: String,
}

async fn ollama(prompt: String) -> Result<AssistantReply, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|e| format!("Ollama 客户端初始化失败: {e}"))?;
    let response = client
        .post("http://127.0.0.1:11434/api/generate")
        .json(&serde_json::json!({
            "model": "qwen2.5:7b",
            "prompt": prompt,
            "stream": false,
            "options": {"temperature": 0.2}
        }))
        .send().await.map_err(|e| format!("Ollama 连接失败: {e}"))?
        .error_for_status().map_err(|e| format!("Ollama 请求失败: {e}"))?
        .json::<OllamaResponse>().await.map_err(|e| format!("Ollama 响应无法解析: {e}"))?;
    Ok(AssistantReply { answer: response.response.trim().to_string(), provider: "Ollama · qwen2.5:7b".into() })
}

#[tauri::command]
pub async fn ask_classroom_assistant(context: String, question: String) -> Result<AssistantReply, String> {
    let prompt = format!(
        "你是 Key 的课堂助教。用简洁中文直接回答，保留必要的英文专业术语；只根据课堂内容和常识解释，不要操作电脑。\n\n最近课堂双语记录：\n{}\n\nKey 的问题：{}",
        context.chars().rev().take(14000).collect::<String>().chars().rev().collect::<String>(),
        question
    );
    // Keep ordinary classroom questions fast and free. Codex is the reliable
    // fallback when the local Ollama daemon/model is unavailable.
    if let Ok(reply) = ollama(prompt.clone()).await {
        if !reply.answer.trim().is_empty() {
            return Ok(reply);
        }
    }

    let codex_prompt = prompt;
    let codex_result = tokio::task::spawn_blocking(move || {
        let output_path = std::env::temp_dir().join(format!("mytranslator-answer-{}.txt", uuid::Uuid::new_v4()));
        let result = Command::new(CODEX)
            .args(["exec", "--ephemeral", "--ignore-user-config", "--ignore-rules", "--skip-git-repo-check", "-m", "gpt-5.4-mini", "-s", "read-only", "-o"])
            .arg(&output_path)
            .arg(codex_prompt)
            .output();
        match result {
            Ok(out) if out.status.success() => {
                let answer = fs::read_to_string(&output_path).unwrap_or_default();
                let _ = fs::remove_file(&output_path);
                if answer.trim().is_empty() { Err("Codex 返回为空".to_string()) }
                else { Ok(AssistantReply { answer: answer.trim().to_string(), provider: "Codex · gpt-5.4-mini".into() }) }
            }
            Ok(out) => Err(format!("Codex 退出码 {}: {}", out.status, String::from_utf8_lossy(&out.stderr).chars().take(300).collect::<String>())),
            Err(e) => Err(format!("Codex 启动失败: {e}")),
        }
    }).await.map_err(|e| format!("Codex 任务失败: {e}"))?;
    codex_result
}

#[derive(Serialize)]
pub struct SyncResult {
    pub url: String,
    pub verified: bool,
}

fn json_from_output(bytes: &[u8]) -> Result<Value, String> {
    let raw = String::from_utf8_lossy(bytes);
    let start = raw.find('{').ok_or_else(|| format!("飞书返回不是 JSON: {}", raw.chars().take(200).collect::<String>()))?;
    serde_json::from_str(&raw[start..]).map_err(|e| format!("飞书 JSON 解析失败: {e}"))
}

#[tauri::command]
pub async fn sync_classroom_to_feishu(title: String, markdown: String) -> Result<SyncResult, String> {
    tokio::task::spawn_blocking(move || {
        let safe_title: String = title.chars().filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).take(80).collect();
        let dir = std::env::temp_dir().join(format!("mytranslator-sync-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).map_err(|e| format!("建立同步目录失败: {e}"))?;
        let filename = format!("{}.md", if safe_title.trim().is_empty() { "牛津课堂记录" } else { safe_title.trim() });
        fs::write(dir.join(&filename), markdown).map_err(|e| format!("写入同步文件失败: {e}"))?;
        let imported = Command::new(LARK).current_dir(&dir)
            .args(["drive", "+import", "--file"]).arg(format!("./{filename}"))
            .args(["--type", "docx", "--as", "user", "--profile", "codex-desktop", "--format", "json"])
            .output().map_err(|e| format!("启动飞书导入失败: {e}"))?;
        let import_json = json_from_output(if imported.stdout.is_empty() { &imported.stderr } else { &imported.stdout })?;
        if import_json.get("ok").and_then(Value::as_bool) != Some(true) { return Err(format!("飞书导入失败: {import_json}")); }
        let token = import_json.pointer("/data/token").and_then(Value::as_str).ok_or("飞书导入成功但没有 token")?;
        let moved = Command::new(LARK)
            .args(["wiki", "+move", "--obj-token", token, "--obj-type", "docx", "--target-space-id", PERSONAL_SPACE, "--target-parent-token", CLASSROOM_PARENT, "--as", "user", "--profile", "codex-desktop", "--format", "json"])
            .output().map_err(|e| format!("启动飞书归档失败: {e}"))?;
        let move_json = json_from_output(if moved.stdout.is_empty() { &moved.stderr } else { &moved.stdout })?;
        if move_json.get("ok").and_then(Value::as_bool) != Some(true) { return Err(format!("飞书移动失败，文档仍在云盘: {move_json}")); }
        let node = move_json.pointer("/data/node_token").and_then(Value::as_str).ok_or("飞书移动成功但没有 node_token")?;
        let fetched = Command::new(LARK)
            .args(["docs", "+fetch", "--doc", node, "--doc-format", "markdown", "--as", "user", "--profile", "codex-desktop", "--format", "json"])
            .output();
        let verified = fetched.ok().and_then(|out| {
            json_from_output(if out.stdout.is_empty() { &out.stderr } else { &out.stdout }).ok()
        }).and_then(|json| {
            json.pointer("/data/document/content").and_then(Value::as_str).map(|content| {
                content.contains("Kieran 课堂副驾驶自动整理") && content.contains("课堂问答") && content.contains("课后总结")
            })
        }).unwrap_or(false);
        let _ = fs::remove_dir_all(&dir);
        Ok(SyncResult {
            url: format!("https://scnwrcr1zszq.feishu.cn/wiki/{node}"),
            verified,
        })
    }).await.map_err(|e| format!("飞书同步任务失败: {e}"))?
}
