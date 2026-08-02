import { sessionStore } from './session-store.js';

const { invoke } = window.__TAURI__.core;
const messages = document.getElementById('classroom-messages');
const input = document.getElementById('classroom-question');
const askButton = document.getElementById('btn-classroom-ask');
const finishButton = document.getElementById('btn-classroom-finish');
const state = document.getElementById('classroom-state');
const provider = document.getElementById('classroom-provider');
const syncResult = document.getElementById('classroom-sync-result');
const toolbar = document.getElementById('selection-toolbar');
const bookmarks = document.getElementById('classroom-bookmarks');
const highlightCount = document.getElementById('highlight-count');
let pendingSelection = null;

function setAssistantOpen(open) {
  document.body.classList.toggle('assistant-open', open);
  if (open) setTimeout(() => input?.focus(), 180);
}

document.getElementById('btn-classroom-toggle')?.addEventListener('click', () => {
  setAssistantOpen(!document.body.classList.contains('assistant-open'));
});
document.getElementById('btn-open-assistant')?.addEventListener('click', () => setAssistantOpen(true));
document.getElementById('btn-classroom-close')?.addEventListener('click', () => setAssistantOpen(false));

function addMessage(role, text) {
  const el = document.createElement('div');
  el.className = `classroom-message ${role}`;
  el.textContent = text;
  messages.appendChild(el);
  messages.scrollTop = messages.scrollHeight;
}

async function ask(question) {
  const value = (question || input.value || '').trim();
  if (!value || askButton.disabled) return;
  input.value = '';
  addMessage('user', value);
  askButton.disabled = true;
  state.textContent = '正在思考…';
  try {
    const reply = await invoke('ask_classroom_assistant', {
      context: sessionStore.recentContext(80),
      question: value,
    });
    addMessage('assistant', reply.answer);
    provider.textContent = reply.provider;
    sessionStore.addQa(value, reply.answer, reply.provider);
    state.textContent = '随时可问';
  } catch (error) {
    addMessage('assistant', `暂时回答失败：${error}`);
    state.textContent = '回答失败';
  } finally {
    askButton.disabled = false;
    input.focus();
  }
}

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
    el.innerHTML = `<em>${item.ts} · ${item.side === 'english' ? '英文' : '中文'}</em>${escapeHtml(item.text)}<span class="bookmark-ask">✦ 问</span>`;
    el.addEventListener('click', event => {
      if (event.target.closest('.bookmark-ask')) {
        setAssistantOpen(true);
        ask(`请结合课堂上下文继续解释我标记的重点：\n“${item.text}”`);
        return;
      }
      const rows = [...document.querySelectorAll('.transcript-row')];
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
    const cell = origin?.closest?.('.transcript-cell');
    const row = cell?.closest('.transcript-row');
    if (!cell || !row) return;
    pendingSelection = {
      text,
      side: cell.dataset.side || 'chinese',
      original: row.querySelector('.cell-english .seg-text')?.textContent || '',
      translation: row.querySelector('.cell-chinese .seg-text')?.textContent || '',
    };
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
  ask(`请结合老师刚才的上下文解释这段内容，并告诉我为什么值得注意：\n“${selected}”`);
});
document.addEventListener('mousedown', event => {
  if (!toolbar.contains(event.target) && !event.target.closest?.('.transcript-cell')) toolbar.classList.remove('visible');
});

askButton?.addEventListener('click', () => ask());
input?.addEventListener('keydown', (event) => {
  if (event.key === 'Enter' && !event.shiftKey) {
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

document.addEventListener('classroom-sync-status', event => {
  const detail = event.detail || {};
  if (detail.status === 'done') {
    syncResult.innerHTML = detail.verified
      ? `已保存到本地和飞书，并回读确认：<a href="${detail.url}">打开课堂记录</a>`
      : `已传到飞书，但回读暂未确认；不要重复提交：<a href="${detail.url}">打开检查</a>`;
    state.textContent = detail.verified ? '归档完成' : '已上传待确认';
  } else if (detail.status === 'local-only') {
    syncResult.textContent = `本地已保存；飞书暂时失败，可再次点结束重试：${detail.error}`;
    state.textContent = '待同步飞书';
  } else if (detail.status === 'empty') {
    syncResult.textContent = '还没有听课内容，暂时不用归档。';
  } else {
    syncResult.textContent = detail.message || '正在整理…';
  }
  if (detail.status !== 'working') finishButton.disabled = false;
});
document.addEventListener('classroom-session-reset', () => renderBookmarks());

renderBookmarks();
