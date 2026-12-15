import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';

// 纯函数模块：只依赖 @/stores/agent 的 withId（打桩即可），类型导入被 transpile 剥离
const source = await readFile(new URL('./chatEntries.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
});
let seq = 0;
const exports = {};
vm.runInNewContext(outputText, {
  exports,
  console,
  require: (id) => {
    if (id === '@/stores/agent') return { withId: (e) => ({ ...e, id: `e${seq++}` }) };
    throw new Error(id);
  },
});
const { chatMessageToEntries } = exports;

// vm 独立 realm 产出的数组/对象原型与宿主不同，统一经 JSON round-trip 归一后再断言
const restore = (messages) => JSON.parse(JSON.stringify(chatMessageToEntries(messages)));

// ===== 构造器：与 astra-model MessageContent 的 serde JSON 形状一致 =====
const text = (t) => ({ type: 'text', text: t });
const userImage = (data, w = 8, h = 8) => ({ type: 'image', image: { data, width: w, height: h } });
const toolUse = (id, name) => ({ type: 'tool_use', call: { id, call_id: null, name, arguments: {} } });
const toolResult = (id, content, isError = false) => ({ type: 'tool_result', call_id: id, content, is_error: isError });
const toolImage = (id, data, w = 16, h = 16) => ({ type: 'tool_image', call_id: id, image: { data, width: w, height: h } });

test('user text/images and assistant text restore as before (behavior preserved)', () => {
  const entries = restore([
    { role: 'user', content: [text('你好'), userImage('AA')] },
    { role: 'assistant', content: [text('你好！有什么可以帮你？')] },
  ]);
  assert.equal(entries.length, 2);
  assert.deepEqual(
    entries.map((e) => e.kind),
    ['user', 'assistant'],
  );
  assert.equal(entries[0].text, '你好');
  assert.equal(entries[0].images.length, 1);
  assert.deepEqual(entries[0].images[0], { data: 'AA', width: 8, height: 8 });
  assert.equal(entries[1].streaming, false);
  for (const e of entries) assert.ok(e.id, 'entries must carry stable ids');
});

test('tool use, result and image restore as one tool card positioned at the result message', () => {
  const entries = restore([
    { role: 'user', content: [text('画一张猫')] },
    { role: 'assistant', content: [text('好的，我来画'), toolUse('c1', 'generate_image')] },
    { role: 'user', content: [toolResult('c1', 'generated 1 image'), toolImage('c1', 'BB')] },
    { role: 'assistant', content: [text('画好了')] },
  ]);
  assert.deepEqual(
    entries.map((e) => e.kind),
    ['user', 'assistant', 'tool', 'assistant'],
    'tool card must sit between the initiating text and the final answer',
  );
  const tool = entries[2];
  assert.equal(tool.callId, 'c1');
  assert.equal(tool.toolName, 'generate_image');
  assert.equal(tool.status, 'completed');
  assert.equal(tool.result, 'generated 1 image');
  assert.deepEqual(tool.images, [{ data: 'BB', width: 16, height: 16 }]);
  assert.equal(tool.argsSummary, '', '历史恢复不重建工具参数');
});

test('multiple calls restore in first-seen order with their own results and images', () => {
  const entries = restore([
    { role: 'assistant', content: [toolUse('a', 'generate_image'), toolUse('b', 'image_read')] },
    { role: 'user', content: [toolImage('b', 'DB'), toolResult('b', 'read ok'), toolResult('a', 'generated 2 images'), toolImage('a', 'DA1'), toolImage('a', 'DA2')] },
  ]);
  const tools = entries.filter((e) => e.kind === 'tool');
  assert.deepEqual(
    tools.map((t) => t.callId),
    ['a', 'b'],
    'first-seen (tool_use registration) order, not block order',
  );
  assert.equal(tools[0].toolName, 'generate_image');
  assert.equal(tools[0].images.length, 2);
  assert.equal(tools[1].toolName, 'image_read');
  assert.deepEqual(tools[1].images.map((i) => i.data), ['DB']);
});

test('is_error restores as failed status', () => {
  const entries = restore([
    { role: 'user', content: [toolResult('c9', 'boom', true)] },
  ]);
  const tool = entries[0];
  assert.equal(tool.kind, 'tool');
  assert.equal(tool.status, 'failed');
  assert.equal(tool.result, 'boom');
  assert.equal(tool.images, undefined);
});

test('tool_image without tool_use falls back to a generic card', () => {
  const entries = restore([
    { role: 'user', content: [toolImage('x', 'XX')] },
  ]);
  const tool = entries[0];
  assert.equal(tool.toolName, 'tool');
  assert.deepEqual(tool.images.map((i) => i.data), ['XX']);
});

test('dangling tool_use without result restores as interrupted at the end', () => {
  const entries = restore([
    { role: 'assistant', content: [text('started'), toolUse('dangling', 'shell_execute')] },
    { role: 'user', content: [text('接着聊')] },
  ]);
  const tool = entries.at(-1);
  assert.equal(tool.kind, 'tool');
  assert.equal(tool.callId, 'dangling');
  assert.equal(tool.toolName, 'shell_execute');
  assert.equal(tool.status, 'interrupted');
  assert.equal(tool.result, undefined);
  assert.equal(tool.images, undefined);
});

test('interleaved multi-turn calls flush per message with stable Map order', () => {
  // t1/t2 同批注册；t1 随第一条结果消息落卡；t3 在其后注册但仍晚于 t2 落卡
  const entries = restore([
    { role: 'assistant', content: [toolUse('t1', 'generate_image'), toolUse('t2', 'image_read')] },
    { role: 'user', content: [toolResult('t1', 'gen ok'), toolImage('t1', 'I1'), toolImage('t1', 'I2')] },
    { role: 'assistant', content: [text('继续'), toolUse('t3', 'shell_execute')] },
    { role: 'user', content: [toolResult('t2', 'read ok'), toolImage('t2', 'I3'), toolResult('t3', 'done')] },
  ]);
  assert.deepEqual(
    entries.map((e) => e.kind),
    ['tool', 'assistant', 'tool', 'tool'],
    'each result message flushes only its own calls; cards land between turns',
  );
  const [card1, , card2, card3] = entries;
  assert.equal(card1.callId, 't1');
  assert.equal(card1.status, 'completed');
  assert.equal(card1.result, 'gen ok');
  assert.deepEqual(card1.images, [
    { data: 'I1', width: 16, height: 16 },
    { data: 'I2', width: 16, height: 16 },
  ]);
  // 第二轮 flush 时 Map 插入序 t2 < t3，落卡顺序不得颠倒
  assert.equal(card2.callId, 't2');
  assert.deepEqual(card2.images, [{ data: 'I3', width: 16, height: 16 }]);
  assert.equal(card3.callId, 't3');
  assert.equal(card3.result, 'done');
});

test('images of different call ids never bleed across cards', () => {
  const entries = restore([
    { role: 'assistant', content: [text('并行'), toolUse('ca', 'generate_image'), toolUse('cb', 'generate_image')] },
    { role: 'user', content: [toolResult('ca', 'A done'), toolImage('ca', 'A1'), toolImage('ca', 'A2')] },
    { role: 'user', content: [toolImage('cb', 'B1'), toolResult('cb', 'B done')] },
  ]);
  const tools = entries.filter((e) => e.kind === 'tool');
  assert.deepEqual(tools.map((t) => t.callId), ['ca', 'cb']);
  const ca = tools[0];
  const cb = tools[1];
  assert.deepEqual(ca.images, [
    { data: 'A1', width: 16, height: 16 },
    { data: 'A2', width: 16, height: 16 },
  ], 'ca keeps exactly its own images in block order');
  assert.deepEqual(cb.images, [{ data: 'B1', width: 16, height: 16 }]);
  assert.ok(!ca.images.some((i) => i.data.startsWith('B')), 'no cb image leaked into ca');
  assert.ok(!cb.images.some((i) => i.data.startsWith('A')), 'no ca image leaked into cb');
});

test('partial results still produce all cards: result-only, image-only and dangling', () => {
  // ma 仅文本结果；mb 仅图片（无结果 → interrupted 但图片保留）；mc 全无 → 尾部悬挂卡
  const entries = restore([
    { role: 'assistant', content: [toolUse('ma', 'image_read'), toolUse('mb', 'generate_image'), toolUse('mc', 'shell_execute')] },
    { role: 'user', content: [toolResult('ma', 'text only')] },
    { role: 'user', content: [toolImage('mb', 'MB1')] },
    { role: 'user', content: [text('普通消息')] },
  ]);
  const tools = entries.filter((e) => e.kind === 'tool');
  assert.deepEqual(
    tools.map((t) => t.callId),
    ['ma', 'mb', 'mc'],
    'all three calls must surface as cards despite missing pieces',
  );
  assert.equal(tools[0].status, 'completed');
  assert.equal(tools[0].result, 'text only');
  assert.equal(tools[0].images, undefined);
  assert.equal(tools[1].status, 'interrupted', 'image without result stays interrupted');
  assert.deepEqual(tools[1].images, [{ data: 'MB1', width: 16, height: 16 }], 'its image must not be dropped');
  assert.equal(tools[2].status, 'interrupted');
  assert.equal(tools[2].result, undefined);
  assert.equal(tools[2].images, undefined);
  // 中间的普通用户消息不受工具恢复影响
  assert.deepEqual(
    entries.filter((e) => e.kind === 'user').map((e) => e.text),
    ['普通消息'],
  );
});

test('user multi-image order preserved and bad image block does not drop text', () => {
  const entries = restore([
    {
      role: 'user',
      content: [
        text('看这三张'),
        userImage('U1'),
        // 损坏块：image 字段缺 width/height → 必须被跳过，不棄掉文字与好图
        { type: 'image', image: { data: 42 } },
        userImage('U3'),
      ],
    },
  ]);
  assert.equal(entries.length, 1);
  assert.equal(entries[0].kind, 'user');
  assert.equal(entries[0].text, '看这三张', '坏图块不丢文字');
  assert.deepEqual(
    entries[0].images.map((i) => i.data),
    ['U1', 'U3'],
    '损坏图片块被跳过，好图保序保留',
  );
});

test('malformed messages and blocks are skipped without crashing or fabricating cards', () => {
  const entries = restore([
    {},
    { role: 'user', content: 'not-an-array' },
    { role: 'user', content: [null, 3, 'str', { type: 'tool_result' }, toolImage('y', { broken: true }), userImage({ nope: 1 })] },
  ]);
  assert.deepEqual(entries, []);
});
