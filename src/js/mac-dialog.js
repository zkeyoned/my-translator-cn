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
  };
}

function close(result) {
  const { overlay } = els();
  if (overlay) overlay.style.display = 'none';
  document.body.classList.remove('mac-dialog-open');
  const resolve = activeResolve;
  activeResolve = null;
  if (resolve) resolve(result);
}

function onKeydown(event) {
  if (!activeResolve) return;
  if (event.key === 'Escape') {
    event.preventDefault();
    close(false);
  } else if (event.key === 'Enter') {
    event.preventDefault();
    close(true);
  }
}

export function macConfirm(options = {}) {
  const { overlay, icon, title, body, cancel, confirm } = els();
  if (!overlay) return Promise.resolve(window.confirm(options.title || ''));

  // 上一个对话框还开着时，先把它当作取消关掉，避免 promise 悬空
  if (activeResolve) close(false);

  if (options.iconHtml) icon.innerHTML = options.iconHtml;  // 默认保留 index.html 里的线条图标
  title.textContent = options.title || '';
  body.textContent = options.body || '';
  cancel.textContent = options.cancelText || '取消';
  confirm.textContent = options.confirmText || '确定';
  confirm.classList.toggle('destructive', Boolean(options.destructive));

  overlay.style.display = 'flex';
  document.body.classList.add('mac-dialog-open');
  requestAnimationFrame(() => confirm.focus());

  return new Promise((resolve) => {
    activeResolve = resolve;
  });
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
