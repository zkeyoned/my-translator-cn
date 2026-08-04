/**
 * macOS 风格确认对话框（替代原生 confirm）
 *
 * 用法：
 *   const ok = await macConfirm({
 *     title: '删除「金融分析 Day 1」？',
 *     body: '将移到回收站，30 天内可以恢复。',
 *     confirmText: '删除',
 *     destructive: true,   // 确认键用红色
  *   });
 *
 * 行为：Esc / 点遮罩 / 取消 → false；回车 / 确认 → true。
 * 只负责询问，不做任何数据操作。
 */

let activeResolve = null;

function els() {
  return {
    overlay: document.getElementById('mac-dialog-overlay'),
    icon: document.getElementById('mac-dialog-icon'),
    title: document.getElementById('mac-dialog-title'),
    body: document.getElementById('mac-dialog-body'),
    cancel: document.getElementById('mac-dialog-cancel'),
    confirm: document.getElementById('mac-dialog-confirm'),
    input: document.getElementById('mac-dialog-input'),
  };
}

// 输入型对话框：确认时回传输入框内容，取消时回传 null
let activeInput = null;

function close(result) {
  const { overlay, input } = els();
  const asPrompt = activeInput;
  if (overlay) overlay.style.display = 'none';
  document.body.classList.remove('mac-dialog-open');
  const resolve = activeResolve;
  activeResolve = null;
  activeInput = null;
  if (!resolve) return;
  if (asPrompt) {
    resolve(result ? (input?.value ?? '') : null);
  } else {
    resolve(result);
  }
}

function onKeydown(event) {
  if (!activeResolve) return;
  // 中文输入法选词时也会产生 Enter；此时只确认候选词，不能提交对话框。
  if (event.isComposing || event.keyCode === 229) return;
  if (event.key === 'Escape') {
    event.preventDefault();
    close(false);
  } else if (event.key === 'Enter') {
    event.preventDefault();
    close(true);
  }
}

function open(options, asPrompt) {
  const { overlay, icon, title, body, cancel, confirm, input } = els();

  // 上一个对话框还开着时，先把它当作取消关掉，避免 promise 悬空
  if (activeResolve) close(false);

  if (options.iconHtml) icon.innerHTML = options.iconHtml;  // 默认保留 index.html 里的线条图标
  icon.style.display = options.hideIcon ? 'none' : '';
  title.textContent = options.title || '';
  body.textContent = options.body || '';
  body.style.display = options.body ? '' : 'none';
  cancel.textContent = options.cancelText || '取消';
  confirm.textContent = options.confirmText || '确定';
  confirm.classList.toggle('destructive', Boolean(options.destructive));

  activeInput = asPrompt;
  if (input) {
    input.style.display = asPrompt ? '' : 'none';
    input.value = asPrompt ? (options.value || '') : '';
    input.placeholder = options.placeholder || '';
  }

  overlay.style.display = 'flex';
  document.body.classList.add('mac-dialog-open');
  requestAnimationFrame(() => {
    if (asPrompt && input) {
      input.focus();
      input.select();
    } else {
      confirm.focus();
    }
  });

  return new Promise((resolve) => {
    activeResolve = resolve;
  });
}

export function macConfirm(options = {}) {
  const { overlay } = els();
  if (!overlay) return Promise.resolve(window.confirm(options.title || ''));
  return open(options, false);
}

/** 输入型对话框：确认返回输入内容，取消返回 null */
export function macPrompt(options = {}) {
  const { overlay } = els();
  if (!overlay) return Promise.resolve(window.prompt(options.title || '', options.value || ''));
  return open({ hideIcon: true, confirmText: '保存', ...options }, true);
}

function bind() {
  const { overlay, cancel, confirm } = els();
  if (!overlay) return;
  cancel.addEventListener('click', () => close(false));
  confirm.addEventListener('click', () => close(true));
  overlay.addEventListener('mousedown', (event) => {
    if (event.target === overlay) close(false);
  });
  document.addEventListener('keydown', onKeydown);
}

if (document.readyState === 'loading') {
  document.addEventListener('DOMContentLoaded', bind);
} else {
  bind();
}

// app.js 走的是非模块作用域的调用点，挂到 window 上最省事
window.macConfirm = macConfirm;
window.macPrompt = macPrompt;
