// 课后转写：Rust 返回的 SessionData 经 SessionStore 落盘后，md/json 必须与实时模式同格式
// （课程库、导出和夜间课堂总结都读这份文件）。运行：node --test scripts/test-offline-transcription.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
const saved = [];
globalThis.window = { __TAURI__: { core: { invoke: async (command, args) => {
    if (command === 'save_session') { saved.push(structuredClone(args)); return; }
    if (command === 'read_session') return { md: '', json: saved.at(-1).jsonData };
    throw new Error(`unexpected ${command}`);
} } } };
globalThis.document = { dispatchEvent() {} };
const { SessionStore } = await import('../src/js/session-store.js');

// Shape produced by offline_transcribe::build_session (two recording spans → two chunks).
const offline = (target = '') => ({
    id: '260930-090012-rec-ab261080',
    created_at: '2026-09-30T01:00:12.000Z',
    ended_at: '2026-09-30T02:40:00.000Z',
    title: '',
    engine: 'offline-soniox',
    source_lang: 'en',
    target_lang: target,
    school: 'BNBU',
    course: '常微分方程',
    duration_sec: 5400,
    chunks: [
        { started_at: '2026-09-30T01:00:12.000Z', ended_at: '2026-09-30T01:50:12.000Z', segments: [
            { ts: '09:00:13', src: 'Good morning.', tgt: target ? '早上好。' : '' },
            { ts: '09:00:20', src: 'Today we solve exact equations.', tgt: '' },
        ] },
        { started_at: '2026-09-30T02:00:00.000Z', ended_at: '2026-09-30T02:40:00.000Z', segments: [
            { ts: '10:00:05', src: 'Welcome back.', tgt: '' },
        ] },
    ],
    qa: [], summary: '', highlights: [],
});

test('transcribed session is written through the same save_session path', async () => {
    const store = SessionStore.fromJson(offline());
    assert.equal(await store.persist(), 'saved');
    const { id, mdContent, jsonData } = saved.at(-1);
    assert.equal(id, '260930-090012-rec-ab261080');
    // Same header lines the nightly review parses.
    const lines = mdContent.split('\n');
    assert.match(lines[0], /^# 常微分方程 · 2026-09-30$/);
    assert.match(lines[2], /^\*\*Engine\*\*: offline-soniox · 原文转录（不翻译） · 2026-09-30 \d\d:\d\d · 1h 30m$/);
    assert.equal(lines[3], '**归类**：BNBU / 常微分方程');
    assert.match(mdContent, /## Chunk 1 — \d\d:\d\d – \d\d:\d\d/);
    assert.match(mdContent, /──── resumed at \d\d:\d\d \(after 10m\) ────/);
    assert.ok(mdContent.includes('[09:00:13] Good morning.'));
    assert.ok(mdContent.includes('[10:00:05] Welcome back.'));
    assert.ok(!mdContent.includes('→'));
    // JSON keeps the class-time chunks untouched.
    assert.equal(jsonData.chunks.length, 2);
    assert.equal(jsonData.chunks[1].started_at, '2026-09-30T02:00:00.000Z');
    assert.equal(jsonData.title, '常微分方程 · 2026-09-30');
    assert.equal(jsonData.duration_sec, 5400);
});

test('translation track renders like a bilingual live session', async () => {
    await SessionStore.fromJson(offline('zh')).persist();
    const { mdContent } = saved.at(-1);
    assert.ok(mdContent.includes('en → zh'));
    assert.ok(mdContent.includes('[09:00:13] Good morning.\n→ 早上好。'));
});

test('resume() still reads without rewriting', async () => {
    const store = await SessionStore.resume('260930-090012-rec-ab261080');
    assert.equal(await store.persist(), 'skipped');
});

test('empty transcription is not saved as a blank record', async () => {
    const empty = offline();
    empty.chunks = [];
    assert.equal(await SessionStore.fromJson(empty).persist(), 'skipped');
});
