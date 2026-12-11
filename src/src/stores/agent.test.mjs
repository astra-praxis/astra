import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';

const require = createRequire(import.meta.url);
// 双语层：直接读语言包，保证测试断言看到的是真实中文文案
const zhDict = JSON.parse(await readFile(new URL('../locales/zh.json', import.meta.url), 'utf8'));
const translateZh = (key, vars) => {
  const tpl = zhDict[key] ?? key;
  if (!vars) return tpl;
  return tpl.replace(/\{(\w+)\}/g, (whole, name) =>
    vars[name] != null ? String(vars[name]) : whole,
  );
};
const source = await readFile(new URL('./agent.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
});
function load(listen = async () => () => {}, invoke = async () => {}, localStorage = { getItem: () => null }) {
  const exports = {};
  vm.runInNewContext(outputText, {
    exports, console, localStorage,
    // settling 看门狗用；unref 让 node --test 进程不被挂起的定时器钉住
    setInterval: (fn, ms) => setInterval(fn, ms).unref(),
    require: (id) => {
      if (id === 'zustand') return require('zustand');
      if (id === '@tauri-apps/api/core') return { invoke };
      if (id === '@tauri-apps/api/event') return { listen };
      if (id === '@/stores/workspace') return { useWorkspaceStore: { getState: () => ({ projects: [] }) } };
      // 双语层：非组件环境取当前语言；测试里回退中文原文
      if (id === '@/lib/i18n')
        return {
          translate: (_lang, key, vars) => translateZh(key, vars),
          useLangStore: { getState: () => ({ lang: 'zh' }) },
        };
      throw new Error(id);
    },
  });
  return exports;
}
test('image preference defaults off, persists explicitly and does not replace the session', () => {
  const values = new Map();
  const storage = { getItem: (key) => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
  const store = load(undefined, undefined, storage).useAgentStore;
  assert.equal(store.getState().imageRecognition, false);
  const id = store.getState().sessionId;
  store.getState().setImageRecognition(true);
  assert.equal(store.getState().sessionId, id);
  assert.equal(load(undefined, undefined, storage).useAgentStore.getState().imageRecognition, true);
  store.getState().setImageRecognition(false);
  assert.equal(load(undefined, undefined, storage).useAgentStore.getState().imageRecognition, false);
});
test('thinking preference defaults on/medium, persists to localStorage with invalid fallback', () => {
  const values = new Map();
  const storage = { getItem: (key) => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
  const store = load(undefined, undefined, storage).useAgentStore;
  assert.equal(store.getState().thinkingEnabled, true);
  assert.equal(store.getState().thinkingEffort, 'medium');
  const id = store.getState().sessionId;
  store.getState().setThinkingEnabled(true);
  store.getState().setThinkingEffort('high');
  assert.equal(store.getState().sessionId, id);
  assert.equal(values.get('astra-agent-thinking'), '1');
  assert.equal(values.get('astra-agent-effort'), 'high');
  const reloaded = load(undefined, undefined, storage).useAgentStore.getState();
  assert.equal(reloaded.thinkingEnabled, true);
  assert.equal(reloaded.thinkingEffort, 'high');
  values.set('astra-agent-effort', 'bogus');
  assert.equal(load(undefined, undefined, storage).useAgentStore.getState().thinkingEffort, 'medium');
});

test('auto mode defaults off, persists, and migrates legacy boolean switch', () => {
  const values = new Map();
  const storage = { getItem: (key) => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
  const store = load(undefined, undefined, storage).useAgentStore;
  assert.equal(store.getState().autoMode, 'off');
  // 旧版布尔开关：开 = 全部放行（all），关 = off
  values.set('astra-agent-autoapprove', '1');
  assert.equal(load(undefined, undefined, storage).useAgentStore.getState().autoMode, 'all');
  values.set('astra-agent-autoapprove', '0');
  assert.equal(load(undefined, undefined, storage).useAgentStore.getState().autoMode, 'off');
  // 新键持久化 + 级别切换（含 invoke 同步）
  const modes = [];
  values.delete('astra-agent-autoapprove');
  const withInvoke = load(undefined, (cmd, args) => {
    if (cmd === 'agent_set_auto_mode') modes.push(args.mode);
    return Promise.resolve();
  }, storage).useAgentStore;
  withInvoke.getState().setAutoMode('workspace');
  assert.equal(withInvoke.getState().autoMode, 'workspace');
  assert.equal(values.get('astra-agent-automode'), 'workspace');
  assert.deepEqual(modes, ['workspace']);
  assert.equal(load(undefined, undefined, storage).useAgentStore.getState().autoMode, 'workspace');
  // 非法值回退 off
  values.set('astra-agent-automode', 'bogus');
  assert.equal(load(undefined, undefined, storage).useAgentStore.getState().autoMode, 'off');
});

const api = load();
const env = (type, sequence = 1, run_id = 'opaque-uuid', extra = {}) => ({
  schema_version: 2, event_id: `event-${sequence}`, timestamp: 123,
  session_id: 's', run_id, sequence, type, ...extra,
});
const state = () => ({ sessionId: 's', entries: [], running: false, status: null,
  activeRunId: null, lastSequence: 0, endedRuns: new Map() });
const pending = () => [
  { kind: 'assistant', text: 'hello', streaming: true },
  { kind: 'thinking', text: 'think' },
  { kind: 'tool', callId: 't', toolName: 'write', argsSummary: '', status: 'running', perm: { state: 'pending', summary: '' } },
  { kind: 'permission', callId: 'p', state: 'pending' },
  { kind: 'question', questionId: 'q' },
  { kind: 'question', questionId: 'answered', answer: '' },
  { kind: 'tool', callId: 'done', status: 'completed' },
];
function assertClosed(entries) {
  assert.equal(entries[0].streaming, false);
  assert.equal(entries[1].done, true);
  assert.equal(entries[2].status, 'interrupted');
  assert.equal(entries[2].perm.state, 'expired');
  assert.equal(entries[3].state, 'expired');
  assert.equal(entries[4].declined, true);
  assert.equal(entries[5].answer, '');
  assert.equal(entries[5].declined, undefined);
  assert.equal(entries[6].status, 'completed');
}
for (const type of ['run_completed', 'run_failed', 'run_cancelled']) {
  test(`${type} closes all live entries without mutating input`, () => {
    const prev = pending();
    assertClosed(api.applyEnvelope(prev, env(type)));
    assert.equal(prev[2].status, 'running');
    const next = api.reduceAgentEvent({ ...state(), running: true, entries: prev }, env(type));
    assert.equal(next.running, false);
    assert.equal(next.status, null);
    assert.equal(api.reduceAgentEvent(next, env('message_delta', 2)), next);
  });
}
test('usage_updated writes optional token fields and survives unrelated events; reset on new chat/load', () => {
  let s = { ...state(), running: true };
  s = api.reduceAgentEvent(s, env('usage_updated', 1, 'r1', { total_tokens: 1234, max_tokens: 8000 }));
  assert.equal(s.usage.input, undefined);
  assert.equal(s.usage.output, undefined);
  assert.equal(s.usage.total, 1234);
  assert.equal(s.usage.max, 8000);
  s = api.reduceAgentEvent(s, env('usage_updated', 2, 'r1'));
  assert.equal(s.usage.input, undefined);
  assert.equal(s.usage.total, undefined);
  s = api.reduceAgentEvent(s, env('usage_updated', 3, 'r1', { input_tokens: 100, output_tokens: 20, total_tokens: 120, max_tokens: 4000 }));
  assert.equal(s.usage.input, 100);
  assert.equal(s.usage.output, 20);
  assert.equal(s.usage.total, 120);
  assert.equal(s.usage.max, 4000);
  s = api.reduceAgentEvent(s, env('message_delta', 4, 'r1', { text: 'x' }));
  assert.equal(s.usage.total, 120);
  const { useAgentStore: store } = load();
  store.setState({ sessionId: 's', usage: { total: 42 } });
  store.getState().startNewChat();
  assert.equal(store.getState().usage, null);
  store.setState({ sessionId: 'x', usage: { total: 7 } });
  store.getState().loadSession({ id: 'y', entries: [] });
  assert.equal(store.getState().usage, null);
});
test('compaction is a notice, preserves run and tools; artifacts pass through', () => {
  let s = { ...state(), running: true, entries: pending() };
  s = api.reduceAgentEvent(s, env('compaction_completed'));
  assert.equal(s.entries.at(-1).kind, 'notice');
  assert.equal(s.running, true);
  assert.equal(s.entries[2].status, 'running');
  const artifacts = [{ id: 'a', kind: 'document', location: 'a.md', preview: 'text' }];
  s = api.reduceAgentEvent(s, env('tool_call_completed', 2, 'opaque-uuid', { tool_call_id: 't', artifacts }));
  assert.equal(s.entries[2].artifacts, artifacts);
});
test('window binds first event, rejects duplicate/out-of-order/foreign events and ended runs', () => {
  let s = api.transitionRun(state(), true, 'analyzing');
  for (const sequence of [0, -1, NaN, 1.5, Infinity]) assert.equal(api.reduceAgentEvent(s, env('message_delta', sequence)), s);
  assert.equal(api.reduceAgentEvent(s, env('message_delta', 1, 'other', { session_id: 'foreign' })), s);
  s = api.reduceAgentEvent(s, env('message_delta', 3, 'opaque-uuid', { text: 'a' }));
  for (const sequence of [1, 2, 3]) assert.equal(api.reduceAgentEvent(s, env('message_delta', sequence)), s);
  assert.equal(api.reduceAgentEvent(s, env('run_failed', 4, 'foreign')), s);
  s = api.reduceAgentEvent(s, env('status_changed', 4, 'opaque-uuid', { status: 'executing_tool' }));
  assert.equal(s.status, 'executing_tool');
  s = api.transitionRun(s, false, 'must-clear');
  assert.equal(s.status, null);
  s = api.transitionRun(s, true, 'analyzing');
  assert.equal(api.reduceAgentEvent(s, env('run_completed', 99)), s);
  s = api.reduceAgentEvent(s, env('message_delta', 1, 'new-uuid', { text: 'new' }));
  assert.equal(s.activeRunId, 'new-uuid');
  assert.equal(s.entries.at(-1).text, 'new');
});
test('history load and explicit stop normalize entries; historical questions cannot invoke', async () => {
  let calls = 0;
  const { useAgentStore: store } = load(undefined, async () => { calls++; });
  store.setState({ sessionId: 's', running: true, activeRunId: 'old', entries: pending() });
  store.getState().setRunState(false, 'bad');
  assertClosed(store.getState().entries);
  store.getState().loadSession({ id: 's', entries: pending() });
  assertClosed(store.getState().entries);
  await store.getState().answerQuestion('q', 'yes');
  assert.equal(calls, 0);
  store.getState().setRunState(true, null);
  assert.equal(api.reduceAgentEvent(store.getState(), env('message_delta', 2, 'old')), store.getState());
  store.getState().startNewChat();
  assert.equal(store.getState().running, true);
  store.getState().setRunState(false, null);
  store.getState().startNewChat();
  assert.equal(store.getState().running, false);
});
function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}
async function harness(invoke = async () => []) {
  const callbacks = new Map();
  const api = load(async (name, callback) => {
    callbacks.set(name, callback);
    return () => callbacks.delete(name);
  }, invoke);
  await api.ensureAgentListeners();
  api.useAgentStore.setState({ sessionId: 's' });
  return { ...api, store: api.useAgentStore, emit: (name, payload) => callbacks.get(name)({ payload }) };
}

for (const type of ['run_completed', 'run_failed', 'run_cancelled']) {
  test(`${type} waits for host barrier and blocks session operations and late events`, async () => {
    const commands = [];
    const { store, emit } = await harness(async (command) => { commands.push(command); return []; });
    store.getState().setRunState(true, 'analyzing');
    store.setState({ entries: pending() });
    emit('agent-event', env(type));
    const entries = store.getState().entries;
    assertClosed(entries);
    assert.equal(store.getState().status, 'persisting');
    await store.getState().newChat();
    await store.getState().deleteSession('s');
    store.getState().startNewChat();
    store.getState().loadSession({ id: 'other', entries: [] });
    await store.getState().answerQuestion('q', 'yes');
    emit('agent-event', env('message_delta', 9, 'unseen-run', { text: 'late' }));
    emit('agent-question', { session_id: 's', question_id: 'late' });
    emit('agent-run-settled', { session_id: 'foreign', persistence_error: null });
    assert.equal(store.getState().running, true);
    assert.equal(store.getState().sessionId, 's');
    assert.equal(store.getState().entries, entries);
    assert.equal(commands.length, 0);
    emit('agent-run-settled', { session_id: 's', persistence_error: 'disk full' });
    assert.equal(store.getState().running, false);
    assert.match(store.getState().error, /保存失败.*disk full/);
    store.getState().setError('');
    assert.match(store.getState().error, /disk full/);
    store.getState().setRunState(true, 'analyzing');
    emit('agent-event', env('message_delta', 1, 'next-run', { text: 'retry' }));
    assert.equal(store.getState().activeRunId, 'next-run');
    emit('agent-event', env('run_completed', 2, 'next-run'));
    emit('agent-run-settled', { session_id: 's', persistence_error: null });
    assert.equal(store.getState().error, '');
    assert.equal(store.getState().persistenceErrors.s, undefined);
  });
}

test('new chat awaits reset, locks concurrent operations, and retains session on failure', async () => {
  const reset = deferred();
  const calls = [];
  const { store } = await harness(async (command) => {
    calls.push(command);
    if (command === 'agent_reset_session') return reset.promise;
    return [];
  });
  store.setState({ input: 'draft' });
  const task = store.getState().newChat();
  await Promise.resolve();
  assert.equal(store.getState().sessionBusy, true);
  assert.equal(store.getState().sessionId, 's');
  await store.getState().newChat();
  await store.getState().deleteSession('s');
  reset.reject(new Error('unsaved suffix'));
  await task;
  assert.equal(store.getState().sessionId, 's');
  assert.equal(store.getState().input, 'draft');
  assert.equal(store.getState().sessionBusy, false);
  assert.match(store.getState().error, /新对话失败.*unsaved suffix/);
  assert.deepEqual(calls, ['agent_reset_session']);
});

test('new chat saves UI then awaits reset before switching', async () => {
  const reset = deferred();
  const calls = [];
  const { store } = await harness(async (command) => {
    calls.push(command);
    if (command === 'agent_reset_session') return reset.promise;
    return [];
  });
  store.setState({ entries: [{ kind: 'user', text: 'hi' }] });
  const task = store.getState().newChat();
  await new Promise(setImmediate);
  assert.deepEqual(calls, ['save_agent_session', 'list_agent_sessions', 'agent_reset_session']);
  assert.equal(store.getState().sessionId, 's');
  reset.resolve();
  await task;
  assert.notEqual(store.getState().sessionId, 's');
});

for (const fails of [false, true]) {
  test(`delete awaits backend and never resets; failure=${fails}`, async () => {
    const deletion = deferred();
    const calls = [];
    const { store } = await harness(async (command) => {
      calls.push(command);
      if (command === 'delete_agent_session') return deletion.promise;
      return [];
    });
    const task = store.getState().deleteSession('s');
    assert.equal(store.getState().sessionId, 's');
    assert.equal(store.getState().sessionBusy, true);
    if (fails) deletion.reject(new Error('delete failed'));
    else deletion.resolve();
    await task;
    assert.equal(calls.includes('agent_reset_session'), false);
    assert.equal(store.getState().sessionId === 's', fails);
    assert.equal(store.getState().sessionBusy, false);
    if (fails) assert.match(store.getState().error, /删除会话失败/);
  });
}

test('UI save failure prevents reset and session switch', async () => {
  const calls = [];
  const { store } = await harness(async (command) => {
    calls.push(command);
    if (command === 'save_agent_session') throw new Error('JSON write failed');
    return [];
  });
  store.setState({ entries: [{ kind: 'user', text: 'keep me' }] });
  await store.getState().newChat();
  assert.deepEqual(calls, ['save_agent_session']);
  assert.equal(store.getState().sessionId, 's');
  assert.equal(store.getState().entries[0].text, 'keep me');
  assert.match(store.getState().error, /JSON write failed/);
});

test('partial listener registration cannot consume SDK or host events', async () => {
  const last = deferred();
  const callbacks = new Map();
  let removals = 0;
  const { ensureAgentListeners, useAgentStore: store } = load(async (name, callback) => {
    callbacks.set(name, callback);
    if (name === 'agent-run-settled') return last.promise;
    return () => { removals++; };
  });
  store.setState({ sessionId: 's', running: true });
  const task = ensureAgentListeners();
  await Promise.resolve();
  callbacks.get('agent-event')({ payload: env('run_completed') });
  callbacks.get('agent-run-settled')({ payload: { session_id: 's', persistence_error: 'not ready' } });
  assert.equal(store.getState().running, true);
  assert.equal(store.getState().settling, false);
  assert.equal(store.getState().error, '');
  last.reject(new Error('failed'));
  await assert.rejects(task, /监听注册失败/);
  assert.equal(removals, 3);
});

test('status recovers missed settlement, retained errors and successful retry', async () => {
  let result = { running: false, session_id: null, running_sessions: [], persistence_errors: { s: 'write failed' } };
  const { store, refreshAgentStatus } = await harness(async (command) => command === 'agent_status' ? result : []);
  store.getState().setRunState(true, 'analyzing');
  await refreshAgentStatus();
  assert.equal(store.getState().running, false);
  assert.match(store.getState().error, /write failed/);
  result = { running: false, session_id: null, running_sessions: [], persistence_errors: {} };
  await refreshAgentStatus();
  assert.equal(store.getState().error, '');
});

test('stale status cannot release a new run or overwrite settlement errors', async () => {
  let response = deferred();
  const { store, emit, refreshAgentStatus } = await harness(async (command) => command === 'agent_status' ? response.promise : []);
  const old = refreshAgentStatus();
  store.getState().setRunState(true, 'analyzing');
  response.resolve({ running: false, session_id: null, running_sessions: [], persistence_errors: {} });
  await old;
  assert.equal(store.getState().running, true);
  response = deferred();
  const beforeSettlement = refreshAgentStatus();
  emit('agent-run-settled', { session_id: 's', persistence_error: 'new failure' });
  response.resolve({ running: true, session_id: 's', running_sessions: ['s'], persistence_errors: {} });
  await beforeSettlement;
  assert.equal(store.getState().running, false);
  assert.match(store.getState().error, /new failure/);
});

test('latest status request wins; recovered host parks into a tab and waits for barrier', async () => {
  const first = deferred(), second = deferred();
  let count = 0;
  const { store, emit, refreshAgentStatus } = await harness(async () => (++count === 1 ? first.promise : second.promise));
  store.setState({ sessionId: 's' });
  const one = refreshAgentStatus(), two = refreshAgentStatus();
  second.resolve({ running: true, session_id: 'recovered', running_sessions: ['recovered'], persistence_errors: {} });
  await two;
  // 最新请求生效：未知运行中会话进驻留并开 tab，flat 不被劫持
  assert.equal(store.getState().sessionId, 's');
  assert.equal(store.getState().parked.recovered.running, true);
  assert.equal(store.getState().parked.recovered.settling, true);
  assert.ok(store.getState().openTabs.includes('recovered'));
  first.resolve({ running: false, session_id: null, running_sessions: [], persistence_errors: {} });
  await one;
  // 过期请求被丢弃：不劫持 flat 也不误结算驻留会话
  assert.equal(store.getState().sessionId, 's');
  assert.equal(store.getState().parked.recovered.running, true);
  emit('agent-run-settled', { session_id: 'recovered', persistence_error: null });
  assert.equal(store.getState().parked.recovered.running, false);
  assert.equal(store.getState().running, false);
});

test('long streams preserve historical entry identity and every token through terminal', () => {
  const history = Array.from({ length: 100 }, () => ({ kind: 'assistant', text: 'history', streaming: false }));
  let s = { ...state(), running: true, entries: history };
  for (let sequence = 1; sequence <= 1000; sequence++) {
    s = api.reduceAgentEvent(s, env('message_delta', sequence, 'stream', { text: 'x' }));
    for (let i = 0; i < history.length; i++) assert.equal(s.entries[i], history[i]);
  }
  s = api.reduceAgentEvent(s, env('run_completed', 1001, 'stream'));
  assert.equal(s.entries[100].text, 'x'.repeat(1000));
  assert.equal(s.entries[100].streaming, false);
});

test('thinking completion keeps unrelated entries stable, including on status events', () => {
  const stable = { kind: 'assistant', text: 'done', streaming: false };
  const prev = [stable, { kind: 'thinking', text: 'thinking' }];
  const next = api.applyEnvelope(prev, env('status_changed'));
  assert.equal(next[0], stable);
  assert.equal(next[1].done, true);
  assert.equal(prev[1].done, undefined);
  assert.equal(api.applyEnvelope(next, env('status_changed', 2)), next);
});

for (const failed of ['agent-event', 'agent-question', 'agent-run-settled']) {
  test(`listeners share promise, rollback ${failed} failure, retry and dedupe terminal persistence`, async () => {
    const callbacks = new Map();
    let fail = true;
    let registrations = 0;
    let removals = 0;
    let saves = 0;
    const { ensureAgentListeners, useAgentStore: store } = load(async (name, callback) => {
      registrations++;
      if (fail && name === failed) throw new Error('registration failed');
      callbacks.set(name, callback);
      return () => { removals++; callbacks.delete(name); };
    }, async (command) => { if (command === 'save_agent_session') saves++; return []; });
    const first = ensureAgentListeners();
    assert.equal(first, ensureAgentListeners());
    await assert.rejects(first, /监听注册失败/);
    assert.equal(registrations, 4);
    assert.equal(removals, 3);
    fail = false;
    await ensureAgentListeners();
    await ensureAgentListeners();
    assert.equal(registrations, 8);
    store.setState({ sessionId: 's' });
    store.getState().setRunState(true, null);
    callbacks.get('agent-question')({ payload: { session_id: 'foreign', question_id: 'bad' } });
    assert.equal(store.getState().entries.length, 0);
    callbacks.get('agent-event')({ payload: env('message_delta', 1, 'uuid', { text: 'hello' }) });
    const terminal = { payload: env('run_completed', 2, 'uuid') };
    callbacks.get('agent-event')(terminal);
    callbacks.get('agent-event')(terminal);
    callbacks.get('agent-question')({ payload: { session_id: 's', question_id: 'late' } });
    assert.equal(saves, 0);
    assert.equal(store.getState().running, true);
    assert.equal(store.getState().settling, true);
    assert.equal(store.getState().status, 'persisting');
    callbacks.get('agent-event')({ payload: env('message_delta', 1, 'different-run', { text: 'late' }) });
    assert.equal(store.getState().entries.length, 1);
    const settled = { payload: { session_id: 's', persistence_error: null } };
    callbacks.get('agent-run-settled')(settled);
    callbacks.get('agent-run-settled')(settled);
    assert.equal(store.getState().running, false);
    assert.equal(store.getState().settling, false);
    assert.equal(saves, 1);
  });
}

// ===== 多会话（S0）：tab 驻留、事件路由、关闭保护、LRU、草稿语义 =====

test('multi-session: newTab parks current, activate restores zero-rebuild, empty draft tab is discarded', async () => {
  const { store } = await harness();
  const entries = [{ kind: 'user', text: 'hi' }, { kind: 'assistant', text: 'yo', streaming: true }];
  store.setState({ sessionId: 's', openTabs: ['s'], activeTabId: 's', projectPath: '/proj', input: 'partial' });
  // 空草稿上 newTab 是 no-op，不会堆积重复草稿 tab
  store.getState().newTab();
  assert.equal(store.getState().sessionId, 's');
  assert.deepEqual([...store.getState().openTabs], ['s']);
  // 有内容后 newTab：驻留当前 + 新草稿 tab（继承项目绑定）
  store.setState({ entries });
  store.getState().newTab();
  const draftId = store.getState().sessionId;
  assert.notEqual(draftId, 's');
  assert.equal(store.getState().isDraft, true);
  assert.equal(store.getState().entries.length, 0);
  assert.equal(store.getState().projectPath, '/proj');
  assert.deepEqual([...store.getState().openTabs], ['s', draftId]);
  assert.equal(store.getState().parked.s.entries, entries);
  assert.equal(store.getState().parked.s.input, 'partial');
  // 切回：零重建（entries 同引用）、驻留槽清空，空草稿 tab 被顶替丢弃
  store.getState().setTabActive('s');
  assert.equal(store.getState().sessionId, 's');
  assert.equal(store.getState().entries, entries);
  assert.equal(store.getState().input, 'partial');
  assert.equal(store.getState().parked.s, undefined);
  assert.equal(store.getState().activeTabId, 's');
  assert.deepEqual([...store.getState().openTabs], ['s']);
});

test('multi-session: events and questions route to parked sessions; terminal waits for barrier', async () => {
  const { store, emit } = await harness();
  store.setState({ sessionId: 's', openTabs: ['s'], activeTabId: 's', entries: [{ kind: 'user', text: 'hi' }], running: true, status: 'analyzing' });
  store.getState().newTab();
  assert.notEqual(store.getState().sessionId, 's');
  assert.equal(store.getState().parked.s.running, true);
  emit('agent-event', env('message_delta', 1, 'run-1', { text: 'streamed' }));
  assert.equal(store.getState().parked.s.entries.at(-1).text, 'streamed');
  assert.equal(store.getState().entries.length, 0);
  emit('agent-question', { session_id: 's', question_id: 'q1', question: '继续?', options: ['是'], allow_free_text: false });
  assert.equal(store.getState().parked.s.entries.at(-1).kind, 'question');
  emit('agent-event', env('run_completed', 2, 'run-1'));
  assert.equal(store.getState().parked.s.running, true);
  assert.equal(store.getState().parked.s.settling, true);
  emit('agent-run-settled', { session_id: 's', persistence_error: null });
  assert.equal(store.getState().parked.s.running, false);
  // 切回零重建：流式文本与已闭环的条目都在（run_completed 追加了 terminal 条目）
  store.getState().setTabActive('s');
  assert.equal(store.getState().sessionId, 's');
  assert.equal(store.getState().entries.at(-3).text, 'streamed');
  assert.equal(store.getState().entries.at(-2).kind, 'question');
  assert.equal(store.getState().entries.at(-1).kind, 'terminal');
});

test('multi-session: closeTab saves and frees backend; running tabs refuse close', async () => {
  const calls = [];
  const { store } = await harness(async (command) => { calls.push(command); return []; });
  store.setState({ sessionId: 's', openTabs: ['s'], activeTabId: 's', entries: [{ kind: 'user', text: 'hi' }], running: true });
  store.getState().newTab();
  const draftId = store.getState().sessionId;
  assert.equal(store.getState().closeTab('s'), false);
  assert.equal(calls.includes('save_agent_session'), false);
  store.setState((s) => ({ parked: { ...s.parked, s: { ...s.parked.s, running: false, settling: false } } }));
  assert.equal(store.getState().closeTab('s'), true);
  assert.equal(store.getState().openTabs.includes('s'), false);
  assert.equal(store.getState().parked.s, undefined);
  assert.ok(calls.includes('save_agent_session'));
  assert.ok(calls.includes('agent_reset_session'));
  assert.equal(store.getState().sessionId, draftId);
  // flat 运行中拒绝关闭；settling 同理
  store.setState({ running: true, entries: [{ kind: 'user', text: 'x' }] });
  assert.equal(store.getState().closeTab(draftId), false);
  store.setState({ running: false, settling: true });
  assert.equal(store.getState().closeTab(draftId), false);
  store.setState({ settling: false });
  // 最后一个 tab：重置为保留项目绑定的全新草稿，且不出 tab（隐式草稿）
  store.setState({ projectPath: '/keep' });
  assert.equal(store.getState().closeTab(draftId), true);
  assert.equal(store.getState().isDraft, true);
  assert.equal(store.getState().entries.length, 0);
  assert.equal(store.getState().projectPath, '/keep');
  assert.deepEqual([...store.getState().openTabs], []);
  assert.equal(store.getState().activeTabId, null);
});

test('multi-session: LRU evicts idle parked tabs beyond cap, protecting running and pending', async () => {
  const { store } = await harness();
  const mk = (id, lastActive, extra = {}) => ({
    sessionId: id, isDraft: false, entries: [{ kind: 'user', text: `t-${id}` }], input: '',
    running: false, settling: false, status: null, activeRunId: null, lastSequence: 0,
    endedRuns: new Map(), projectPath: '', usage: null, error: '', lastActive, ...extra,
  });
  const parked = {};
  const tabs = [];
  for (let i = 0; i < 8; i++) {
    parked[`p${i}`] = mk(`p${i}`, i);
    tabs.push(`p${i}`);
  }
  // p0 虽最老但运行中受保护；p7 有待决策卡受保护
  parked.p0 = mk('p0', 0, { running: true });
  parked.p7 = mk('p7', 7, { entries: [{ kind: 'question', questionId: 'q', question: '?', options: [], allowFreeText: false }] });
  store.setState({ sessionId: 's', entries: [{ kind: 'user', text: 'base' }], parked, openTabs: [...tabs, 's'], activeTabId: 's' });
  store.getState().newTab();
  const st = store.getState();
  // 驱逐的是可清理的最老会话 p1、p2（p0 运行中、p7 待决策）
  assert.equal(st.parked.p1, undefined);
  assert.equal(st.parked.p2, undefined);
  assert.ok(st.parked.p0.running);
  assert.ok(st.parked.p7);
  assert.ok(st.openTabs.includes('p0'));
  assert.ok(st.openTabs.includes('p7'));
  assert.equal(st.openTabs.length, 8);
  assert.equal(st.parked.s.entries[0].text, 'base');
});

test('multi-session: draft semantics, openDraftForProject and activateSession from history', async () => {
  const { store } = await harness();
  assert.equal(store.getState().isDraft, true);
  // 新打开：隐式草稿默认无 tab；点 + 后同一会话转正出 tab
  assert.deepEqual([...store.getState().openTabs], []);
  assert.equal(store.getState().activeTabId, null);
  store.getState().newTab();
  assert.deepEqual([...store.getState().openTabs], [store.getState().sessionId]);
  assert.equal(store.getState().activeTabId, store.getState().sessionId);
  store.getState().pushUser('hello');
  assert.equal(store.getState().isDraft, false);
  store.getState().openDraftForProject('/tmp/proj');
  assert.equal(store.getState().projectPath, '/tmp/proj');
  assert.equal(store.getState().isDraft, true);
  assert.equal(store.getState().entries.length, 0);
  // 空草稿上再次打开：只改绑，不新增 tab
  const tabsBefore = store.getState().openTabs.length;
  store.getState().openDraftForProject('/tmp/proj2');
  assert.equal(store.getState().projectPath, '/tmp/proj2');
  assert.equal(store.getState().openTabs.length, tabsBefore);
  // 非空会话上打开：新草稿 tab + 改绑
  store.getState().pushUser('work');
  store.getState().openDraftForProject('/tmp/other');
  assert.equal(store.getState().projectPath, '/tmp/other');
  assert.equal(store.getState().isDraft, true);
  assert.equal(store.getState().openTabs.length, tabsBefore + 1);
  // 历史会话激活：meta 不在列表也能换入
  store.getState().activateSession({
    id: 'h1', entries: [{ kind: 'user', text: 'hist' }], project_path: '/p',
    project_name: 'P', title: 'T', created_at: 1, updated_at: 2,
  });
  assert.equal(store.getState().sessionId, 'h1');
  assert.equal(store.getState().entries[0].text, 'hist');
  assert.equal(store.getState().isDraft, false);
  assert.ok(store.getState().openTabs.includes('h1'));
});

test('message queue: enqueue appends to session sub-queue, remove deletes, front inserts at head', () => {
  const store = load().useAgentStore;
  const sid = store.getState().sessionId;
  assert.equal(store.getState().queue.length, 0);
  store.getState().enqueueMessage('/demo 任务一', '任务一', 'demo');
  store.getState().enqueueMessage('任务二', '任务二', null);
  store.getState().enqueueMessage('任务三', '任务三', null);
  let queue = store.getState().queue;
  assert.equal(queue.length, 3);
  assert.equal(queue[0].sessionId, sid);
  assert.equal(queue[0].skill, 'demo');
  assert.equal(queue[0].raw, '/demo 任务一');
  assert.equal(queue[0].text, '任务一');
  // front：插到同会话子队首
  store.getState().enqueueMessage('插队', '插队', null, { front: true });
  queue = store.getState().queue;
  assert.equal(queue.length, 4);
  assert.equal(queue[0].text, '插队');
  // nextQueuedFor：取指定会话队首
  const head = api.nextQueuedFor(store.getState().queue, sid);
  assert.equal(head.text, '插队');
  assert.equal(api.nextQueuedFor(store.getState().queue, 'no-such-session'), null);
  // removeQueued：按 id 删除
  store.getState().removeQueued(queue[0].id);
  queue = store.getState().queue;
  assert.equal(queue.length, 3);
  assert.equal(queue[0].text, '任务一');
});

test('message queue: reorderQueued moves an item before/after a target and never crosses sessions', () => {
  const store = load().useAgentStore;
  store.getState().enqueueMessage('一', '一', null);
  store.getState().enqueueMessage('二', '二', null);
  store.getState().enqueueMessage('三', '三', null);
  const texts = () => store.getState().queue.map((q) => q.text).join('|');
  const idOf = (text) => store.getState().queue.find((q) => q.text === text).id;
  // vm 沙箱里的数组跨 realm，deepEqual（strict）会比原型，故用 join 比较
  assert.equal(texts(), '一|二|三');
  // 把「一」拖到「三」之后
  store.getState().reorderQueued(idOf('一'), idOf('三'), true);
  assert.equal(texts(), '二|三|一');
  // 再把「一」拖回「二」之前
  store.getState().reorderQueued(idOf('一'), idOf('二'), false);
  assert.equal(texts(), '一|二|三');
  // 把「一」拖到「二」之后
  store.getState().reorderQueued(idOf('一'), idOf('二'), true);
  assert.equal(texts(), '二|一|三');
  // 拖到自己身上 / 未知目标：不变
  store.getState().reorderQueued(idOf('一'), idOf('一'), true);
  assert.equal(texts(), '二|一|三');
  store.getState().reorderQueued(idOf('一'), 'no-such-id', true);
  assert.equal(texts(), '二|一|三');
  // 跨会话拖拽 = 无效动作（其他会话的排队不属于本次排序）
  const foreign = { id: 'other-1', raw: '别人的', text: '别人的', skill: null, sessionId: 'other-session' };
  store.setState({ queue: [store.getState().queue[0], foreign, store.getState().queue[1]] });
  assert.equal(texts(), '二|别人的|一');
  store.getState().reorderQueued(idOf('一'), 'other-1', false);
  assert.equal(texts(), '二|别人的|一');
  // 同会话排序时其他会话项保持自己的相对顺序
  store.getState().reorderQueued(idOf('一'), idOf('二'), true);
  assert.equal(texts(), '二|一|别人的');
});

test('message queue: deleting or closing a session drops its queued messages', async () => {
  const mod = load(
    async () => () => {},
    async (cmd) => (cmd === 'list_agent_sessions' ? [] : null),
  ).useAgentStore;
  const first = mod.getState().sessionId;
  mod.getState().enqueueMessage('任务一', '任务一', null);
  // 删除当前会话：转正为新草稿，旧会话的排队消息被清
  await mod.getState().deleteSession(first);
  assert.equal(mod.getState().queue.length, 0);
  // 关闭最后一个 tab：重置为隐式草稿，该会话排队消息一并丢弃
  mod.getState().enqueueMessage('任务二', '任务二', null);
  assert.equal(mod.getState().queue.length, 1);
  mod.getState().closeTab(mod.getState().sessionId);
  assert.equal(mod.getState().queue.length, 0);
});

test('multimodal: pushUser and enqueueMessage carry attached images', () => {
  const store = load().useAgentStore;
  const img = { data: 'aGk=', width: 1, height: 1 };
  // 无图时不写 images 字段：旧会话 JSON 形状不变
  store.getState().pushUser('纯文本');
  const plain = store.getState().entries.at(-1);
  assert.equal(plain.kind, 'user');
  assert.ok(!('images' in plain));
  // 纯图片消息合法（文本为空）
  store.getState().pushUser('', [img]);
  const withImg = store.getState().entries.at(-1);
  assert.deepEqual(withImg.images, [img]);
  assert.equal(withImg.text, '');
  // 排队消息同样携带附图，出队续发时可达 doSend
  store.getState().enqueueMessage('排队', '排队', null, undefined, [img]);
  const queued = store.getState().queue.at(-1);
  assert.deepEqual(queued.images, [img]);
  // 无图排队不写字段
  store.getState().enqueueMessage('排队2', '排队2', null);
  assert.ok(!('images' in store.getState().queue.at(-1)));
});

test('sender: pushUser and enqueueMessage carry device name for mobile-bridge multi-device', () => {
  const store = load().useAgentStore;
  // 桌面本机发送不写 sender：旧会话 JSON 形状不变
  store.getState().pushUser('本机消息');
  const local = store.getState().entries.at(-1);
  assert.ok(!('sender' in local));
  // 手机遥控发送带 sender，落盘后随 /api/session 共享给所有设备
  store.getState().pushUser('手机消息', undefined, '乙');
  const remote = store.getState().entries.at(-1);
  assert.equal(remote.sender, '乙');
  // 队列同样携带 sender，续发时经 doSend → pushUser 带入对话流
  store.getState().enqueueMessage('排队甲', '排队甲', null, { sender: '丙' });
  const queued = store.getState().queue.at(-1);
  assert.equal(queued.sender, '丙');
  // 无 sender 的排队不写字段
  store.getState().enqueueMessage('排队乙', '排队乙', null);
  assert.ok(!('sender' in store.getState().queue.at(-1)));
});

test('archiveSession calls agent_archive_session and refreshes; failure surfaces in error', async () => {
  const commands = [];
  let failArchive = false;
  const { store } = await harness(async (command) => {
    commands.push(command);
    if (command === 'agent_archive_session' && failArchive) throw new Error('disk full');
    return [];
  });
  await store.getState().archiveSession('s', true);
  assert.deepEqual(commands, ['agent_archive_session', 'list_agent_sessions']);
  assert.equal(store.getState().error, '');
  // 失败（归档与取消归档同提示前缀）不阻断，错误进全局 error
  failArchive = true;
  await store.getState().archiveSession('s', true);
  assert.match(store.getState().error, /归档失败.*disk full/);
  await store.getState().archiveSession('s', false);
  assert.match(store.getState().error, /取消归档失败.*disk full/);
});

// ===== 文件变更卡片（FileChanges）：Run 终态从工具 artifacts 聚合宿主事实 =====
const fileArtifact = (path, mode, insertions, deletions, extraMeta = {}) => ({
  id: `a-${path}-${mode}`,
  kind: 'file_change',
  location: path,
  metadata: { mode, insertions, deletions, ...extraMeta },
});

function fileRunState() {
  let s = { ...state(), running: true, entries: [] };
  const drive = (type, sequence, extra = {}) => {
    s = api.reduceAgentEvent(s, env(type, sequence, 'run-1', extra));
  };
  const startTool = (callId, toolName, sequence) =>
    drive('tool_call_started', sequence, { tool_call_id: callId, tool_name: toolName, args_summary: '' });
  const completeTool = (callId, artifacts, sequence) =>
    drive('tool_call_completed', sequence, { tool_call_id: callId, artifacts });
  return { get: () => s, drive, startTool, completeTool };
}

test('run_completed aggregates file artifacts into a file_changes card (host facts)', () => {
  const f = fileRunState();
  f.startTool('t1', 'write_file', 1);
  f.completeTool('t1', [fileArtifact('src/new.rs', 'create', 35, 0)], 2);
  f.startTool('t2', 'edit_file', 3);
  f.completeTool('t2', [fileArtifact('src/agent.rs', 'edit', 18, 4)], 4);
  f.drive('run_completed', 5);
  const entries = f.get().entries;
  const card = entries.find((e) => e.kind === 'file_changes');
  assert.ok(card, 'run with file changes should append a card');
  assert.equal(card.runId, 'run-1');
  assert.deepEqual([...card.files.map((x) => [x.path, x.kind, x.insertions, x.deletions])], [
    ['src/new.rs', 'created', 35, 0],
    ['src/agent.rs', 'modified', 18, 4],
  ]);
});

test('same path merged across tools: kind takes the last, line counts accumulate', () => {
  const f = fileRunState();
  f.startTool('t1', 'write_file', 1);
  f.completeTool('t1', [fileArtifact('a.ts', 'create', 10, 0)], 2);
  f.startTool('t2', 'edit_file', 3);
  f.completeTool('t2', [fileArtifact('a.ts', 'edit', 3, 2)], 4);
  f.startTool('t3', 'edit_file', 5);
  f.completeTool('t3', [fileArtifact('a.ts', 'edit', 1, 1)], 6);
  f.drive('run_completed', 7);
  const card = f.get().entries.find((e) => e.kind === 'file_changes');
  assert.equal(card.files.length, 1);
  assert.equal(card.files[0].kind, 'modified');
  assert.equal(card.files[0].insertions, 14);
  assert.equal(card.files[0].deletions, 3);
});

test('failed run keeps its file card but does not append a terminal entry; cancelled run stays silent', () => {
  const failed = fileRunState();
  failed.startTool('t1', 'edit_file', 1);
  failed.completeTool('t1', [fileArtifact('x.rs', 'edit', 5, 1)], 2);
  failed.drive('run_failed', 3, { error: 'boom' });
  const failedEntries = failed.get().entries;
  assert.equal(failedEntries.find((e) => e.kind === 'file_changes').files.length, 1);
  assert.ok(
    !failedEntries.some((e) => e.kind === 'terminal'),
    'run_failed should not append a terminal entry (errors live in the dock banner, not the flow)',
  );

  const cancelled = fileRunState();
  cancelled.startTool('t1', 'edit_file', 1);
  cancelled.completeTool('t1', [fileArtifact('x.rs', 'edit', 5, 1)], 2);
  cancelled.drive('run_cancelled', 3);
  assert.ok(!cancelled.get().entries.some((e) => e.kind === 'file_changes'));
});

test('run_failed sets runError banner via listener; run_completed clears it', async () => {
  const { store, emit } = await harness();
  assert.equal(store.getState().runError, null);
  store.getState().setRunState(true, 'analyzing');
  emit('agent-event', env('run_failed', 1, 'run-1', { error: 'boom' }));
  assert.equal(store.getState().runError, 'boom');
  emit('agent-run-settled', { session_id: 's', persistence_error: null });
  store.getState().setRunState(true, 'analyzing');
  emit('agent-event', env('run_completed', 2, 'run-2'));
  assert.equal(store.getState().runError, null);
  emit('agent-run-settled', { session_id: 's', persistence_error: null });
  assert.equal(store.getState().runError, null);
});

test('no file artifacts: no card, and non-file artifacts are ignored', () => {
  const f = fileRunState();
  f.startTool('t1', 'read_file', 1);
  f.completeTool('t1', [{ id: 'a', kind: 'document', location: 'doc.md' }], 2);
  f.drive('run_completed', 3);
  assert.ok(!f.get().entries.some((e) => e.kind === 'file_changes'));

  const moved = fileRunState();
  moved.startTool('t1', 'move_path', 1);
  moved.completeTool('t1', [fileArtifact('b.ts', 'move', 0, 0, { from: 'a.ts' })], 2);
  moved.drive('run_completed', 3);
  const card = moved.get().entries.find((e) => e.kind === 'file_changes');
  assert.equal(card.files[0].kind, 'moved');
  assert.equal(card.files[0].from, 'a.ts');
});

test('collectFileChanges is a pure export usable without events', () => {
  const entries = [
    { kind: 'tool', callId: 't', toolName: 'write_file', status: 'completed', runId: 'r1',
      artifacts: [fileArtifact('p1', 'create', 2, 0)] },
    { kind: 'tool', callId: 't2', toolName: 'edit_file', status: 'failed', runId: 'r1',
      artifacts: [fileArtifact('p2', 'edit', 9, 9)] },
  ];
  const files = api.collectFileChanges(entries, 'r1');
  assert.deepEqual([...files.map((x) => x.path)], ['p1']);
});
