/**
 * Phase 5：轻量 Task Group 协作视图组件
 *
 * 设计原则：
 * - 不做成多个 Agent 聊天窗口的堆叠，而是聚焦「目标 → 整体进度 → KPI → 当前执行中 → 成果预览与继续分析」
 * - 颜色严格使用 Astra 主题 CSS 变量（var(--...)），适配亮/暗及全部 Agent 主题
 * - 支持两种挂载形态：
 *   1) 对话流内 `delegate_batch` 工具卡内联展示（TaskGroupCard）
 *   2) 输入框上方当前会话运行中任务组的紧凑吸顶条（SessionTaskGroups）
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import {
  ArrowRight,
  Check,
  ChevronDown,
  CircleAlert,
  CircleCheck,
  CircleX,
  Clock,
  Copy,
  Eye,
  GitBranch,
  Layers,
  Loader2,
  X,
} from 'lucide-react';
import Modal from '@/components/ui/Modal';
import MarkdownMessage from '../chat/MarkdownMessage';
import { useT } from '@/lib/i18n';
import { useAgentStore } from '@/stores/agent';

export type TaskGroupStatus = 'running' | 'completed' | 'partial_failed' | 'failed' | 'cancelled';
export type TaskGroupItemStatus = 'queued' | 'running' | 'completed' | 'failed' | 'cancelled';

export interface TaskGroupItemSnapshot {
  index: number;
  id: string;
  label: string;
  status: TaskGroupItemStatus;
  depends_on?: string[];
  task_id?: string;
  child_run_id?: string;
  activity_status?: string;
  last_tool?: string;
  summary_preview?: string;
  error?: string;
  updated_at_ms: number;
}

export interface TaskGroupSnapshot {
  group_id: string;
  session_id: string;
  parent_run_id: string;
  parent_tool_call_id?: string;
  goal: string;
  status: TaskGroupStatus;
  total: number;
  completed: number;
  running: number;
  queued: number;
  failed: number;
  cancelled: number;
  created_at_ms: number;
  updated_at_ms: number;
  items: TaskGroupItemSnapshot[];
}

interface AgentTaskResultPayload {
  task_id: string;
  ok: boolean;
  text: string;
}

const GROUP_STATUS_KEY: Record<TaskGroupStatus, string> = {
  running: 'agent.task-group.status.running',
  completed: 'agent.task-group.status.completed',
  partial_failed: 'agent.task-group.status.partial-failed',
  failed: 'agent.task-group.status.failed',
  cancelled: 'agent.task-group.status.cancelled',
};

const ACTIVITY_LABEL_KEY: Record<string, string> = {
  analyzing: 'agent.status.analyzing',
  executing_tool: 'agent.status.executing-tool',
  awaiting_permission: 'agent.status.awaiting-permission',
  finalizing: 'agent.status.finalizing',
  compacting: 'agent.status.compacting',
  persisting: 'agent.status.persisting',
};

const MAX_COLLAPSED_RESULTS = 5;

function formatRunningDetail(
  item: TaskGroupItemSnapshot,
  t: (key: string, params?: Record<string, string | number>) => string,
): string {
  if (item.last_tool) return item.last_tool;
  if (item.activity_status && ACTIVITY_LABEL_KEY[item.activity_status]) {
    return t(ACTIVITY_LABEL_KEY[item.activity_status]);
  }
  return t('agent.task-group.item.running');
}

export function TaskGroupCard({
  group,
  compact = false,
  onContinueAnalysis,
  onRefresh,
}: {
  group: TaskGroupSnapshot;
  /** 紧凑模式（用于底部展开抽屉） */
  compact?: boolean;
  /** 点击「继续分析」时把上下文提示回填到输入框 */
  onContinueAnalysis?: (prompt: string) => void;
  /** 取消某个子任务后触发外部刷新 */
  onRefresh?: () => void;
}) {
  const t = useT();
  const [cancellingIds, setCancellingIds] = useState<ReadonlySet<string>>(() => new Set());
  const [showAllResults, setShowAllResults] = useState(false);
  const [showQueued, setShowQueued] = useState(false);

  // 成果预览弹窗状态
  const [previewItem, setPreviewItem] = useState<TaskGroupItemSnapshot | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewText, setPreviewText] = useState<string>('');
  const [previewCopied, setPreviewCopied] = useState(false);

  const runningItems = useMemo(
    () => group.items.filter((it) => it.status === 'running'),
    [group.items],
  );
  const queuedItems = useMemo(
    () => group.items.filter((it) => it.status === 'queued'),
    [group.items],
  );
  const finishedItems = useMemo(
    () =>
      group.items.filter(
        (it) => it.status === 'completed' || it.status === 'failed' || it.status === 'cancelled',
      ),
    [group.items],
  );

  const labelById = useMemo(() => {
    const map = new Map<string, string>();
    for (const it of group.items) {
      map.set(it.id, it.label);
    }
    return map;
  }, [group.items]);

  const pctCompleted =
    group.total > 0 ? Math.min(100, Math.round((group.completed / group.total) * 100)) : 0;
  const pctFailed =
    group.total > 0 ? Math.min(100 - pctCompleted, Math.round((group.failed / group.total) * 100)) : 0;

  const handleCancelItem = useCallback(
    async (item: TaskGroupItemSnapshot) => {
      if (!item.task_id) return;
      const tid = item.task_id;
      setCancellingIds((prev) => {
        const next = new Set(prev);
        next.add(tid);
        return next;
      });
      try {
        await invoke('agent_task_cancel', { kind: 'subagent', id: tid });
        onRefresh?.();
      } catch (e) {
        useAgentStore
          .getState()
          .setError(t('agent.status.failed-to-cancel-error', { error: String(e) }));
      } finally {
        setCancellingIds((prev) => {
          const next = new Set(prev);
          next.delete(tid);
          return next;
        });
      }
    },
    [onRefresh, t],
  );

  const openPreview = useCallback(async (item: TaskGroupItemSnapshot) => {
    setPreviewItem(item);
    setPreviewCopied(false);
    const fallback = item.summary_preview || item.error || '';
    if (!item.task_id) {
      setPreviewText(fallback);
      setPreviewLoading(false);
      return;
    }
    setPreviewLoading(true);
    setPreviewText(fallback);
    try {
      const res = await invoke<AgentTaskResultPayload>('agent_task_result', {
        taskId: item.task_id,
      });
      if (res && typeof res.text === 'string' && res.text.trim()) {
        setPreviewText(res.text);
      }
    } catch {
      // 历史会话或任务已被清理时，保留 summary_preview / error 作为降级内容
    } finally {
      setPreviewLoading(false);
    }
  }, []);

  const handleCopyPreview = useCallback(async () => {
    if (!previewText) return;
    try {
      await navigator.clipboard.writeText(previewText);
      setPreviewCopied(true);
      setTimeout(() => setPreviewCopied(false), 1600);
    } catch {
      // 剪贴板不可用时静默
    }
  }, [previewText]);

  const handleContinue = useCallback(
    (item?: TaskGroupItemSnapshot) => {
      if (!onContinueAnalysis) return;
      const prompt = item
        ? t('agent.task-group.continue-item-prompt', {
            goal: group.goal,
            label: item.label,
          })
        : t('agent.task-group.continue-group-prompt', { goal: group.goal });
      setPreviewItem(null);
      onContinueAnalysis(prompt);
    },
    [group.goal, onContinueAnalysis, t],
  );

  const visibleFinished = showAllResults
    ? finishedItems
    : finishedItems.slice(0, MAX_COLLAPSED_RESULTS);

  return (
    <div className={`task-group is-${group.status}${compact ? ' is-compact' : ''}`}>
      {/* 顶栏：Astra · 多 Agent 协作 + 状态胶囊 */}
      <div className="task-group__head">
        <div className="task-group__brand">
          <Layers size={14} strokeWidth={2} />
          <span className="task-group__title">{t('agent.task-group.title')}</span>
        </div>
        <span className={`task-group__status is-${group.status}`}>
          {group.status === 'running' && (
            <Loader2 size={11} strokeWidth={2.2} className="task-group__spin" />
          )}
          {t(GROUP_STATUS_KEY[group.status])}
        </span>
      </div>

      {/* 任务目标 */}
      {group.goal && (
        <div className="task-group__goal-block">
          <div className="task-group__sec-label">{t('agent.task-group.goal')}</div>
          <div className="task-group__goal">{group.goal}</div>
        </div>
      )}

      {/* 整体进度条 */}
      <div className="task-group__progress">
        <div className="task-group__progress-row">
          <span className="task-group__sec-label">{t('agent.task-group.overall-progress')}</span>
          <span className="task-group__progress-num">
            <strong>{group.completed}</strong> / {group.total}
          </span>
        </div>
        <div
          className="task-group__bar"
          role="progressbar"
          aria-valuenow={group.completed}
          aria-valuemin={0}
          aria-valuemax={group.total}
        >
          <div className="task-group__bar-fill" style={{ width: `${pctCompleted}%` }} />
          {pctFailed > 0 && (
            <div className="task-group__bar-fail" style={{ width: `${pctFailed}%` }} />
          )}
        </div>
      </div>

      {/* 三列 KPI：已完成 / 运行中 / 失败 */}
      <div className="task-group__kpis">
        <div className="task-group__kpi is-completed">
          <span className="task-group__kpi-val">{group.completed}</span>
          <span className="task-group__kpi-label">{t('agent.task-group.kpi.completed')}</span>
        </div>
        <div className="task-group__kpi is-running">
          <span className="task-group__kpi-val">{group.running}</span>
          <span className="task-group__kpi-label">{t('agent.task-group.kpi.running')}</span>
        </div>
        <div className="task-group__kpi is-failed">
          <span className="task-group__kpi-val">{group.failed}</span>
          <span className="task-group__kpi-label">{t('agent.task-group.kpi.failed')}</span>
        </div>
      </div>

      {/* 排队 / 取消补充计数（仅非零时展示） */}
      {(group.queued > 0 || group.cancelled > 0) && (
        <div className="task-group__submeta">
          {group.queued > 0 && (
            <button
              type="button"
              className="task-group__submeta-btn"
              onClick={() => setShowQueued((v) => !v)}
            >
              <Clock size={11} strokeWidth={2} />
              {t('agent.task-group.kpi.queued-count', { count: group.queued })}
              <ChevronDown
                size={11}
                strokeWidth={2}
                className={`task-group__chev${showQueued ? ' is-open' : ''}`}
              />
            </button>
          )}
          {group.cancelled > 0 && (
            <span className="task-group__submeta-tag">
              {t('agent.task-group.kpi.cancelled-count', { count: group.cancelled })}
            </span>
          )}
        </div>
      )}

      {/* 排队中的任务（点击上方排队计数可展开查看依赖关系） */}
      {showQueued && queuedItems.length > 0 && (
        <div className="task-group__section">
          <div className="task-group__list">
            {queuedItems.map((it) => (
              <div key={it.id} className="task-group__item is-queued">
                <div className="task-group__item-main">
                  <div className="task-group__item-title">{it.label}</div>
                  {it.depends_on && it.depends_on.length > 0 && (
                    <div className="task-group__item-detail task-group__deps">
                      <GitBranch size={11} strokeWidth={2} />
                      <span>
                        {t('agent.task-group.waiting-on', {
                          deps: it.depends_on.map((d) => labelById.get(d) ?? d).join(', '),
                        })}
                      </span>
                    </div>
                  )}
                </div>
                <span className="task-group__item-pill is-queued">
                  {t('agent.task-group.item.queued')}
                </span>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* 当前执行中的任务 */}
      {runningItems.length > 0 && (
        <div className="task-group__section">
          <div className="task-group__sec-head">
            <span className="task-group__sec-label">{t('agent.task-group.running-section')}</span>
          </div>
          <div className="task-group__list">
            {runningItems.map((it) => {
              const cancelling = !!it.task_id && cancellingIds.has(it.task_id);
              const detail = formatRunningDetail(it, t);
              return (
                <div key={it.id} className="task-group__item is-running">
                  <div className="task-group__item-main">
                    <div className="task-group__item-title">{it.label}</div>
                    <div className="task-group__item-detail" title={detail}>
                      {detail}
                    </div>
                  </div>
                  <div className="task-group__item-right">
                    <span className="task-group__item-pill is-running">
                      <Loader2 size={10} strokeWidth={2.2} className="task-group__spin" />
                      {t('agent.task-group.item.running')}
                    </span>
                    {it.task_id && (
                      <button
                        type="button"
                        className="task-group__item-cancel"
                        disabled={cancelling}
                        aria-label={t('agent.task-group.cancel-item')}
                        title={t('agent.task-group.cancel-item')}
                        onClick={() => void handleCancelItem(it)}
                      >
                        <X size={12} strokeWidth={2} />
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* 任务成果 */}
      {finishedItems.length > 0 && (
        <div className="task-group__section">
          <div className="task-group__sec-head">
            <span className="task-group__sec-label">{t('agent.task-group.results-section')}</span>
            <span className="task-group__sec-count">
              {t('agent.task-group.results-count', { count: group.completed })}
            </span>
          </div>
          <div className="task-group__results">
            {visibleFinished.map((it) => {
              const previewable = Boolean(it.task_id || it.summary_preview || it.error);
              const snippet = it.summary_preview || it.error || '';
              return (
                <button
                  key={it.id}
                  type="button"
                  className={`task-group__result is-${it.status}`}
                  disabled={!previewable}
                  onClick={() => previewable && void openPreview(it)}
                >
                  <span className="task-group__result-icon">
                    {it.status === 'completed' ? (
                      <CircleCheck size={13} strokeWidth={1.9} />
                    ) : it.status === 'cancelled' ? (
                      <CircleX size={13} strokeWidth={1.9} />
                    ) : (
                      <CircleAlert size={13} strokeWidth={1.9} />
                    )}
                  </span>
                  <span className="task-group__result-body">
                    <span className="task-group__result-title">{it.label}</span>
                    {snippet && <span className="task-group__result-snippet">{snippet}</span>}
                  </span>
                  {previewable && (
                    <span className="task-group__result-cta">
                      <Eye size={12} strokeWidth={1.8} />
                      {t('agent.task-group.preview')}
                    </span>
                  )}
                </button>
              );
            })}
          </div>

          {finishedItems.length > MAX_COLLAPSED_RESULTS && (
            <button
              type="button"
              className="task-group__more"
              onClick={() => setShowAllResults((v) => !v)}
            >
              {showAllResults
                ? t('agent.task-group.collapse-results')
                : t('agent.task-group.show-all-results', { count: finishedItems.length })}
            </button>
          )}

          {/* 底部成果操作栏：可预览 · 可继续分析 */}
          {onContinueAnalysis && group.completed > 0 && (
            <div className="task-group__footer">
              <span className="task-group__footer-hint">{t('agent.task-group.footer-hint')}</span>
              <button
                type="button"
                className="task-group__continue-btn"
                onClick={() => handleContinue()}
              >
                {t('agent.task-group.continue-analysis')}
                <ArrowRight size={12} strokeWidth={2} />
              </button>
            </div>
          )}
        </div>
      )}

      {/* 成果全文预览弹窗 */}
      <Modal
        open={previewItem !== null}
        onClose={() => setPreviewItem(null)}
        variant="wide"
        title={
          previewItem
            ? t('agent.task-group.preview-title', { label: previewItem.label })
            : t('agent.task-group.results-section')
        }
        footer={
          <div className="task-group__modal-footer">
            <button
              type="button"
              className="task-group__modal-btn"
              disabled={!previewText}
              onClick={() => void handleCopyPreview()}
            >
              {previewCopied ? <Check size={13} strokeWidth={2} /> : <Copy size={13} strokeWidth={1.8} />}
              {previewCopied ? t('agent.entry.copied') : t('agent.entry.copy')}
            </button>
            {onContinueAnalysis && previewItem && (
              <button
                type="button"
                className="task-group__modal-btn is-primary"
                onClick={() => handleContinue(previewItem)}
              >
                {t('agent.task-group.continue-analysis')}
                <ArrowRight size={13} strokeWidth={2} />
              </button>
            )}
          </div>
        }
      >
        {previewLoading ? (
          <div className="task-group__modal-loading">
            <Loader2 size={15} strokeWidth={2} className="task-group__spin" />
            <span>{t('agent.task-group.loading-result')}</span>
          </div>
        ) : previewText ? (
          <div className="task-group__modal-md">
            <MarkdownMessage content={previewText} />
          </div>
        ) : (
          <div className="task-group__modal-empty">{t('agent.task-group.no-result')}</div>
        )}
      </Modal>
    </div>
  );
}

/**
 * 输入框上方紧凑任务组吸顶条：
 * 当当前会话存在运行中的并行协作任务组时展示单行进度条，点击可展开完整 TaskGroupCard，
 * 避免与对话流内联卡片视觉重复，同时在用户滚走时仍保持全局进度可见。
 */
export function SessionTaskGroups({
  sessionId,
  agentRunning,
  onContinueAnalysis,
}: {
  sessionId: string;
  agentRunning: boolean;
  onContinueAnalysis?: (prompt: string) => void;
}) {
  const t = useT();
  const [groups, setGroups] = useState<TaskGroupSnapshot[]>([]);
  const [expanded, setExpanded] = useState(false);

  const poll = useCallback(async () => {
    if (!sessionId) {
      setGroups([]);
      return;
    }
    try {
      const list = await invoke<TaskGroupSnapshot[]>('agent_task_groups', { sessionId });
      setGroups(list);
    } catch {
      // 纯 web 调试等后端不可用场景静默
    }
  }, [sessionId]);

  useEffect(() => {
    setExpanded(false);
    void poll();
  }, [poll]);

  const activeGroup = useMemo(
    () => groups.find((g) => g.status === 'running') ?? null,
    [groups],
  );

  useEffect(() => {
    if (!activeGroup && !agentRunning) return;
    const intervalMs = activeGroup ? 2000 : 4000;
    const timer = setInterval(() => {
      void poll();
    }, intervalMs);
    return () => clearInterval(timer);
  }, [activeGroup, agentRunning, poll]);

  if (!activeGroup) return null;

  const pct =
    activeGroup.total > 0
      ? Math.min(100, Math.round((activeGroup.completed / activeGroup.total) * 100))
      : 0;

  return (
    <div className="task-group-dock">
      <button
        type="button"
        className={`task-group-dock__pill${expanded ? ' is-open' : ''}`}
        aria-expanded={expanded}
        onClick={() => setExpanded((v) => !v)}
      >
        <Loader2 size={12} strokeWidth={2.2} className="task-group__spin" />
        <span className="task-group-dock__brand">{t('agent.task-group.title')}</span>
        <span className="task-group-dock__sep">·</span>
        <span className="task-group-dock__goal" title={activeGroup.goal}>
          {activeGroup.goal}
        </span>
        <span className="task-group-dock__bar" aria-hidden="true">
          <span className="task-group-dock__bar-fill" style={{ width: `${pct}%` }} />
        </span>
        <span className="task-group-dock__stat">
          {activeGroup.completed}/{activeGroup.total}
        </span>
        <ChevronDown
          size={12}
          strokeWidth={2}
          className={`task-group__chev${expanded ? ' is-open' : ''}`}
        />
      </button>
      {expanded && (
        <div className="task-group-dock__panel">
          <TaskGroupCard
            group={activeGroup}
            compact
            onContinueAnalysis={onContinueAnalysis}
            onRefresh={() => void poll()}
          />
        </div>
      )}
    </div>
  );
}
