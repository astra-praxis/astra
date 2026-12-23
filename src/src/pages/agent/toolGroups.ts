/**
 * FE-1 工具调用语义分组与待处理提示纯逻辑：
 * - 只读/探索类且已成功完成、无权限卡、无文件变更产物的连续工具调用（>=2 条）合并为可折叠的「探索阶段」分组
 * - 文件修改、Shell、权限审批、报错、运行中、用户提问一律保持展开，绝不误折
 * - 统一收集待处理权限授权与待回答问题，并建立 entryIndex → displayIndex 映射供导轨与吸顶栏精准跳转
 */
import type { Entry } from '@/stores/agent';

export type PermissionScope = 'once' | 'session' | 'project';

export type ToolEntryItem = Extract<Entry, { kind: 'tool' }>;

export type ToolSemanticKind = 'term' | 'edit' | 'read' | 'memory' | 'misc';

export function toolKindOf(name: string): ToolSemanticKind {
  const n = name.toLowerCase();
  if (
    n.includes('shell') ||
    n.includes('exec') ||
    n.includes('command') ||
    n.includes('terminal') ||
    n.includes('task') ||
    n.includes('run_command') ||
    n.includes('build_docx')
  ) {
    // 只读状态查询仍归类为 read（如 shell_status / task_status / task_result）
    if (n.endsWith('_status') || n.endsWith('_result')) return 'read';
    return 'term';
  }
  if (
    n.includes('write') ||
    n.includes('edit') ||
    n.includes('patch') ||
    n.includes('append') ||
    n.includes('create_file') ||
    n.includes('create_directory') ||
    n.includes('copy_path') ||
    n.includes('move_path') ||
    n.includes('undo_edit')
  ) {
    return 'edit';
  }
  if (
    n.includes('read') ||
    n.includes('list') ||
    n.includes('grep') ||
    n.includes('find') ||
    n.includes('search') ||
    n.includes('fetch') ||
    n.includes('open') ||
    n.includes('show') ||
    n.includes('get') ||
    n.includes('extract_document')
  ) {
    return 'read';
  }
  if (
    n.includes('memory') ||
    n.includes('remember') ||
    n.includes('chunk') ||
    n.includes('embed') ||
    n.includes('checkpoint')
  ) {
    return 'memory';
  }
  return 'misc';
}

const FILE_CHANGE_ARTIFACT_KINDS = new Set(['file_change', 'file_created', 'file_modified']);

/**
 * 判断一条工具条目是否允许折入「探索阶段」分组：
 * 不仅看工具名称，还必须同时满足：
 * 1. 只读/探索语义（不含 fetch 外部网络访问，不含写/命令/记忆写工具）
 * 2. 已正常完成（running / failed / denied / interrupted 一律展开）
 * 3. 无内嵌权限审批记录
 * 4. 未产生文件变更产物或图片输出
 */
export function isCollapsibleReadTool(entry: Entry): entry is ToolEntryItem {
  if (entry.kind !== 'tool') return false;
  if (entry.status !== 'completed') return false;
  if (entry.perm) return false;
  if (entry.images && entry.images.length > 0) return false;
  if (entry.artifacts?.some((a) => FILE_CHANGE_ARTIFACT_KINDS.has(a.kind))) return false;
  const lower = entry.toolName.toLowerCase();
  if (lower.includes('fetch')) return false;
  return toolKindOf(entry.toolName) === 'read';
}

export interface ExplorationGroupStats {
  readFiles: number;
  searches: number;
  listings: number;
  others: number;
}

export function summarizeExplorationGroup(tools: ToolEntryItem[]): ExplorationGroupStats {
  const stats: ExplorationGroupStats = { readFiles: 0, searches: 0, listings: 0, others: 0 };
  for (const t of tools) {
    const n = t.toolName.toLowerCase();
    if (n.includes('read') || n.includes('extract_document') || n.includes('open')) {
      stats.readFiles += 1;
    } else if (n.includes('grep') || n.includes('search') || n.includes('find')) {
      stats.searches += 1;
    } else if (n.includes('list')) {
      stats.listings += 1;
    } else {
      stats.others += 1;
    }
  }
  return stats;
}

/**
 * 为工具卡片头部提取单行关键摘要（文件名 / 命令 / 检索词），
 * 让文件修改和 Shell 执行在不展开正文的情况下也能直接看出做了什么。
 */
export function toolHeadlineSummary(entry: ToolEntryItem): string {
  const args = entry.args;
  if (args) {
    const pathVal =
      (typeof args.path === 'string' && args.path) ||
      (typeof args.file_path === 'string' && args.file_path) ||
      (typeof args.to === 'string' && args.to) ||
      (typeof args.output === 'string' && args.output);
    if (pathVal) {
      const parts = pathVal.split(/[\\/]/).filter(Boolean);
      const shortPath = parts.length > 2 ? `…/${parts.slice(-2).join('/')}` : pathVal;
      return shortPath;
    }
    if (typeof args.command === 'string' && args.command.trim()) {
      const oneLine = args.command.replace(/\s+/g, ' ').trim();
      return oneLine.length > 64 ? `${oneLine.slice(0, 64)}…` : oneLine;
    }
    if (typeof args.query === 'string' && args.query.trim()) {
      const q = args.query.replace(/\s+/g, ' ').trim();
      return q.length > 48 ? `${q.slice(0, 48)}…` : q;
    }
  }
  if (entry.argsSummary?.trim()) {
    const oneLine = entry.argsSummary.replace(/\s+/g, ' ').trim();
    return oneLine.length > 64 ? `${oneLine.slice(0, 64)}…` : oneLine;
  }
  return '';
}

export type DisplayItem =
  | { kind: 'entry'; entry: Entry; entryIndex: number }
  | {
      kind: 'tool_group';
      id: string;
      items: Array<{ entry: ToolEntryItem; entryIndex: number }>;
      startIndex: number;
      endIndex: number;
    }
  | { kind: 'status' };

/**
 * 将原始 entries 折叠为 Virtuoso 展示序列，并输出原始下标到展示下标的精确映射。
 * 连续 >=2 条可折叠的只读工具归为一组；单条保持原样减少视觉包装层级。
 */
export function buildDisplayItems(
  entries: Entry[],
  running: boolean,
): { items: DisplayItem[]; entryIndexToDisplayIndex: Map<number, number> } {
  const items: DisplayItem[] = [];
  const entryIndexToDisplayIndex = new Map<number, number>();
  let i = 0;

  while (i < entries.length) {
    if (isCollapsibleReadTool(entries[i])) {
      const groupStart = i;
      const buf: Array<{ entry: ToolEntryItem; entryIndex: number }> = [];
      while (i < entries.length && isCollapsibleReadTool(entries[i])) {
        buf.push({ entry: entries[i] as ToolEntryItem, entryIndex: i });
        i += 1;
      }
      if (buf.length >= 2) {
        const displayIdx = items.length;
        for (const b of buf) entryIndexToDisplayIndex.set(b.entryIndex, displayIdx);
        items.push({
          kind: 'tool_group',
          id: `tg-${buf[0].entry.id}-${buf[buf.length - 1].entry.id}`,
          items: buf,
          startIndex: groupStart,
          endIndex: i - 1,
        });
      } else {
        const only = buf[0];
        const displayIdx = items.length;
        entryIndexToDisplayIndex.set(only.entryIndex, displayIdx);
        items.push({ kind: 'entry', entry: only.entry, entryIndex: only.entryIndex });
      }
      continue;
    }

    const displayIdx = items.length;
    entryIndexToDisplayIndex.set(i, displayIdx);
    items.push({ kind: 'entry', entry: entries[i], entryIndex: i });
    i += 1;
  }

  if (running) {
    items.push({ kind: 'status' });
  }

  return { items, entryIndexToDisplayIndex };
}

export interface PendingAttentionItem {
  kind: 'permission' | 'question';
  id: string;
  entryIndex: number;
  displayIndex: number;
  toolName?: string;
  summary: string;
}

/**
 * 收集当前会话中所有等待用户介入的条目（区分权限授权与用户提问），
 * 供顶部吸顶待处理提醒栏展示与点击定位。
 */
export function collectPendingAttention(
  entries: Entry[],
  entryIndexToDisplayIndex: Map<number, number>,
): PendingAttentionItem[] {
  const out: PendingAttentionItem[] = [];
  for (let i = 0; i < entries.length; i++) {
    const e = entries[i];
    const displayIndex = entryIndexToDisplayIndex.get(i) ?? i;
    if (e.kind === 'tool' && e.perm?.state === 'pending') {
      out.push({
        kind: 'permission',
        id: e.callId,
        entryIndex: i,
        displayIndex,
        toolName: e.toolName,
        summary: e.perm.summary || toolHeadlineSummary(e) || e.toolName,
      });
    } else if (e.kind === 'permission' && e.state === 'pending') {
      out.push({
        kind: 'permission',
        id: e.callId,
        entryIndex: i,
        displayIndex,
        toolName: e.toolName,
        summary: e.summary || e.toolName,
      });
    } else if (e.kind === 'question' && e.answer === undefined && !e.declined) {
      out.push({
        kind: 'question',
        id: e.questionId,
        entryIndex: i,
        displayIndex,
        summary: e.question,
      });
    }
  }
  return out;
}
