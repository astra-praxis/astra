import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';

// 纯函数模块：无运行时外部依赖，类型导入在 transpile 时剥离
const source = await readFile(new URL('./toolGroups.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
});
const exports = {};
vm.runInNewContext(outputText, {
  exports,
  console,
  require: (id) => {
    throw new Error(`unexpected runtime import: ${id}`);
  },
});

const {
  toolKindOf,
  isCollapsibleReadTool,
  summarizeExplorationGroup,
  toolHeadlineSummary,
  buildDisplayItems,
  collectPendingAttention,
} = exports;

const norm = (v) => JSON.parse(JSON.stringify(v));

function makeTool(overrides = {}) {
  return {
    id: overrides.id ?? `t-${Math.random().toString(36).slice(2, 7)}`,
    kind: 'tool',
    callId: overrides.callId ?? 'c1',
    toolName: overrides.toolName ?? 'read_file',
    argsSummary: overrides.argsSummary ?? '',
    args: overrides.args,
    status: overrides.status ?? 'completed',
    result: overrides.result,
    artifacts: overrides.artifacts,
    images: overrides.images,
    perm: overrides.perm,
  };
}

test('isCollapsibleReadTool only folds completed, clean, non-network read-only tools', () => {
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'read_file', status: 'completed' })), true);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'grep_search', status: 'completed' })), true);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'list_files', status: 'completed' })), true);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'shell_status', status: 'completed' })), true);

  // 失败 / 拒绝 / 执行中 / 中断：必须展开，绝不折叠
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'read_file', status: 'failed' })), false);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'read_file', status: 'denied' })), false);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'read_file', status: 'running' })), false);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'read_file', status: 'interrupted' })), false);

  // 权限请求 / 写文件 / Shell / 记忆 / 网页抓取 / 带产物或图片：不折叠
  assert.equal(
    isCollapsibleReadTool(makeTool({ toolName: 'read_file', perm: { summary: 'x', state: 'pending' } })),
    false,
  );
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'edit_file' })), false);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'write_file' })), false);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'delete_path' })), false);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'undo_edit' })), false);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'shell_execute' })), false);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'memory_recall' })), false);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'fetch' })), false);
  assert.equal(isCollapsibleReadTool(makeTool({ toolName: 'web_fetch' })), false);
  assert.equal(
    isCollapsibleReadTool(makeTool({ toolName: 'read_file', artifacts: [{ kind: 'file_change' }] })),
    false,
  );
  assert.equal(
    isCollapsibleReadTool(makeTool({ toolName: 'read_file', images: [{ data: 'AA', width: 8, height: 8 }] })),
    false,
  );
});

test('buildDisplayItems groups >=2 consecutive exploration reads and keeps singletons / edits / errors expanded', () => {
  const entries = [
    { id: 'u1', kind: 'user', text: '看看项目' },
    makeTool({ id: 't1', toolName: 'read_file', args: { path: 'src/a.ts' } }),
    makeTool({ id: 't2', toolName: 'read_file', args: { path: 'src/b.ts' } }),
    makeTool({ id: 't3', toolName: 'grep_search', args: { query: 'AutoMode' } }),
    makeTool({ id: 't4', toolName: 'edit_file', args: { path: 'src/a.ts' } }),
    makeTool({ id: 't5', toolName: 'read_file', args: { path: 'src/c.ts' } }),
    makeTool({ id: 't6', toolName: 'read_file', status: 'failed', args: { path: 'src/missing.ts' } }),
    makeTool({ id: 't7', toolName: 'shell_execute', args: { command: 'cargo test' } }),
  ];

  const built = buildDisplayItems(entries, false);
  const items = norm(built.items);
  // 期望: user, tool_group(t1,t2,t3), edit(t4), singleton read(t5), failed read(t6), shell(t7)
  assert.deepEqual(
    items.map((x) => x.kind),
    ['entry', 'tool_group', 'entry', 'entry', 'entry', 'entry'],
  );
  assert.equal(items[1].items.length, 3);
  assert.deepEqual(
    items[1].items.map((x) => x.entry.id),
    ['t1', 't2', 't3'],
  );
  // entryIndex -> displayIndex Map 映射正确
  assert.deepEqual(
    entries.map((_, i) => built.entryIndexToDisplayIndex.get(i)),
    [0, 1, 1, 1, 2, 3, 4, 5],
  );
});

test('buildDisplayItems appends status sentinel when running', () => {
  const entries = [{ id: 'u1', kind: 'user', text: 'hi' }];
  const { items } = norm(buildDisplayItems(entries, true));
  assert.deepEqual(
    items.map((x) => x.kind),
    ['entry', 'status'],
  );
});

test('summarizeExplorationGroup counts reads, searches, listings and others accurately', () => {
  const stats = norm(
    summarizeExplorationGroup([
      makeTool({ toolName: 'read_file' }),
      makeTool({ toolName: 'read_file' }),
      makeTool({ toolName: 'grep_search' }),
      makeTool({ toolName: 'list_files' }),
      makeTool({ toolName: 'get_metadata' }),
    ]),
  );
  assert.deepEqual(stats, {
    readFiles: 2,
    searches: 1,
    listings: 1,
    others: 1,
  });
});

test('toolHeadlineSummary extracts concise path / command / query summaries', () => {
  assert.equal(
    toolHeadlineSummary(makeTool({ toolName: 'read_file', args: { path: 'src/pages/agent/AgentPage.tsx' } })),
    '…/agent/AgentPage.tsx',
  );
  assert.equal(
    toolHeadlineSummary(makeTool({ toolName: 'read_file', args: { path: 'src/main.ts' } })),
    'src/main.ts',
  );
  assert.equal(
    toolHeadlineSummary(makeTool({ toolName: 'shell_execute', args: { command: 'cargo test --offline\nline2' } })),
    'cargo test --offline line2',
  );
  assert.equal(
    toolHeadlineSummary(makeTool({ toolName: 'grep_search', args: { query: 'PermissionScope' } })),
    'PermissionScope',
  );
  assert.equal(toolKindOf('shell_execute'), 'term');
  assert.equal(toolKindOf('edit_file'), 'edit');
  assert.equal(toolKindOf('delete_path'), 'edit');
  assert.equal(toolKindOf('undo_edit'), 'edit');
});

test('collectPendingAttention distinguishes permissions from questions and maps displayIndex', () => {
  const entries = [
    { id: 'u1', kind: 'user', text: 'do it' },
    makeTool({
      id: 't1',
      callId: 'c-perm',
      toolName: 'shell_execute',
      status: 'running',
      perm: { summary: 'cargo test', state: 'pending' },
    }),
    {
      id: 'q1',
      kind: 'question',
      questionId: 'q-1',
      question: '需要一起跑前端测试吗？',
      options: ['是', '否'],
      allowFreeText: true,
    },
    {
      id: 'p2',
      kind: 'permission',
      callId: 'c-standalone',
      toolName: 'write_file',
      summary: 'write foo.txt',
      state: 'allowed', // 已处理，不应进入 pending
    },
  ];
  const { entryIndexToDisplayIndex } = buildDisplayItems(entries, true);
  const pending = norm(collectPendingAttention(entries, entryIndexToDisplayIndex));
  assert.equal(pending.length, 2);
  assert.equal(pending[0].kind, 'permission');
  assert.equal(pending[0].displayIndex, 1);
  assert.equal(pending[0].summary, 'cargo test');
  assert.equal(pending[1].kind, 'question');
  assert.equal(pending[1].displayIndex, 2);
  assert.equal(pending[1].summary, '需要一起跑前端测试吗？');
});
