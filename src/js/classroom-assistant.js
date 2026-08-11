import { sessionStore } from './session-store.js';

const { invoke } = window.__TAURI__.core;
const messages = document.getElementById('classroom-messages');
const input = document.getElementById('classroom-question');
const askButton = document.getElementById('btn-classroom-ask');
const finishButton = document.getElementById('btn-classroom-finish');
const resumeButton = document.getElementById('btn-classroom-resume');
const state = document.getElementById('classroom-state');
const provider = document.getElementById('classroom-provider');
const syncResult = document.getElementById('classroom-sync-result');
const toolbar = document.getElementById('selection-toolbar');
const bookmarks = document.getElementById('classroom-bookmarks');
const highlightCount = document.getElementById('highlight-count');
let pendingSelection = null;
let assistantBusy = false;
let lastAutoSummaryAt = Date.now();
let lastAutoSummaryCount = 0;
let lastPhotoHintAt = 0;
let lastTeacherQuestionAt = 0;

function setAssistantOpen(open) {
  document.body.classList.toggle('assistant-open', open);
  if (open) setTimeout(() => input?.focus(), 180);
}

document.getElementById('btn-classroom-toggle')?.addEventListener('click', () => {
  setAssistantOpen(!document.body.classList.contains('assistant-open'));
});
document.getElementById('btn-open-assistant')?.addEventListener('click', () => setAssistantOpen(true));
document.getElementById('btn-classroom-close')?.addEventListener('click', () => setAssistantOpen(false));

function addMessage(role, text, { proactive = false } = {}) {
  const nearBottom = messages.scrollHeight - messages.scrollTop - messages.clientHeight < 90;
  const el = document.createElement('div');
  el.className = `classroom-message ${role}${proactive ? ' proactive' : ''}`;
  el.textContent = text;
  messages.appendChild(el);
  if (nearBottom) messages.scrollTop = messages.scrollHeight;
}

async function ask(question, options = {}) {
  const value = (question || input.value || '').trim();
  if (!value || askButton.disabled || assistantBusy) return;
  if (!options.keepInput) input.value = '';
  if (!options.silentQuestion) addMessage('user', value);
  askButton.disabled = true;
  assistantBusy = true;
  state.textContent = '正在思考…';
  try {
    const reply = await invoke('ask_classroom_assistant', {
      context: sessionStore.recentContext(80),
      question: value,
    });
    addMessage('assistant', reply.answer, { proactive: !!options.proactive });
    provider.textContent = reply.provider;
    sessionStore.addQa(options.label || value, reply.answer, reply.provider);
    state.textContent = '随时可问';
  } catch (error) {
    addMessage('assistant', `暂时回答失败：${error}`);
    state.textContent = '回答失败';
  } finally {
    askButton.disabled = false;
    assistantBusy = false;
    if (!options.proactive) input.focus();
  }
}

function maybeSuggestPhoto(src, tgt) {
  const combined = `${src || ''} ${tgt || ''}`;
  const mentionsVisual = /\b(slide|chart|diagram|figure|table|graph|on the screen|look at this)\b|幻灯片|图表|这张图|屏幕上/i.test(combined);
  if (!mentionsVisual || Date.now() - lastPhotoHintAt < 5 * 60_000) return;
  lastPhotoHintAt = Date.now();
  const hint = '老师正在引用幻灯片或图表。建议现在拍一张 PPT，课后补进本节课档案；我目前只听得到声音，不会假装看见画面。';
  addMessage('assistant', hint, { proactive: true });
  sessionStore.addQa('[拍照提醒]', hint, '本地规则');
}

document.addEventListener('classroom-context-updated', event => {
  const { count = 0, src = '', tgt = '' } = event.detail || {};
  maybeSuggestPhoto(src, tgt);
  const teacherQuestion = /\?|\b(what do you think|why do you think|can anyone|could you explain|how would you|who can tell me|any questions)\b|谁能|你们觉得|为什么|怎么回答/i.test(`${src} ${tgt}`);
  if (teacherQuestion && !assistantBusy && Date.now() - lastTeacherQuestionAt > 2 * 60_000) {
    lastTeacherQuestionAt = Date.now();
    ask('老师刚才可能在向课堂提问。先用一句中文说明他在问什么，再给我一段 2–3 句、自然且可以直接说出口的英文回答，并附中文意思。', {
      silentQuestion: true,
      proactive: true,
      label: '[老师提问应答建议]',
    });
    return;
  }
  const enoughNewContent = count - lastAutoSummaryCount >= 24;
  const enoughTime = Date.now() - lastAutoSummaryAt >= 6 * 60_000;
  if (!enoughNewContent || !enoughTime || assistantBusy) return;
  lastAutoSummaryAt = Date.now();
  lastAutoSummaryCount = count;
  ask('请主动做一次阶段性陪学提醒：先判断老师是否已经切换话题；用三点总结刚讲完的内容；指出一个最容易漏掉的概念。若老师刚提出问题，再给我一段可以直接说出口的简短英文回答并附中文。', {
    silentQuestion: true,
    proactive: true,
    label: '[自动阶段总结]',
  });
});

function renderBookmarks() {
  const items = sessionStore.highlights || [];
  highlightCount.textContent = String(items.length);
  if (!items.length) {
    bookmarks.innerHTML = '<div class="classroom-bookmarks-empty">选中文字后用荧光笔标记</div>';
    return;
  }
  bookmarks.innerHTML = '';
  items.slice().reverse().forEach(item => {
    const el = document.createElement('button');
    el.type = 'button';
    el.className = 'classroom-bookmark';
    el.innerHTML = `<em>${item.ts} · ${item.side === 'english' ? '英文' : '中文'}</em>${escapeHtml(item.text)}<span class="bookmark-ask">· 问</span>`;
    el.addEventListener('click', event => {
      if (event.target.closest('.bookmark-ask')) {
        setAssistantOpen(true);
        ask(`请结合课堂上下文继续解释我标记的重点：\n“${item.text}”`);
        return;
      }
      const rows = [...document.querySelectorAll('.transcript-row, .sentence-block')];
      const row = rows.find(node => node.textContent.includes(item.text));
      if (row) {
        row.scrollIntoView({ behavior: 'smooth', block: 'center' });
        row.classList.remove('flash');
        requestAnimationFrame(() => row.classList.add('flash'));
      }
    });
    bookmarks.appendChild(el);
  });
}

function escapeHtml(value) {
  const node = document.createElement('div');
  node.textContent = value || '';
  return node.innerHTML;
}

function savePendingHighlight() {
  if (!pendingSelection) return null;
  const item = sessionStore.addHighlight(pendingSelection);
  if (item) {
    document.dispatchEvent(new CustomEvent('classroom-highlight-added', { detail: item }));
    renderBookmarks();
  }
  toolbar.classList.remove('visible');
  window.getSelection()?.removeAllRanges();
  return item;
}

document.getElementById('transcript-content')?.addEventListener('mouseup', () => {
  setTimeout(() => {
    const selection = window.getSelection();
    const text = selection?.toString().trim();
    if (!selection || !text || selection.rangeCount === 0 || text.length > 500) {
      toolbar.classList.remove('visible');
      return;
    }
    const range = selection.getRangeAt(0);
    const origin = range.commonAncestorContainer.nodeType === Node.TEXT_NODE
      ? range.commonAncestorContainer.parentElement : range.commonAncestorContainer;
    // Dual view anchors on .transcript-cell rows; sentence view anchors on
    // .sent-en / .sent-zh inside a .sentence-block. Support both.
    const cell = origin?.closest?.('.transcript-cell');
    const row = cell?.closest('.transcript-row');
    const sentSide = origin?.closest?.('.sent-en, .sent-zh');
    const sentBlock = sentSide?.closest('.sentence-block');
    if (cell && row) {
      pendingSelection = {
        text,
        side: cell.dataset.side || 'chinese',
        original: row.querySelector('.cell-english .seg-text')?.textContent || '',
        translation: row.querySelector('.cell-chinese .seg-text')?.textContent || '',
      };
    } else if (sentSide && sentBlock) {
      pendingSelection = {
        text,
        side: sentSide.classList.contains('sent-en') ? 'english' : 'chinese',
        original: sentBlock.querySelector('.sent-en')?.textContent || '',
        translation: sentBlock.querySelector('.sent-zh')?.textContent || '',
      };
    } else {
      return;
    }
    const rect = range.getBoundingClientRect();
    toolbar.style.left = `${Math.max(10, Math.min(window.innerWidth - 190, rect.left + rect.width / 2 - 80))}px`;
    toolbar.style.top = `${Math.max(48, rect.top - 44)}px`;
    toolbar.classList.add('visible');
  }, 0);
});

document.getElementById('btn-highlight-selection')?.addEventListener('click', () => savePendingHighlight());
document.getElementById('btn-ask-selection')?.addEventListener('click', () => {
  const selected = pendingSelection?.text;
  savePendingHighlight();
  if (!selected) return;
  setAssistantOpen(true);
  const isWord = /^[A-Za-z][A-Za-z\s'-]{0,48}$/.test(selected) && selected.trim().split(/\s+/).length <= 4;
  ask(isWord
    ? `请解释课堂里这个英文词或短语：\n“${selected}”\n给出音标、词性、这里的意思、老师这句话里的用法和一个我能直接说的例句。`
    : `请结合老师刚才的上下文解释这段内容，并告诉我为什么值得注意：\n“${selected}”`);
});
document.addEventListener('mousedown', event => {
  if (!toolbar.contains(event.target) && !event.target.closest?.('.transcript-cell')) toolbar.classList.remove('visible');
});

askButton?.addEventListener('click', () => ask());
input?.addEventListener('keydown', (event) => {
  // Plain Enter must remain available to commit Chinese IME candidates and add
  // a newline. Sending is explicit: Cmd+Enter (macOS) or Ctrl+Enter.
  if (event.key === 'Enter' && (event.metaKey || event.ctrlKey) && !event.isComposing) {
    event.preventDefault();
    ask();
  }
});
document.querySelectorAll('[data-classroom-question]').forEach(button => {
  button.addEventListener('click', () => ask(button.dataset.classroomQuestion));
});
finishButton?.addEventListener('click', () => {
  if (finishButton.disabled) return;
  finishButton.disabled = true;
  syncResult.textContent = '正在停止录音、整理课程并同步…';
  document.dispatchEvent(new CustomEvent('classroom-finish-request'));
});
resumeButton?.addEventListener('click', () => {
  const id = resumeButton.dataset.sessionId;
  if (!id) return;
  document.dispatchEvent(new CustomEvent('classroom-resume-request', { detail: { id } }));
});

// Embedded third column can be resized. The detached variant can also be moved
// and resized, but it remains a normal app panel and never becomes always-on-top.
const assistant = document.getElementById('classroom-assistant');
const detachButton = document.getElementById('btn-classroom-detach');
document.getElementById('assistant-resizer')?.addEventListener('mousedown', event => {
  event.preventDefault();
  const startX = event.clientX;
  const startWidth = assistant.getBoundingClientRect().width;
  const move = e => {
    const width = Math.max(310, Math.min(560, startWidth + startX - e.clientX));
    document.body.style.setProperty('--assistant-width', `${width}px`);
  };
  const up = () => {
    window.removeEventListener('mousemove', move);
    window.removeEventListener('mouseup', up);
  };
  window.addEventListener('mousemove', move);
  window.addEventListener('mouseup', up);
});
detachButton?.addEventListener('click', () => {
  const detached = document.body.classList.toggle('assistant-detached');
  detachButton.textContent = detached ? '↙' : '↗';
  detachButton.title = detached ? '嵌回右栏' : '浮动小窗';
  assistant.style.left = '';
  assistant.style.top = '';
  if (!detached) {
    assistant.style.right = '';
    assistant.style.width = '';
    assistant.style.height = '';
  }
});
document.querySelector('.classroom-assistant-head')?.addEventListener('mousedown', event => {
  if (!document.body.classList.contains('assistant-detached') || event.target.closest('button')) return;
  const rect = assistant.getBoundingClientRect();
  const dx = event.clientX - rect.left;
  const dy = event.clientY - rect.top;
  const move = e => {
    assistant.style.left = `${Math.max(0, Math.min(window.innerWidth - rect.width, e.clientX - dx))}px`;
    assistant.style.top = `${Math.max(44, Math.min(window.innerHeight - 120, e.clientY - dy))}px`;
    assistant.style.right = 'auto';
  };
  const up = () => {
    window.removeEventListener('mousemove', move);
    window.removeEventListener('mouseup', up);
  };
  window.addEventListener('mousemove', move);
  window.addEventListener('mouseup', up);
});

document.addEventListener('classroom-sync-status', event => {
  const detail = event.detail || {};
  if (detail.status === 'done') {
    syncResult.innerHTML = detail.verified
      ? `已保存到本地和飞书，并回读确认：<a href="${detail.url}">打开课堂记录</a>`
      : `已传到飞书，但回读暂未确认；不要重复提交：<a href="${detail.url}">打开检查</a>`;
    if (detail.coachPath) syncResult.append(document.createTextNode(`；ChatGPT 陪练包已生成：${detail.coachPath}`));
    state.textContent = detail.verified ? '归档完成' : '已上传待确认';
    if (detail.sessionId) {
      resumeButton.hidden = false;
      resumeButton.dataset.sessionId = detail.sessionId;
    }
  } else if (detail.status === 'local-only') {
    syncResult.textContent = `本地已保存；飞书暂时失败，可再次点结束重试：${detail.error}`;
    if (detail.coachPath) syncResult.textContent += `；ChatGPT 陪练包：${detail.coachPath}`;
    state.textContent = '待同步飞书';
    if (detail.sessionId) {
      resumeButton.hidden = false;
      resumeButton.dataset.sessionId = detail.sessionId;
    }
  } else if (detail.status === 'empty') {
    syncResult.textContent = '还没有听课内容，暂时不用归档。';
  } else {
    syncResult.textContent = detail.message || '正在整理…';
  }
  if (detail.status !== 'working') finishButton.disabled = false;
});
document.addEventListener('classroom-session-reset', () => {
  renderBookmarks();
  // 新开一场：上一场的聊天气泡与主动提醒计数一并清零，否则看起来仍在接上文
  messages.innerHTML = '';
  lastAutoSummaryAt = Date.now();
  lastAutoSummaryCount = 0;
  lastPhotoHintAt = 0;
  lastTeacherQuestionAt = 0;
});
document.addEventListener('classroom-session-resumed', () => {
  resumeButton.hidden = true;
  resumeButton.dataset.sessionId = '';
  syncResult.textContent = '已回到原课堂记录；下一次开始会继续写入同一节课。';
  state.textContent = '已继续本节课';
  renderBookmarks();
});

renderBookmarks();
