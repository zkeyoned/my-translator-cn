// Detects a capture that keeps delivering batches but only digital silence
// (all samples exactly 0 / +-1): headset mic asleep, input device switched under
// us, lid closed. The native side keeps "recording" happily, so without this the
// UI says Listening while nothing is heard.
const BYTES_PER_MS = 32; // 16 kHz * 16-bit mono

export function isDigitalSilence(bytes) {
    const n = bytes.length - (bytes.length % 2);
    for (let i = 0; i < n; i += 2) {
        let s = bytes[i] | (bytes[i + 1] << 8);
        if (s & 0x8000) s -= 0x10000;
        if (s > 1 || s < -1) return false;
    }
    return true;
}

export class AudioHealth {
    /**
     * @param {object} o
     * @param {number} o.silentMs      continuous silence before onSilent fires (default 20 s)
     * @param {(ms:number, attempt:number)=>void} o.onSilent
     * @param {()=>void} [o.onRecovered]
     */
    constructor({ silentMs = 20000, onSilent, onRecovered } = {}) {
        this.silentMs = silentMs;
        this.onSilent = onSilent;
        this.onRecovered = onRecovered;
        this.silentFor = 0;
        this.attempt = 0;
        this.nextAt = silentMs;
        this.warned = false;
    }

    feed(bytes) {
        const ms = bytes.length / BYTES_PER_MS;
        if (!isDigitalSilence(bytes)) {
            if (this.warned) this.onRecovered?.();
            this.silentFor = 0; this.attempt = 0; this.nextAt = this.silentMs; this.warned = false;
            return;
        }
        this.silentFor += ms;
        if (this.silentFor >= this.nextAt) {
            this.attempt += 1;
            this.warned = true;
            // 20 s, then +60 s, +120 s, +120 s ... so a genuinely quiet mic is not hammered.
            this.nextAt = this.silentFor + (this.attempt === 1 ? 60000 : 120000);
            this.onSilent?.(this.silentFor, this.attempt);
        }
    }
}
