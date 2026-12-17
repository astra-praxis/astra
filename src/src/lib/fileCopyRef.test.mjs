/**
 * fileCopyRef（预览面板复制选区记录/匹配）单测。
 * 模块零 import，直接 ts.transpile + vm 加载（与 MarkdownMessage.test.mjs 同款轻量加载）。
 */
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';
import ts from 'typescript';

async function load(path) {
  const source = await readFile(new URL(path, import.meta.url), 'utf8');
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  });
  const exports = {};
  vm.runInNewContext(outputText, { exports });
  return exports;
}

const { setCopiedSelection, matchCopiedSelection } = await load('./fileCopyRef.ts');

const sel = (over = {}) => ({
  path: '/tmp/proj/src/app.ts',
  text: 'const a = 1;\nconst b = 2;',
  startLine: 12,
  endLine: 13,
  at: Date.now(),
  ...over,
});

test('match: 剪贴板文本与记录一致时返回记录', () => {
  setCopiedSelection(sel());
  const hit = matchCopiedSelection('const a = 1;\nconst b = 2;');
  assert.ok(hit);
  assert.equal(hit.path, '/tmp/proj/src/app.ts');
  assert.equal(hit.startLine, 12);
  assert.equal(hit.endLine, 13);
});

test('match: 文本不一致（复制了别的内容）返回 null', () => {
  setCopiedSelection(sel());
  assert.equal(matchCopiedSelection('other text'), null);
});

test('match: 单行选区不转引用', () => {
  setCopiedSelection(sel({ startLine: 5, endLine: 5 }));
  assert.equal(matchCopiedSelection('single line'), null);
});

test('match: 过期记录不误伤', () => {
  setCopiedSelection(sel({ at: Date.now() - 10 * 60_000 }));
  assert.equal(matchCopiedSelection('const a = 1;\nconst b = 2;'), null);
});

test('match: 未记录时返回 null；清除后同文也不匹配', () => {
  setCopiedSelection(null);
  assert.equal(matchCopiedSelection('const a = 1;\nconst b = 2;'), null);
});

test('match: 剪贴板尾部多换行不影响匹配（WebKit 复制块级选区会追加尾换行）', () => {
  setCopiedSelection(sel());
  assert.ok(matchCopiedSelection('const a = 1;\nconst b = 2;\n'));
});

test('match: 块间换行差异不影响匹配（选区 toString 与剪贴板序列化不一致）', () => {
  setCopiedSelection(sel());
  assert.ok(matchCopiedSelection('const a = 1;const b = 2;'));
  assert.ok(matchCopiedSelection('const a = 1;\r\nconst b = 2;\r\n'));
});

test('match: 空白差异不掩盖内容差异', () => {
  setCopiedSelection(sel());
  assert.equal(matchCopiedSelection('const a = 2;\nconst b = 2;'), null);
});
