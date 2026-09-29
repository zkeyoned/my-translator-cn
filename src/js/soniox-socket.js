// WebSocket-compatible native transport. Browser previews retain the browser socket.
export function createSonioxSocket(url) {
    if (!globalThis.window?.__TAURI__ || globalThis.window.__TAURI_MOCK__) return new WebSocket(url);
    return new NativeSonioxSocket();
}
export class NativeSonioxSocket {
    constructor() {
        const { invoke, Channel } = window.__TAURI__.core;
        this.id = crypto.randomUUID();
        this.readyState = 0;
        this.channel = new Channel();
        this.channel.onmessage = event => {
            if (this.readyState >= 2) return;
            if (event.type === 'open') { this.readyState = 1; this.onopen?.(); }
            if (event.type === 'message') this.onmessage?.({ data: event.data });
            if (event.type === 'closed') this._closed(event.code, event.reason);
        };
        this.queue = invoke('soniox_socket_open', { id: this.id, onEvent: this.channel });
        this.queue.catch(error => this._closed(1006, String(error)));
    }
    send(data) {
        if (this.readyState !== 1) return;
        const payload = typeof data === 'string'
            ? { text: data, pcm: null }
            : { text: null, pcm: Array.from(data instanceof ArrayBuffer ? new Uint8Array(data) : data) };
        this.queue = this.queue.then(() => window.__TAURI__.core.invoke('soniox_socket_send', { id: this.id, ...payload }));
        this.queue.catch(error => { this._closed(1006, String(error)); this._release(); });
    }
    close(code = 1000, reason = '') {
        if (this.readyState >= 2) return;
        this.readyState = 2;
        this.queue.catch(() => {}).then(() => this._release());
        this._closed(code, reason);
    }
    _release() {
        return window.__TAURI__.core.invoke('soniox_socket_close', { id: this.id }).catch(() => {});
    }
    _closed(code, reason) {
        if (this.readyState === 3) return;
        this.readyState = 3;
        this.onclose?.({ code, reason, wasClean: code === 1000 });
    }
}
