/**
 * 简体中文界面适配。
 *
 * 上游目前没有 i18n，且 HTML/运行时文案混有英语和越南语。
 * 这里集中翻译文本节点与提示属性，并监听运行时状态更新，避免把中文
 * 散落进业务逻辑。若上游将来提供正式 i18n，可整体移除本文件。
 */

const EXACT = new Map(Object.entries({
  '🎙 Live': '🎙 实时翻译',
  '📖 Đọc': '📖 朗读',
  '📚 Thư viện': '📚 历史记录',
  'Ready': '准备就绪',
  'Connecting...': '正在连接…',
  'Listening': '正在听取',
  'Bắt đầu': '开始翻译',
  'Dừng': '停止',
  'Press ▶ to start translating': '点击“开始翻译”，把课堂英语实时显示为中文字幕',
  '🔊 System': '🔊 系统声音',
  '🎤 Mic': '🎤 麦克风',
  '🔊+🎤 Cả hai': '🔊+🎤 两者',
  '📋 Copy transcript': '📋 复制字幕',
  '🗑 Xóa transcript': '🗑 清空字幕',
  'Hiển thị': '显示',
  '⤢ Compact — ẩn thanh công cụ': '⤢ 精简模式（隐藏工具栏）',
  '✓ Tự ẩn khi đang dịch': '✓ 翻译时自动隐藏工具栏',
  '⌨️ Phím tắt': '⌨️ 快捷键',
  'Choose translation mode': '选择翻译引擎',
  '70+ languages': '支持 70 多种语言',
  'Two-way mode': '支持双向翻译',
  'Custom TTS': '自定义语音朗读',
  '13 languages': '支持 13 种语言',
  'Continuous delta captions': '连续实时字幕',
  'Most idiomatic output': '表达更自然',
  '60+ languages': '支持 60 多种语言',
  'Fastest first token (~4s)': '首字约 4 秒',
  'Free preview · text-only': '免费预览 · 仅文字',
  'Switch any time from the engine pill in the toolbar.': '之后可随时在顶部切换翻译引擎。',
  'Giọng:': '声音：',
  'Chỉnh thêm…': '更多设置…',
  '▶ Đọc': '▶ 朗读',
  '⏸ Tạm dừng': '⏸ 暂停',
  '⏹ Dừng': '⏹ 停止',
  'Copy': '复制',
  'Settings': '设置',
  'Engine dịch': '翻译引擎',
  'Giọng đọc (TTS)': '语音朗读（TTS）',
  'Font, kích thước chữ': '字体与字号',
  'Giới thiệu': '关于',
  'Phiên bản, cập nhật': '版本与更新',
  '‹ Cài đặt': '‹ 返回设置',
  'Engine': '翻译引擎',
  'Cloud · 70+ languages · ~$0.12/hr': '云端 · 70 多种语言 · 约 0.12 美元/小时',
  'Offline · free · ~3–4s delay': '离线 · 免费 · 延迟约 3–4 秒',
  'Cloud · 13 languages · text-only captions': '云端 · 13 种语言 · 仅文字字幕',
  'Cloud · 60+ languages · text-only · free preview · pick a source language': '云端 · 60 多种语言 · 仅文字 · 免费预览 · 需指定源语言',
  'Translation Type': '翻译方向',
  'One-way': '单向翻译',
  'Two-way': '双向翻译',
  'Source': '源语言',
  'Target': '目标语言',
  'Language A': '语言 A',
  'Language B': '语言 B',
  'Strict language detection': '严格语言检测',
  'Endpoint Delay': '停顿判定时间',
  'Audio Source': '音频来源',
  'System': '系统声音',
  'Mic': '麦克风',
  'Both': '两者',
  'Context': '上下文',
  'Optional': '可选',
  'General context': '通用背景',
  'Transcription terms': '转写术语',
  'Background text': '背景资料',
  'Translation terms': '翻译术语',
  'Opacity': '窗口透明度',
  'Font Size': '字幕字号',
  'Max Lines': '最多显示行数',
  'Show original text': '同时显示英文原文',
  'Provider': '朗读服务',
  'Voice': '声音',
  'Speed': '语速',
  'Updates': '更新',
  'Click to check for updates': '点击检查更新',
  'Download & Install': '下载并安装',
  'Links': '链接',
  'GitHub Repository': 'GitHub 仓库',
  'Report a Bug': '反馈问题',
  'Save & Close': '保存并关闭',
  'Thu về overlay nhỏ': '缩回悬浮窗',
  'Nhà cung cấp TTS này không hỗ trợ chế độ Đọc. Hãy chọn Edge, Local, Microsoft, Google hoặc TikTok.': '当前 TTS 服务不支持朗读，请选择 Edge、Local、Microsoft、Google 或 TikTok。',
  'Thiếu Google Cloud API key (Cài đặt → TTS → Google).': '缺少 Google Cloud API key（设置 → TTS → Google）。',
  'Thiếu TikTok sessionid (Cài đặt → TTS → TikTok).': '缺少 TikTok sessionid（设置 → TTS → TikTok）。',
  'Chưa tải model giọng Local (Cài đặt → TTS → Local).': '尚未下载本地语音模型（设置 → TTS → Local）。',
  'Nhập văn bản để đọc': '请输入要朗读的文字',
  'Không có nội dung để đọc': '没有可朗读的内容',
  'Local MLX chỉ chạy trên macOS Apple Silicon. Hãy chọn engine khác trong Cài đặt.': 'Local MLX 仅支持 Apple Silicon Mac，请在设置中选择其他引擎。',
  'Setting up Local Models': '正在配置本地模型',
  'Checking Python': '检查 Python',
  'Creating environment': '创建运行环境',
  'Installing packages': '安装依赖',
  'Downloading models (~5GB)': '下载模型（约 5GB）',
  'Preparing...': '准备中…',
  'Cancel': '取消',
}));

const ATTR = new Map(Object.entries({
  'Settings': '设置',
  'Dịch trực tiếp': '实时翻译',
  'Đọc văn bản (TTS)': '朗读文字（TTS）',
  'Sessions đã lưu': '历史记录',
  'Mở rộng cửa sổ': '展开窗口',
  'Pin on top (always visible)': '窗口置顶',
  'Close': '关闭',
  'Click to switch engine': '点击切换翻译引擎',
  'Cặp ngôn ngữ (đổi trong Cài đặt)': '语言方向（在设置中修改）',
  'Nguồn âm thanh (⌘1/2/3)': '音频来源（⌘1/2/3）',
  'Start/Stop (⌘↩)': '开始/停止（⌘↩）',
  'Pause (keep session)': '暂停（保留本次记录）',
  'Thêm': '更多',
  'Back': '返回',
  'Save & Close': '保存并关闭',
  'Show/Hide': '显示/隐藏',
  'Test connection': '测试连接',
  'Check now': '立即检查',
  'Rename session': '重命名记录',
  'Copy content': '复制内容',
}));

const PARTIAL = [
  ['Dán hoặc gõ văn bản tiếng Việt để đọc to…', '粘贴或输入要朗读的文字…'],
  ['Popular', '常用语言'],
  ['All Languages', '全部语言'],
  ['English', '英语'],
  ['Chinese', '中文'],
  ['Vietnamese', '越南语'],
  ['Tiếng Việt', '越南语'],
  ['Nữ', '女声'],
  ['Nam', '男声'],
  ['Japanese', '日语'],
  ['Korean', '韩语'],
  ['French', '法语'],
  ['German', '德语'],
  ['Spanish', '西班牙语'],
  ['Auto Detect', '自动检测'],
  ['Enter your Soniox API key...', '粘贴 Soniox API key…'],
  ['Get key at', '获取 key：'],
  ['Free, natural voices — no API key needed', '免费自然语音，无需 API key'],
  ['Real-time speech translator for macOS & Windows', 'macOS 与 Windows 实时语音翻译工具'],
  ['Bắt đầu / Dừng dịch', '开始 / 停止翻译'],
  ['Nguồn: System / Mic / Cả hai', '音频：系统声音 / 麦克风 / 两者'],
  ['Bật/tắt đọc bản dịch (TTS)', '开启 / 关闭译文朗读（TTS）'],
  ['Mở Cài đặt', '打开设置'],
  ['Ghim cửa sổ nổi', '窗口置顶'],
  ['Thu nhỏ cửa sổ', '最小化窗口'],
  ['Về màn hình chính / đóng bảng này', '返回主界面 / 关闭本页'],
  ['Mở bảng phím tắt', '打开快捷键说明'],
  ['cần chip Apple Silicon', '需要 Apple Silicon 芯片'],
  ['chỉ hỗ trợ macOS Apple Silicon', '仅支持 Apple Silicon Mac'],
  ['chưa có API key', '尚未填写 API key'],
  ['Tắt — engine', '关闭 — 引擎'],
  ['chạy dạng chữ, không đọc tiếng', '仅输出文字，不朗读'],
  ['Tự ẩn khi đang dịch', '翻译时自动隐藏工具栏'],
  ['cần API key — nhập key bên dưới rồi mới bắt đầu được.', '需要 API key，请在下方填写后再开始。'],
  ['cần nhập key', '需要填写 key'],
  ['đoạn', '段落'],
];

function translateText(value) {
  const trimmed = value.trim();
  if (!trimmed) return value;
  let translated = EXACT.get(trimmed);
  if (translated) return value.replace(trimmed, translated);
  translated = trimmed;
  for (const [from, to] of PARTIAL) translated = translated.replaceAll(from, to);
  return translated === trimmed ? value : value.replace(trimmed, translated);
}

function translateNode(root) {
  if (root.nodeType === Node.TEXT_NODE) {
    const next = translateText(root.nodeValue);
    if (next !== root.nodeValue) root.nodeValue = next;
    return;
  }
  if (root.nodeType !== Node.ELEMENT_NODE && root.nodeType !== Node.DOCUMENT_NODE) return;
  if (root.nodeType === Node.ELEMENT_NODE) {
    for (const attr of ['title', 'placeholder', 'aria-label']) {
      const value = root.getAttribute(attr);
      if (!value) continue;
      let next = ATTR.get(value) || translateText(value);
      if (next !== value) root.setAttribute(attr, next);
    }
  }
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const nodes = [];
  while (walker.nextNode()) nodes.push(walker.currentNode);
  nodes.forEach(translateNode);
  root.querySelectorAll?.('[title],[placeholder],[aria-label]').forEach((node) => {
    for (const attr of ['title', 'placeholder', 'aria-label']) {
      const value = node.getAttribute(attr);
      if (!value) continue;
      const next = ATTR.get(value) || translateText(value);
      if (next !== value) node.setAttribute(attr, next);
    }
  });
}

function startChineseUI() {
  document.documentElement.lang = 'zh-CN';
  translateNode(document.body);
  const observer = new MutationObserver((mutations) => {
    for (const mutation of mutations) {
      if (mutation.type === 'characterData') translateNode(mutation.target);
      mutation.addedNodes.forEach(translateNode);
    }
  });
  observer.observe(document.body, { childList: true, subtree: true, characterData: true });
}

if (document.readyState === 'loading') {
  document.addEventListener('DOMContentLoaded', startChineseUI, { once: true });
} else {
  startChineseUI();
}
