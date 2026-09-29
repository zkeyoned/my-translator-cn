import { settingsManager } from './settings.js';
import { TranscriptionClient } from './transcription-client.js';
import { TranscriptionStore } from './transcription-store.js';
import { setActivity } from './ui-shell.js';
const { invoke, Channel } = window.__TAURI__.core;
const $ = id => document.getElementById(id);
const clock = seconds => {
    const n = Math.floor(seconds || 0);
    return [Math.floor(n / 3600), Math.floor(n / 60) % 60, n % 60].map(v => String(v).padStart(2, '0')).join(':');
};

// Retains the original entry's IDs, but the activity is now transcription.
// Old audio files remain independently available under "已有音频".
export class Recorder {
    constructor(app) {
        this.app = app;
        this.active = false;
        this.paused = false;
        this.busy = false;
        this.stopping = false;
        this.capturing = false;
        this.client = null;
        this.store = new TranscriptionStore();
        this.saved = true;
        this.elapsed = 0;
        this.startedAt = null;
        this.failure = '';
        this.rows = [];
        $('recorder-start').addEventListener('click', () => this.run(() => this.start()));
        $('recorder-pause').addEventListener('click', () => this.run(() => this.paused ? this.start() : this.pause()));
        $('recorder-stop').addEventListener('click', () => this.run(() => this.stop()));
        $('recorder-copy').addEventListener('click', () => this.run(async () => {
            await navigator.clipboard.writeText(this.store.plainText());
            this.app._showToast('原文已复制', 'success');
        }));
        $('recorder-folder').addEventListener('click', () => this.run(() => invoke('open_transcript_dir')));
        $('recorder-course').addEventListener('click', () => setActivity('live'));
        $('recordings-refresh').addEventListener('click', () => this.run(() => this.refreshList()));
        $('legacy-audio').addEventListener('toggle', () => { if ($('legacy-audio').open) this.refreshAudio().catch(e => this.error(e)); });
        setInterval(() => {
            if (this.startedAt) $('recorder-time').textContent = clock(this.elapsed + (Date.now() - this.startedAt) / 1000);
        }, 500);
        this.render();
    }
    error(e) {
        this.failure = e.message || String(e);
        $('recorder-state').textContent = this.failure;
        this.app._showToast(this.failure, 'error');
    }
    async run(action) {
        if (this.busy) return;
        this.busy = true;
        this.render();
        try { this.operation = Promise.resolve().then(action); await this.operation; } catch (e) { this.error(e); }
        finally { this.operation = null; this.busy = false; this.render(); }
    }
    render() {
        $('recorder-start').hidden = this.active;
        $('recorder-start').disabled = this.busy;
        $('recorder-pause').hidden = !this.active;
        $('recorder-stop').hidden = !this.active;
        $('recorder-pause').disabled = this.busy;
        $('recorder-stop').disabled = this.busy;
        $('recorder-pause').textContent = this.paused ? '继续转录' : '暂停';
        for (const id of ['recorder-source', 'recorder-title', 'recorder-language', 'recorder-course']) $(id).disabled = this.active || this.busy;
        $('recorder-copy').disabled = this.store.isEmpty();
        $('record-tab-badge').classList.toggle('visible', this.active);
        this.app.coursePicker?.setLocked(this.active || this.busy);
        if (!this.failure && !this.busy) $('recorder-state').textContent = this.active ? (this.paused ? '已暂停 · 点击继续可接着记' : '正在转录 · 保留说话的原语言') : '准备就绪';
    }
    async enter() {
        const context = this.active ? this.store : this.app._currentClassroomContext();
        $('recorder-context').textContent = `${context.school} · ${context.course}`;
        await this.refreshList();
        this.render();
    }
    draw() {
        const output = $('transcription-output');
        const follow = output.scrollHeight - output.scrollTop - output.clientHeight < 100;
        const segments = this.store.segments();
        $('transcription-empty').hidden = segments.length > 0 || !!this.store.provisional;
        while (this.rows.length < segments.length) {
            const row = document.createElement('p');
            row.className = 'transcription-paragraph';
            $('transcription-final').append(row);
            this.rows.push(row);
        }
        segments.forEach((s, i) => { if (this.rows[i].textContent !== s.src) this.rows[i].textContent = s.src; });
        $('transcription-provisional').textContent = this.store.provisional;
        $('recorder-copy').disabled = this.store.isEmpty();
        if (follow) output.scrollTop = output.scrollHeight;
    }
    async start() {
        if (this.app.isStarting || this.app.coursePicker?.changing) throw new Error('请等待当前操作完成。');
        const key = settingsManager.get().soniox_api_key;
        if (!key) throw new Error('只转录使用 Standard / Soniox 语音识别。请在设置中填写该密钥。');
        if (this.active && !this.paused) return;
        if (this.app.isRunning) await this.app.pause();
        this.app._stopRead();
        this.failure = '';
        if (!this.active) {
            if (!this.saved && await this.store.persist() === 'failed') throw new Error('上一段文字尚未保存，请先重试保存。');
            this.store.create(this.app._currentClassroomContext(), $('recorder-title').value.trim(), $('recorder-language').value);
            this.elapsed = 0;
            this.rows = [];
            $('transcription-final').replaceChildren();
            $('recorder-time').textContent = clock(0);
            $('recorder-saved').textContent = '';
            this.saved = false;
        }
        this.active = true;
        this.paused = true;
        $('recorder-context').textContent = `${this.store.school} · ${this.store.course}`;
        $('recorder-state').textContent = '正在连接语音识别…';
        this.render();
        const client = this.client = new TranscriptionClient({
            onTokens: tokens => { this.store.accept(tokens); this.draw(); },
            onError: e => {
                this.failure = e.message;
                // Service errors may arrive while the initial start command is pending.
                if (!this.busy) this.run(async () => { await this.pause(); throw e; });
            },
        });
        try {
            await client.connect(key, this.store.sourceLang);
            if (this.failure) throw new Error(this.failure);
            this.store.beginChunk();
            this.paused = false;
            const channel = this.channel = new Channel();
            channel.onmessage = pcm => client.sendAudio(new Uint8Array(pcm));
            await invoke('start_capture', { source: $('recorder-source').value, channel });
            this.capturing = true;
            if (this.failure) throw new Error(this.failure);
            this.startedAt = Date.now();
            $('recorder-state').textContent = '正在转录 · 保留说话的原语言';
        } catch (e) {
            if (this.capturing) await invoke('stop_capture').catch(() => {});
            this.capturing = false;
            client.close();
            this.store.preserveDraft();
            this.store.endChunk();
            await this.store.persist();
            this.paused = true;
            if (this.store.isEmpty()) { this.active = false; this.saved = true; }
            throw e;
        }
        this.draw();
    }
    async pause() {
        if (!this.active || this.paused) return;
        this.stopping = true;
        $('recorder-state').textContent = '正在收齐最后一句…';
        try {
            await invoke('stop_capture');
            this.capturing = false;
            this.elapsed += this.startedAt ? (Date.now() - this.startedAt) / 1000 : 0;
            this.startedAt = null;
            // IPC audio sent before stop_capture returns is dispatched before EOS.
            await new Promise(resolve => setTimeout(resolve, 0));
            const complete = await this.client.finish();
            if (!complete) {
                this.store.preserveDraft();
                this.failure ||= '连接未完整结束，末尾未确认文字已标为「待核对」。';
            }
            this.paused = true;
            this.store.endChunk();
            this.draw();
            if (await this.store.persist() === 'failed') throw new Error('文字保存失败，内容仍保留在当前页面，请重试完成并保存。');
        } finally { this.stopping = false; }
    }
    async stop() {
        if (!this.active) return;
        await this.pause();
        this.store.preserveDraft();
        if (await this.store.endSession() === 'failed') throw new Error('保存失败，文字仍在当前页面，请重试。');
        this.saved = true;
        this.active = false;
        this.paused = false;
        this.draw();
        $('recorder-saved').textContent = this.store.isEmpty() ? '没有识别到语音，未创建空白记录。' : `文字已保存到课程库 · ${this.store.title}`;
        $('recorder-title').value = '';
        await this.refreshList();
    }
    async flush() {
        await this.operation?.catch(() => {});
        if (this.active) await this.stop();
        else if (!this.saved) await this.store.persist();
    }
    async refreshList() {
        const items = (await invoke('list_sessions')).filter(s => s.engine === 'soniox-transcription');
        const list = $('recordings-list');
        list.replaceChildren();
        $('recordings-count').textContent = `${items.length} 段`;
        if (!items.length) {
            const empty = document.createElement('p');
            empty.className = 'recordings-empty';
            empty.textContent = '转录完成后，文字会出现在这里，也可以在课程库中查看。';
            list.append(empty);
        }
        for (const item of items) {
            const row = document.createElement('article'); row.className = 'recording-item';
            const copy = document.createElement('div');
            const title = document.createElement('strong'); title.textContent = item.title;
            const meta = document.createElement('p'); meta.textContent = `${new Date(item.created_at).toLocaleString('zh-CN', { hour12: false })} · ${item.course} · ${item.segment_count} 段原文`;
            copy.append(title, meta);
            const open = document.createElement('button'); open.type = 'button'; open.className = 'btn-secondary'; open.textContent = '查看文字';
            open.addEventListener('click', () => this.run(async () => {
                setActivity('library');
                await this.app._libraryLoad;
                await this.app._openSession(item.id, false);
            }));
            row.append(copy, open); list.append(row);
        }
    }
    async refreshAudio() {
        const list = $('legacy-audio-list'); list.replaceChildren();
        const items = await invoke('list_recordings');
        for (const item of items) {
            const row = document.createElement('article'); row.className = 'recording-item';
            const name = document.createElement('span'); name.textContent = `${item.title || '未命名音频'} · ${clock(item.duration_sec)}`;
            const play = document.createElement('button'); play.type = 'button'; play.className = 'btn-secondary'; play.textContent = '打开音频 ↗';
            play.addEventListener('click', () => this.run(async () => {
                if (this.active && !this.paused) throw new Error('请先暂停转录，再播放音频。');
                await invoke('open_recording', { id: item.id });
            }));
            row.append(name, play); list.append(row);
        }
        if (!items.length) list.textContent = '没有历史音频文件。';
    }
}
