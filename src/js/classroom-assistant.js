import { sessionStore } from './session-store.js';

const { invoke } = window.__TAURI__.core;
const messages = document.getElementById('classroom-messages');
const input = document.getElementById('classroom-question');
const askButton = document.getElementById('btn-classroom-ask');
const finishButton = document.getElementById('btn-classroom-finish');
const state = document.getElementById('classroom-state');
const provider = document.getElementById('classroom-provider');
const syncResult = document.getElementById('classroom-sync-result');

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
