/**
 * pasteLineMatch（粘贴文本 → 预览文件行范围序列匹配）单测。
 * 模块零 import，直接 ts.transpile + vm 加载（与 fileCopyRef.test.mjs 同款轻量加载）。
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

const { findLineRange } = await load('./pasteLineMatch.ts');

const file = [
  '<!doctype html>',
  '<html>',
  '  <head>',
  '    <meta charset="utf-8">',
  '    <title>demo</title>',
  '  </head>',
  '  <body>',
  '    <div id="app"></div>',
  '  </body>',
  '</html>',
].join('\n');

test('match: 多行连续命中返回正确行范围', () => {
  const pasted = '  <head>\n    <meta charset="utf-8">\n    <title>demo</title>';
  // vm realm 返回的对象原型与本域不同，展开成浅拷贝再比对
  assert.deepEqual({ ...findLineRange(file, pasted) }, { start: 3, end: 5 });
});

test('match: 尾部多换行被剥除（WebKit 复制块级选区追加尾换行）', () => {
  const pasted = '  <head>\n    <meta charset="utf-8">\n\n';
  assert.deepEqual({ ...findLineRange(file, pasted) }, { start: 3, end: 4 });
});

test('match: 行尾空白与 CRLF 差异不影响匹配', () => {
  const pasted = '  <body>\r\n    <div id="app"></div>   \r\n';
  assert.deepEqual({ ...findLineRange(file, pasted) }, { start: 7, end: 8 });
});

test('match: 中间空行参与序列比对', () => {
  const pasted = '  <head>\n\n    <meta charset="utf-8">';
  // 文件中 head 后没有空行 → 不匹配
  assert.equal(findLineRange(file, pasted), null);
});

test('match: 单行粘贴不转引用', () => {
  assert.equal(findLineRange(file, '    <title>demo</title>'), null);
});

test('match: 纯空行粘贴不匹配', () => {
  assert.equal(findLineRange(file, '\n\n'), null);
});

test('match: 不存在的内容返回 null', () => {
  assert.equal(findLineRange(file, 'const a = 1;\nconst b = 2;'), null);
});

test('match: 返回首个命中', () => {
  const f = 'x\ny\nx\ny';
  assert.deepEqual({ ...findLineRange(f, 'x\ny') }, { start: 1, end: 2 });
});
