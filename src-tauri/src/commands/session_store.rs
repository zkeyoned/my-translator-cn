// Session-aware transcript persistence (.md + .json sidecar pairs).
//
// File pair: session-{YYMMDD-HHMM}.md (human-readable) + .json (structured).
// Writes are atomic: write to {path}.tmp then rename, so a crash mid-write
// never corrupts an existing file.
//
// Legacy `.md`-only files from the old `save_transcript` command are still
// listed (with `has_legacy_only: true`) but not editable.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use tauri::{AppHandle, Manager};

const TRASH_RETENTION_DAYS: i64 = 30;

// ─── Types ───────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Segment {
    pub ts: String, // "HH:MM:SS"
    pub src: String,
    pub tgt: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Chunk {
    pub started_at: String,       // ISO8601
    pub ended_at: Option<String>, // None until chunk closes
    pub segments: Vec<Segment>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ClassroomQa {
    pub ts: String,
    pub question: String,
    pub answer: String,
    pub provider: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ClassroomHighlight {
    pub id: String,
    pub ts: String,
    pub text: String,
    pub side: String,
    pub original: String,
    pub translation: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SessionData {
    pub id: String,
    pub created_at: String,
    pub ended_at: Option<String>,
    pub title: String,
    pub engine: String,
    pub source_lang: String,
    pub target_lang: String,
    #[serde(default)]
    pub school: String,
    #[serde(default)]
    pub course: String,
    pub duration_sec: u64,
    pub chunks: Vec<Chunk>,
    #[serde(default)]
    pub qa: Vec<ClassroomQa>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub highlights: Vec<ClassroomHighlight>,
}

#[derive(Serialize, Debug)]
pub struct SessionListItem {
    pub id: String,
    pub title: String,
    pub engine: String,
    pub source_lang: String,
    pub target_lang: String,
    pub school: String,
    pub course: String,
    pub created_at: String,
    pub ended_at: Option<String>,
    pub duration_sec: u64,
    pub chunk_count: usize,
    pub segment_count: usize,
    pub has_legacy_only: bool,
}

#[derive(Serialize, Debug)]
pub struct SessionReadResult {
    pub md: String,
    pub json: SessionData,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TrashedSessionItem {
    pub schema_version: u8,
    pub trash_id: String,
    pub session_id: String,
    pub title: String,
    pub school: String,
    pub course: String,
    pub deleted_at: String,
    pub expires_at: String,
    pub segment_count: usize,
    pub files: Vec<String>,
}

// ─── Path helpers ────────────────────────────────────────────────────────

fn sessions_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Failed to get app data dir: {}", e))?
        .join("transcripts");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create dir: {}", e))?;
    Ok(dir)
}

fn session_paths(dir: &Path, id: &str) -> (PathBuf, PathBuf) {
    let base = format!("session-{}", id);
    (
        dir.join(format!("{}.md", base)),
        dir.join(format!("{}.json", base)),
    )
}

fn trash_dir(dir: &Path) -> Result<PathBuf, String> {
    let path = dir.join(".trash");
    fs::create_dir_all(&path).map_err(|e| format!("Failed to create trash dir: {}", e))?;
    Ok(path)
}

fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 64 {
        return Err("Invalid session id length".into());
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Invalid session id characters".into());
    }
    Ok(())
}

fn sanitize_title(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(200)
        .collect()
}

// ─── Atomic write ────────────────────────────────────────────────────────

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|s| s.to_str()).unwrap_or("")
    ));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("Failed to create tmp: {}", e))?;
        f.write_all(bytes)
            .map_err(|e| format!("Write failed: {}", e))?;
        f.sync_all().map_err(|e| format!("fsync failed: {}", e))?;
    }
    fs::rename(&tmp, path).map_err(|e| format!("Rename failed: {}", e))?;
    Ok(())
}

// ─── Commands ────────────────────────────────────────────────────────────

#[tauri::command]
pub fn save_session(
    app: AppHandle,
    id: String,
    md_content: String,
    json_data: SessionData,
) -> Result<(), String> {
    validate_id(&id)?;
    if json_data.id != id {
        return Err("id mismatch between argument and json_data".into());
    }
    let dir = sessions_dir(&app)?;
    let (md_path, json_path) = session_paths(&dir, &id);

    // Write JSON first (source of truth) then MD. If MD fails, JSON is still good.
    let json_bytes = serde_json::to_vec_pretty(&json_data)
        .map_err(|e| format!("JSON serialize failed: {}", e))?;
    write_atomic(&json_path, &json_bytes)?;
    write_atomic(&md_path, md_content.as_bytes())?;
    Ok(())
}

#[tauri::command]
pub fn list_sessions(app: AppHandle) -> Result<Vec<SessionListItem>, String> {
    let dir = sessions_dir(&app)?;
    let mut items: Vec<SessionListItem> = Vec::new();
    let mut seen_new_ids: std::collections::HashSet<String> = Default::default();

    let entries = fs::read_dir(&dir).map_err(|e| format!("Read dir failed: {}", e))?;
    let entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();

    // Pass 1: parse all .json sidecars
    for entry in &entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        let Some(id) = stem.strip_prefix("session-") else {
            continue;
        };
        let path = entry.path();
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(data) = serde_json::from_str::<SessionData>(&content) else {
            continue;
        };
        let segment_count: usize = data.chunks.iter().map(|c| c.segments.len()).sum();
        seen_new_ids.insert(id.to_string());
        items.push(SessionListItem {
            id: data.id,
            title: data.title,
            engine: data.engine,
            source_lang: data.source_lang,
            target_lang: data.target_lang,
            school: data.school,
            course: data.course,
            created_at: data.created_at,
            ended_at: data.ended_at,
            duration_sec: data.duration_sec,
            chunk_count: data.chunks.len(),
            segment_count,
            has_legacy_only: false,
        });
    }

    // Pass 2: legacy .md-only files (old save_transcript output, no sidecar)
    for entry in &entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(stem) = name.strip_suffix(".md") else {
            continue;
        };
        // Skip new format files we already counted in pass 1
        if let Some(id) = stem.strip_prefix("session-") {
            if seen_new_ids.contains(id) {
                continue;
            }
        }
        // Legacy filename pattern: 2026-03-27_10-21-05.md
        let created_at = stem.replace('_', " ");
        items.push(SessionListItem {
            id: stem.to_string(),
            title: stem.to_string(),
            engine: "legacy".into(),
            source_lang: String::new(),
            target_lang: String::new(),
            school: "旧记录".into(),
            course: "未分类".into(),
            created_at,
            ended_at: None,
            duration_sec: 0,
            chunk_count: 0,
            segment_count: 0,
            has_legacy_only: true,
        });
    }

    // Newest first
    items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(items)
}

#[tauri::command]
pub fn read_session(app: AppHandle, id: String) -> Result<SessionReadResult, String> {
    validate_id(&id)?;
    let dir = sessions_dir(&app)?;
    let (md_path, json_path) = session_paths(&dir, &id);
    let md = fs::read_to_string(&md_path).map_err(|e| format!("Read md failed: {}", e))?;
    let json_str =
        fs::read_to_string(&json_path).map_err(|e| format!("Read json failed: {}", e))?;
    let json: SessionData =
        serde_json::from_str(&json_str).map_err(|e| format!("Parse json failed: {}", e))?;
    Ok(SessionReadResult { md, json })
}

#[tauri::command]
pub fn read_legacy_session(app: AppHandle, id: String) -> Result<String, String> {
    // Legacy files: id is the filename stem (e.g. "2026-03-27_10-21-05").
    // Allow ':' and '.' since old filenames may include them (none should, but be safe).
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err("Invalid id".into());
    }
    let dir = sessions_dir(&app)?;
    let path = dir.join(format!("{}.md", id));
    fs::read_to_string(&path).map_err(|e| format!("Read failed: {}", e))
}

#[tauri::command]
pub fn delete_session(app: AppHandle, id: String) -> Result<(), String> {
    validate_id(&id)?;
    let dir = sessions_dir(&app)?;
    purge_expired_trash_in_dir(&dir)?;
    move_session_to_trash(&dir, &id)?;
    Ok(())
}

fn move_session_to_trash(dir: &Path, id: &str) -> Result<TrashedSessionItem, String> {
    let (md_path, json_path) = session_paths(dir, id);
    let legacy_path = dir.join(format!("{}.md", id));
    let mut sources = Vec::new();
    if json_path.exists() {
        sources.push(json_path.clone());
    }
    if md_path.exists() {
        sources.push(md_path.clone());
    }
    if legacy_path.exists() {
        sources.push(legacy_path.clone());
    }
    if sources.is_empty() {
        return Err("课堂记录不存在，未执行删除".into());
    }

    let parsed = fs::read_to_string(&json_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<SessionData>(&raw).ok());
    let segment_count = parsed
        .as_ref()
        .map(|data| data.chunks.iter().map(|chunk| chunk.segments.len()).sum())
        .unwrap_or(0);
    let now = chrono::Utc::now();
    let trash_id = format!("{}-{}", now.timestamp_millis(), uuid::Uuid::new_v4());
    let item = TrashedSessionItem {
        schema_version: 1,
        trash_id: trash_id.clone(),
        session_id: id.to_string(),
        title: parsed.as_ref().map(|data| data.title.clone()).unwrap_or_else(|| id.to_string()),
        school: parsed.as_ref().map(|data| data.school.clone()).unwrap_or_default(),
        course: parsed.as_ref().map(|data| data.course.clone()).unwrap_or_default(),
        deleted_at: now.to_rfc3339(),
        expires_at: (now + chrono::Duration::days(TRASH_RETENTION_DAYS)).to_rfc3339(),
        segment_count,
        files: sources
            .iter()
            .filter_map(|path| path.file_name().map(|name| name.to_string_lossy().to_string()))
            .collect(),
    };

    let root = trash_dir(dir)?;
    let staging = root.join(format!(".staging-{}", uuid::Uuid::new_v4()));
    let final_dir = root.join(&trash_id);
    fs::create_dir(&staging).map_err(|e| format!("建立回收站暂存目录失败: {}", e))?;
    let metadata = serde_json::to_vec_pretty(&item)
        .map_err(|e| format!("回收站元数据序列化失败: {}", e))?;
    if let Err(error) = write_atomic(&staging.join("metadata.json"), &metadata) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for source in sources {
        let Some(file_name) = source.file_name() else {
            rollback_moves(&moved);
            let _ = fs::remove_dir_all(&staging);
            return Err("课堂记录文件名无效".into());
        };
        let destination = staging.join(file_name);
        if let Err(error) = fs::rename(&source, &destination) {
            rollback_moves(&moved);
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("移入回收站失败，原文件已保留: {}", error));
        }
        moved.push((destination, source));
    }
    if let Err(error) = fs::rename(&staging, &final_dir) {
        rollback_moves(&moved);
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("提交回收站记录失败，原文件已还原: {}", error));
    }
    Ok(item)
}

fn rollback_moves(moved: &[(PathBuf, PathBuf)]) {
    for (current, original) in moved.iter().rev() {
        let _ = fs::rename(current, original);
    }
}

fn read_trash_item(path: &Path) -> Result<TrashedSessionItem, String> {
    let raw = fs::read_to_string(path.join("metadata.json"))
        .map_err(|e| format!("读取回收站元数据失败: {}", e))?;
    serde_json::from_str(&raw).map_err(|e| format!("解析回收站元数据失败: {}", e))
}

fn purge_expired_trash_in_dir(dir: &Path) -> Result<usize, String> {
    let root = trash_dir(dir)?;
    let now = chrono::Utc::now();
    let mut removed = 0;
    for entry in fs::read_dir(&root).map_err(|e| format!("读取回收站失败: {}", e))? {
        let Ok(entry) = entry else { continue };
        if !entry.path().is_dir() || entry.file_name().to_string_lossy().starts_with(".staging-") {
            continue;
        }
        let Ok(item) = read_trash_item(&entry.path()) else { continue };
        let expired = chrono::DateTime::parse_from_rfc3339(&item.expires_at)
            .map(|date| date.with_timezone(&chrono::Utc) <= now)
            .unwrap_or(false);
        if expired && fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[tauri::command]
pub fn list_trashed_sessions(app: AppHandle) -> Result<Vec<TrashedSessionItem>, String> {
    let dir = sessions_dir(&app)?;
    purge_expired_trash_in_dir(&dir)?;
    let root = trash_dir(&dir)?;
    let mut items = Vec::new();
    for entry in fs::read_dir(root).map_err(|e| format!("读取回收站失败: {}", e))? {
        let Ok(entry) = entry else { continue };
        if !entry.path().is_dir() || entry.file_name().to_string_lossy().starts_with(".staging-") {
            continue;
        }
        if let Ok(item) = read_trash_item(&entry.path()) {
            items.push(item);
        }
    }
    items.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at));
    Ok(items)
}

#[tauri::command]
pub fn restore_trashed_session(app: AppHandle, trash_id: String) -> Result<String, String> {
    validate_id(&trash_id)?;
    let dir = sessions_dir(&app)?;
    restore_trashed_session_in_dir(&dir, &trash_id)
}

fn restore_trashed_session_in_dir(dir: &Path, trash_id: &str) -> Result<String, String> {
    let source_dir = trash_dir(&dir)?.join(&trash_id);
    let item = read_trash_item(&source_dir)?;
    let mut transfers = Vec::new();
    for file in &item.files {
        let Some(file_name) = Path::new(file).file_name() else {
            return Err("回收站文件名无效".into());
        };
        let source = source_dir.join(file_name);
        let destination = dir.join(file_name);
        if destination.exists() {
            return Err(format!("同名课堂记录已存在，未覆盖: {}", destination.display()));
        }
        if !source.exists() {
            return Err(format!("回收站文件缺失: {}", source.display()));
        }
        transfers.push((source, destination));
    }

    let mut restored: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (source, destination) in transfers {
        if let Err(error) = fs::rename(&source, &destination) {
            for (current, original) in restored.iter().rev() {
                let _ = fs::rename(current, original);
            }
            return Err(format!("恢复失败，回收站内容已保留: {}", error));
        }
        restored.push((destination, source));
    }
    fs::remove_dir_all(&source_dir).map_err(|e| format!("清理已恢复条目失败: {}", e))?;
    Ok(item.session_id)
}

#[tauri::command]
pub fn purge_trashed_session(app: AppHandle, trash_id: String) -> Result<(), String> {
    validate_id(&trash_id)?;
    let dir = sessions_dir(&app)?;
    let path = trash_dir(&dir)?.join(trash_id);
    if !path.exists() {
        return Err("回收站条目不存在".into());
    }
    fs::remove_dir_all(path).map_err(|e| format!("彻底删除失败: {}", e))
}

#[tauri::command]
pub fn purge_expired_trash(app: AppHandle) -> Result<usize, String> {
    let dir = sessions_dir(&app)?;
    purge_expired_trash_in_dir(&dir)
}

#[tauri::command]
pub fn update_session_title(app: AppHandle, id: String, title: String) -> Result<(), String> {
    validate_id(&id)?;
    let title = sanitize_title(&title);
    let dir = sessions_dir(&app)?;
    let (md_path, json_path) = session_paths(&dir, &id);
    let json_str = fs::read_to_string(&json_path).map_err(|e| format!("Read failed: {}", e))?;
    let mut data: SessionData =
        serde_json::from_str(&json_str).map_err(|e| format!("Parse failed: {}", e))?;
    data.title = title.clone();
    let json_bytes =
        serde_json::to_vec_pretty(&data).map_err(|e| format!("Serialize failed: {}", e))?;
    write_atomic(&json_path, &json_bytes)?;

    // Re-render markdown header: replace first "# ..." line, leave body alone
    let md = fs::read_to_string(&md_path).unwrap_or_default();
    let new_md = if let Some(eol) = md.find('\n') {
        format!("# {}\n{}", title, &md[eol + 1..])
    } else {
        format!("# {}\n", title)
    };
    write_atomic(&md_path, new_md.as_bytes())?;
    Ok(())
}

/// Original-language-only records: live 只转录, and 课后转写 without a translation track.
fn is_source_only(data: &SessionData) -> bool {
    data.engine == "soniox-transcription" || (data.engine.starts_with("offline-") && data.target_lang.is_empty())
}

fn export_segment_text(segment: &Segment) -> &str {
    if segment.tgt.trim().is_empty() { &segment.src } else { &segment.tgt }
}

#[tauri::command]
pub fn export_session_srt(app: AppHandle, id: String) -> Result<String, String> {
    validate_id(&id)?;
    let dir = sessions_dir(&app)?;
    let (_, json_path) = session_paths(&dir, &id);
    let json_str = fs::read_to_string(&json_path).map_err(|e| format!("Read failed: {}", e))?;
    let data: SessionData =
        serde_json::from_str(&json_str).map_err(|e| format!("Parse failed: {}", e))?;

    let mut out = String::new();
    let mut idx: u32 = 1;
    let mut flat: Vec<&Segment> = data.chunks.iter().flat_map(|c| c.segments.iter()).collect();
    flat.sort_by(|a, b| a.ts.cmp(&b.ts));
    for (i, seg) in flat.iter().enumerate() {
        let start = seg.ts.clone();
        // End = next segment's ts, or +3s if last
        let end = if i + 1 < flat.len() {
            flat[i + 1].ts.clone()
        } else {
            add_seconds_hms(&seg.ts, 3)
        };
        out.push_str(&format!(
            "{}\n{},000 --> {},000\n{}\n\n",
            idx, start, end, export_segment_text(seg)
        ));
        idx += 1;
    }
    Ok(out)
}

#[tauri::command]
pub fn export_session_txt(app: AppHandle, id: String) -> Result<String, String> {
    validate_id(&id)?;
    let dir = sessions_dir(&app)?;
    let (_, json_path) = session_paths(&dir, &id);
    let json_str = fs::read_to_string(&json_path).map_err(|e| format!("Read failed: {}", e))?;
    let data: SessionData =
        serde_json::from_str(&json_str).map_err(|e| format!("Parse failed: {}", e))?;
    let lines: Vec<String> = data
        .chunks
        .iter()
        .flat_map(|c| c.segments.iter())
        .map(|s| export_segment_text(s).to_owned())
        .collect();
    Ok(lines.join("\n"))
}

fn coach_markdown(data: &SessionData) -> String {
    let mut out = String::new();
    out.push_str("# ChatGPT 英语口语陪练包\n\n");
    out.push_str("请把我当作刚上完这节课的学生。先用英文和我做 10–15 分钟语音对话：从简单复述开始，再追问概念、观点和例子；发现我的语法或表达不自然时，先让我说完，再给更自然的英语说法。不要脱离下面的课堂材料编造知识。\n\n");
    out.push_str(&format!("- 课程：{} / {}\n", data.school, data.course));
    out.push_str(&format!("- 课堂标题：{}\n", data.title));
    out.push_str(&format!("- 语言：{} → {}\n\n", data.source_lang, data.target_lang));
    if !data.summary.trim().is_empty() {
        out.push_str("## 课后总结\n\n");
        out.push_str(data.summary.trim());
        out.push_str("\n\n");
    }
    if !data.highlights.is_empty() {
        out.push_str("## 我标记的重点\n\n");
        for item in &data.highlights {
            out.push_str(&format!("- [{}] {}\n", item.ts, item.text));
        }
        out.push('\n');
    }
    if !data.qa.is_empty() {
        out.push_str("## 我在课堂问过的问题\n\n");
        for item in &data.qa {
            out.push_str(&format!("### {}\n{}\n\n", item.question, item.answer));
        }
    }
    out.push_str("## 双语课堂记录\n\n");
    for seg in data.chunks.iter().flat_map(|c| c.segments.iter()) {
        if !seg.src.trim().is_empty() {
            out.push_str(&format!("**EN [{}]** {}\n\n", seg.ts, seg.src.trim()));
        }
        if !seg.tgt.trim().is_empty() {
            out.push_str(&format!("**ZH** {}\n\n", seg.tgt.trim()));
        }
    }
    out.push_str("\n（Kieran 课堂副驾驶生成）\n");
    out
}

#[tauri::command]
pub fn export_session_coach_file(app: AppHandle, id: String) -> Result<String, String> {
    validate_id(&id)?;
    let dir = sessions_dir(&app)?;
    let (_, json_path) = session_paths(&dir, &id);
    let json_str = fs::read_to_string(&json_path).map_err(|e| format!("Read failed: {}", e))?;
    let data: SessionData =
        serde_json::from_str(&json_str).map_err(|e| format!("Parse failed: {}", e))?;
    let export_dir = dir.join("ChatGPT陪练包");
    fs::create_dir_all(&export_dir).map_err(|e| format!("建立陪练包目录失败: {}", e))?;
    let path = export_dir.join(format!("{}-ChatGPT英语陪练.md", id));
    write_atomic(&path, coach_markdown(&data).as_bytes())?;
    Ok(path.to_string_lossy().to_string())
}

fn classroom_pdf_text(data: &SessionData) -> String {
    let mut out = String::new();
    out.push_str("Key 课堂笔记\n");
    out.push_str("========================================\n\n");
    out.push_str(&format!("学校：{}\n", data.school));
    out.push_str(&format!("课程：{}\n", data.course));
    out.push_str(&format!("标题：{}\n", data.title));
    out.push_str(&format!("时间：{}\n", data.created_at));
    if data.target_lang.is_empty() {
        out.push_str("语言：原文转录（不翻译）\n\n");
    } else {
        out.push_str(&format!("语言：{} -> {}\n\n", data.source_lang, data.target_lang));
    }
    if !data.summary.trim().is_empty() {
        out.push_str("课后总结\n----------------------------------------\n");
        out.push_str(data.summary.trim());
        out.push_str("\n\n");
    }
    if !data.highlights.is_empty() {
        out.push_str("重点标记\n----------------------------------------\n");
        for item in &data.highlights {
            out.push_str(&format!("[{}] {}\n", item.ts, item.text));
            if !item.original.trim().is_empty() {
                out.push_str(&format!("EN: {}\n", item.original.trim()));
            }
            if !item.translation.trim().is_empty() {
                out.push_str(&format!("ZH: {}\n", item.translation.trim()));
            }
            out.push('\n');
        }
    }
    if !data.qa.is_empty() {
        out.push_str("课堂问答\n----------------------------------------\n");
        for item in &data.qa {
            out.push_str(&format!("Q [{}] {}\nA: {}\n\n", item.ts, item.question, item.answer));
        }
    }
    out.push_str(if is_source_only(data) { "原文转录\n----------------------------------------\n" } else { "双语课堂记录\n----------------------------------------\n" });
    for seg in data.chunks.iter().flat_map(|chunk| chunk.segments.iter()) {
        if !seg.src.trim().is_empty() {
            out.push_str(&format!("[{}] {}{}\n", seg.ts, if is_source_only(data) { "" } else { "EN: " }, seg.src.trim()));
        }
        if !seg.tgt.trim().is_empty() {
            out.push_str(&format!("          ZH: {}\n", seg.tgt.trim()));
        }
        out.push('\n');
    }
    out.push_str("\n（Kieran 课堂副驾驶生成）\n");
    out
}

fn render_pdf_bytes(text: &str, temp_dir: &Path) -> Result<Vec<u8>, String> {
    fs::create_dir_all(temp_dir).map_err(|e| format!("建立 PDF 暂存目录失败: {}", e))?;
    let input_path = temp_dir.join(format!(".mytranslator-pdf-{}.txt", uuid::Uuid::new_v4()));
    write_atomic(&input_path, text.as_bytes())?;
    let result = Command::new("/usr/sbin/cupsfilter")
        .args(["-i", "text/plain", "-m", "application/pdf", "-o", "media=A4"])
        .arg(&input_path)
        .output()
        .map_err(|e| format!("启动 PDF 生成器失败: {}", e));
    let _ = fs::remove_file(&input_path);
    let result = result?;
    if !result.status.success() {
        return Err(format!(
            "PDF 生成失败: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    if result.stdout.len() < 1000 || !result.stdout.starts_with(b"%PDF-") {
        return Err("PDF 生成器返回的文件无效".into());
    }
    Ok(result.stdout)
}

#[tauri::command]
pub fn export_session_pdf(app: AppHandle, id: String) -> Result<String, String> {
    validate_id(&id)?;
    let dir = sessions_dir(&app)?;
    let (_, json_path) = session_paths(&dir, &id);
    let json_str = fs::read_to_string(&json_path).map_err(|e| format!("Read failed: {}", e))?;
    let data: SessionData =
        serde_json::from_str(&json_str).map_err(|e| format!("Parse failed: {}", e))?;
    let export_dir = dir.join("导出").join("PDF");
    fs::create_dir_all(&export_dir).map_err(|e| format!("建立 PDF 导出目录失败: {}", e))?;
    let output_path = export_dir.join(format!("{}-课堂笔记.pdf", id));
    let pdf = render_pdf_bytes(&classroom_pdf_text(&data), &export_dir)?;
    write_atomic(&output_path, &pdf)?;
    Ok(output_path.to_string_lossy().to_string())
}

#[tauri::command]
pub fn search_sessions(app: AppHandle, query: String) -> Result<Vec<SessionListItem>, String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return list_sessions(app);
    }
    let all = list_sessions(app.clone())?;
    let dir = sessions_dir(&app)?;
    let mut hits: Vec<SessionListItem> = Vec::new();
    for item in all {
        if item.has_legacy_only {
            // Match against title + raw md content
            let path = dir.join(format!("{}.md", item.id));
            if let Ok(body) = fs::read_to_string(&path) {
                if body.to_lowercase().contains(&q) || item.title.to_lowercase().contains(&q) {
                    hits.push(item);
                }
            }
            continue;
        }
        if item.title.to_lowercase().contains(&q) {
            hits.push(item);
            continue;
        }
        let (_, json_path) = session_paths(&dir, &item.id);
        let Ok(json_str) = fs::read_to_string(&json_path) else {
            continue;
        };
        if json_str.to_lowercase().contains(&q) {
            hits.push(item);
        }
    }
    Ok(hits)
}

// "HH:MM:SS" + N seconds → new "HH:MM:SS" (saturating at 99:59:59)
fn add_seconds_hms(ts: &str, add: u64) -> String {
    let parts: Vec<u64> = ts.split(':').filter_map(|p| p.parse().ok()).collect();
    if parts.len() != 3 {
        return ts.to_string();
    }
    let total = parts[0] * 3600 + parts[1] * 60 + parts[2] + add;
    let h = (total / 3600).min(99);
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{:02}:{:02}:{:02}", h, m, s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_data(id: &str) -> SessionData {
        SessionData {
            id: id.into(),
            created_at: "2026-08-03T10:00:00Z".into(),
            ended_at: Some("2026-08-03T11:00:00Z".into()),
            title: "Globalisation".into(),
            engine: "soniox".into(),
            source_lang: "en".into(),
            target_lang: "zh".into(),
            school: "Oxford".into(),
            course: "Finance".into(),
            duration_sec: 3600,
            chunks: vec![Chunk {
                started_at: "2026-08-03T10:00:00Z".into(),
                ended_at: Some("2026-08-03T11:00:00Z".into()),
                segments: vec![Segment {
                    ts: "10:01:02".into(),
                    src: "Globalisation moves in waves.".into(),
                    tgt: "全球化呈波浪式发展。".into(),
                }],
            }],
            qa: vec![],
            summary: "全球化并非直线发展。".into(),
            highlights: vec![],
        }
    }

    #[test]
    fn source_only_exports_preserve_original_language() {
        let mut data = sample_data("asr-test");
        data.engine = "soniox-transcription".into();
        let seg = &mut data.chunks[0].segments[0];
        seg.tgt.clear();
        assert_eq!(export_segment_text(seg), "Globalisation moves in waves.");
        seg.src = "中文原话也应保留".into();
        assert_eq!(export_segment_text(seg), "中文原话也应保留");
        assert!(classroom_pdf_text(&data).contains("原文转录"));
        // 课后转写 without translation is also a source-only record.
        let mut offline = sample_data("rec-test");
        offline.engine = "offline-soniox".into();
        offline.target_lang.clear();
        assert!(is_source_only(&offline));
        offline.target_lang = "zh".into();
        assert!(!is_source_only(&offline));
    }

    #[test]
    fn coach_pack_contains_prompt_and_bilingual_material() {
        let data = sample_data("test");
        let text = coach_markdown(&data);
        assert!(text.contains("10–15 分钟语音对话"));
        assert!(text.contains("Globalisation moves in waves."));
        assert!(text.contains("全球化呈波浪式发展。"));
    }

    #[test]
    fn pdf_text_contains_summary_and_bilingual_material() {
        let text = classroom_pdf_text(&sample_data("test"));
        assert!(text.contains("Key 课堂笔记"));
        assert!(text.contains("全球化并非直线发展。"));
        assert!(text.contains("EN: Globalisation moves in waves."));
        assert!(text.contains("ZH: 全球化呈波浪式发展。"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cupsfilter_generates_a_real_pdf() {
        let dir = std::env::temp_dir().join(format!("mytranslator-pdf-test-{}", uuid::Uuid::new_v4()));
        let bytes = render_pdf_bytes(&classroom_pdf_text(&sample_data("test")), &dir).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(bytes.len() > 1000);
        if let Ok(path) = std::env::var("MYTRANSLATOR_PDF_QA_PATH") {
            fs::write(path, &bytes).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn trash_round_trip_preserves_both_files() {
        let dir = std::env::temp_dir().join(format!("mytranslator-trash-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let id = "260803-091516";
        let (md_path, json_path) = session_paths(&dir, id);
        let md = "# Globalisation\n\n课堂正文";
        let json = serde_json::to_vec_pretty(&sample_data(id)).unwrap();
        fs::write(&md_path, md).unwrap();
        fs::write(&json_path, &json).unwrap();

        let item = move_session_to_trash(&dir, id).unwrap();
        assert!(!md_path.exists());
        assert!(!json_path.exists());
        assert_eq!(item.segment_count, 1);
        assert!(dir.join(".trash").join(&item.trash_id).join("metadata.json").exists());

        let restored = restore_trashed_session_in_dir(&dir, &item.trash_id).unwrap();
        assert_eq!(restored, id);
        assert_eq!(fs::read_to_string(&md_path).unwrap(), md);
        assert_eq!(fs::read(&json_path).unwrap(), json);
        assert!(!dir.join(".trash").join(&item.trash_id).exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn trash_restore_never_overwrites_existing_session() {
        let dir = std::env::temp_dir().join(format!("mytranslator-trash-collision-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let id = "260803-091516";
        let (md_path, json_path) = session_paths(&dir, id);
        fs::write(&md_path, "original").unwrap();
        fs::write(&json_path, serde_json::to_vec_pretty(&sample_data(id)).unwrap()).unwrap();
        let item = move_session_to_trash(&dir, id).unwrap();
        fs::write(&md_path, "newer session").unwrap();
        let error = restore_trashed_session_in_dir(&dir, &item.trash_id).unwrap_err();
        assert!(error.contains("同名课堂记录已存在"));
        assert_eq!(fs::read_to_string(&md_path).unwrap(), "newer session");
        assert!(dir.join(".trash").join(&item.trash_id).exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
