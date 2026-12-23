/**
 * 会话流单条条目渲染（从 AgentPage 拆出）：
 * EntryView 按 entry.kind 分发到用户气泡 / Markdown / 思考块 / 工具卡 / 提问卡 / 权限卡 / 终态卡。
 * EntriesFooter + VIRTUOSO_COMPONENTS 供 AgentPage 的 Virtuoso 列表使用。
 */
import { forwardRef, memo, useCallback, useEffect, useState, type HTMLAttributes } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { FileChangesCard } from '@/components/agent/FileChangesCard';
import {
  Brain,
  BrainCircuit,
  Check,
  ChevronDown,
  CircleAlert,
  CircleCheck,
  CircleX,
  Copy,
  FileCode,
  FileText,
  HelpCircle,
  ImageOff,
  Layers,
  Loader2,
  Pencil,
  ShieldAlert,
  Smartphone,
  Sparkles,
  Terminal,
  Wrench,
  X,
} from 'lucide-react';
import MarkdownMessage from '../chat/MarkdownMessage';
import { rangeRefLabel } from '../chat/MentionInput';
import { StreamBlock } from '@/components/agent/StreamBlock';
import { languageForPath } from '@/components/agent/monacoLanguages';
import { ArtifactList } from '@/components/agent/ArtifactList';
import FilePathText from '@/components/agent/FilePathText';
import { useAgentStore, userImageUrl, type Entry, type UserImage } from '@/stores/agent';
import { useT } from '@/lib/i18n';
import Modal from '@/components/ui/Modal';
import type { UserSkillLite } from '@/hooks/useSlash';
import { TaskGroupCard, type TaskGroupSnapshot } from './TaskGroupCard';
import {
  summarizeExplorationGroup,
  toolHeadlineSummary,
  toolKindOf,
  type PermissionScope,
  type ToolEntryItem,
  type ToolSemanticKind,
} from './toolGroups';

const STATUS_LABEL: Record<string, string> = {
  analyzing: 'agent.status.analyzing',
  executing_tool: 'agent.status.executing-tool',
  awaiting_permission: 'agent.status.awaiting-permission',
  finalizing: 'agent.status.finalizing',
  compacting: 'agent.status.compacting',
  persisting: 'agent.status.persisting',
};

/** agent_tasks_running 里的子 Agent 任务条目（delegate_task 卡实时活动用） */
interface SubagentLiveTask {
  kind: string;
  id: string;
  label: string;
  elapsed_secs: number;
  detail?: string | null;
  last_tool?: string | null;
  session_id?: string | null;
  /** 发起本次委托的 delegate_task 调用 id（v1.6 精确卡片关联） */
  parent_tool_call_id?: string | null;
}

// 权限确认卡文案按工具区分（未收录的工具用兜底文案）
const PERM_ACTION_LABEL: Record<string, string> = {
  write_file: 'agent.perm.write-file',
  edit_file: 'agent.perm.edit-file',
  undo_edit: 'agent.perm.undo-edit',
  copy_path: 'agent.perm.copy-path',
  move_path: 'agent.perm.move-path',
  create_directory: 'agent.perm.create-directory',
  delete_path: 'agent.perm.delete-path',
  shell_execute: 'agent.perm.shell-execute',
  shell_background: 'agent.perm.shell-background',
  shell_kill: 'agent.perm.shell-kill',
  fetch: 'agent.perm.fetch',
  read_file: 'agent.perm.read-file',
  list_files: 'agent.perm.list-files',
  delegate_task: 'agent.perm.delegate-task',
  delegate_batch: 'agent.perm.delegate-batch',
  task_cancel: 'agent.perm.task-cancel',
};


// ===== 单条条目渲染 =====

export type ToolKind = ToolSemanticKind;
export { toolKindOf };

interface UserRef {
  kind: 'skill' | 'file';
  name: string;
  /** 文件行范围引用（@路径:起-止，预览面板复制转引用）：如 "12-45" */
  range?: string;
}

/**
 * 解析用户消息里的 /技能名（前缀，须命中已知技能）、@文件相对路径（任意位置，须命中项目文件列表）
 * 及其可选行范围后缀 @路径:起-止；命中的以 chip 呈现并从正文中移除；未命中的原样保留。
 * 历史回放的条目走同一解析，样式一致。
 */
function parseUserRefs(
  text: string,
  skills: UserSkillLite[],
  fileSet: Set<string>,
): { refs: UserRef[]; body: string } {
  let body = text;
  const refs: UserRef[] = [];

  // 前缀 /技能名（与发送时 parseSlashCommand 同规则）
  const sm = body.match(/^\/([\w\u4e00-\u9fff.-]+)(?:\s+([\s\S]*))?$/);
  if (sm && skills.some((s) => s.name === sm[1])) {
    refs.push({ kind: 'skill', name: sm[1] });
    body = sm[2] ?? '';
  }

  // @文件路径[:起-止] token（命中项目文件才提为 chip，否则原样保留）
  body = body.replace(/@([\w\u4e00-\u9fff./-]+)(:\d+(?:-\d+)?)?/g, (full, name: string, range?: string) => {
    // 贪婪匹配可能吞掉句尾点（如 @a.tsx.），去尾点后再比对；命中的 chip 只取文件路径，尾点留在正文
    const bare = name.replace(/\.+$/, '');
    const hit = fileSet.has(name) ? name : fileSet.has(bare) ? bare : null;
    if (!hit) return full;
    refs.push({ kind: 'file', name: hit, range: range?.slice(1) });
    return name.slice(hit.length);
  });

  return { refs, body: body.trim() };
}

/** 圆点悬停预览：压成单行、限 60 字符 */
export function userMsgPreview(text: string | undefined): string {
  if (!text) return '';
  const oneLine = text.replace(/\s+/g, ' ').trim();
  return oneLine.length > 60 ? `${oneLine.slice(0, 60)}…` : oneLine;
}

/** 消息级复制按钮（用户气泡 / 助手消息右上角，hover 浮现） */
function MessageCopyButton({ text, className = '' }: { text: string; className?: string }) {
  const t = useT();
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className={`aentry__copy${copied ? ' is-copied' : ''}${className ? ` ${className}` : ''}`}
      title={copied ? t('agent.entry.copied') : t('agent.entry.copy-text')}
      onClick={async (e) => {
        e.stopPropagation();
        try {
          await navigator.clipboard.writeText(text);
          setCopied(true);
          setTimeout(() => setCopied(false), 1600);
        } catch {
          // 剪贴板不可用时忽略
        }
      }}
    >
      {copied ? <Check size={12} strokeWidth={2.2} /> : <Copy size={12} strokeWidth={1.8} />}
    </button>
  );
}

// 助手消息底部的常驻复制（区别于用户气泡右上角的悬浮复制）：非流式时才出现
function AssistantCopyFooter({ text }: { text: string }) {
  const t = useT();
  const [copied, setCopied] = useState(false);
  return (
    <div className="aentry__foot">
      <button
        type="button"
        className={`aentry__foot-copy${copied ? ' is-copied' : ''}`}
        title={copied ? t('agent.entry.copied') : t('agent.entry.copy-full-text')}
        onClick={async () => {
          try {
            await navigator.clipboard.writeText(text);
            setCopied(true);
            setTimeout(() => setCopied(false), 1600);
          } catch {
            // 剪贴板不可用时忽略
          }
        }}
      >
        {copied ? <Check size={12} strokeWidth={2.2} /> : <Copy size={12} strokeWidth={1.8} />}
        {copied ? t('agent.entry.copied') : t('agent.entry.copy')}
      </button>
    </div>
  );
}

/**
 * 运行中状态指示：三点脉冲 loading（状态文案与停止操作已按需求移除；
 * 悬停 title 保留当前状态，取消走输入框右侧的停止按钮）
 */
// Virtuoso 条目包装：条目是普通块级元素（非 flex 子项），原 __content 的 flex gap 失效，
// 间距改由条目自身 padding（padding-bottom 纳入条目测量高度，滚动定位不累积误差）
const EntryItem = forwardRef<HTMLDivElement, HTMLAttributes<HTMLDivElement>>(
  function EntryItem(props, ref) {
    return <div ref={ref} {...props} className="agent-entries__item" />;
  },
);

// 运行中的状态条：作为列表末尾哨兵条目渲染（不用 components.Footer ——
// followOutput 的粘底对齐只针对最后一条数据条目，Footer 会留在可视区外）。
// 必须用模块级稳定组件订阅 store，
// 不能在 AgentPage 渲染时内联定义（会因组件引用变化反复重挂导致闪烁）
export function EntriesFooter() {
  const running = useAgentStore((s) => s.running || s.sessionBusy);
  const status = useAgentStore((s) => s.status);
  if (!running) return null;
  return <StatusLine status={status} />;
}

/**
 * 列表末尾的可滚动余量：滚到底之后仍能继续往下滚一段（把最后一条顶上去）。
 * 高度由 CSS 变量 `--agent-overscroll` 控制（0 = 不占位），只在内容超过一屏时
 * 由 AgentPage 按视口高度算出来。放在 Footer 而不是数据条目里，是因为
 * followOutput 粘底只对齐最后一条数据条目 —— 正好让这段余量留在可视区之外，
 * 静置时仍然贴底，需要时才滚得到。
 */
function EntriesOverscroll() {
  return <div className="agent-entries__overscroll" aria-hidden="true" />;
}

export const VIRTUOSO_COMPONENTS = { Item: EntryItem, Footer: EntriesOverscroll };

function StatusLine({ status }: { status: string | null }) {
  const t = useT();
  return (
    <div className="agent-statusline" title={(status && t(STATUS_LABEL[status])) || t('agent.status.running')}>
      <span className="agent-statusline__dot" />
      <span className="agent-statusline__dot" />
      <span className="agent-statusline__dot" />
    </div>
  );
}

/** 权限授权按钮组：按后端安全边界展示单次 / 本会话 / 本项目授权与拒绝 */
function PermissionActions({
  callId,
  toolName,
  hasProject,
  projectGrantBlockedTools,
  onDecide,
}: {
  callId: string;
  toolName: string;
  hasProject: boolean;
  projectGrantBlockedTools?: ReadonlySet<string>;
  onDecide: (callId: string, allow: boolean, scope?: PermissionScope) => Promise<void>;
}) {
  const t = useT();
  const inTool = callId.startsWith('perm-tool-');
  const canSession = !inTool;
  const canProject = !inTool && hasProject && !(projectGrantBlockedTools?.has(toolName) ?? false);
  return (
    <div className="aentry__perm-actions">
      <button type="button" className="is-allow" onClick={() => void onDecide(callId, true, 'once')}>
        <Check size={13} strokeWidth={2} />
        {t('agent.entry.approve-once')}
      </button>
      {canSession && (
        <button
          type="button"
          className="is-allow-scope"
          title={t('agent.entry.approve-session.desc')}
          onClick={() => void onDecide(callId, true, 'session')}
        >
          {t('agent.entry.approve-session')}
        </button>
      )}
      {canProject && (
        <button
          type="button"
          className="is-allow-scope"
          title={t('agent.entry.approve-project.desc')}
          onClick={() => void onDecide(callId, true, 'project')}
        >
          {t('agent.entry.approve-project')}
        </button>
      )}
      <button type="button" className="is-deny" onClick={() => void onDecide(callId, false, 'once')}>
        <X size={13} strokeWidth={2} />
        {t('agent.entry.deny')}
      </button>
    </div>
  );
}

/** 连续只读探索工具折叠组：默认收起展示阶段摘要，点击展开查看每条只读调用 */
export const ToolGroupView = memo(function ToolGroupView({
  items,
  hasProject = false,
  projectGrantBlockedTools,
  onDecide,
}: {
  items: Array<{ entry: ToolEntryItem; entryIndex: number }>;
  hasProject?: boolean;
  projectGrantBlockedTools?: ReadonlySet<string>;
  onDecide: (callId: string, allow: boolean, scope?: PermissionScope) => Promise<void>;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const stats = summarizeExplorationGroup(items.map((x) => x.entry));
  const parts: string[] = [];
  if (stats.readFiles > 0) parts.push(t('agent.group.read-files', { count: stats.readFiles }));
  if (stats.searches > 0) parts.push(t('agent.group.searches', { count: stats.searches }));
  if (stats.listings > 0) parts.push(t('agent.group.listings', { count: stats.listings }));
  if (stats.others > 0) parts.push(t('agent.group.others', { count: stats.others }));
  const summary = parts.join(' · ') || t('agent.group.steps', { count: items.length });

  return (
    <div className={`aentry aentry--tool-group${open ? ' is-open' : ''}`}>
      <button
        type="button"
        className="aentry__group-head"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <CircleCheck size={13} strokeWidth={1.8} className="aentry__group-ok" />
        <Layers size={12} strokeWidth={1.8} />
        <span className="aentry__group-title">{t('agent.group.exploration')}</span>
        <span className="aentry__group-sep">·</span>
        <span className="aentry__group-summary">{summary}</span>
        <span className="aentry__group-badge">{t('agent.entry.done')}</span>
        <ChevronDown size={12} strokeWidth={2} className={`aentry__tool-chev${open ? ' rotated' : ''}`} />
      </button>
      {open && (
        <div className="aentry__group-body">
          {items.map((item) => (
            <ToolEntry
              key={item.entry.id}
              entry={item.entry}
              hasProject={hasProject}
              projectGrantBlockedTools={projectGrantBlockedTools}
              onDecide={onDecide}
            />
          ))}
        </div>
      )}
    </div>
  );
});

export const EntryView = memo(function EntryView({
  entry,
  index,
  fullText,
  isRunFinalAssistant = false,
  hasProject = false,
  projectGrantBlockedTools,
  onDecide,
  onAnswer,
  onEdit,
  onContinueAnalysis,
  skills,
  fileSet,
  linkPreview = false,
}: {
  entry: Entry;
  /** 条目在会话流中的序号：写入 data-idx，供右侧圆点导轨快速定位 */
  index: number;
  /** 本轮 Run 聚合后的完整回复（多段 assistant 时存在）；复制用 */
  fullText?: string;
  /** 是否为该 Run 的最后一条 assistant 条目：只有它展示底部「复制全文」，避免一段回答出现多个复制按钮 */
  isRunFinalAssistant?: boolean;
  hasProject?: boolean;
  projectGrantBlockedTools?: ReadonlySet<string>;
  onDecide: (callId: string, allow: boolean, scope?: PermissionScope) => Promise<void>;
  onAnswer: (questionId: string, answer: string | null) => void;
  /** hover 编辑重发（仅用户消息） */
  onEdit?: (index: number) => void;
  /** Phase 5：Task Group 视图点击「继续分析」时回填输入框 */
  onContinueAnalysis?: (prompt: string) => void;
  skills: UserSkillLite[];
  fileSet: Set<string>;
  /** 开启链接拦截：assistant 消息里的 http(s) 链接在右侧预览面板打开 */
  linkPreview?: boolean;
}) {
  const t = useT();
  switch (entry.kind) {
    case 'user': {
      const { refs, body } = parseUserRefs(entry.text, skills, fileSet);
      return (
        <div className="aentry aentry--user" data-idx={index}>
          <div className="aentry__bubble">
            {/* 手机遥控发送的设备名徽标（桌面本机发送无 sender，不占位） */}
            {entry.sender && (
              <div className="aentry__sender">
                <Smartphone size={11} strokeWidth={2} />
                {entry.sender}
              </div>
            )}
            {onEdit && (
              <button
                type="button"
                className="aentry__editbtn"
                title={t('agent.entry.edit-resend')}
                aria-label={t('agent.entry.edit-resend')}
                onClick={() => onEdit(index)}
              >
                <Pencil size={12} strokeWidth={1.8} />
              </button>
            )}
            <MessageCopyButton text={entry.text} />
            {entry.images && entry.images.length > 0 && (
              <EntryImages
                images={entry.images}
                listClass="aentry__imgs"
                imgClass="aentry__img"
                btnClass="aentry__img-btn"
              />
            )}
            {refs.length > 0 && (
              <div className="aentry__refs">
                {refs.map((r, i) =>
                  r.kind === 'skill' ? (
                    <span key={i} className="aentry__ref aentry__ref--skill" title={t('agent.entry.skill-name', { name: r.name })}>
                      <Sparkles size={11} strokeWidth={2} />/{r.name}
                    </span>
                  ) : (
                    <span key={i} className="aentry__ref aentry__ref--file" title={t('agent.entry.file-name', { name: r.range ? `${r.name}:${r.range}` : r.name })}>
                      <FileText size={11} strokeWidth={2} />{r.range ? rangeRefLabel(`@${r.name}:${r.range}`) : r.name}
                    </span>
                  ),
                )}
              </div>
            )}
            {body && <div className="aentry__text">{body}</div>}
          </div>
        </div>
      );
    }
    case 'assistant':
      // 对齐 chat 页：助手消息用 MarkdownMessage 渲染（GFM + 代码高亮），不加气泡。
      // 不渲染独立光标 span：markdown 最后一块是块级元素（p/ul/pre），
      // 光标会掉到下一行而非紧跟文字；chat 页同样只在空文本时显示 typing
      return (
        <div className={`aentry aentry--assistant${entry.streaming ? ' is-streaming' : ''}`} data-idx={index}>
          {entry.text ? (
            <>
              <div className="aentry__md">
                <MarkdownMessage content={entry.text} streaming={entry.streaming} linkPreview={linkPreview} filePreview={linkPreview} />
              </div>
              {!entry.streaming && isRunFinalAssistant && <AssistantCopyFooter text={fullText ?? entry.text} />}
            </>
          ) : (
            <div className="aentry__typing">
              <span />
              <span />
              <span />
            </div>
          )}
        </div>
      );
    case 'thinking':
      return <StreamBlock text={entry.text} done={entry.done} title={t('agent.entry.reasoning')} icon={<Brain size={13} strokeWidth={1.8} />} />;
    case 'tool':
      return (
        <ToolEntry
          entry={entry}
          hasProject={hasProject}
          projectGrantBlockedTools={projectGrantBlockedTools}
          onDecide={onDecide}
          onContinueAnalysis={onContinueAnalysis}
        />
      );
    case 'file_changes':
      return <FileChangesCard runId={entry.runId} files={entry.files} />;
    case 'question':
      return <QuestionEntry entry={entry} onAnswer={onAnswer} />;
    case 'permission': {
      const pending = entry.state === 'pending';
      const label = t(PERM_ACTION_LABEL[entry.toolName] ?? 'agent.perm.default');
      return (
        <div className={`aentry aentry--permission is-${entry.state}`}>
          <div className="aentry__perm-head">
            <ShieldAlert size={14} strokeWidth={1.9} />
            <span className="aentry__perm-tag">{t('agent.entry.permission-request')}</span>
            <b>{entry.toolName}</b> {label}
          </div>
          <code className="aentry__perm-summary">{entry.summary}</code>
          {pending ? (
            <PermissionActions
              callId={entry.callId}
              toolName={entry.toolName}
              hasProject={hasProject}
              projectGrantBlockedTools={projectGrantBlockedTools}
              onDecide={onDecide}
            />
          ) : (
            <div className={`aentry__perm-state is-${entry.state}`}>
              {entry.state === 'allowed' ? t('agent.entry.approved') : entry.state === 'expired' ? t('agent.entry.expired') : t('agent.entry.denied')}
            </div>
          )}
        </div>
      );
    }
    case 'notice':
      return <div className="aentry aentry--terminal" role="status">{entry.text}</div>;
    case 'terminal':
      return (
        <div className="aentry aentry--terminal is-completed">
          <CircleCheck size={13} strokeWidth={1.8} /> {t('agent.entry.task-complete')}
        </div>
      );
  }
});

// ===== 提问卡（ask_user：选项按钮 + 自由文本；答案 verbatim 回传模型） =====

function QuestionEntry({
  entry,
  onAnswer,
}: {
  entry: Extract<Entry, { kind: 'question' }>;
  onAnswer: (questionId: string, answer: string | null) => void;
}) {
  const t = useT();
  const [freeText, setFreeText] = useState('');
  const answered = entry.answer !== undefined || entry.declined;
  return (
    <div className={`aentry aentry--question ${answered ? 'is-answered' : 'is-pending'}`}>
      <div className="aentry__q-head">
        <HelpCircle size={14} strokeWidth={1.8} />
        <span>{entry.question}</span>
      </div>
      {answered ? (
        <div className={`aentry__q-state${entry.declined ? ' is-declined' : ''}`}>
          {entry.declined ? t('agent.entry.not-answered') : t('agent.entry.your-answer-answer', { answer: entry.answer ?? '' })}
        </div>
      ) : (
        <div className="aentry__q-body">
          {entry.options.length > 0 && (
            <div className="aentry__q-options">
              {entry.options.map((o) => (
                <button
                  key={o}
                  type="button"
                  onClick={() => onAnswer(entry.questionId, o)}
                >
                  {o}
                </button>
              ))}
            </div>
          )}
          {entry.allowFreeText && (
            <div className="aentry__q-free">
              <input
                type="text"
                value={freeText}
                placeholder={entry.options.length > 0 ? t('agent.entry.or-type-a-custom-answer') : t('agent.entry.type-your-answer')}
                onChange={(e) => setFreeText(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && freeText.trim()) {
                    onAnswer(entry.questionId, freeText.trim());
                  }
                }}
              />
              <button
                type="button"
                className="is-allow"
                disabled={!freeText.trim()}
                onClick={() => onAnswer(entry.questionId, freeText.trim())}
              >
                <Check size={13} strokeWidth={2} />
                {t('agent.entry.answer')}
              </button>
            </div>
          )}
          <div className="aentry__q-actions">
            <button type="button" className="is-deny" onClick={() => onAnswer(entry.questionId, null)}>
              <X size={13} strokeWidth={2} />
              {t('agent.entry.cancel-answer')}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

// ===== 工具卡片（结果默认折叠，点击展开，避免大段文件/终端输出刷屏） =====

/**
 * 从不完整的参数 JSON 中宽松提取可预览文本（流式生成中 args 未到齐）。
 * 逐字符扫描顶层 "key": "value" 对，容忍尾部被截断的字符串。
 * 返回 undefined 表示暂无可展示内容（如 JSON 还没出现任何键）。
 */
export function extractPartialArgsPreview(
  toolName: string,
  raw: string,
): string | undefined {
  if (!raw) return undefined;
  const pairs: Array<[string, string]> = [];
  let i = 0;
  const n = raw.length;
  while (i < n) {
    // 找下一个键的起始引号（跳过 { , 空白）
    if (raw[i] !== '"') {
      i += 1;
      continue;
    }
    const keyStart = i + 1;
    const keyEnd = raw.indexOf('"', keyStart);
    if (keyEnd < 0) break;
    const key = raw.slice(keyStart, keyEnd);
    let j = keyEnd + 1;
    while (j < n && raw[j] !== ':') j += 1;
    j += 1; // 跳过冒号
    while (j < n && raw[j] === ' ') j += 1;
    if (j >= n) break;
    if (raw[j] === '"') {
      // 字符串值：可能未闭合（尾部截断）
      let value = '';
      let k = j + 1;
      let closed = false;
      while (k < n) {
        const ch = raw[k];
        if (ch === '\\' && k + 1 < n) {
          // 转义：还原常见控制符，避免预览里出现 \n 字面量
          const esc = raw[k + 1];
          value += esc === 'n' ? '\n' : esc === 't' ? '\t' : esc;
          k += 2;
          continue;
        }
        if (ch === '"') {
          closed = true;
          break;
        }
        value += ch;
        k += 1;
      }
      pairs.push([key, value]);
      i = closed ? k + 1 : n; // 未闭合说明参数已截断，到此为止
    } else {
      // 非字符串值（数字/布尔）：取到逗号或结尾
      let k = j;
      while (k < n && raw[k] !== ',' && raw[k] !== '}') k += 1;
      pairs.push([key, raw.slice(j, k).trim()]);
      i = k;
    }
  }
  if (pairs.length === 0) return undefined;
  // 按工具形态组织预览：与 contentPreview 的约定一致
  const get = (k: string) => pairs.find(([key]) => key === k)?.[1];
  if (toolName === 'write_file' || toolName === 'read_file') {
    const content = get('content');
    return content !== undefined ? content : pairs.map(([k, v]) => `${k}: ${v}`).join('\n');
  }
  if (toolName === 'edit_file') {
    const hunks: string[] = [];
    let pendingOld: string | undefined;
    for (const [k, v] of pairs) {
      if (k === 'old_text') {
        if (pendingOld !== undefined) hunks.push(`- ${pendingOld}\n+ `); 
        pendingOld = v;
      } else if (k === 'new_text') {
        hunks.push(`- ${pendingOld ?? ''}\n+ ${v}`);
        pendingOld = undefined;
      }
    }
    if (pendingOld !== undefined) hunks.push(`- ${pendingOld}\n+ `);
    if (hunks.length > 0) {
      return hunks.length === 1
        ? hunks[0]
        : hunks.map((h, idx) => `@@ #${idx + 1} @@\n${h}`).join('\n\n');
    }
  }
  if (toolName === 'shell_execute') {
    const cmd = get('command');
    return cmd !== undefined ? cmd : undefined;
  }
  return pairs.map(([k, v]) => `${k}: ${v}`).join('\n');
}

/** 条目图片统一渲染（用户上传图 / 工具返回图共用）：缩略图 + 点击放大 + 解码失败占位。
 *  失败逐图标记（role=alert），坏图不拖垮整条消息，其余图片照常展示 */
function EntryImages({
  images,
  listClass,
  imgClass,
  btnClass,
}: {
  images: UserImage[];
  listClass: string;
  imgClass: string;
  btnClass: string;
}) {
  const t = useT();
  const [zoomed, setZoomed] = useState<number | null>(null);
  // 解码失败的下标集合（onError 驱动）：只标记对应图，放大入口对坏图关闭
  const [failed, setFailed] = useState<ReadonlySet<number>>(() => new Set());
  const markFailed = useCallback((i: number) => {
    setFailed((prev) => {
      if (prev.has(i)) return prev;
      const next = new Set(prev);
      next.add(i);
      return next;
    });
  }, []);
  return (
    <div className={listClass}>
      {images.map((img, i) =>
        failed.has(i) ? (
          <span key={i} className="aentry__img-error" role="alert">
            <ImageOff size={12} strokeWidth={2} />
            {t('agent.entry.image-decode-failed')}
          </span>
        ) : (
          <button
            key={i}
            type="button"
            className={btnClass}
            onClick={() => setZoomed(i)}
            aria-label={t('agent.entry.zoom-image')}
          >
            <img
              className={imgClass}
              src={userImageUrl(img)}
              alt={t('agent.entry.image-n', { n: i + 1 })}
              loading="lazy"
              onError={() => markFailed(i)}
            />
          </button>
        ),
      )}
      <Modal
        open={zoomed !== null && !failed.has(zoomed)}
        onClose={() => setZoomed(null)}
        variant="wide"
        title={t('agent.entry.image-preview')}
      >
        {zoomed !== null && images[zoomed] ? (
          <img
            className="aentry__zoom-image"
            src={userImageUrl(images[zoomed])}
            alt={t('agent.entry.image-n', { n: zoomed + 1 })}
          />
        ) : null}
      </Modal>
    </div>
  );
}

function ToolEntry({
  entry,
  hasProject = false,
  projectGrantBlockedTools,
  onDecide,
  onContinueAnalysis,
}: {
  entry: Extract<Entry, { kind: 'tool' }>;
  hasProject?: boolean;
  projectGrantBlockedTools?: ReadonlySet<string>;
  onDecide: (callId: string, allow: boolean, scope?: PermissionScope) => Promise<void>;
  onContinueAnalysis?: (prompt: string) => void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const perm = entry.perm;
  const toolKind = toolKindOf(entry.toolName);
  // 各类工具的头部图标（终端 / 编辑 / 阅读 / 记忆 / 其他）
  const kindIcon =
    toolKind === 'term' ? (
      <Terminal size={12} strokeWidth={1.8} />
    ) : toolKind === 'edit' ? (
      <FileCode size={12} strokeWidth={1.8} />
    ) : toolKind === 'read' ? (
      <FileText size={12} strokeWidth={1.8} />
    ) : toolKind === 'memory' ? (
      <BrainCircuit size={12} strokeWidth={1.8} />
    ) : (
      <Wrench size={12} strokeWidth={1.8} />
    );
  // 写文件类工具展示完整内容，shell 展示完整命令，edit 展示新旧文本对照（含批量 edits）
  // （args 由 tool_call_started 事件携带，旧会话无此字段）
  const contentPreview = (() => {
    if (entry.args && typeof entry.args.content === 'string') return entry.args.content;
    if (entry.toolName === 'edit_file' && entry.args) {
      if (typeof entry.args.old_text === 'string' && typeof entry.args.new_text === 'string') {
        return `- ${entry.args.old_text}\n+ ${entry.args.new_text}`;
      }
      if (Array.isArray(entry.args.edits)) {
        const hunks = entry.args.edits
          .filter(
            (item): item is { old_text: string; new_text: string } =>
              !!item &&
              typeof item === 'object' &&
              typeof (item as Record<string, unknown>).old_text === 'string' &&
              typeof (item as Record<string, unknown>).new_text === 'string',
          )
          .map((item) => `- ${item.old_text}\n+ ${item.new_text}`);
        if (hunks.length > 0) {
          return hunks.length === 1
            ? hunks[0]
            : hunks.map((h, idx) => `@@ #${idx + 1} @@\n${h}`).join('\n\n');
        }
      }
    }
    if (entry.toolName === 'shell_execute' && entry.args && typeof entry.args.command === 'string') {
      return entry.args.command;
    }
    return undefined;
  })();
  // 参数还在流式生成中（tool_call_started 未到）：宽松解析不完整 JSON 展示已生成部分。
  // 同一工具卡：args 到齐后切 contentPreview，流式阶段展示 streamingPreview
  const streamingPreview =
    !contentPreview && entry.argsStreaming !== undefined
      ? extractPartialArgsPreview(entry.toolName, entry.argsStreaming)
      : undefined;
  const previewText = contentPreview ?? streamingPreview;
  // 内容已完成 = args 已到齐（区别于流式生成中）；驱动 StreamBlock 自动收起
  const previewDone = contentPreview !== undefined;
  // 展开后展示什么：参数预览（写入内容 / 命令 / diff）、结果输出、附件。
  // 写 / 编辑类工具的结果只是「Wrote … (N bytes)」这类确认摘要，内容已在
  // 参数预览里 → 不再重复展示；其它工具的结果是真实输出，保留。
  const showResult = !!entry.result && !(toolKind === 'edit' && previewText !== undefined);
  const showArtifacts = !!(entry.artifacts && entry.artifacts.length > 0);
  const showImages = !!(entry.images && entry.images.length > 0);
  // 有任何可展开内容时头部才可点：点这一行就直接展开内容，不再多一层标题行
  const hasBody = !!(previewText || showResult || showArtifacts || showImages);
  const previewTitle =
    entry.toolName === 'write_file'
      ? t('agent.entry.written-content')
      : entry.toolName === 'read_file'
        ? t('agent.entry.file-content')
        : entry.toolName === 'edit_file'
          ? t('agent.entry.changes')
          : entry.toolName === 'shell_execute' || entry.toolName === 'shell_background'
            ? t('agent.entry.command')
            : t('agent.entry.arguments');
  // delegate_task 阻塞等子任务完成（可达数分钟），运行中结果为空、卡片不可展开。
  // 轮询运行中子任务清单，把本会话的子 Agent 实时状态（阶段 + 最近工具调用）
  // 内联到卡片上，让用户随时知道子任务在干嘛、不是死等。等待确认阶段还没有
  // 子任务，不展示。
  const isDelegate = entry.toolName === 'delegate_task';
  const delegateLive =
    isDelegate && entry.status === 'running' && perm?.state !== 'pending';
  const [subTask, setSubTask] = useState<SubagentLiveTask | null>(null);
  useEffect(() => {
    if (!delegateLive) {
      setSubTask(null);
      return;
    }
    let alive = true;
    const poll = async () => {
      try {
        const list = await invoke<SubagentLiveTask[]>('agent_tasks_running');
        if (!alive) return;
        // v1.6 并行委托：按发起本次 delegate_task 的 tool_call_id 精确关联
        // （后端 parent_tool_call_id），不做 session 模糊匹配——同一会话
        // 可能有多个子任务同时跑。后端没带 id 时保持无实时信息（显式，
        // 不静默回退到错误关联）。
        setSubTask(
          list.find(
            (t) =>
              t.kind === 'subagent' &&
              !!t.parent_tool_call_id &&
              t.parent_tool_call_id === entry.callId,
          ) ?? null,
        );
      } catch {
        // 纯 web 调试等后端不可用场景：静默
      }
    };
    void poll();
    const timer = setInterval(poll, 2000);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [delegateLive, entry.callId]);

  // Phase 5：delegate_batch 精确关联 TaskGroupSnapshot（按 parent_tool_call_id === entry.callId）。
  // 运行中每 2s 轮询，进入终态后再拉一次定格最终成果快照。
  const isBatch = entry.toolName === 'delegate_batch';
  const sessionId = useAgentStore((s) => s.sessionId);
  const [taskGroup, setTaskGroup] = useState<TaskGroupSnapshot | null>(null);
  const fetchTaskGroup = useCallback(async () => {
    if (!isBatch || !entry.callId || perm?.state === 'pending') return;
    try {
      const list = await invoke<TaskGroupSnapshot[]>('agent_task_groups', {
        sessionId: sessionId || null,
      });
      const matched = list.find((g) => g.parent_tool_call_id === entry.callId) ?? null;
      if (matched) setTaskGroup(matched);
    } catch {
      // 纯 web 调试等后端不可用场景静默
    }
  }, [isBatch, entry.callId, perm?.state, sessionId]);
  useEffect(() => {
    if (!isBatch || perm?.state === 'pending') return;
    void fetchTaskGroup();
    if (entry.status !== 'running') return;
    const timer = setInterval(() => {
      void fetchTaskGroup();
    }, 2000);
    return () => clearInterval(timer);
  }, [isBatch, entry.status, perm?.state, fetchTaskGroup]);

  return (
    <div
      className={`aentry aentry--tool is-${entry.status}${perm?.state === 'pending' ? ' is-perm' : ''}`}
      data-tool-kind={toolKind}
    >
      <button
        type="button"
        className="aentry__tool-head"
        onClick={() => hasBody && setOpen((v) => !v)}
        title={hasBody ? (open ? t('agent.entry.collapse') : t('agent.entry.show-result')) : undefined}
      >
        {entry.status === 'running' ? (
          <Loader2 size={13} strokeWidth={2} className="aentry__spin" />
        ) : entry.status === 'completed' ? (
          <CircleCheck size={13} strokeWidth={1.8} />
        ) : entry.status === 'denied' ? (
          <CircleX size={13} strokeWidth={1.8} />
        ) : (
          <CircleAlert size={13} strokeWidth={1.8} />
        )}
        {kindIcon}
        {toolKind === 'term' && (
          <span className="aentry__term-dots" aria-hidden="true">
            <i />
            <i />
            <i />
          </span>
        )}
        <code className="aentry__tool-name">{entry.toolName}</code>
        {toolHeadlineSummary(entry) && (
          <span className="aentry__tool-arg" title={toolHeadlineSummary(entry)}>
            {toolHeadlineSummary(entry)}
          </span>
        )}
        <span className="aentry__tool-status">
          {perm?.state === 'pending'
            ? t('agent.entry.awaiting-approval')
            : entry.status === 'running'
              ? t('agent.entry.running')
              : entry.status === 'completed'
                ? t('agent.entry.done')
                : entry.status === 'denied'
                  ? t('agent.entry.denied')
                  : entry.status === 'interrupted' ? t('agent.entry.interrupted') : t('agent.entry.failed')}
        </span>
        {hasBody && (
          <ChevronDown size={12} strokeWidth={2} className={`aentry__tool-chev${open ? ' rotated' : ''}`} />
        )}
      </button>
      {previewText && (
        <StreamBlock
          // 无头部行：工具卡这一行就是唯一的展开开关（流式期间直接可见）
          bare
          open={open || !previewDone}
          variant="tool"
          title={previewTitle}
          text={previewText}
          done={previewDone}
          diff={toolKind === 'edit' && entry.toolName === 'edit_file'}
          // 写文件/编辑文件的内容完成后用 Monaco 渲染（VSCode 核心编辑器样式）：
          // write/read → 按文件语言高亮；edit_file → unified diff 视图
          monacoLang={
            (entry.toolName === 'write_file' || entry.toolName === 'read_file') &&
            typeof entry.args?.path === 'string'
              ? languageForPath(entry.args.path)
              : undefined
          }
          monacoDiff={toolKind === 'edit' && entry.toolName === 'edit_file'}
        />
      )}
      {delegateLive && subTask?.last_tool && (() => {
        // last_tool = "tool_name · args_summary"（core observer 拼装）：
        // 拆开分层展示——工具名强调、参数弱化省略；title 保留完整内容。
        // 无工具活动时整行不渲染：头部已有 loading，左下角不再放 spinner
        const sep = subTask.last_tool.indexOf(' · ');
        const name = sep >= 0 ? subTask.last_tool.slice(0, sep) : subTask.last_tool;
        const args = sep >= 0 ? subTask.last_tool.slice(sep + 3) : '';
        return (
          <div className="aentry__subtask has-tool">
            <span className="aentry__subtask-tool" title={subTask.last_tool}>
              <code className="aentry__subtask-tool-name">{name}</code>
              {args && <span className="aentry__subtask-tool-args">{args}</span>}
            </span>
          </div>
        );
      })()}
      {/* Phase 5：delegate_batch 内联轻量 Task Group 协作视图 */}
      {isBatch && taskGroup && perm?.state !== 'pending' && (
        <div className="aentry__task-group">
          <TaskGroupCard
            group={taskGroup}
            onContinueAnalysis={onContinueAnalysis}
            onRefresh={() => void fetchTaskGroup()}
          />
        </div>
      )}
      {/* Confirm 工具的授权操作直接内嵌在卡片里 */}
      {perm?.state === 'pending' && (
        <div className="aentry__perm-inline">
          <div className="aentry__perm-inline-head">
            <ShieldAlert size={12} strokeWidth={2} />
            <span>{t('agent.entry.permission-request')}</span>
          </div>
          <code className="aentry__perm-summary">{perm.summary}</code>
          <PermissionActions
            callId={entry.callId}
            toolName={entry.toolName}
            hasProject={hasProject}
            projectGrantBlockedTools={projectGrantBlockedTools}
            onDecide={onDecide}
          />
        </div>
      )}
      {open && (showResult || showArtifacts || showImages) && (
        <div className="aentry__tool-body">
          {showResult && entry.result && (
            <pre className="aentry__tool-result"><FilePathText text={entry.result} /></pre>
          )}
          {showImages && entry.images && (
            <EntryImages
              images={entry.images}
              listClass="aentry__result-images"
              imgClass="aentry__result-thumb"
              btnClass="aentry__result-thumb-btn"
            />
          )}
          {showArtifacts && entry.artifacts && (
            <ArtifactList artifacts={entry.artifacts} />
          )}
        </div>
      )}
    </div>
  );
}
