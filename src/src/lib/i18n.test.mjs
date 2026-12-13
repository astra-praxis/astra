/**
 * 语言包完整性守卫：key 集合一致、占位符一一对应、译文非空、命名规范。
 * 任何一条挂了，说明改文案时漏了某个语言或改坏了 `{占位符}`。
 */
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

const load = async (name) =>
  JSON.parse(await readFile(new URL(`../locales/${name}.json`, import.meta.url), 'utf8'));

const zh = await load('zh');
const en = await load('en');

const placeholders = (s) =>
  [...s.matchAll(/\{(\w+)\}/g)]
    .map((m) => m[1])
    .sort()
    .join(',');

test('zh / en 的 key 集合完全一致', () => {
  const missingEn = Object.keys(zh).filter((k) => !(k in en));
  const extraEn = Object.keys(en).filter((k) => !(k in zh));
  assert.deepEqual({ missingEn, extraEn }, { missingEn: [], extraEn: [] });
});

test('每条文案都有非空译文，且占位符一一对应', () => {
  const problems = [];
  for (const [key, zhText] of Object.entries(zh)) {
    const enText = en[key];
    if (!enText || !enText.trim()) {
      problems.push(`${key}: 英文为空`);
      continue;
    }
    if (!zhText.trim()) {
      problems.push(`${key}: 中文为空`);
      continue;
    }
    if (placeholders(zhText) !== placeholders(enText)) {
      problems.push(`${key}: {${placeholders(zhText)}} vs {${placeholders(enText)}}`);
    }
  }
  assert.deepEqual(problems, []);
});

test('key 命名规范：小写、点分命名空间', () => {
  const bad = Object.keys(zh).filter(
    (k) => !/^[a-z0-9]+(?:-[a-z0-9]+)*(?:\.[a-z0-9]+(?:-[a-z0-9]+)*)+$/.test(k),
  );
  assert.deepEqual(bad, []);
});
