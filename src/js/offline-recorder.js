// 「仅录音（不联网）」+「课后转写」.
//
// 录音：只调用本地的 start_recording / pause_recording / stop_recording（Rust 直接把 16 kHz
// 单声道 PCM 写进 recordings/<id>.wav），全程不碰 Soniox、不读任何密钥，断网也能用。
// 转写：transcribe_recording 在 Rust 侧分段上传、轮询、缓存（可断点重试），返回与实时转录
// 相同结构的 SessionData；这里用 SessionStore 原样落盘，保证 md/json 格式与实时模式一致。
import { settingsManager } from './settings.js';
import { SessionStore } from './session-store.js';
import { setActivity } from './ui-shell.js';
import { macConfirm } from './mac-dialog.js';
const { invoke, Channel } = window.__TAURI__.core;
const $ = id => document.getElementById(id);
const clock = seconds => {
    const n = Math.floor(seconds || 0);
    return [Math.floor(n / 3600), Math.floor(n / 60) % 60, n % 60].map(v => String(v).padStart(2, '0')).join(':');
};
const STATUS = { pending: '待转写', transcribing: '转写中', done: '已转写', failed: '转写失败' };
const PROVIDER = { soniox: 'Soniox', dashscope: '阿里云百炼' };
const NOTES = {
    soniox: '转写前先打开 VPN。使用设置里现有的 Soniox 密钥，约 0.10 美元／小时，可同时出中文译文。',
    dashscope: '国内直连，不用开 VPN。需要阿里云百炼「北京地域」API Key；fun-asr 约 0.79 元／小时，新开通有 10 小时免费额度。此通道按官方文档实现，第一次请先拿一小段录音试。',
};
const STAGE = { prepare: '分段', upload: '上传', queued: '排队', processing: '识别', part_done: '完成', merge: '整理' };
const store = {
    get(key, fallback) { try { return localStorage.getItem(key) ?? fallback; } catch { return fallback; } },
    set(key, value) { try { localStorage.setItem(key, value); } catch { } },
};

export class OfflineRecorder {
    constructor(app) {
        this.app = app;
        this.active = false;
        this.paused = false;
        this.busy = false;
        this.transcribing = null; // recording id currently being transcribed
        this.progress = new Map();
        this.items = [];
        this.duration = 0;
        this.reportedError = '';
        this.message = ''; // last recording error, kept on the status line until the next action
        this.mode = store.get('record_mode', 'live') === 'offline' ? 'offline' : 'live';

        document.querySelectorAll('[data-record-mode]').forEach(btn =>
            btn.addEventListener('click', () => this.setMode(btn.dataset.recordMode)));
        $('offline-start').addEventListener('click', () => this.run(() => this.start()));
        $('offline-pause').addEventListener('click', () => this.run(() => this.paused ? this.start() : this.pause()));
        $('offline-stop').addEventListener('click', () => this.run(() => this.stop()));
        $('offline-folder').addEventListener('click', () => this.run(() => invoke('open_recording', { id: null })));
        $('offline-course').addEventListener('click', () => setActivity('live'));
        $('offline-refresh').addEventListener('click', () => this.run(() => this.refreshList()));

        $('offline-provider').value = store.get('offline_provider', 'soniox');
        $('offline-language').value = store.get('offline_language', 'en');
        $('offline-translate').checked = store.get('offline_translate', '0') === '1';
        for (const id of ['offline-provider', 'offline-language', 'offline-translate']) {
            $(id).addEventListener('change', () => this.saveOptions());
        }
        $('offline-cn-save').addEventListener('click', () => this.run(() => this.saveCnSettings()));
        settingsManager.onChange(s => {
            $('offline-cn-key').value = s.cn_asr_api_key || '';
            $('offline-cn-model').value = s.cn_asr_model || 'fun-asr';
        });

        setInterval(() => { if (this.active) this.poll(); }, 1000);
        this.setMode(this.mode);
        this.saveOptions();
        this.recover();
    }

    // ─── UI state ─────────────────────────────────────────────
    setMode(mode) {
        this.mode = mode === 'offline' ? 'offline' : 'live';
        store.set('record_mode', this.mode);
        document.querySelectorAll('[data-record-mode]').forEach(btn => {
            const on = btn.dataset.recordMode === this.mode;
            btn.classList.toggle('active', on);
            btn.setAttribute('aria-selected', String(on));
        });
        document.querySelectorAll('[data-record-view]').forEach(view => { view.hidden = view.dataset.recordView !== this.mode; });
        if (this.mode === 'offline') this.enter().catch(e => this.error(e));
    }
    async enter() {
        const context = this.active && this.item ? this.item : this.app._currentClassroomContext();
        $('offline-context').textContent = `${context.school || '未分类学校'} · ${context.course || '未分类课程'}`;
        await this.refreshList();
        this.render();
    }
    saveOptions() {
        const provider = $('offline-provider').value;
        store.set('offline_provider', provider);
        store.set('offline_language', $('offline-language').value);
        store.set('offline_translate', $('offline-translate').checked ? '1' : '0');
        const soniox = provider === 'soniox';
        $('offline-translate').disabled = !soniox;
        if (!soniox) $('offline-translate').checked = false;
        $('offline-cn-settings').hidden = soniox;
        $('offline-provider-note').textContent = NOTES[provider] || '';
        const s = settingsManager.get();
        $('offline-cn-key').value = s.cn_asr_api_key || '';
        $('offline-cn-model').value = s.cn_asr_model || 'fun-asr';
    }
    async saveCnSettings() {
        await settingsManager.save({
            cn_asr_api_key: $('offline-cn-key').value.trim(),
            cn_asr_model: $('offline-cn-model').value,
        });
        this.app._showToast('百炼转写设置已保存', 'success');
    }
    error(e, { statusLine = true } = {}) {
        const message = e?.message || String(e);
        if (statusLine) {
            this.message = message;
            $('offline-state').textContent = message;
        }
        this.app._showToast(message, 'error');
    }
    async run(action) {
        if (this.busy) return;
        this.busy = true;
        this.message = '';
        this.render();
        try { await action(); } catch (e) { this.error(e); } finally { this.busy = false; this.render(); }
    }
    render() {
        $('offline-start').hidden = this.active;
        $('offline-pause').hidden = !this.active;
        $('offline-stop').hidden = !this.active;
        for (const id of ['offline-start', 'offline-pause', 'offline-stop']) $(id).disabled = this.busy;
        $('offline-pause').textContent = this.paused ? '继续录音' : '暂停';
        for (const id of ['offline-source', 'offline-title', 'offline-course']) $(id).disabled = this.active || this.busy;
        $('offline-card').classList.toggle('is-recording', this.active && !this.paused);
        $('offline-time').textContent = clock(this.duration);
        const liveActive = !!this.app.recorder?.active;
        $('record-tab-badge').classList.toggle('visible', this.active || liveActive);
        this.app.coursePicker?.setLocked(this.active || this.busy || liveActive || !!this.app.recorder?.busy);
        if (!this.busy) {
            $('offline-state').textContent = this.message || (this.active
                ? (this.paused ? '已暂停 · 点「继续录音」接着录' : '正在录音 · 不联网，只写入本机')
                : '准备就绪 · 不联网');
        }
    }

    // ─── Recording (local only) ───────────────────────────────
    async recover() {
        // The webview may reload while Rust keeps recording; resync instead of losing it.
        try {
            const status = await invoke('recording_status');
            if (status?.active) {
                this.active = true;
                this.paused = status.paused;
                this.duration = status.duration_sec;
                this.item = this.app._currentClassroomContext();
                this.setMode('offline');
            }
        } catch (e) { console.warn('[offline] recording_status failed', e); }
        this.render();
    }
    async start() {
        if (this.active && this.paused) {
            await invoke('pause_recording', { paused: false });
            this.paused = false;
            return;
        }
        if (this.active) return;
        if (this.app.recorder?.active || this.app.recorder?.busy) throw new Error('实时转录还在进行，请先点「完成并保存文字」。');
        if (this.app.isRunning || this.app.isStarting) throw new Error('实时翻译还在进行，请先停止翻译再仅录音。');
        if (this.app.coursePicker?.changing) throw new Error('请等课程切换完成。');
        const context = this.app._currentClassroomContext();
        this.reportedError = '';
        this.item = await invoke('start_recording', {
            source: $('offline-source').value,
            school: context.school,
            course: context.course,
            title: $('offline-title').value.trim(),
        });
        this.active = true;
        this.paused = false;
        this.duration = 0;
        $('offline-context').textContent = `${context.school} · ${context.course}`;
    }
    async pause() {
        if (!this.active || this.paused) return;
        await invoke('pause_recording', { paused: true });
        this.paused = true;
    }
    async stop() {
        if (!this.active) return;
        const item = await invoke('stop_recording');
        this.active = false;
        this.paused = false;
        this.item = null;
        $('offline-title').value = '';
        const length = clock(item?.duration_sec || this.duration);
        this.duration = 0;
        this.reportedError = '';
        this.app._showToast(`录音已保存（${length}）· 待转写`, 'success');
        await this.refreshList();
    }
    async poll() {
        try {
            const status = await invoke('recording_status');
            if (!status.active) {
                // Stopped elsewhere (e.g. app exit path) — reflect it.
                this.active = false;
                this.paused = false;
                this.render();
                await this.refreshList();
                return;
            }
            this.duration = status.duration_sec;
            this.paused = status.paused;
            if (status.error && status.error !== this.reportedError) {
                this.reportedError = status.error;
                this.error(new Error(status.error));
            }
            $('offline-time').textContent = clock(this.duration);
        } catch (e) { console.warn('[offline] poll failed', e); }
    }
    // ⌘ Enter on the record page while this mode is shown.
    toggle() {
        return this.run(() => this.active ? this.stop() : this.start());
    }

    // ─── Transcription ────────────────────────────────────────
    options() {
        const provider = $('offline-provider').value;
        return {
            provider,
            language: $('offline-language').value,
            translate_to: provider === 'soniox' && $('offline-translate').checked ? 'zh' : null,
        };
    }
    async transcribe(item) {
        if (this.transcribing) throw new Error('一次转写一段，请等当前这段完成。');
        const options = this.options();
        const s = settingsManager.get();
        if (options.provider === 'soniox' && !(s.soniox_api_key || '').trim()) throw new Error('请先在设置里填写 Soniox 密钥。');
        if (options.provider === 'dashscope' && !(s.cn_asr_api_key || '').trim()) throw new Error('请先在上方填写并保存百炼 API Key。');
        if (item.status === 'done') {
            const ok = await macConfirm({
                title: '重新转写这段录音？',
                body: '新结果会覆盖课程库里这段录音之前转出的文字。',
                confirmText: '重新转写',
            });
            if (!ok) return;
        }
        this.transcribing = item.id;
        this.progress.set(item.id, '准备中…');
        this.renderList();
        const channel = new Channel();
        channel.onmessage = p => {
            const where = p.parts > 1 ? `第 ${p.part}/${p.parts} 段 · ` : '';
            this.progress.set(item.id, `${where}${STAGE[p.stage] || ''}${p.message ? ` · ${p.message}` : ''}`);
            this.renderList();
        };
        try {
            const result = await invoke('transcribe_recording', { id: item.id, options, onProgress: channel });
            const session = SessionStore.fromJson(result.session);
            const saved = await session.persist();
            if (saved === 'skipped') throw new Error('没有识别到语音，未生成课堂记录。可以换一下「说话语言」再试。');
            if (saved === 'failed') throw new Error('文字已转好，但存进课程库失败；点「重试」即可，不会重新上传。');
            await invoke('mark_recording_transcribed', { id: item.id, sessionId: session.id, provider: result.provider });
            this.app._showToast(`已转写并存入课程库 · ${session.title}`, 'success');
        } finally {
            this.transcribing = null;
            this.progress.delete(item.id);
            await this.refreshList().catch(() => {});
        }
    }
    async openText(item) {
        setActivity('library');
        await this.app._libraryLoad;
        await this.app._openSession(item.session_id, false);
    }

    // ─── List ─────────────────────────────────────────────────
    async refreshList() {
        this.items = await invoke('list_recordings');
        this.renderList();
    }
    renderList() {
        const list = $('offline-list');
        list.replaceChildren();
        $('offline-count').textContent = `${this.items.length} 段`;
        if (!this.items.length) {
            const empty = document.createElement('p');
            empty.className = 'recordings-empty';
            empty.textContent = '结束录音后，录音会出现在这里，等你下课后转写。';
            list.append(empty);
            return;
        }
        for (const item of this.items) {
            const running = this.transcribing === item.id;
            const status = running ? 'transcribing' : item.status;
            const row = document.createElement('article');
            row.className = 'recording-item offline-item';
            const copy = document.createElement('div');
            const title = document.createElement('strong');
            title.textContent = item.title || `${item.course || '未分类课程'} · 录音`;
            const pill = document.createElement('span');
            pill.className = `offline-status status-${status}`;
            pill.textContent = STATUS[status] || status;
            title.append(' ', pill);
            const created = item.spans?.[0]?.started_at || item.created_at;
            const meta = document.createElement('p');
            const when = created ? new Date(created).toLocaleString('zh-CN', { hour12: false }) : '时间未知';
            const via = status === 'done' && item.transcribe_provider ? ` · ${PROVIDER[item.transcribe_provider] || item.transcribe_provider}` : '';
            meta.textContent = `${when} · ${item.course || '未分类课程'} · ${clock(item.duration_sec)}${via}`;
            copy.append(title, meta);
            const detail = running ? this.progress.get(item.id) : (status === 'failed' ? item.transcribe_error : '');
            if (detail) {
                const line = document.createElement('p');
                line.className = status === 'failed' ? 'offline-error' : 'offline-progress';
                line.textContent = detail;
                copy.append(line);
            }
            const actions = document.createElement('div');
            actions.className = 'offline-actions';
            const button = (label, handler, primary = false) => {
                const b = document.createElement('button');
                b.type = 'button';
                b.className = primary ? 'primary-action-btn small' : 'btn-secondary';
                b.textContent = label;
                b.addEventListener('click', handler);
                actions.append(b);
                return b;
            };
            // Transcription errors belong to the row (and a toast), not the recording card.
            const guard = fn => () => fn().catch(e => this.error(e, { statusLine: false }));
            if (running) {
                button('取消', guard(() => invoke('cancel_transcription', { id: item.id })));
            } else if (status === 'done' && item.session_id) {
                button('查看文字', guard(() => this.openText(item)), true);
                button('重新转写', guard(() => this.transcribe(item))).disabled = !!this.transcribing;
            } else {
                button(status === 'failed' ? '重试' : '转写', guard(() => this.transcribe(item)), true).disabled = !!this.transcribing;
            }
            button('打开音频 ↗', guard(() => invoke('open_recording', { id: item.id })));
            row.append(copy, actions);
            list.append(row);
        }
    }
}
