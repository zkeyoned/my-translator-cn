// Qwen LiveTranslate Flash realtime client (via Tauri Rust backend).
// Mirrors my-translator-mobile's QwenRealtimeClient (text-only, server-VAD).
//
// IMPORTANT: provisional events carry the full pending snapshot (the Rust
// backend accumulates qwen3.8 deltas) — assign, do NOT concatenate.
// Final events also carry the source-language text heard since the last final.

const { invoke, Channel } = window.__TAURI__.core;

export class QwenRealtimeClient {
    constructor() {
        this.sessionId = null;
        this.channel = null;
        this.isConnected = false;
        // Set by disconnect(): a close that follows is the user's, never a reason to reconnect.
        this.intentional = false;

        this.onStatusChange = () => {};
        this.onSegment = () => {};
        this.onProvisional = () => {};
        this.onSourceProvisional = () => {};
        this.onError = () => {};
        this.onClosed = () => {};

        this._provisionalBuffer = '';
    }

    async connect(cfg) {
        this.channel = new Channel();
        this.channel.onmessage = (evt) => this._handleEvent(evt);

        try {
            this.sessionId = await invoke('qwen_realtime_start', {
                config: {
                    api_key: cfg.apiKey,
                    source_language: cfg.sourceLanguage || 'en',
                    target_language: cfg.targetLanguage,
                },
                onEvent: this.channel,
            });
            this.isConnected = true;
        } catch (err) {
            this.onError('connect_failed', String(err));
            throw err;
        }
    }

    async sendAudio(arrayBuffer) {
        if (!this.isConnected || this.sessionId == null) return;
        const bytes = Array.from(new Uint8Array(arrayBuffer));
        try {
            await invoke('qwen_realtime_send_audio', {
                sessionId: this.sessionId,
                pcm: bytes,
            });
        } catch (err) {
            console.warn('[Qwen Realtime] send audio failed:', err);
        }
    }

    flushPending() {
        const tgt = this._provisionalBuffer;
        this._provisionalBuffer = '';
        if (tgt) this.onSegment('', tgt);
    }

    async disconnect() {
        this.intentional = true;
        if (!this.isConnected) return;
        this.isConnected = false;
        this.flushPending();
        try {
            await invoke('qwen_realtime_stop', { sessionId: this.sessionId });
        } catch {}
    }

    _handleEvent(evt) {
        switch (evt.type) {
            case 'status':
                this.onStatusChange(evt.state, evt.message);
                break;
            case 'transcript':
                if (evt.is_final) {
                    this._provisionalBuffer = '';
                    this.onSegment(evt.source || '', evt.text);
                } else {
                    // Full pending snapshot. Assign, don't concat.
                    this._provisionalBuffer = evt.text;
                    this.onProvisional(this._provisionalBuffer);
                }
                break;
            case 'source':
                this.onSourceProvisional(evt.text);
                break;
            case 'error':
                this.onError(evt.code, evt.message);
                break;
            case 'closed':
                this.isConnected = false;
                // Keep the half-translated sentence instead of dropping it with the socket.
                if (!this.intentional) this.flushPending();
                this.onClosed(evt.reason, this.intentional);
                break;
        }
    }
}
