import { courseOptions, defaultSchool, displayContext } from './course-catalog.js';
import { macPrompt } from './mac-dialog.js';
import { sessionStore } from './session-store.js';
const { invoke } = window.__TAURI__.core;

export class CoursePicker {
    constructor(app) {
        this.app = app;
        this.school = document.getElementById('classroom-school');
        this.course = document.getElementById('classroom-course');
        this.current = { school: localStorage.getItem('classroom_school') || defaultSchool, course: localStorage.getItem('classroom_course') || '未分类课程' };
        this.current = displayContext(this.current);
        this.history = [];
        try { this.custom = JSON.parse(localStorage.getItem('classroom_custom_contexts') || '[]'); } catch { this.custom = []; }
        if (!Array.isArray(this.custom)) this.custom = [];
        this.render();
        this.apply();
        this.school.addEventListener('change', () => this.change('school'));
        this.course.addEventListener('change', () => this.change('course'));
        document.addEventListener('classroom-session-resumed', () => {
            this.current = displayContext({ school: sessionStore.school, course: sessionStore.course });
            this.render(); this.apply();
        });
        invoke('list_sessions').then(items => { this.history = (items || []).map(displayContext); this.render(); }).catch(console.warn);
    }
    fill(select, values, current, label) {
        select.replaceChildren();
        for (const value of new Set([...values, current].filter(Boolean))) select.add(new Option(value, value));
        select.add(new Option(`＋ 自定义${label}…`, '__custom__'));
        select.value = current;
    }
    render() {
        this.fill(this.school, [defaultSchool, ...this.history.map(i => i.school), ...this.custom.map(displayContext).map(i => i.school)], this.current.school, '学校');
        this.fill(this.course, courseOptions(this.current.school, this.history, this.custom), this.current.course, '课程');
    }
    setLocked(locked) {
        this.school.disabled = locked;
        this.course.disabled = locked;
    }
    apply() {
        localStorage.setItem('classroom_school', this.current.school);
        localStorage.setItem('classroom_course', this.current.course);
        document.getElementById('classroom-context-label').textContent = `${this.current.school} · ${this.current.course}`;
        sessionStore.setContext(this.current.school, this.current.course);
    }
    async change(kind) {
        if (this.changing || this.app.isStarting || this.app.recorder?.active || this.app.offlineRecorder?.active) { this.render(); return; }
        this.changing = true;
        this.setLocked(true);
        try {
            let value = this[kind].value;
            if (value === '__custom__') value = await macPrompt({ title: `添加${kind === 'school' ? '学校' : '课程'}`, placeholder: '输入名称', confirmText: '添加', hideIcon: true });
            value = value?.trim().slice(0, 100);
            if (!value || value === this.current[kind]) return;
            // Persist using the OLD context. Failure preserves both the UI and session.
            this.school.value = this.current.school;
            this.course.value = this.current.course;
            if (await this.app.stopSession() === false) return;
            this.current[kind] = value;
            this.current = displayContext(this.current);
            if (kind === 'school') this.current.course = '未分类课程';
            this.custom.push({ ...this.current });
            localStorage.setItem('classroom_custom_contexts', JSON.stringify(this.custom));
            this.apply();
            this.app.transcriptUI.clear();
            this.app.transcriptUI.showPlaceholder();
            this.app.transcriptUI.clearHighlights?.();
            document.dispatchEvent(new CustomEvent('classroom-session-reset'));
            this.app._updateSessionChip();
        } catch (e) { this.app._showToast(`切换课程失败：${e}`, 'error'); }
        finally { this.render(); this.setLocked(false); this.changing = false; }
    }
}
