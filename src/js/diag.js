// Lifecycle diagnostics -> speech-diagnostics.log (local only, written by Rust).
// Lets us explain afterwards why a session ended: close codes, errors, reconnects,
// who stopped the recording. Never pass audio, transcript text or API keys here.
export function diag(stage, count = 0, bytes = 0, detail = '') {
    try {
        const invoke = window.__TAURI__?.core?.invoke;
        if (!invoke) return;
        invoke('speech_diagnostic', { stage, count, bytes, detail: String(detail || '').slice(0, 300) }).catch(() => {});
    } catch { /* diagnostics must never break the session */ }
}
