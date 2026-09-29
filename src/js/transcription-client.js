// Source-language transcription only. No translation configuration is sent.
// Protocol: https://soniox.com/docs/api-reference/stt/websocket-api
export function transcriptionConfig(apiKey, language = 'auto') {
    const config = {
        api_key: apiKey, model: 'stt-rt-v5', audio_format: 'pcm_s16le',
        sample_rate: 16000, num_channels: 1,
        enable_endpoint_detection: true, max_endpoint_delay_ms: 1500,
        enable_speaker_diarization: true, enable_language_identification: true,
    };
    if (language !== 'auto') config.language_hints = [language];
    return config;
}

export class TranscriptionClient {
    constructor({ onTokens = () => {}, onError = () => {} } = {}) {
        this.onTokens = onTokens;
        this.onError = onError;
        this.ws = null;
        this.finished = false;
        this.stopping = false;
        this._settleFinish = null;
        this._keepalive = null;
    }
    connect(apiKey, language) {
        if (!apiKey) return Promise.reject(new Error('请先在设置中填写 Standard / Soniox 的语音识别密钥。'));
        return new Promise((resolve, reject) => {
            let opened = false;
            let reported = false;
            const fail = message => {
                if (reported) return;
                reported = true;
                clearTimeout(timeout);
                if (!opened) reject(new Error(message));
                else if (!this.stopping) this.onError(new Error(message));
                this._settleFinish?.(false);
                this.close();
            };
            const timeout = setTimeout(() => fail('连接语音识别服务超时，请检查网络后重试。'), 12000);
            const ws = this.ws = new WebSocket('wss://stt-rt.soniox.com/transcribe-websocket');
            ws.onopen = () => {
                clearTimeout(timeout);
                if (this.stopping) { ws.close(); reject(new Error('转录已取消')); return; }
                ws.send(JSON.stringify(transcriptionConfig(apiKey, language)));
                opened = true;
                this._keepalive = setInterval(() => {
                    if (ws.readyState === WebSocket.OPEN && !this.stopping) ws.send(JSON.stringify({ type: 'keepalive' }));
                }, 10000);
                resolve();
            };
            ws.onmessage = event => {
                let data;
                try { data = JSON.parse(event.data); } catch { return; }
                if (data.error_code || data.error_message) {
                    fail(`语音识别失败：${data.error_message || data.error_code}`);
                    return;
                }
                // Omitted translation_status and 'none' are both normal ASR tokens.
                if (data.tokens?.length) this.onTokens(data.tokens.filter(t => t.translation_status !== 'translation'));
                if (data.finished) {
                    this.finished = true;
                    this._settleFinish?.(true);
                }
            };
            ws.onerror = () => fail('语音识别连接中断；已收到的文字会保留，请检查网络后继续。');
            ws.onclose = () => {
                clearTimeout(timeout);
                clearInterval(this._keepalive);
                this._settleFinish?.(this.finished);
                if (!opened) { reject(new Error('无法连接语音识别服务')); return; }
                if (!this.stopping && !this.finished) fail('语音识别连接已关闭；已收到的文字会保留，请点击继续转录。');
            };
        });
    }
    sendAudio(bytes) {
        if (this.ws?.readyState !== WebSocket.OPEN || this.stopping) return;
        this.ws.send(bytes);
    }
    async finish(timeoutMs = 4500) {
        if (this.finished) { this.close(); return true; }
        this.stopping = true;
        clearInterval(this._keepalive);
        if (this.ws?.readyState !== WebSocket.OPEN) { this.close(); return false; }
        const completed = await new Promise(resolve => {
            const timer = setTimeout(() => resolve(false), timeoutMs);
            this._settleFinish = value => { clearTimeout(timer); resolve(value); };
            this.ws.send(''); // EOS: server finalizes pending words before finished.
        });
        this._settleFinish = null;
        this.close();
        return completed;
    }
    close() {
        this.stopping = true;
        clearInterval(this._keepalive);
        try { this.ws?.close(); } catch { }
    }
}
