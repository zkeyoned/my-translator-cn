// SessionStore — single source of truth for the current translation session.
//
// Lifecycle: app launch → init() → beginChunk() / addSegment() / endChunk()
// (repeatable across many Start/Stop cycles) → endSession() on Stop or app close.
// Persists both .md (human-readable) + .json (structured) via the Rust
// `save_session` Tauri command: on every endChunk, on endSession, and on a
// ~15s autosave cadence while recording so a crash/force-quit loses at most one
// autosave interval instead of the whole live chunk.

const { invoke } = window.__TAURI__.core;

const AUTOSAVE_MS = 15000;

export class SessionStore {
    constructor() {
        this.id = null;
        this.createdAt = null;
        this.endedAt = null;
        this.title = '';
        this.engine = null;            // 'openai' | 'soniox' | 'local'
        this.sourceLang = '';
        this.targetLang = '';
        this.school = '';
        this.course = '';
        this.chunks = [];
        this.currentChunk = null;
        this.qa = [];
        this.summary = '';
        this.highlights = [];
        // Dirty tracking via a monotonic mutation counter: the store is "dirty"
        // whenever _mutations !== _persistedMutations. A segment arriving while a
        // persist is in flight bumps _mutations past the captured generation, so
        // the next persist re-runs instead of dropping the update.
        this._mutations = 0;
        this._persistedMutations = 0;
        // Single-flight: persist() calls chain here so two save_session invokes
        // for this session never overlap the shared deterministic .tmp path.
        this._persistChain = Promise.resolve();
        this._lastPersistAt = 0;
        this._autosaveTimer = null;
    }

    init({ engine, sourceLang, targetLang, school, course } = {}) {
        this._cancelAutosave();
        this.id = this._generateId();
        this.createdAt = new Date().toISOString();
        this.endedAt = null;
        this.title = '';
        this.engine = engine || null;
        this.sourceLang = sourceLang || '';
        this.targetLang = targetLang || '';
        this.school = school || '未分类学校';
        this.course = course || '未分类课程';
        this.chunks = [];
        this.currentChunk = null;
        this.qa = [];
        this.summary = '';
        this.highlights = [];
        this._mutations = 0;
        this._persistedMutations = 0;
        this._persistChain = Promise.resolve();
        this._lastPersistAt = Date.now();
    }

    static async resume(id) {
        const result = await invoke('read_session', { id });
        const s = SessionStore.fromJson(result.json);
        s._mutations = 0; // freshly read from disk: nothing to persist yet
        return s;
    }

    // Builds a store from SessionData JSON (disk, or a 课后转写 result from Rust).
    // The store is marked dirty so persist() writes .md + .json through the
    // exact same path as live sessions.
    static fromJson(j) {
        const s = new SessionStore();
        s.id = j.id;
        s.createdAt = j.created_at;
        s.endedAt = j.ended_at;
        s.title = j.title || '';
        s.engine = j.engine || null;
        s.sourceLang = j.source_lang || '';
        s.targetLang = j.target_lang || '';
        s.school = j.school || '未分类学校';
        s.course = j.course || '未分类课程';
        s.chunks = j.chunks || [];
        s.currentChunk = null;
        s.qa = j.qa || [];
        s.summary = j.summary || '';
        s.highlights = j.highlights || [];
        s._mutations = 1;
        return s;
    }

    async resumeFrom(id) {
        const restored = await SessionStore.resume(id);
        this._cancelAutosave();
        this.id = restored.id;
        this.createdAt = restored.createdAt;
        this.endedAt = null;
        this.title = restored.title;
        this.engine = restored.engine;
        this.sourceLang = restored.sourceLang;
        this.targetLang = restored.targetLang;
        this.school = restored.school;
        this.course = restored.course;
        this.chunks = restored.chunks;
        this.currentChunk = null;
        this.qa = restored.qa;
        this.summary = restored.summary;
        this.highlights = restored.highlights;
        this._mutations = 1;
        this._persistedMutations = 0;
        this._persistChain = Promise.resolve();
        this._lastPersistAt = Date.now();
        await this.persist();
        return this;
    }

    beginChunk({ engine, sourceLang, targetLang } = {}) {
        if (engine) this.engine = engine;
        if (sourceLang) this.sourceLang = sourceLang;
        if (targetLang) this.targetLang = targetLang;
        this.currentChunk = {
            started_at: new Date().toISOString(),
            ended_at: null,
            segments: [],
        };
    }

    addSegment(src, tgt) {
        if (!this.currentChunk) {
            this.beginChunk();
        }
        this.currentChunk.segments.push({
            ts: this._timeStr(new Date()),
            src: src || '',
            tgt: tgt || '',
        });
        this._mutations++;
        this._scheduleAutosave();
        document.dispatchEvent(new CustomEvent('classroom-context-updated', {
            detail: { count: this.totalSegmentCount(), src: src || '', tgt: tgt || '' },
        }));
    }

    endChunk() {
        this._cancelAutosave();
        if (!this.currentChunk) return;
        this.currentChunk.ended_at = new Date().toISOString();
        if (this.currentChunk.segments.length > 0) {
            this.chunks.push(this.currentChunk);
            // Closing a non-empty chunk sets its ended_at — a real state change
            // that must reach disk even if autosave already flushed the segments.
            this._mutations++;
        }
        this.currentChunk = null;
    }

    // Public persist entry point. Serializes concurrent calls through a chain so
    // two save_session invokes never overlap. Returns 'saved' | 'skipped' | 'failed'.
    persist() {
        const link = this._persistChain.then(() => this._persistNow());
        this._persistChain = link.catch(() => {});
        return link;
    }

    async _persistNow() {
        if (this._mutations === this._persistedMutations || this.totalSegmentCount() === 0) {
            return 'skipped';
        }
        const gen = this._mutations;
        if (!this.title) this.title = this._autoTitle();
        const json = this._toJson();
        const md = this._toMarkdown();
        try {
            await invoke('save_session', {
                id: this.id,
                mdContent: md,
                jsonData: json,
            });
            this._persistedMutations = gen;
            this._lastPersistAt = Date.now();
            return 'saved';
        } catch (err) {
            console.error('[SessionStore] persist failed:', err);
            return 'failed';
        }
    }

    async endSession() {
        this.endChunk();
        this.endedAt = new Date().toISOString();
        this._mutations++;
        return await this.persist();
    }

    async setTitle(newTitle) {
        const t = (newTitle || '').trim().slice(0, 200);
        this.title = t;
        try {
            await invoke('update_session_title', { id: this.id, title: t });
        } catch (err) {
            console.error('[SessionStore] update_session_title failed:', err);
        }
    }

    isEmpty() {
        const chunkSegs = this.chunks.reduce((n, c) => n + c.segments.length, 0);
        const liveSegs = this.currentChunk?.segments.length || 0;
        return chunkSegs + liveSegs === 0;
    }

    totalSegmentCount() {
        const finished = this.chunks.reduce((n, c) => n + c.segments.length, 0);
        const live = this.currentChunk?.segments.length || 0;
        return finished + live;
    }

    addQa(question, answer, provider = '') {
        this.qa.push({
            ts: this._timeStr(new Date()),
            question: (question || '').trim(),
            answer: (answer || '').trim(),
            provider,
        });
        this._mutations++;
        this.persist();
    }

    setSummary(summary) {
        this.summary = (summary || '').trim();
        this._mutations++;
    }

    addHighlight({ text, side, original = '', translation = '' }) {
        const clean = (text || '').trim();
        if (!clean) return null;
        const existing = this.highlights.find(item => item.text === clean && item.side === side);
        if (existing) return existing;
        const item = {
            id: `mark-${Date.now()}-${this.highlights.length + 1}`,
            ts: this._timeStr(new Date()),
            text: clean,
            side: side || 'chinese',
            original: (original || '').trim(),
            translation: (translation || '').trim(),
        };
        this.highlights.push(item);
        this._mutations++;
        this.persist();
        return item;
    }

    setContext(school, course) {
        const nextSchool = (school || '').trim() || '未分类学校';
        const nextCourse = (course || '').trim() || '未分类课程';
        if (this.school === nextSchool && this.course === nextCourse) return;
        this.school = nextSchool;
        this.course = nextCourse;
        this._mutations++;
        if (!this.isEmpty()) this.persist();
    }

    recentContext(limit = 80) {
        const segments = this._allChunks().flatMap(c => c.segments).slice(-limit);
        const transcript = segments.map(s => `[${s.ts}] EN: ${s.src || ''}\nZH: ${s.tgt || ''}`).join('\n');
        const qa = this.qa.slice(-8).map(x => `[${x.ts}] 问：${x.question}\n答：${x.answer}`).join('\n');
        const marks = this.highlights.slice(-12).map(x => `[${x.ts}] 重点：${x.text}`).join('\n');
        return `${transcript}${marks ? `\n\nKey 标记的重点：\n${marks}` : ''}${qa ? `\n\n已有问答：\n${qa}` : ''}`;
    }

    markdown() { return this._toMarkdown(); }

    // ─── Internals ─────────────────────────────────────────────────

    // All chunks that should be serialized, including the still-open live chunk
    // (kept ended_at: null) when it has segments. Never mutates this.chunks.
    _allChunks() {
        if (this.currentChunk && this.currentChunk.segments.length > 0) {
            return [...this.chunks, this.currentChunk];
        }
        return this.chunks;
    }

    _scheduleAutosave() {
        const elapsed = Date.now() - this._lastPersistAt;
        if (elapsed >= AUTOSAVE_MS) {
            // Fire-and-forget: don't await inside the transcription callback path.
            this.persist();
        } else if (!this._autosaveTimer) {
            // Elapsed-time trigger (not a fixed interval) stays bounded even when
            // WKWebView throttles timers on a minimized window, as long as
            // segments keep arriving to re-evaluate the elapsed check.
            this._autosaveTimer = setTimeout(() => {
                this._autosaveTimer = null;
                this.persist();
            }, AUTOSAVE_MS - elapsed);
        }
    }

    _cancelAutosave() {
        if (this._autosaveTimer) {
            clearTimeout(this._autosaveTimer);
            this._autosaveTimer = null;
        }
    }

    _generateId() {
        const d = new Date();
        const p = n => String(n).padStart(2, '0');
        return `${String(d.getFullYear()).slice(2)}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`;
    }

    _timeStr(d) {
        const p = n => String(n).padStart(2, '0');
        return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
    }

    _autoTitle() {
        // 课堂场景下「课程 · 日期」比第一句字幕稳定得多：开场那句多半是寒暄、
        // 环境噪音或串进来的其他声音（Key 2026-08-04 遇到标题变成「我将监督48小时。」）。
        const date = this._formatDateTime(this.createdAt).slice(0, 10);
        const course = (this.course || '').trim();
        if (course && course !== '未分类课程') return `${course} · ${date}`;
        const school = (this.school || '').trim();
        if (school && school !== '未分类学校') return `${school} · ${date}`;

        // 没填课程信息时才回退到字幕，并跳过太短的碎片
        for (const chunk of this._allChunks()) {
            for (const seg of chunk.segments) {
                const text = (seg.tgt || '').trim();
                if (text.length >= 8) {
                    return text.split(/\s+/).slice(0, 7).join(' ').slice(0, 80);
                }
            }
        }
        return `课堂记录 · ${date}`;
    }

    // End time of an open (ended_at: null) chunk, derived from its last segment's
    // HH:MM:SS stamp anchored to the chunk's start date. Lets a crashed file list
    // a sane duration instead of 0.
    _lastSegmentEndTime(c) {
        const seg = c.segments[c.segments.length - 1];
        if (!seg || !seg.ts) return 0;
        const [h, m, s] = seg.ts.split(':').map(Number);
        const end = new Date(c.started_at);
        end.setHours(h, m, s, 0);
        return end.getTime();
    }

    _totalDurationSec() {
        let total = 0;
        for (const c of this._allChunks()) {
            if (!c.started_at) continue;
            const start = new Date(c.started_at).getTime();
            let end;
            if (c.ended_at) {
                end = new Date(c.ended_at).getTime();
            } else {
                if (!c.segments || c.segments.length === 0) continue;
                end = this._lastSegmentEndTime(c);
            }
            if (end > start) total += Math.floor((end - start) / 1000);
        }
        return total;
    }

    _toJson() {
        return {
            id: this.id,
            created_at: this.createdAt,
            ended_at: this.endedAt,
            title: this.title || this._autoTitle(),
            engine: this.engine || 'unknown',
            source_lang: this.sourceLang || '',
            target_lang: this.targetLang || '',
            school: this.school || '未分类学校',
            course: this.course || '未分类课程',
            duration_sec: this._totalDurationSec(),
            chunks: this._allChunks(),
            qa: this.qa,
            summary: this.summary,
            highlights: this.highlights,
        };
    }

    _formatDateTime(iso) {
        if (!iso) return '';
        const d = new Date(iso);
        const p = n => String(n).padStart(2, '0');
        return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
    }

    _formatDuration(sec) {
        const h = Math.floor(sec / 3600);
        const m = Math.floor((sec % 3600) / 60);
        const s = sec % 60;
        if (h > 0) return `${h}h ${m}m`;
        if (m > 0) return `${m}m ${s}s`;
        return `${s}s`;
    }

    _toMarkdown() {
        const lines = [];
        const title = this.title || this._autoTitle();
        const dur = this._formatDuration(this._totalDurationSec());
        const langPair = this.targetLang ? (this.sourceLang || '?') + ' → ' + this.targetLang : '原文转录（不翻译）';

        lines.push(`# ${title}`);
        lines.push('');
        lines.push(`**Engine**: ${this.engine || 'unknown'} · ${langPair} · ${this._formatDateTime(this.createdAt)} · ${dur}`);
        lines.push(`**归类**：${this.school || '未分类学校'} / ${this.course || '未分类课程'}`);
        lines.push('');

        const all = this._allChunks();
        for (let i = 0; i < all.length; i++) {
            const chunk = all[i];
            if (i > 0) {
                const prevEnd = new Date(all[i - 1].ended_at).getTime();
                const curStart = new Date(chunk.started_at).getTime();
                const gapMin = Math.max(0, Math.round((curStart - prevEnd) / 60000));
                const startStr = this._formatDateTime(chunk.started_at).slice(11);
                lines.push('');
                lines.push(`──── resumed at ${startStr} (after ${gapMin}m) ────`);
                lines.push('');
            }
            const startStr = this._formatDateTime(chunk.started_at).slice(11);
            const endStr = chunk.ended_at ? this._formatDateTime(chunk.ended_at).slice(11) : '...';
            lines.push(`## Chunk ${i + 1} — ${startStr} – ${endStr}`);
            lines.push('');
            for (const seg of chunk.segments) {
                if (seg.src) {
                    lines.push(`[${seg.ts}] ${seg.src}`);
                    if (seg.tgt) lines.push(`→ ${seg.tgt}`);
                } else {
                    lines.push(`[${seg.ts}] ${seg.tgt}`);
                }
                lines.push('');
            }
        }
        if (this.qa.length) {
            lines.push('', '## 课堂问答', '');
            for (const item of this.qa) {
                lines.push(`### [${item.ts}] ${item.question}`, '', item.answer, '', `> ${item.provider || '课堂助教'}`, '');
            }
        }
        if (this.highlights.length) {
            lines.push('', '## 课堂重点标记', '');
            for (const item of this.highlights) {
                const label = item.side === 'english' ? '英文原文' : '中文翻译';
                lines.push(`### [${item.ts}] ${label}`, '', `**${item.text}**`, '');
                if (item.original) lines.push(`- English: ${item.original}`);
                if (item.translation) lines.push(`- 中文：${item.translation}`);
                lines.push('');
            }
        }
        if (this.summary) lines.push('', '## 课后总结', '', this.summary, '');
        lines.push('', '（Kieran 课堂副驾驶自动整理）');
        return lines.join('\n');
    }
}

export const sessionStore = new SessionStore();
