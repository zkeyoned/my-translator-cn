/**
 * Mock Tauri APIs for browser-only UI testing (dev server on :3111).
 * Loaded before app.js. Dev-only: activates ONLY when the real Tauri runtime is
 * absent AND we are on the dev port — so it can never shadow window.__TAURI__ in the
 * packaged app (production origin is tauri://localhost or http://tauri.localhost, no :3111).
 */

if (!window.__TAURI__ && location.port === '3111') {
    window.__TAURI_MOCK__ = true;
    console.warn('[tauri-mock] Browser dev mode — Tauri APIs are mocked');

    const mockSettings = {
        translation_mode: 'soniox',
        source_language: 'auto',
        target_language: 'zh',
        soniox_api_key: '',
        elevenlabs_api_key: '',
        google_tts_api_key: '',
        openai_api_key: '',
        qwen_api_key: '',
        tts_provider: 'edge',
        edge_tts_voice: 'vi-VN-HoaiMyNeural',
        edge_tts_speed: 50,
        google_tts_voice: 'vi-VN-Chirp3-HD-Aoede',
        google_tts_speed: 1.0,
        // New free online providers (Trudio-style)
        microsoft_v2_voice: 'vi-VN-HoaiMyNeural',
        microsoft_v2_speed: 20,
        google_free_voice: 'vi-VN',
        google_free_api_key: '',
        google_free_speed: 1.0,
        tiktok_voice: 'BV074_streaming',
        tiktok_speed: 1.0,
        tiktok_session_id: '',
        local_tts_voice: 'vi_VN-vais1000-medium',
        local_tts_speed: 1.0,
        local_tts_models_dir: '',
        font_size: 16,
    };

    // Sample local (Piper) voice catalog so the download/delete UI can be exercised.
    const mockLocalVoices = [
        { id: 'vi_VN-vais1000-medium', display: 'Tiếng Việt — VAIS1000 (medium)', lang: 'vi', url: '', approxSizeBytes: 67154040, sampleRate: 22050, installed: true, installedBytes: 67154040, imported: false },
        { id: 'vi_VN-25hours_single-low', display: 'Tiếng Việt — 25 hours (low)', lang: 'vi', url: '', approxSizeBytes: 67059380, sampleRate: 16000, installed: false, installedBytes: null, imported: false },
        { id: 'en_US-ryan-medium', display: 'English (US) — Ryan (medium)', lang: 'en', url: '', approxSizeBytes: 63000000, sampleRate: 22050, installed: true, installedBytes: 63000000, imported: false },
        { id: 'en_US-lessac-medium', display: 'English (US) — Lessac (medium)', lang: 'en', url: '', approxSizeBytes: 67230653, sampleRate: 22050, installed: false, installedBytes: null, imported: false },
        // Sample imported (local) voices — always shown regardless of language filter.
        { id: 'tranthanh3870', display: 'tranthanh3870', lang: '', url: '', approxSizeBytes: 0, sampleRate: 0, installed: true, installedBytes: 63000000, imported: true },
        { id: 'mytam2', display: 'mytam2', lang: '', url: '', approxSizeBytes: 0, sampleRate: 0, installed: true, installedBytes: 63000000, imported: true },
    ];

    // Tiny decodable silent WAV (8kHz mono, ~60ms) so Read mode's reader→player loop can
    // advance in browser dev (empty base64 would fail decodeAudioData → every chunk errors).
    const mockSilentWav = 'UklGRuQDAABXQVZFZm10IBAAAAABAAEAQB8AAIA+AAACABAAZGF0YcADAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=';

    // Sample voices so the Microsoft v2 dynamic-populate path can be exercised in-browser.
    const mockMsVoices = JSON.stringify([
        { short_name: 'vi-VN-HoaiMyNeural', friendly_name: 'HoaiMy', gender: 'Female', locale: 'vi-VN' },
        { short_name: 'vi-VN-NamMinhNeural', friendly_name: 'NamMinh', gender: 'Male', locale: 'vi-VN' },
        { short_name: 'en-US-JennyNeural', friendly_name: 'Jenny', gender: 'Female', locale: 'en-US' },
        { short_name: 'en-US-GuyNeural', friendly_name: 'Guy', gender: 'Male', locale: 'en-US' },
        { short_name: 'en-GB-SoniaNeural', friendly_name: 'Sonia', gender: 'Female', locale: 'en-GB' },
    ]);

    let recording = null;
    // A legacy (9/23-style) recording without status/spans, as list_recordings normalizes it.
    const recordings = [{ id: '20260923-012848-ab261080-dc0f-4ba7-86f4-bf59d75f9b7a', title: '', school: 'BNBU', course: '数据结构与算法', source: 'microphone', created_at: '2026-09-23T01:28:48+08:00', duration_sec: 7.4, path: '', status: 'pending', spans: [{ started_at: '2026-09-22T17:28:48.000Z', ended_at: null, audio_offset_ms: 0 }] }];
    const sessions = new Map();
    window.__TAURI__ = {
        core: {
            invoke: async (cmd, args) => {
                console.log('[tauri-mock] invoke:', cmd, args);
                switch (cmd) {
                    case 'list_sessions': return [...sessions.values()].map(j => ({ ...j, chunk_count: j.chunks.length, segment_count: j.chunks.reduce((n, c) => n + c.segments.length, 0), has_legacy_only: false }));
                    case 'save_session': sessions.set(args.id, args.jsonData); return null;
                    case 'read_session': return { md: '', json: sessions.get(args.id) };
                    case 'transcribe_recording': {
                        const item = recordings.find(r => r.id === args.id);
                        const send = p => args.onProgress?.onmessage?.(p);
                        const wait = ms => new Promise(r => setTimeout(r, ms));
                        for (const [stage, message] of [['prepare', '正在按静音处分段…'], ['upload', '正在上传（14 MB）…'], ['processing', 'Soniox 识别中…']]) { send({ stage, part: 1, parts: 2, message }); await wait(500); }
                        send({ stage: 'part_done', part: 2, parts: 2, message: '完成' }); await wait(300);
                        if (args.options.language === 'zh') throw '第 2/2 段：Soniox 转写失败：mock failure';
                        const start = item.spans[0].started_at;
                        return { provider: args.options.provider, parts: 2, session: { id: '260923-012848-rec-ab261080', created_at: start, ended_at: start, title: item.title, engine: `offline-${args.options.provider}`, source_lang: args.options.language, target_lang: args.options.translate_to || '', school: item.school, course: item.course, duration_sec: 7, chunks: [{ started_at: start, ended_at: start, segments: [{ ts: '01:28:49', src: 'Good morning, everyone.', tgt: args.options.translate_to ? '大家早上好。' : '' }, { ts: '01:28:52', src: 'Today we look at binary trees.', tgt: args.options.translate_to ? '今天我们看二叉树。' : '' }] }], qa: [], summary: '', highlights: [] } };
                    }
                    case 'mark_recording_transcribed': {
                        const item = recordings.find(r => r.id === args.id);
                        Object.assign(item, { status: 'done', session_id: args.sessionId, transcribe_provider: args.provider, transcribe_error: null });
                        return item;
                    }
                    case 'cancel_transcription': return true;
                    case 'recording_status': return recording ? { active: true, paused: recording.paused, duration_sec: recording.duration + (recording.paused ? 0 : (Date.now() - recording.since) / 1000), error: null } : { active: false, paused: false, duration_sec: 0, error: null };
                    case 'start_recording':
                        recording = { ...args, id: `20260930-0900${String(recordings.length).padStart(2, '0')}-preview`, created_at: new Date().toISOString(), duration: 0, since: Date.now(), paused: false, status: 'recording', spans: [{ started_at: new Date().toISOString(), ended_at: null, audio_offset_ms: 0 }] };
                        return recording;
                    case 'pause_recording':
                        if (!recording.paused) recording.duration += (Date.now() - recording.since) / 1000;
                        recording.since = Date.now(); recording.paused = args.paused; return null;
                    case 'stop_recording': {
                        if (!recording) return null;
                        const item = { ...recording, status: 'pending', duration_sec: recording.duration + (recording.paused ? 0 : (Date.now() - recording.since) / 1000) };
                        recordings.unshift(item); recording = null; return item;
                    }
                    case 'list_recordings': return recordings;
                    case 'open_recording': return null;
                    case 'get_settings':
                        return mockSettings;
                    case 'save_settings':
                        Object.assign(mockSettings, args?.newSettings || {});
                        return null;
                    case 'get_platform_info':
                        return JSON.stringify({ os: 'macos', arch: 'aarch64', is_arm_hardware: true });
                    case 'microsoft_list_voices':
                        return mockMsVoices;
                    case 'local_tts_list_models':
                        return mockLocalVoices;
                    case 'local_tts_models_dir_path':
                        return mockSettings.local_tts_models_dir ||
                            '/Users/dev/Library/Application Support/com.personal.translator/piper-models';
                    case 'local_tts_download_model': {
                        // Simulate progress then mark installed.
                        const ch = args?.onProgress;
                        const id = args?.id;
                        if (ch && typeof ch.onmessage === 'function') {
                            [25, 50, 75, 100].forEach((pct) =>
                                ch.onmessage({ id, phase: 'downloading', received: pct, total: 100, message: null })
                            );
                            ch.onmessage({ id, phase: 'done', received: 100, total: 100, message: null });
                        }
                        const v = mockLocalVoices.find((m) => m.id === id);
                        if (v) v.installed = true;
                        return null;
                    }
                    case 'local_tts_delete_model': {
                        const v = mockLocalVoices.find((m) => m.id === args?.id);
                        if (v) v.installed = false;
                        return null;
                    }
                    // TTS synth commands: return a tiny decodable silent WAV so Read mode's
                    // reader→player loop can advance in browser dev (real audio only in Tauri).
                    case 'edge_tts_speak':
                    case 'google_free_tts_speak':
                    case 'tiktok_tts_speak':
                    case 'local_tts_speak':
                        return mockSilentWav;
                    case 'start_capture':
                    case 'stop_capture':
                    case 'start_mic_capture':
                    case 'stop_mic_capture':
                        return null;
                    case 'list_transcripts':
                        return [];
                    case 'check_update':
                        return null;
                    default:
                        console.warn('[tauri-mock] unhandled command:', cmd);
                        return null;
                }
            },
            Channel: class {
                constructor() { this.onmessage = null; }
            },
        },
        dialog: {
            // Browser dev: pretend the user picked a folder (null would mean "cancelled").
            open: async () => '/Users/dev/piper-models',
        },
        event: { listen: async () => () => {} },
        window: {
            LogicalSize: class { constructor(width, height) { this.width = width; this.height = height; } },
            getCurrentWindow: () => ({
                onCloseRequested: async () => () => {},
                listen: async () => () => {},
                onResized: async () => () => {},
                scaleFactor: async () => 1,
                setAlwaysOnTop: async () => {},
                outerPosition: async () => ({ x: 100, y: 100 }),
                innerSize: async () => ({ width: 800, height: 600 }),
                setPosition: async () => {},
                setSize: async () => {},
                center: async () => {},
                close: async () => { window.close(); },
                minimize: async () => {},
                toggleMaximize: async () => {},
            }),
        },
    };
}
