import { createSonioxSocket } from './soniox-socket.js';
import { diag } from './diag.js';
/**
 * Soniox WebSocket Client
 * Connects directly to wss://stt-rt.soniox.com/transcribe-websocket
 * 
 * Features:
 * - Auto-reconnect on transient errors
 * - Seamless session reset every SESSION_DURATION_MS (make-before-break)
 * - Context carryover via context.text field
 * - Speaker diarization
 * - Language identification (per-token language tags)
 * - Connection keepalive (prevents timeout during silence)
 * - Rich context support (general key-value, terms, text, translation_terms)
 * - Confidence score pass-through
 */

const SONIOX_ENDPOINT = 'wss://stt-rt.soniox.com/transcribe-websocket';

// Reconnect settings. Soniox sessions end early on purpose now and then (docs, 2026:
// "best-effort", 503 "Cannot continue request" => start a new request at once), so a
// drop must be routine: exponential backoff 2 s .. 30 s, give up after 12 consecutive
// failures (about 4 minutes). A connection that stayed up >= 20 s resets the count.
const MAX_RECONNECT = 12;
const RECONNECT_DELAY_MS = 2000;
const RECONNECT_MAX_DELAY_MS = 30000;
const HEALTHY_AFTER_MS = 20000;
// Audio produced while there is no open socket (between drop and reconnect): ~10 s.
const MAX_BUFFERED_BATCHES = 50;
// A failed 3-minute seamless reset must not hurt the healthy old socket; retry later.
const RESET_RETRY_MS = 30000;

// Session reset: 3 minutes
const SESSION_DURATION_MS = 3 * 60 * 1000;

// Keep last N chars of translations for context carryover
const CONTEXT_HISTORY_CHARS = 500;

// Keepalive: send every 15s to prevent timeout when no audio
const KEEPALIVE_INTERVAL_MS = 15000;

export class SonioxClient {
    constructor() {
        this.ws = null;
        this._pendingWs = null;
        this._connectTimer = null;
        this._reconnectTimer = null;
        this.apiKey = '';
        this.isConnected = false;
        this._reconnectAttempts = 0;
        this._config = null;
        this._intentionalDisconnect = false;
        this._sessionTimer = null;
        this._keepaliveTimer = null;
        this._resetRetryTimer = null;
        this._openedAt = 0;
        this._audioBuffer = [];
        this._fatal = false;
        this._recentTranslations = []; // Rolling buffer of recent translations

        // Callbacks
        this.onOriginal = null;       // (text, speaker, language) => {}
        this.onTranslation = null;    // (text) => {}
        this.onProvisional = null;    // (text, speaker, language) => {}
        this.onStatusChange = null;   // (status) => {}
        this.onError = null;          // (error) => {}
        this.onConfidence = null;     // (avgConfidence) => {}
    }

    /**
     * Connect to Soniox WebSocket
     */
    connect(config) {
        const { apiKey } = config;
        this.apiKey = apiKey;
        this._config = config;
        this._intentionalDisconnect = false;
        this._reconnectAttempts = 0;
        this._recentTranslations = [];
        this._audioBuffer = [];
        this._fatal = false;
        clearTimeout(this._reconnectTimer);
        clearTimeout(this._resetRetryTimer);

        if (!apiKey) {
            this._setStatus('error');
            this.onError?.('API key is required. Please add it in Settings.');
            return;
        }

        this._doConnect(config);
    }

    _doConnect(config, carryoverContext = null) {
        const { apiKey, sourceLanguage, targetLanguage, customContext,
                translationType, languageA, languageB, languageHintsStrict,
                endpointDelay } = config;

        this._setStatus('connecting');
        console.log('[Soniox] Connecting to', SONIOX_ENDPOINT);

        let newWs;
        try {
            newWs = createSonioxSocket(SONIOX_ENDPOINT);
            this._pendingWs = newWs;
            console.log('[Soniox] WebSocket created, readyState:', newWs.readyState);
        } catch (err) {
            console.error('[Soniox] Failed to create WebSocket:', err);
            this._setStatus('error');
            this.onError?.(`Failed to create WebSocket: ${err.message}`);
            return;
        }

        clearTimeout(this._connectTimer);
        this._connectTimer = setTimeout(() => {
            if (this._pendingWs !== newWs) return;
            newWs._isOld = true;
            newWs.close();
            this._pendingWs = null;
            diag('socket_error', 0, 0, 'soniox connect timeout (12s)');
            if (this.ws) {
                // Seamless reset only: the old socket is still fine, keep using it.
                this._scheduleResetRetry('connect timeout');
            } else {
                this._tryReconnect('Connect timeout');
            }
        }, 12000);

        newWs.onopen = () => {
            if (this._intentionalDisconnect || newWs._isOld) { newWs.close(); return; }
            clearTimeout(this._connectTimer);
            this._pendingWs = null;
            newWs._opened = true;
            console.log('[Soniox] WebSocket OPEN');

            // Build config message
            const configMsg = {
                api_key: apiKey,
                model: 'stt-rt-v5',
                audio_format: 'pcm_s16le',
                sample_rate: 16000,
                num_channels: 1,
                enable_endpoint_detection: true,
                max_endpoint_delay_ms: endpointDelay || 3000,
                enable_speaker_diarization: true,
                enable_language_identification: true,
            };

            // Language hints
            if (sourceLanguage && sourceLanguage !== 'auto') {
                configMsg.language_hints = [sourceLanguage];
            }

            // Language hints strict mode (#4)
            if (languageHintsStrict) {
                configMsg.language_hints_strict = true;
            }

            // Translation config (#5: support one-way and two-way)
            if (translationType === 'two_way' && languageA && languageB) {
                configMsg.translation = {
                    type: 'two_way',
                    language_a: languageA,
                    language_b: languageB,
                };
                // For two-way, set language hints to both languages
                configMsg.language_hints = [languageA, languageB];
            } else if (targetLanguage) {
                configMsg.translation = {
                    type: 'one_way',
                    target_language: targetLanguage,
                };
            }

            // Context: build using new API format (general, text, terms, translation_terms)
            const context = this._buildContext(customContext, carryoverContext);
            if (context) {
                configMsg.context = context;
            }

            console.log('[Soniox] Sending config (model:', configMsg.model, ')');
            newWs.send(JSON.stringify(configMsg));

            // Make-before-break: close old WS AFTER new one is ready
            const oldWs = this.ws;
            if (oldWs && oldWs !== newWs) {
                console.log('[Soniox] Seamless switch: closing old WebSocket');
                try {
                    if (oldWs.readyState === WebSocket.OPEN) {
                        oldWs.send(new ArrayBuffer(0)); // graceful close signal
                    }
                    oldWs._isOld = true; // mark so onclose doesn't trigger reconnect
                    oldWs.close(1000, 'Session reset');
                } catch (e) {
                    // ignore
                }
            }

            // Switch to new WS
            this.ws = newWs;
            this.isConnected = true;
            this._openedAt = Date.now();
            this._setStatus('connected');
            console.log('[Soniox] Connected and config sent');

            // Audio that piled up while we were reconnecting goes first, in order.
            if (this._audioBuffer.length) {
                const pending = this._audioBuffer.splice(0);
                diag('reconnect', pending.length, 0, `soniox reconnected; replaying ${pending.length} buffered batches`);
                for (const chunk of pending) newWs.send(chunk);
            }

            // Start session timer & keepalive
            this._startSessionTimer();
            this._startKeepalive();
        };

        newWs.onmessage = (event) => {
            // Ignore messages from old WebSocket
            if (newWs._isOld) return;

            try {
                const data = JSON.parse(event.data);

                if (data.error_code) {
                    this._handleApiError(data, newWs);
                    return;
                }

                window.__TAURI__?.core.invoke('speech_diagnostic', {stage: 'frontend_response', count: 1, bytes: data.tokens?.length || 0}).catch(() => {});
                this._handleResponse(data);
            } catch (err) {
                console.error('Failed to parse Soniox response:', err);
                window.__TAURI__?.core.invoke('speech_diagnostic', {stage: 'frontend_response_error', count: 1, bytes: 0}).catch(() => {});
            }
        };

        newWs.onerror = (event) => {
            if (newWs._isOld) return;
            console.error('[Soniox] WebSocket ERROR:', event);
            diag('socket_error', 0, 0, 'soniox websocket error event');
        };

        newWs.onclose = (event) => {
            // Ignore close events from old WebSocket during seamless switch
            if (newWs._isOld) {
                console.log('[Soniox] Old WebSocket closed (expected)');
                return;
            }

            if (this._pendingWs === newWs) {
                clearTimeout(this._connectTimer);
                this._pendingWs = null;
            }
            console.log('[Soniox] WebSocket CLOSED, code:', event.code, 'reason:', event.reason, 'wasClean:', event.wasClean);
            diag('socket_close', event.code, 0, `soniox ${newWs._opened ? 'open' : 'never-opened'} socket closed: ${event.reason || ''}`);

            // A seamless-reset socket that never opened: the current socket is still
            // healthy, so this is not a disconnect.
            if (!newWs._opened && this.ws && this.ws !== newWs && this.ws.readyState === 1) {
                this._scheduleResetRetry(`reset socket closed code=${event.code}`);
                return;
            }

            // Only the current socket's death is a disconnect.
            if (this.ws && this.ws !== newWs) return;
            this.isConnected = false;
            if (this.ws === newWs) this.ws = null;

            if (this._intentionalDisconnect) {
                this._setStatus('disconnected');
                return;
            }
            // _handleApiError already decided (reconnect scheduled or fatal).
            if (this._fatal || this._reconnectTimer) return;

            // Terminal: bad key / subscription. Everything else is retried - including
            // a "clean" 1000 we did not ask for (server-side session end).
            if (event.code === 4001 || event.code === 4003) {
                this._fail('Invalid API key. Please check your key in Settings.');
            } else if (event.code === 4002) {
                this._fail('Subscription issue. Please check your Soniox account.');
            } else {
                this._tryReconnect(`Connection closed (code: ${event.code})`);
            }
        };
    }

    /**
     * Send raw PCM audio data
     */
    sendAudio(pcmData) {
        if (this.ws?.readyState === WebSocket.OPEN) {
            this.ws.send(pcmData);
        } else if (this._config && !this._intentionalDisconnect && !this._fatal) {
            // No open socket (reconnecting): hold ~10 s of audio instead of dropping it.
            this._audioBuffer.push(pcmData);
            if (this._audioBuffer.length > MAX_BUFFERED_BATCHES) this._audioBuffer.shift();
        }
    }

    /**
     * Gracefully disconnect
     */
    disconnect() {
        this._intentionalDisconnect = true;
        clearTimeout(this._connectTimer);
        clearTimeout(this._reconnectTimer);
        clearTimeout(this._resetRetryTimer);
        this._reconnectTimer = null;
        this._audioBuffer = [];
        if (this._pendingWs) {
            this._pendingWs._isOld = true;
            this._pendingWs.close();
            this._pendingWs = null;
        }
        this._stopSessionTimer();
        this._stopKeepalive();

        if (this.ws) {
            try {
                if (this.ws.readyState === WebSocket.OPEN) {
                    this.ws.send(new ArrayBuffer(0));
                }
                this.ws.close(1000, 'User disconnected');
            } catch (err) {
                console.error('Error during disconnect:', err);
            }
            this.ws = null;
        }
        this.isConnected = false;
        this._setStatus('disconnected');
    }

    /**
     * Process Soniox response
     */
    _handleResponse(data) {
        if (!data.tokens || data.tokens.length === 0) return;

        let originalText = '';
        let translationText = '';
        let provisionalText = '';
        let hasEnd = false;
        let speaker = null;
        let language = null;
        let confidenceSum = 0;
        let confidenceCount = 0;

        for (const token of data.tokens) {
            if (token.text === '<end>') {
                hasEnd = true;
                continue;
            }

            if (token.speaker && token.translation_status === 'original') {
                speaker = token.speaker;
            }

            // Capture language from original tokens
            if (token.language && token.translation_status !== 'translation') {
                language = token.language;
            }

            // Track confidence scores for original final tokens
            if (token.confidence !== undefined && token.is_final && token.translation_status === 'original') {
                confidenceSum += token.confidence;
                confidenceCount++;
            }

            if (token.translation_status === 'original') {
                if (token.is_final) {
                    originalText += token.text;
                } else {
                    provisionalText += token.text;
                }
            } else if (token.translation_status === 'translation') {
                if (token.is_final) {
                    translationText += token.text;
                }
            } else if (token.translation_status === 'none') {
                // Third-language speech in two-way mode: treat as original (untranslated)
                if (token.is_final) {
                    originalText += token.text;
                } else {
                    provisionalText += token.text;
                }
            }
        }

        // Emit average confidence for this batch
        if (confidenceCount > 0) {
            const avgConfidence = confidenceSum / confidenceCount;
            this.onConfidence?.(avgConfidence);
        }

        // Emit finalized original text with speaker + language
        if (originalText.trim()) {
            this.onOriginal?.(originalText, speaker, language);
        }

        // Emit translation + store for context carryover
        if (translationText.trim()) {
            this.onTranslation?.(translationText);
            this._addToHistory(translationText);
        }

        // Emit provisional text with speaker + language
        if (provisionalText.trim()) {
            this.onProvisional?.(provisionalText, speaker, language);
        } else if (originalText.trim() || translationText.trim() || hasEnd) {
            this.onProvisional?.('');
        }
    }

    // ─── Session Timer ────────────────────────────────────────

    _startSessionTimer() {
        this._stopSessionTimer();
        this._sessionTimer = setTimeout(() => {
            this._seamlessReset();
        }, SESSION_DURATION_MS);
    }

    _stopSessionTimer() {
        if (this._sessionTimer) {
            clearTimeout(this._sessionTimer);
            this._sessionTimer = null;
        }
    }

    /**
     * Seamless session reset: open new WS, switch, close old
     * Audio capture continues uninterrupted
     */
    _seamlessReset() {
        if (!this._config || this._intentionalDisconnect || this._fatal) return;
        // A reconnect (or an earlier reset) is already in flight: do not stack another.
        if (this._pendingWs || this._reconnectTimer || !this.ws) { this._startSessionTimer(); return; }

        console.log('[Soniox] ♻️ Seamless session reset (every 3 min)');

        // Build carryover context from recent translations
        const carryover = this._getCarryoverContext();

        // Open new connection (make-before-break)
        this._doConnect(this._config, carryover);
    }

    // ─── Keepalive ────────────────────────────────────────────

    _startKeepalive() {
        this._stopKeepalive();
        this._keepaliveTimer = setInterval(() => {
            if (this.ws?.readyState === WebSocket.OPEN) {
                this.ws.send(JSON.stringify({ type: 'keepalive' }));
            }
        }, KEEPALIVE_INTERVAL_MS);
    }

    _stopKeepalive() {
        if (this._keepaliveTimer) {
            clearInterval(this._keepaliveTimer);
            this._keepaliveTimer = null;
        }
    }

    // ─── Context Builder ─────────────────────────────────────

    /**
     * Build context object using Soniox API format:
     * - general: array of {key, value} pairs (domain, topic, speakers...)
     * - text: longer unstructured context (carryover, background)
     * - terms: transcription terms (domain-specific words)
     * - translation_terms: array of {source, target} pairs
     */
    _buildContext(customContext, carryoverContext) {
        const context = {};
        let hasContent = false;

        // General key-value pairs
        const general = [];
        if (customContext?.general && Array.isArray(customContext.general)) {
            // New format: array of {key, value}
            general.push(...customContext.general);
        } else if (customContext?.domain) {
            // Legacy format: single domain string → convert to general
            general.push({ key: 'domain', value: customContext.domain });
        }
        if (general.length > 0) {
            context.general = general;
            hasContent = true;
        }

        // Transcription terms (domain-specific words for accuracy)
        if (customContext?.terms && customContext.terms.length > 0) {
            context.terms = customContext.terms;
            hasContent = true;
        }

        // Translation terms
        if (customContext?.translation_terms && customContext.translation_terms.length > 0) {
            context.translation_terms = customContext.translation_terms;
            hasContent = true;
        }

        // Text context: user-provided background + carryover
        const textParts = [];
        if (customContext?.text) {
            textParts.push(customContext.text);
        }
        if (carryoverContext) {
            textParts.push(`Recent conversation: ${carryoverContext}`);
        }
        if (textParts.length > 0) {
            context.text = textParts.join('\n\n');
            hasContent = true;
        }

        return hasContent ? context : null;
    }

    // ─── Context Carryover ────────────────────────────────────

    _addToHistory(text) {
        this._recentTranslations.push(text);
        // Trim to keep under CONTEXT_HISTORY_CHARS
        let total = this._recentTranslations.reduce((sum, t) => sum + t.length, 0);
        while (total > CONTEXT_HISTORY_CHARS && this._recentTranslations.length > 1) {
            const removed = this._recentTranslations.shift();
            total -= removed.length;
        }
    }

    _getCarryoverContext() {
        if (this._recentTranslations.length === 0) return null;
        return this._recentTranslations.join(' ').trim();
    }

    // ─── Error Handling ──────────────────────────────────────

    _handleApiError(data, ws) {
        const code = data.error_code || 0;
        const message = data.error_message || 'Unknown API error';

        console.error('Soniox API error:', code, message);
        diag('socket_error', code, 0, `soniox api error ${code} ${data.error_type || ''}: ${message}`);

        // A reset socket's error must not take down the healthy current one.
        if (ws && !ws._opened && this.ws && this.ws !== ws) {
            ws._isOld = true;
            try { ws.close(); } catch { /* ignore */ }
            this._scheduleResetRetry(`reset socket api error ${code}`);
            return;
        }

        // Permanent: configuration / credentials / money. Everything else is the
        // service ending the stream early (503 "Cannot continue request", 413 max
        // duration, 408 idle timeout, 429 limits, other 5xx): open a new request.
        if (code === 401 || code === 402 || code === 403 || code === 400) {
            let userMessage = message;
            if (code === 401 || code === 403) userMessage = 'API key 无效，请在设置里检查。';
            else if (code === 402) userMessage = '账户余额不足，请检查 Soniox 账户。';
            else userMessage = `配置错误：${message}`;
            this._fail(userMessage);
            return;
        }
        const rateLimited = code === 429;
        if (ws) { ws._isOld = true; try { ws.close(); } catch { /* ignore */ } }
        if (this.ws === ws) this.ws = null;
        this.isConnected = false;
        this._tryReconnect(`Soniox error ${code}`, rateLimited ? 10000 : 0);
    }

    // Terminal failure: surfaces as status 'error' (the app then ends the session).
    _fail(userMessage) {
        this._fatal = true;
        clearTimeout(this._reconnectTimer);
        this._reconnectTimer = null;
        this._audioBuffer = [];
        diag('reconnect_giveup', this._reconnectAttempts, 0, `soniox fatal: ${userMessage}`);
        this._setStatus('error');
        this.onError?.(userMessage);
    }

    _scheduleResetRetry(why) {
        console.warn('[Soniox] seamless reset failed, keeping current socket:', why);
        diag('reconnect', 0, RESET_RETRY_MS, `soniox seamless reset failed (${why}); retry in ${RESET_RETRY_MS / 1000}s`);
        clearTimeout(this._resetRetryTimer);
        this._resetRetryTimer = setTimeout(() => this._seamlessReset(), RESET_RETRY_MS);
    }

    _tryReconnect(reason, minDelay = 0) {
        if (this._intentionalDisconnect || this._fatal) return;
        if (this._reconnectTimer) return; // already scheduled (error frame + close both arrive)

        // The previous connection lived long enough => this is a fresh incident.
        if (this._openedAt && Date.now() - this._openedAt >= HEALTHY_AFTER_MS) this._reconnectAttempts = 0;
        this._openedAt = 0;

        if (this._reconnectAttempts >= MAX_RECONNECT) {
            this._fail(`${reason}。连续重连 ${MAX_RECONNECT} 次仍失败，已停止；网络恢复后请重新点开始。`);
            return;
        }

        this._reconnectAttempts++;
        let delay = Math.min(RECONNECT_MAX_DELAY_MS, RECONNECT_DELAY_MS * 2 ** (this._reconnectAttempts - 1));
        delay = Math.round(Math.max(delay, minDelay) * (0.85 + Math.random() * 0.3));
        // The first retry after a long healthy connection is immediate: that is the
        // documented "start a new request" case, and every second of delay loses speech.
        if (this._reconnectAttempts === 1 && !minDelay) delay = Math.min(delay, 500);

        console.log(`Reconnecting (${this._reconnectAttempts}/${MAX_RECONNECT}) in ${delay}ms...`);
        diag('reconnect', this._reconnectAttempts, delay, `soniox: ${reason}`);
        this._setStatus('reconnecting');
        if (this._reconnectAttempts === 1 || this._reconnectAttempts % 4 === 0) {
            this.onError?.(`连接中断（${reason}），正在重连（第 ${this._reconnectAttempts}/${MAX_RECONNECT} 次）…`);
        }

        this._reconnectTimer = setTimeout(() => {
            this._reconnectTimer = null;
            if (!this._intentionalDisconnect && !this._fatal && this._config) {
                const carryover = this._getCarryoverContext();
                this._doConnect(this._config, carryover);
            }
        }, delay);
    }

    _setStatus(status) {
        this.onStatusChange?.(status);
    }
}

// Singleton
export const sonioxClient = new SonioxClient();
