import { SessionStore } from './session-store.js';

export class TranscriptionStore extends SessionStore {
    constructor() {
        super();
        this.provisional = '';
        this.newParagraph = true;
        this.speaker = null;
    }
    create(context, title, language = 'auto') {
        super.init({ ...context, engine: 'soniox-transcription', sourceLang: language, targetLang: '' });
        // A live translation and a transcription can start within the same second.
        this.id += `-stt-${crypto.randomUUID().slice(0, 8)}`;
        this.title = title || `${context.course} · 转录 · ${this._formatDateTime(this.createdAt)}`;
        this.provisional = '';
        this.newParagraph = true;
        this.speaker = null;
    }
    beginChunk() {
        super.beginChunk();
        this.newParagraph = true;
        this.speaker = null;
    }
    accept(tokens) {
        let pending = '';
        for (const token of tokens) {
            if (token.translation_status === 'translation') continue;
            if (token.text === '<end>' || token.text === '<fin>') {
                if (token.is_final) this.newParagraph = true;
                continue;
            }
            if (!token.text) continue;
            if (!token.is_final) { pending += token.text; continue; }
            if (!this.currentChunk) this.beginChunk();
            if (token.speaker && this.speaker && token.speaker !== this.speaker) this.newParagraph = true;
            if (token.speaker) this.speaker = token.speaker;
            const segments = this.currentChunk.segments;
            if (this.newParagraph || !segments.length) {
                if (!token.text.trim()) continue;
                segments.push({ ts: this._timeStr(new Date()), src: token.text.trimStart(), tgt: '' });
                this.newParagraph = false;
            } else {
                segments[segments.length - 1].src += token.text;
            }
            this._mutations++;
            this._scheduleAutosave();
        }
        this.provisional = pending;
    }
    preserveDraft() {
        if (this.provisional.trim()) {
            const text = this.provisional;
            this.newParagraph = true;
            this.accept([{ text: `[待核对] ${text}`, is_final: true }]);
            this.newParagraph = true;
        }
        this.provisional = '';
    }
    segments() { return this._allChunks().flatMap(c => c.segments); }
    plainText() { return this.segments().map(s => s.src.trim()).filter(Boolean).join('\n\n'); }
}
