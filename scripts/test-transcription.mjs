import test from 'node:test';
import assert from 'node:assert/strict';
import { transcriptionConfig, TranscriptionClient } from '../src/js/transcription-client.js';
let saved = [], saveFails = false;
globalThis.window = { __TAURI__: { core: { invoke: async (command, args) => {
    assert.equal(command, 'save_session');
    if (saveFails) throw new Error('simulated disk failure');
    saved.push(structuredClone(args));
} } } };
const { TranscriptionStore } = await import('../src/js/transcription-store.js');
const makeStore = () => {
    const store = new TranscriptionStore();
    store.create({ school: 'BNBU', course: '数据结构与算法' }, 'Test');
    return store;
};
const final = text => ({ text, is_final: true });

test('ASR config never requests translation, auto language is unrestricted', () => {
    assert.equal('translation' in transcriptionConfig('test'), false);
    assert.equal('language_hints' in transcriptionConfig('test'), false);
    assert.deepEqual(transcriptionConfig('test', 'zh').language_hints, ['zh']);
});
test('English and Chinese stay original; drafts replace without duplicating final words', async () => {
    const store = makeStore();
    store.accept([final('Hello'), { text: ' wor', is_final: false }]);
    store.accept([{ text: ' world', is_final: false }]);
    assert.equal(store.plainText(), 'Hello');
    assert.equal(store.provisional, ' world');
    store.accept([final(' world.'), final('<end>'), { ...final('你好。'), translation_status: 'none' },
        { ...final('TRANSLATED'), translation_status: 'translation' }]);
    assert.equal(store.plainText(), 'Hello world.\n\n你好。');
    assert.equal(store.provisional, '');
    assert.ok(store.segments().every(s => s.tgt === ''));
    await store.endSession();
    assert.ok(store.markdown().includes('原文转录（不翻译）'));
    assert.ok(!store.markdown().includes('→'));
});
test('pause / resume and speaker boundaries retain paragraphs in a single session', async () => {
    const store = makeStore(), id = store.id;
    store.accept([{ ...final('First speaker.'), speaker: '1' }, { ...final('Second speaker.'), speaker: '2' }]);
    store.endChunk();
    await store.persist();
    store.beginChunk();
    store.accept([final('After pause.')]);
    await store.endSession();
    assert.equal(store.id, id);
    assert.equal(store.chunks.length, 2);
    assert.equal(store.segments().length, 3);
    assert.ok(store.plainText().endsWith('After pause.'));
    assert.notEqual(makeStore().id, makeStore().id);
});
test('disconnect retains draft and failed saves can be retried without losing text', async () => {
    const store = makeStore();
    store.accept([final('Confirmed.'), { text: 'unfinished', is_final: false }]);
    store.preserveDraft();
    store.endChunk();
    saveFails = true;
    assert.equal(await store.persist(), 'failed');
    assert.match(store.plainText(), /待核对.*unfinished/);
    saveFails = false;
    assert.equal(await store.persist(), 'saved');
    assert.equal(saved.at(-1).jsonData.chunks[0].segments.length, 2);
    await store.endSession();
});

class FakeWebSocket {
    static OPEN = 1;
    constructor() { this.readyState = 1; this.sent = []; FakeWebSocket.last = this; queueMicrotask(() => this.onopen()); }
    send(data) { this.sent.push(data); }
    close() { this.readyState = 3; this.onclose?.(); }
    receive(data) { this.onmessage({ data: JSON.stringify(data) }); }
}
test('stop waits for final words and server finished; filters translation tokens defensively', async () => {
    const original = globalThis.WebSocket;
    globalThis.WebSocket = FakeWebSocket;
    try {
        const tokens = [];
        const client = new TranscriptionClient({ onTokens: items => tokens.push(...items) });
        await client.connect('test');
        const socket = FakeWebSocket.last;
        assert.equal('translation' in JSON.parse(socket.sent[0]), false);
        const completion = client.finish(100);
        assert.equal(socket.sent.at(-1), '');
        assert.equal(socket.readyState, 1);
        socket.receive({ tokens: [final('Last sentence.'), { ...final('译文'), translation_status: 'translation' }], finished: true });
        assert.equal(await completion, true);
        assert.deepEqual(tokens.map(t => t.text), ['Last sentence.']);
        assert.equal(socket.readyState, 3);
    } finally { globalThis.WebSocket = original; }
});
test('missing finalization returns failure instead of claiming completion', async () => {
    const original = globalThis.WebSocket;
    globalThis.WebSocket = FakeWebSocket;
    try {
        const client = new TranscriptionClient();
        await client.connect('test');
        assert.equal(await client.finish(10), false);
    } finally { globalThis.WebSocket = original; }
});
