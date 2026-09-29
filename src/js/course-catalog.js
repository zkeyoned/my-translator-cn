// Course names verified against 知识库/10_卡片/学业/课表-2026-2027-S1.md.
// Historical labels stay untouched; this catalog only supplies new selections.
export const semesterCourses = [
    '数据结构与算法', '数学分析', '概率论', '常微分方程',
    '现代西方思想与文化', '现代社会理论导论', '海洋保护',
];
export const defaultSchool = 'BNBU';
export const isBnbu = school => /^bnbu$/i.test((school || '').trim()) || (school || '').includes('北师香港浸会');
export const canonicalSchool = school => isBnbu(school) ? defaultSchool : school;
// Verified against the local timetable and original session dates/content.
const aliases = new Map([
    ['数据', '数据结构与算法'], ['数据结构', '数据结构与算法'],
    ['ode', '常微分方程'], ['西方文论', '现代西方思想与文化'],
    ['xifangwenlun', '现代西方思想与文化'],
]);
export const canonicalCourse = (course, school = defaultSchool) => isBnbu(school)
    ? aliases.get((course || '').trim().toLowerCase()) || course : course;
export function displayContext(item) {
    return { ...item, school: canonicalSchool(item.school), course: canonicalCourse(item.course, item.school) };
}

export function courseOptions(school, history = [], custom = []) {
    return [...new Set([
        ...(isBnbu(school) ? semesterCourses : []),
        ...history.map(displayContext).filter(item => item.school === school || (isBnbu(school) && isBnbu(item.school || ''))).map(item => item.course),
        ...custom.map(displayContext).filter(item => item.school === canonicalSchool(school)).map(item => item.course),
        '未分类课程',
    ].filter(Boolean))];
}
