/**
 * Word lookup — tap an English word in the sentence view to see its Chinese
 * meaning in a small popover under the word.
 *
 * Meanings come from the existing classroom-assistant chain (DeepSeek → Kimi
 * → codex → ollama, rust 侧已有降级) and are cached in localStorage, so each
 * word costs at most one round-trip ever. The popover is a fixed-position
 * element outside the transcript DOM — showing/hiding it never re-renders the
 * transcript, so lookups cannot cause subtitle flicker.
 */

const { invoke } = window.__TAURI__.core;

const CACHE_KEY = 'word-lookup-cache-v1';
const CACHE_CAP = 3000;

let cache = null;
let popover = null;
let currentWord = null;
let reqSeq = 0;

function loadCache() {
    if (cache) return cache;
    try {
        cache = JSON.parse(localStorage.getItem(CACHE_KEY)) || {};
    } catch {
        cache = {};
    }
    return cache;
}

function saveCache() {
    try {
        const keys = Object.keys(cache);
        if (keys.length > CACHE_CAP) {
            for (const k of keys.slice(0, keys.length - CACHE_CAP)) delete cache[k];
        }
        localStorage.setItem(CACHE_KEY, JSON.stringify(cache));
    } catch { /* quota — lookup still works, just uncached */ }
}

function esc(value) {
    const node = document.createElement('div');
    node.textContent = value || '';
    return node.innerHTML;
}

function ensurePopover() {
    if (popover) return popover;
    popover = document.createElement('div');
    popover.className = 'word-popover';
    popover.setAttribute('role', 'tooltip');
    document.body.appendChild(popover);
    return popover;
}

function hide() {
    popover?.classList.remove('show');
    currentWord = null;
    reqSeq++;
}

function position(el) {
    const r = el.getBoundingClientRect();
    const p = ensurePopover();
    // Render off-screen first so offsetWidth is measurable
    p.style.left = '-9999px';
    p.style.top = '0px';
    requestAnimationFrame(() => {
        const w = p.offsetWidth || 200;
        const left = Math.max(8, Math.min(window.innerWidth - w - 8, r.left + r.width / 2 - w / 2));
        const top = r.bottom + 6 + (p.offsetHeight || 0) > window.innerHeight
            ? r.top - (p.offsetHeight || 34) - 6
            : r.bottom + 6;
        p.style.left = `${left}px`;
        p.style.top = `${top}px`;
    });
}

function render(word, meaning) {
    const p = ensurePopover();
    p.innerHTML = `<span class="wp-word">${esc(word)}</span><span class="wp-meaning">${esc(meaning)}</span>`;
}

async function show(el) {
    const word = el.dataset.word;
    if (!word) return;
    // Tapping the same word again closes the popover
    if (currentWord === word && popover?.classList.contains('show')) {
        hide();
        return;
    }
    currentWord = word;
    const p = ensurePopover();
    const cached = loadCache()[word];
    render(word, cached || '查询中…');
    p.classList.add('show');
    position(el);
    if (cached) return;

    const seq = ++reqSeq;
    const sentence = el.closest('.sentence-block')?.querySelector('.sent-en')
        ?.textContent?.trim().slice(0, 300) || '';
    try {
        const reply = await invoke('ask_classroom_assistant', {
            context: sentence ? `课堂句子：${sentence}` : '',
            question: `单词 "${word}" 在这句话里是什么意思？只输出「词性. 中文释义」（例如「n. 折旧」），不超过 14 个字，不要任何其他内容。`,
        });
        const meaning = String(reply?.answer || '').trim().split('\n')[0].slice(0, 40);
        if (!meaning) throw new Error('empty');
        cache[word] = meaning;
        saveCache();
        if (seq === reqSeq && currentWord === word) {
            render(word, meaning);
            position(el);
        }
    } catch {
        // Not cached — tapping the word again retries.
        if (seq === reqSeq && currentWord === word) render(word, '没查到，再点一次重试');
    }
}

export function initWordLookup(root) {
    if (!root) return;
    root.addEventListener('click', (e) => {
        const w = e.target.closest('.w');
        if (!w) return;
        // Don't hijack an in-progress text selection (划词收藏)
        if (window.getSelection()?.toString().trim()) return;
        e.stopPropagation();
        show(w);
    });
    document.addEventListener('click', (e) => {
        if (!e.target.closest('.word-popover') && !e.target.closest('.w')) hide();
    });
    document.addEventListener('keydown', (e) => {
        if (e.key === 'Escape') hide();
    });
    // Any scroll in the transcript detaches the anchor — just close.
    root.addEventListener('scroll', hide, { passive: true, capture: true });
}
