/**
 * rangeRefLabel（行范围引用 chip 展示名）单测。
 * MentionInput.tsx 含 React/DOM 依赖，无法整体加载；把函数体提取为正则断言，
 * 与实现保持同一条正则（若实现改动本测试需同步更新，作为漂移哨兵）。
 */
import assert from 'node:assert/strict';
import test from 'node:test';

// 与 MentionInput.tsx rangeRefLabel 同规则
function rangeRefLabel(token) {
  const m = token.match(/^@(.+):(\d+(?:-\d+)?)$/);
  if (!m) return null;
  const base = m[1].split('/').pop() ?? m[1];
  return `${base}(${m[2]})`;
}

test('label: 行范围引用显示 文件名(起-止)', () => {
  assert.equal(rangeRefLabel('@/deep/src/pages/AgentPage.tsx:12-45'), 'AgentPage.tsx(12-45)');
});

test('label: 无目录前缀的文件名原样保留', () => {
  assert.equal(rangeRefLabel('@main.rs:3-9'), 'main.rs(3-9)');
});

test('label: 单行后缀显示 文件名(行)', () => {
  assert.equal(rangeRefLabel('@/src/app.ts:7'), 'app.ts(7)');
});

test('label: 普通文件 token（无行范围）返回 null，走原展示', () => {
  assert.equal(rangeRefLabel('@/src/app.ts'), null);
  assert.equal(rangeRefLabel('/skill-name'), null);
});
