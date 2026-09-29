/**
 * Transcript UI — continuous paragraph flow display with speaker diarization
 * 
 * Design: All text flows as one continuous paragraph.
 * - Translated text: white (primary color)
 * - Original text (pending translation): cyan/accent color  
 * - Provisional text (being recognized): dimmed
 * - Speaker labels: shown when speaker changes (e.g. "Speaker 1:")
 * - Language badges: shown when detected language changes (e.g. "🇯🇵 JA")
 * - Confidence: low-confidence segments highlighted
 */

export class TranscriptUI {
    constructor(container) {
        this.container = container;
        this.contentEl = null;
        this.maxChars = 1200;
        this.fontSize = 16;
        // classroom default: sentence view — full EN sentence with its ZH
        // translation stacked below, reading flows vertically (2026-08-10,
        // Key: 碎句左右对照看着费劲，要整句上下对照)
        this.viewMode = 'sentence';
        this.highlights = [];

        // Segments: each has { original, translation, status, speaker, language, confidence }
        this.segments = [];
        // sessionLog: parallel array — never trimmed, holds complete session history
        this.sessionLog = [];
        this.provisionalText = '';
        this.provisionalSpeaker = null;
        this.provisionalLanguage = null;
        // Source-side provisional (OpenAI Realtime: source ASR is separate from target).
        // Soniox leaves this empty; its provisionalText carries the source-language ASR.
        this.sourceProvisionalText = '';
        // Provider hint — Soniox puts source-language in provisionalText; OpenAI
        // splits source/target streams; Qwen Live Flash emits target-only.
        // Backing field for the `provider` getter/setter below.
        this._provider = 'soniox';
        this.currentSpeaker = null; // Track current speaker to detect changes
        this.currentLanguage = null; // Track current language to detect changes
        this.lastConfidence = null; // Last confidence score from Soniox
        // Keep finalized rows stable while live/provisional text changes. Replacing
        // the whole transcript DOM on every token caused hover flicker, lost text
        // selections and forced readers back to the bottom.
        this._dualSignature = '';
        this._sentSignature = '';
        this._contentVersion = 0;
        this._followTail = true;
        this._scrollTrackingBound = false;
    }

    get provider() {
        return this._provider;
    }

    set provider(value) {
        this._provider = value;
        // Qwen Live Flash has no source channel — strip the dual/sentence CSS
        // class so the overlay reverts to single-column layout even if the
        // user picked a comparison view.
        const overlay = document.getElementById('overlay-view');
        if (overlay) {
            overlay.classList.toggle('dual-view', this.viewMode === 'dual' && value !== 'qwen');
            overlay.classList.toggle('sentence-view', this.viewMode === 'sentence' && value !== 'qwen');
        }
    }

    /**
     * Update display settings
     */
    configure({ maxLines, showOriginal, fontSize, fontColor, viewMode }) {
        // Classroom dual view is a durable notebook, not a five-line subtitle
        // overlay. Keep the full class available for scrolling and highlighting.
        if (maxLines !== undefined) {
            const durable = this.viewMode === 'dual' || this.viewMode === 'sentence';
            this.maxChars = durable ? Math.max(maxLines * 160, 500000) : maxLines * 160;
        }
        if (fontSize !== undefined) {
            this.fontSize = fontSize;
            this.container.style.setProperty('--transcript-font-size', `${fontSize}px`);
        }
        if (fontColor !== undefined) {
            this.fontColor = fontColor;
            this.container.style.setProperty('--transcript-font-color', fontColor);
        }
        if (viewMode !== undefined) {
            this.viewMode = viewMode;
            if (viewMode === 'dual' || viewMode === 'sentence') this.maxChars = Math.max(this.maxChars, 500000);
            const overlay = document.getElementById('overlay-view');
            if (overlay) {
                overlay.classList.toggle('dual-view', viewMode === 'dual' && this._provider !== 'qwen');
                overlay.classList.toggle('sentence-view', viewMode === 'sentence' && this._provider !== 'qwen');
            }
            // Force scaffold rebuild — each view owns a different DOM skeleton.
            if (this.contentEl) { this.contentEl.innerHTML = ''; }
            this._dualSignature = '';
            this._sentSignature = '';
            this._render();
        }
    }

    /**
     * Add finalized original text (pending translation)
     */
    addOriginal(text, speaker, language) {
        this._removeListening();
        const seg = {
            original: text,
            translation: null,
            status: 'original',
            speaker: speaker || null,
            language: language || null,
            confidence: this.lastConfidence,
            createdAt: Date.now(),
        };
        this.segments.push(seg);
        this._contentVersion++;
        // Also push a separate copy to sessionLog (never trimmed)
        this.sessionLog.push({
            original: text,
            translation: null,
            status: 'original',
            speaker: speaker || null,
            language: language || null,
            confidence: this.lastConfidence,
            createdAt: seg.createdAt,
        });
        if (speaker) this.currentSpeaker = speaker;
        if (language) this.currentLanguage = language;
        this._cleanupStaleOriginals();
        this._render();
    }

    /**
     * Apply translation to the oldest untranslated segment
     */
    addTranslation(text) {
        const seg = this.segments.find(s => s.status === 'original');
        if (seg) {
            seg.translation = text;
            seg.status = 'translated';
            // Mirror update in sessionLog: find matching entry by createdAt
            const logSeg = this.sessionLog.find(
                s => s.status === 'original' && s.createdAt === seg.createdAt
            );
            if (logSeg) {
                logSeg.translation = text;
                logSeg.status = 'translated';
            }
        } else {
            const newSeg = {
                original: '',
                translation: text,
                status: 'translated',
                speaker: null,
                createdAt: Date.now(),
            };
            this.segments.push(newSeg);
            this.sessionLog.push({ ...newSeg });
        }
        this._contentVersion++;
        this._render();
    }

    /**
     * Update provisional (in-progress) text
     */
    setProvisional(text, speaker, language) {
        this._removeListening();
        this.provisionalText = text;
        this.provisionalSpeaker = speaker || null;
        this.provisionalLanguage = language || null;
        this._render();
    }

    /**
     * Clear provisional text
     */
    clearProvisional() {
        this.provisionalText = '';
        this.provisionalSpeaker = null;
        this.provisionalLanguage = null;
        this._render();
    }

    /**
     * Set source-side provisional (OpenAI Realtime only). Renders on the source
     * panel in dual view; ignored in single view (which shows target only).
     */
    setSourceProvisional(text) {
        this._removeListening();
        this.sourceProvisionalText = text || '';
        this._render();
    }

    clearSourceProvisional() {
        this.sourceProvisionalText = '';
        this._render();
    }

    /**
     * Check if there is any content to display
     */
    hasContent() {
        return this.segments.length > 0 || this.provisionalText ||
            !!this.container.querySelector('.listening-indicator');
    }

    /**
     * Show placeholder state
     */
    showPlaceholder() {
        this.container.innerHTML = `
      <div class="transcript-placeholder">
        <svg width="32" height="32" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" opacity="0.4">
          <path d="M12 1a3 3 0 0 0-3 3v8a3 3 0 0 0 6 0V4a3 3 0 0 0-3-3z"/>
          <path d="M19 10v2a7 7 0 0 1-14 0v-2"/>
          <line x1="12" y1="19" x2="12" y2="23"/>
          <line x1="8" y1="23" x2="16" y2="23"/>
        </svg>
        <h2>准备好，开始这一节课</h2><p>选好课程，点击「开始翻译」。<br>只需要原文，可以切换到「只转录」。</p>
        <p class="shortcut-hint">⌘ Enter</p>
      </div>
    `;
        this.segments = [];
        this.sessionLog = [];
        this.provisionalText = '';
        this.provisionalSpeaker = null;
        this.provisionalLanguage = null;
        this.currentSpeaker = null;
        this.currentLanguage = null;
        this.lastConfidence = null;
        this.contentEl = null;
        this._dualSignature = '';
        this._sentSignature = '';
        this._contentVersion = 0;
        this._followTail = true;
    }

    /**
     * Show listening state
     */
    showListening() {
        // Remove existing indicators first (prevent duplicates)
        this.container.querySelectorAll('.listening-indicator').forEach(el => el.remove());

        const placeholder = this.container.querySelector('.transcript-placeholder');
        if (placeholder) placeholder.remove();

        this._ensureContent();

        const indicator = document.createElement('div');
        indicator.className = 'listening-indicator';
        indicator.innerHTML = `
            <div class="listening-waves">
                <span></span><span></span><span></span><span></span><span></span>
            </div>
            <p>正在聆听，等待语音…</p>
        `;
        this.contentEl.appendChild(indicator);
    }

    /**
     * Show status message in transcript area (e.g. loading model)
     */
    showStatusMessage(message) {
        this._ensureContent();
        let statusEl = this.contentEl.querySelector('.pipeline-status');
        if (!statusEl) {
            statusEl = document.createElement('div');
            statusEl.className = 'pipeline-status';
            statusEl.style.cssText = 'text-align:center; padding:8px; color:rgba(255,255,255,0.5); font-size:13px;';
            this.contentEl.appendChild(statusEl);
        }
        statusEl.textContent = message;
    }

    /**
     * Remove status message
     */
    removeStatusMessage() {
        if (this.contentEl) {
            const statusEl = this.contentEl.querySelector('.pipeline-status');
            if (statusEl) statusEl.remove();
        }
    }

    /**
     * Get transcript as plain text for copying
     */
    getPlainText() {
        let lines = [];
        for (const seg of this.segments) {
            if (seg.original) lines.push(seg.original);
            if (seg.translation) lines.push(seg.translation);
            if (seg.original || seg.translation) lines.push('');
        }
        if (this.provisionalText) lines.push(this.provisionalText);
        return lines.join('\n').trim();
    }

    /**
     * Get formatted content for saving to file (markdown with metadata)
     */
    getFormattedContent(metadata = {}) {
        if (this.segments.length === 0) return null;

        const lines = [];

        // Metadata header
        lines.push('---');
        lines.push(`date: ${new Date().toISOString()}`);
        if (metadata.model) lines.push(`model: ${metadata.model}`);
        if (metadata.sourceLang) lines.push(`source_language: ${metadata.sourceLang}`);
        if (metadata.targetLang) lines.push(`target_language: ${metadata.targetLang}`);
        if (metadata.duration) lines.push(`recording_duration: ${metadata.duration}`);
        if (metadata.audioSource) lines.push(`audio_source: ${metadata.audioSource}`);
        lines.push(`segments: ${this.segments.length}`);
        lines.push('---');
        lines.push('');

        // Transcript entries
        for (const seg of this.segments) {
            if (seg.speaker) lines.push(`**Speaker ${seg.speaker}:**`);
            if (seg.original) lines.push(`> ${seg.original}`);
            if (seg.translation) lines.push(seg.translation);
            lines.push('');
        }

        return lines.join('\n').trim();
    }

    /**
     * Check if there are segments to save
     */
    hasSegments() {
        return this.segments.length > 0;
    }

    /**
     * Check if sessionLog has content (full session, not display buffer)
     */
    hasSessionContent() {
        return this.sessionLog.length > 0;
    }

    /**
     * Get full session text from sessionLog (never trimmed).
     * Returns formatted markdown with all segments.
     */
    getFullSessionText(metadata = {}) {
        if (this.sessionLog.length === 0) return null;

        const lines = [];

        // YAML frontmatter
        lines.push('---');
        const now = new Date();
        lines.push(`date: ${now.toISOString().slice(0, 10)}`);
        lines.push(`time: ${now.toTimeString().slice(0, 8)}`);
        if (metadata.duration) lines.push(`duration: ${metadata.duration}`);
        if (metadata.sourceLang) lines.push(`source_lang: ${metadata.sourceLang}`);
        if (metadata.targetLang) lines.push(`target_lang: ${metadata.targetLang}`);
        if (metadata.mode) lines.push(`mode: ${metadata.mode}`);
        if (metadata.audioSource) lines.push(`audio_source: ${metadata.audioSource}`);
        if (metadata.model) lines.push(`model: ${metadata.model}`);
        lines.push(`segments: ${this.sessionLog.length}`);
        lines.push('---');
        lines.push('');

        // Transcript entries
        for (const seg of this.sessionLog) {
            if (seg.speaker) lines.push(`**Speaker ${seg.speaker}:**`);
            if (seg.original) lines.push(`> ${seg.original}`);
            if (seg.translation) lines.push(seg.translation);
            lines.push('');
        }

        return lines.join('\n').trim();
    }

    /**
     * Clear session log (call after saving)
     */
    clearSession() {
        this.sessionLog = [];
    }

    /**
     * Clear display buffer only (segments array).
     * sessionLog is NOT cleared — use clearSession() explicitly.
     */
    clear() {
        this.container.innerHTML = '';
        this.segments = [];
        this.provisionalText = '';
        this.provisionalSpeaker = null;
        this.provisionalLanguage = null;
        this.currentSpeaker = null;
        this.currentLanguage = null;
        this.lastConfidence = null;
        this.contentEl = null;
        this._dualSignature = '';
        this._sentSignature = '';
        this._contentVersion++;
    }

    /**
     * Update confidence score
     */
    setConfidence(confidence) {
        this.lastConfidence = confidence;
    }

    addHighlight(highlight) {
        if (!highlight?.text) return;
        this.highlights.push(highlight);
        this._contentVersion++;
        this._render();
    }

    clearHighlights() {
        this.highlights = [];
        this._contentVersion++;
        this._render();
    }

    // ─── Internal ──────────────────────────────────────────

    _ensureContent() {
        if (!this.contentEl) {
            this.container.innerHTML = '';
            this.contentEl = document.createElement('div');
            this.contentEl.className = 'transcript-flow';
            this.container.appendChild(this.contentEl);
        }
    }

    _removeListening() {
        const indicator = this.container.querySelector('.listening-indicator');
        if (indicator) indicator.remove();
    }

    _render() {
        this._ensureContent();
        this._trimSegments();

        // Qwen Live Flash is translation-only (no source transcript channel),
        // so force single-panel even when the user picked a comparison view —
        // otherwise the source side sits empty / shows dim provisional noise.
        if (this.provider === 'qwen') {
            this._renderSingle();
        } else if (this.viewMode === 'sentence') {
            this._renderSentence();
        } else if (this.viewMode === 'dual') {
            this._renderDual();
        } else {
            this._renderSingle();
        }
    }

    // ─── Sentence view ─────────────────────────────────────
    // Whole-sentence EN↔ZH pairs stacked vertically. ASR finalizes small
    // chunks; units merge consecutive segments until terminal punctuation so
    // the reader always sees complete sentences. Finalized blocks are only
    // re-rendered when a segment/highlight actually changes — per-token
    // recognition traffic touches nothing but the live block at the bottom.

    _buildSentenceUnits() {
        const SENT_END = /[.?!。？！…]["'”’)\]]*\s*$/;
        const units = [];
        let cur = null;
        for (const seg of this.segments) {
            if (!seg.original && !seg.translation) continue;
            if (cur && seg.speaker && cur.speaker && seg.speaker !== cur.speaker) {
                units.push(cur);
                cur = null;
            }
            if (!cur) cur = { en: '', zh: '', speaker: seg.speaker || null };
            if (seg.speaker && !cur.speaker) cur.speaker = seg.speaker;
            if (seg.original) cur.en = cur.en ? `${cur.en} ${seg.original}` : seg.original;
            if (seg.translation) cur.zh += seg.translation;
            if (seg.original && SENT_END.test(seg.original)) {
                units.push(cur);
                cur = null;
            }
        }
        return { units, open: cur };
    }

    _sentenceBlockHtml(u, showSpeaker) {
        const speaker = showSpeaker && u.speaker
            ? `<div class="speaker-label">Speaker ${this._esc(String(u.speaker))}</div>` : '';
        const zh = u.zh
            ? this._decorate(u.zh, 'chinese')
            : '<span class="pending">等待翻译…</span>';
        return `
          <div class="sentence-block">
            ${speaker}
            <div class="sent-en">${this._wrapWords(u.en)}</div>
            <div class="sent-zh">${zh}</div>
          </div>`;
    }

    _renderSentence() {
        this._bindScrollTracking(this.container);
        const { units, open } = this._buildSentenceUnits();

        if (!this.contentEl.querySelector('.sentence-final')) {
            this.contentEl.innerHTML = `
              <div class="sentence-flow">
                <div class="sentence-final"></div>
                <div class="sentence-live"></div>
              </div>`;
            this._sentSignature = '';
        }
        const finalEl = this.contentEl.querySelector('.sentence-final');
        const liveEl = this.contentEl.querySelector('.sentence-live');

        const signature = String(this._contentVersion);
        if (signature !== this._sentSignature) {
            let lastSpeaker = null;
            finalEl.innerHTML = units.map(u => {
                const show = u.speaker && u.speaker !== lastSpeaker;
                if (u.speaker) lastSpeaker = u.speaker;
                return this._sentenceBlockHtml(u, show);
            }).join('');
            this._sentSignature = signature;
        }

        // Live block: the still-open sentence plus in-flight recognition.
        // Soniox streams source ASR in provisionalText; OpenAI splits source
        // (sourceProvisionalText) and target (provisionalText) streams.
        const provEn = this.sourceProvisionalText || this.provisionalText;
        const provZh = this.sourceProvisionalText ? this.provisionalText : '';
        let liveHtml = '';
        if (open || provEn || provZh) {
            const en = [open ? open.en : '', provEn].filter(Boolean).join(' ');
            const zh = `${open ? open.zh : ''}${provZh}`;
            liveHtml = `
              <div class="sentence-block live">
                <div class="sent-en">${this._wrapWords(en)}<span class="live-cursor"></span></div>
                <div class="sent-zh">${zh ? this._esc(zh) : '<span class="pending">正在翻译…</span>'}</div>
              </div>`;
        }
        liveEl.innerHTML = liveHtml;

        if (this._followTail) this.container.scrollTop = this.container.scrollHeight;
    }

    /**
     * Wrap English word tokens in clickable spans for tap-to-lookup.
     * Punctuation stays outside the lookup key; non-latin tokens pass through.
     */
    _wrapWords(text) {
        const raw = String(text || '');
        if (!raw) return '';
        return raw.split(/(\s+)/).map(tok => {
            if (!tok.trim()) return tok;
            const core = tok.replace(/^[^A-Za-z0-9']+|[^A-Za-z0-9']+$/g, '');
            if (!core || !/[A-Za-z]/.test(core)) return this._esc(tok);
            return `<span class="w" data-word="${this._esc(core.toLowerCase())}">${this._esc(tok)}</span>`;
        }).join('');
    }

    _renderSingle() {
        const shouldFollow = this._followTail;
        let html = '';
        let lastRenderedSpeaker = null;
        let lastRenderedLang = null;

        for (const seg of this.segments) {
            // Speaker label
            if (seg.speaker && seg.speaker !== lastRenderedSpeaker) {
                html += `<span class="speaker-label">Speaker ${seg.speaker}:</span> `;
                lastRenderedSpeaker = seg.speaker;
            }

            // Language badge
            if (seg.language && seg.language !== lastRenderedLang) {
                html += `<span class="lang-badge">${this._langEmoji(seg.language)}</span> `;
                lastRenderedLang = seg.language;
            }

            if (seg.status === 'translated' && seg.translation) {
                const confidenceClass = (seg.confidence !== null && seg.confidence < 0.7) ? ' low-confidence' : '';
                html += `<div class="seg-block">`;
                html += `<div class="seg-translated${confidenceClass}">${this._esc(seg.translation)}</div>`;
                html += `</div>`;
            }
            // Skip 'original' segments in single mode — wait for translation
        }

        if (this.provisionalText) {
            if (this.provisionalSpeaker && this.provisionalSpeaker !== lastRenderedSpeaker) {
                html += `<span class="speaker-label">Speaker ${this.provisionalSpeaker}:</span> `;
            }
            if (this.provisionalLanguage && this.provisionalLanguage !== lastRenderedLang) {
                html += `<span class="lang-badge">${this._langEmoji(this.provisionalLanguage)}</span> `;
            }
            // OpenAI splits source/target streams: when sourceProvisionalText is
            // present, provisionalText is already the translated stream → render
            // as bright translated text. Qwen Live Flash is translation-only —
            // provisionalText is the target language too. Soniox uses
            // provisionalText for source ASR → keep dim italic.
            const isTargetStream = this.sourceProvisionalText || this.provider === 'qwen';
            const cls = isTargetStream ? 'seg-translated' : 'seg-provisional';
            html += `<div class="seg-block"><div class="${cls}">${this._esc(this.provisionalText)}</div></div>`;
        }

        this.contentEl.innerHTML = html;
        // #transcript-content is the scroller since the activity-shell redesign
        // (its parent #transcript-container is overflow:hidden). Scroll whichever
        // actually overflows so this stays correct if the layout shifts again.
        const parent = this.container.parentElement;
        const scroller = (this.container.scrollHeight > this.container.clientHeight || !parent)
            ? this.container : parent;
        this._bindScrollTracking(scroller);
        if (shouldFollow) scroller.scrollTop = scroller.scrollHeight;
    }

    _renderDual() {
        this._bindScrollTracking(this.container);
        let rows = '';
        let lastSpeaker = null;

        this.segments.forEach((seg, index) => {
            const speaker = seg.speaker && seg.speaker !== lastSpeaker
                ? `<div class="speaker-label">Speaker ${this._esc(String(seg.speaker))}</div>` : '';
            if (seg.speaker) lastSpeaker = seg.speaker;
            const confidenceClass = (seg.confidence !== null && seg.confidence < 0.7) ? ' low-confidence' : '';
            const chinese = seg.translation
                ? this._decorate(seg.translation, 'chinese')
                : '<span class="pending">等待翻译…</span>';
            const english = seg.original
                ? this._decorate(seg.original, 'english')
                : '<span class="pending">原文暂缺</span>';
            rows += `
              <div class="transcript-row" data-segment-index="${index}">
                <div class="transcript-cell cell-chinese" data-side="chinese">
                  ${speaker}<div class="seg-text${confidenceClass}">${chinese}</div>
                </div>
                <div class="transcript-cell cell-english" data-side="english">
                  ${speaker ? '<div class="speaker-label">&nbsp;</div>' : ''}<div class="seg-text">${english}</div>
                </div>
              </div>`;
        });

        let provisionalRow = '';
        if (this.sourceProvisionalText || this.provisionalText) {
            const usingOpenAi = this.provider === 'openai';
            const english = usingOpenAi ? this.sourceProvisionalText : this.provisionalText;
            const chinese = usingOpenAi ? this.provisionalText : '';
            provisionalRow = `
              <div class="transcript-row provisional-row">
                <div class="transcript-cell cell-chinese" data-side="chinese"><div class="seg-text pending">${chinese ? this._esc(chinese) : '正在翻译…'}</div></div>
                <div class="transcript-cell cell-english" data-side="english"><div class="seg-text pending">${english ? this._esc(english) : '正在听…'}</div></div>
              </div>`;
        }

        if (!this.contentEl.querySelector('.transcript-rows-final')) {
            this.contentEl.innerHTML = `
              <div class="transcript-columns-header">
                <div class="transcript-column-title">中文翻译</div>
                <div class="transcript-column-title">ENGLISH ORIGINAL</div>
              </div>
              <div class="transcript-rows">
                <div class="transcript-rows-final"></div>
                <div class="transcript-provisional-slot"></div>
              </div>`;
            this._dualSignature = '';
        }

        // Finalized rows only change when a real segment/highlight changes. Live
        // recognition only touches the provisional slot, so hovering/selection is
        // no longer destroyed several times per second.
        const signature = String(this._contentVersion);
        if (signature !== this._dualSignature) {
            this.contentEl.querySelector('.transcript-rows-final').innerHTML = rows;
            this._dualSignature = signature;
        }
        this.contentEl.querySelector('.transcript-provisional-slot').innerHTML = provisionalRow;
        if (this._followTail) this.container.scrollTop = this.container.scrollHeight;
    }

    _decorate(text, side) {
        const raw = String(text || '');
        const marks = this.highlights
            .filter(item => item.side === side && item.text && raw.includes(item.text))
            .map(item => item.text)
            .sort((a, b) => b.length - a.length);
        if (!marks.length) return this._esc(raw);
        const ranges = [];
        for (const mark of marks) {
            let start = 0;
            while ((start = raw.indexOf(mark, start)) !== -1) {
                ranges.push([start, start + mark.length]);
                start += mark.length;
            }
        }
        ranges.sort((a, b) => a[0] - b[0] || b[1] - a[1]);
        const merged = [];
        for (const range of ranges) {
            const last = merged[merged.length - 1];
            if (!last || range[0] > last[1]) merged.push([...range]);
            else last[1] = Math.max(last[1], range[1]);
        }
        let html = '', cursor = 0;
        for (const [start, end] of merged) {
            html += this._esc(raw.slice(cursor, start));
            html += `<mark>${this._esc(raw.slice(start, end))}</mark>`;
            cursor = end;
        }
        return html + this._esc(raw.slice(cursor));
    }

    _getScrollState(el) {
        return {
            nearBottom: (el.scrollHeight - el.scrollTop - el.clientHeight) < 100,
            scrollTop: el.scrollTop
        };
    }

    _bindScrollTracking(el) {
        if (!el || this._scrollTrackingBound) return;
        this._scrollTrackingBound = true;
        el.addEventListener('scroll', () => {
            const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
            this._followTail = distance < 120;
            this.container.classList.toggle('reading-history', !this._followTail);
        }, { passive: true });
    }

    _smartScroll(el) {
        const isNearBottom = (el.scrollHeight - el.scrollTop - el.clientHeight) < 100;
        if (isNearBottom) {
            el.scrollTop = el.scrollHeight;
        }
    }

    _trimSegments() {
        let totalLen = 0;
        for (const seg of this.segments) {
            totalLen += (seg.translation || seg.original || '').length;
        }
        while (totalLen > this.maxChars && this.segments.length > 2) {
            const removed = this.segments.shift();
            totalLen -= (removed.translation || removed.original || '').length;
        }
    }

    /**
     * Remove stale original segments that never received translation.
     * - Originals older than 10s are removed
     * - Max 3 pending originals allowed (oldest dropped)
     */
    _cleanupStaleOriginals() {
        const now = Date.now();
        const STALE_MS = 10000; // 10 seconds
        const MAX_PENDING = 3;

        // Remove originals older than STALE_MS
        this.segments = this.segments.filter(seg => {
            if (seg.status === 'original' && (now - seg.createdAt) > STALE_MS) {
                return false; // drop stale
            }
            return true;
        });

        // If still too many pending originals, drop oldest
        let pending = this.segments.filter(s => s.status === 'original');
        while (pending.length > MAX_PENDING) {
            const oldest = pending.shift();
            const idx = this.segments.indexOf(oldest);
            if (idx !== -1) this.segments.splice(idx, 1);
        }
    }

    _esc(text) {
        const div = document.createElement('div');
        div.textContent = text;
        return div.innerHTML;
    }

    /**
     * Get language flag emoji + code
     */
    _langEmoji(langCode) {
        const flags = {
            'en': '🇬🇧', 'ja': '🇯🇵', 'ko': '🇰🇷', 'zh': '🇨🇳',
            'vi': '🇻🇳', 'fr': '🇫🇷', 'de': '🇩🇪', 'es': '🇪🇸',
            'th': '🇹🇭', 'id': '🇮🇩', 'pt': '🇵🇹', 'ru': '🇷🇺',
            'ar': '🇸🇦', 'hi': '🇮🇳', 'it': '🇮🇹', 'nl': '🇳🇱',
            'pl': '🇵🇱', 'tr': '🇹🇷', 'sv': '🇸🇪', 'da': '🇩🇰',
            'no': '🇳🇴', 'fi': '🇫🇮', 'el': '🇬🇷', 'cs': '🇨🇿',
            'ro': '🇷🇴', 'hu': '🇭🇺', 'uk': '🇺🇦', 'he': '🇮🇱',
            'ms': '🇲🇾', 'tl': '🇵🇭', 'bn': '🇧🇩', 'ta': '🇱🇰',
        };
        const flag = flags[langCode] || String(langCode || '').toUpperCase();
        return `${flag} ${langCode.toUpperCase()}`;
    }
}
