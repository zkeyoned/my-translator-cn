use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

const CODEX: &str = "/Users/kongke/Desktop/ChatGPT.app/Contents/Resources/codex";
const KIMI: &str = "/Users/kongke/.local/bin/kimi";
const LARK: &str = "/opt/homebrew/bin/lark-cli";
// lark-cli 是 npm 装的 node shim（#!/usr/bin/env node）；从 Dock 启动的 GUI
// 进程 PATH 里没有 /opt/homebrew/bin，env 找不到 node 会报
// "env: node: No such file or directory"，必须显式补 PATH。
const LARK_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin";

fn lark_cmd() -> Command {
    let mut c = Command::new(LARK);
    c.env("PATH", LARK_PATH);
    c
}
const CLASSROOM_SPACE: &str = "7669805366422555858";
const OXFORD_FINANCE_PARENT: &str = "D33JwYLJ7ilXInkL76Cc0HPXn8d";
const OXFORD_GENERAL_PARENT: &str = "VHozwRRaAi3tlHkVtcecGrDynfe";
const DEEPSEEK_KEYCHAIN_SERVICE: &str = "com.kongke.MyTranslator.DeepSeek";
const DEEPSEEK_KEYCHAIN_ACCOUNT: &str = "key";

#[derive(Serialize)]
pub struct AssistantReply {
    pub answer: String,
    pub provider: String,
}

#[derive(Deserialize)]
struct OllamaResponse {
    response: String,
}

fn deepseek_api_key() -> Result<String, String> {
    let output = Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-s",
            DEEPSEEK_KEYCHAIN_SERVICE,
            "-a",
            DEEPSEEK_KEYCHAIN_ACCOUNT,
            "-w",
        ])
        .output()
        .map_err(|e| format!("无法读取课堂助教钥匙串: {e}"))?;
    if !output.status.success() {
        return Err("DeepSeek 钥匙串尚未配置".into());
    }
    let key = String::from_utf8(output.stdout)
        .map_err(|_| "DeepSeek 钥匙串内容格式错误".to_string())?
        .trim()
        .to_string();
    if key.is_empty() {
        return Err("DeepSeek 钥匙串为空".into());
    }
    Ok(key)
}

async fn deepseek(prompt: String) -> Result<AssistantReply, String> {
    let key = deepseek_api_key()?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(35))
        .build()
        .map_err(|e| format!("DeepSeek 客户端初始化失败: {e}"))?;
    let response = client
        .post("https://api.deepseek.com/chat/completions")
        .bearer_auth(key)
        .json(&serde_json::json!({
            "model": "deepseek-v4-flash",
            "messages": [
                {
                    "role": "system",
                    "content": "你是 Key 在牛津课堂里的全能学习陪伴助教。你能看到的是实时双语字幕、重点和历史问答，看不到 PPT 画面。回答要快、具体、有教学感：解释概念时保留英文术语；问单词时给音标/词性/课堂语境/自然例句；问‘现在讲啥’时说明当前主题及与上一段的关系；检测到老师提问时给中文思路和一段简短自然、可以直接说出口的英文；阶段总结要区分已讲内容、易漏点和下一步。字幕没有的信息不要编造，若明显提到图表或幻灯片，应建议 Key 拍照补充。"
                },
                {"role": "user", "content": prompt}
            ],
            "thinking": {"type": "disabled"},
            "temperature": 0.2,
            "max_tokens": 1400,
            "stream": false
        }))
        .send()
        .await
        .map_err(|e| format!("DeepSeek 连接失败: {e}"))?
        .error_for_status()
        .map_err(|e| format!("DeepSeek 请求失败: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("DeepSeek 响应无法解析: {e}"))?;
    let answer = response
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if answer.is_empty() {
        return Err("DeepSeek 返回了空回答".into());
    }
    Ok(AssistantReply {
        answer,
        provider: "DeepSeek V4 Flash".into(),
    })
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

fn kimi(prompt: &str) -> Result<AssistantReply, String> {
    let mut child = Command::new(KIMI)
        .args(["--print", "--quiet", "-p", prompt])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Kimi 启动失败: {e}"))?;
    let status = child
        .wait_timeout(Duration::from_secs(40))
        .map_err(|e| format!("Kimi 等待失败: {e}"))?;
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Kimi 回答超时".into());
    };
    let mut answer = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout.read_to_string(&mut answer).map_err(|e| format!("Kimi 输出读取失败: {e}"))?;
    }
    if !status.success() || answer.trim().is_empty() {
        return Err("Kimi 暂时不可用".into());
    }
    Ok(AssistantReply { answer: answer.trim().to_string(), provider: "Kimi Code".into() })
}

fn codex(prompt: String) -> Result<AssistantReply, String> {
    let output_path = std::env::temp_dir().join(format!("mytranslator-answer-{}.txt", uuid::Uuid::new_v4()));
    let mut child = Command::new(CODEX)
        .args(["exec", "--ephemeral", "--ignore-user-config", "--ignore-rules", "--skip-git-repo-check", "-m", "gpt-5.4-mini", "-s", "read-only", "-o"])
        .arg(&output_path)
        .arg(prompt)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Codex 启动失败: {e}"))?;
    let status = child
        .wait_timeout(Duration::from_secs(55))
        .map_err(|e| format!("Codex 等待失败: {e}"))?;
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Codex 回答超时".into());
    };
    let answer = fs::read_to_string(&output_path).unwrap_or_default();
    let _ = fs::remove_file(&output_path);
    if !status.success() || answer.trim().is_empty() {
        return Err("Codex 暂时不可用".into());
    }
    Ok(AssistantReply { answer: answer.trim().to_string(), provider: "Codex · gpt-5.4-mini".into() })
}

#[tauri::command]
pub async fn ask_classroom_assistant(context: String, question: String) -> Result<AssistantReply, String> {
    let prompt = format!(
        "你是 Key 的课堂助教。用简洁中文直接回答，保留必要的英文专业术语；只根据课堂内容和常识解释，不要操作电脑。\n\n最近课堂双语记录：\n{}\n\nKey 的问题：{}",
        context.chars().rev().take(14000).collect::<String>().chars().rev().collect::<String>(),
        question
    );
    if let Ok(reply) = deepseek(prompt.clone()).await {
        return Ok(reply);
    }
    let prompt_for_models = prompt.clone();
    let fallback = tokio::task::spawn_blocking(move || {
        kimi(&prompt_for_models).or_else(|_| codex(prompt_for_models))
    })
    .await
    .map_err(|e| format!("课堂助教任务失败: {e}"))?;
    match fallback {
        Ok(reply) => Ok(reply),
        Err(_) => ollama(prompt).await,
    }
}

#[derive(Serialize)]
pub struct SyncResult {
    pub url: String,
    pub verified: bool,
}

fn classroom_parent_token(school: &str, course: &str) -> &'static str {
    let combined = format!("{} {}", school, course).to_lowercase();
    if combined.contains("financial")
        || combined.contains("finicial")
        || combined.contains("finance")
        || combined.contains("金融")
    {
        OXFORD_FINANCE_PARENT
    } else {
        OXFORD_GENERAL_PARENT
    }
}

fn json_from_output(bytes: &[u8]) -> Result<Value, String> {
    let raw = String::from_utf8_lossy(bytes);
    let start = raw.find('{').ok_or_else(|| format!("飞书返回不是 JSON: {}", raw.chars().take(200).collect::<String>()))?;
    serde_json::from_str(&raw[start..]).map_err(|e| format!("飞书 JSON 解析失败: {e}"))
}

#[tauri::command]
pub async fn sync_classroom_to_feishu(
    title: String,
    markdown: String,
    school: String,
    course: String,
) -> Result<SyncResult, String> {
    tokio::task::spawn_blocking(move || {
        let parent_token = classroom_parent_token(&school, &course);
        let safe_title: String = title.chars().filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).take(80).collect();
        let dir = std::env::temp_dir().join(format!("mytranslator-sync-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).map_err(|e| format!("建立同步目录失败: {e}"))?;
        let filename = format!("{}.md", if safe_title.trim().is_empty() { "牛津课堂记录" } else { safe_title.trim() });
        fs::write(dir.join(&filename), markdown).map_err(|e| format!("写入同步文件失败: {e}"))?;
        let imported = lark_cmd().current_dir(&dir)
            .args(["drive", "+import", "--file"]).arg(format!("./{filename}"))
            .args(["--type", "docx", "--as", "user", "--profile", "codex-desktop", "--format", "json"])
            .output().map_err(|e| format!("启动飞书导入失败: {e}"))?;
        let import_json = json_from_output(if imported.stdout.is_empty() { &imported.stderr } else { &imported.stdout })?;
        if import_json.get("ok").and_then(Value::as_bool) != Some(true) { return Err(format!("飞书导入失败: {import_json}")); }
        let token = import_json.pointer("/data/token").and_then(Value::as_str).ok_or("飞书导入成功但没有 token")?;
        let moved = lark_cmd()
            .args(["wiki", "+move", "--obj-token", token, "--obj-type", "docx", "--target-space-id", CLASSROOM_SPACE, "--target-parent-token", parent_token, "--as", "user", "--profile", "codex-desktop", "--format", "json"])
            .output().map_err(|e| format!("启动飞书归档失败: {e}"))?;
        let move_json = json_from_output(if moved.stdout.is_empty() { &moved.stderr } else { &moved.stdout })?;
        if move_json.get("ok").and_then(Value::as_bool) != Some(true) { return Err(format!("飞书移动失败，文档仍在云盘: {move_json}")); }
        let node = move_json.pointer("/data/node_token").and_then(Value::as_str).ok_or("飞书移动成功但没有 node_token")?;
        let fetched = lark_cmd()
            .args(["docs", "+fetch", "--doc", node, "--doc-format", "markdown", "--as", "user", "--profile", "codex-desktop", "--format", "json"])
            .output();
        let verified = fetched.ok().and_then(|out| {
            json_from_output(if out.stdout.is_empty() { &out.stderr } else { &out.stdout }).ok()
        }).and_then(|json| {
            json.pointer("/data/document/content").and_then(Value::as_str).map(|content| {
                content.contains("Kieran 课堂副驾驶自动整理") && content.contains("课后总结")
            })
        }).unwrap_or(false);
        let _ = fs::remove_dir_all(&dir);
        Ok(SyncResult {
            url: format!("https://scnwrcr1zszq.feishu.cn/wiki/{node}"),
            verified,
        })
    }).await.map_err(|e| format!("飞书同步任务失败: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_independent_classroom_archive_space() {
        assert_eq!(CLASSROOM_SPACE, "7669805366422555858");
        assert_eq!(OXFORD_FINANCE_PARENT, "D33JwYLJ7ilXInkL76Cc0HPXn8d");
        assert_eq!(OXFORD_GENERAL_PARENT, "VHozwRRaAi3tlHkVtcecGrDynfe");
    }

    #[test]
    fn routes_finance_courses_to_finance_node() {
        assert_eq!(classroom_parent_token("牛津大学", "Finicial day 1"), OXFORD_FINANCE_PARENT);
        assert_eq!(classroom_parent_token("Oxford", "Financial Analysis"), OXFORD_FINANCE_PARENT);
        assert_eq!(classroom_parent_token("牛津大学", "金融分析"), OXFORD_FINANCE_PARENT);
    }

    #[test]
    fn routes_other_oxford_courses_to_general_node() {
        assert_eq!(classroom_parent_token("牛津大学", "AI Workshop"), OXFORD_GENERAL_PARENT);
    }
}
