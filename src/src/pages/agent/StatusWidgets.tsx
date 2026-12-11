/**
 * Agent 状态栏小组件（从 AgentPage 拆出）：思考模式 SplitButton + 上下文用量指示
 * + 运行中子任务胶囊（执行时间 + 取消）。
 */
import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Brain, Check, ChevronDown, Loader2, X } from 'lucide-react';
import { THINKING_EFFORTS, useAgentStore, type AgentUsage, type ThinkingEffort } from '@/stores/agent';
import { useT } from '@/lib/i18n';

/** 力度中文名（同时作为翻译键） */
function effortLabel(t: (k: string) => string, e: ThinkingEffort): string {
  return t(EFFORT_LABEL[e]);
}

const EFFORT_LABEL: Record<ThinkingEffort, string> = {
  minimal: 'agent.effort.minimal',
  low: 'agent.effort.low',
  medium: 'agent.effort.medium',
  high: 'agent.effort.high',
};

/**
 * 思考模式 SplitButton（Zed 式）：主按钮切换开关（开 = accent 高亮），
 * 右侧小 chevron 展开力度菜单。菜单复用现有 popup 样式模式（绝对定位 + 外点关闭）。
 */
export function ThinkingButton(props: {
  enabled: boolean;
  effort: ThinkingEffort;
  onToggle: () => void;
  onEffortChange: (e: ThinkingEffort) => void;
}) {
  const { enabled, effort, onToggle, onEffortChange } = props;
  const t = useT();
  const [menuOpen, setMenuOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);

  // 菜单打开时监听外点关闭（capture 不需要，pointerdown 先于 click 即可）
  useEffect(() => {
    if (!menuOpen) return;
    const onDown = (e: PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) setMenuOpen(false);
    };
    document.addEventListener('pointerdown', onDown);
    return () => document.removeEventListener('pointerdown', onDown);
  }, [menuOpen]);

  return (
    <div ref={rootRef} className={`agent-dock__thinking${enabled ? ' is-on' : ''}`}>
      <button
        type="button"
        className="agent-dock__thinking-main"
        onClick={onToggle}
        aria-pressed={enabled}
        title={t('agent.status.thinking-state-effort-effort-the-model-g', {
          state: enabled ? t('agent.thinking.on') : t('agent.thinking.off'),
          effort: effortLabel(t, effort),
        })}
      >
        <Brain size={14} strokeWidth={1.8} />
      </button>
      <button
        type="button"
        className="agent-dock__thinking-chev"
        onClick={() => setMenuOpen((o) => !o)}
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        aria-label={t('agent.status.choose-thinking-effort')}
        title={t('agent.status.thinking-effort-effort', { effort: effortLabel(t, effort) })}
      >
        <ChevronDown size={11} strokeWidth={2.4} className={menuOpen ? 'agent-dock__thinking-chev-up' : ''} />
      </button>
      {menuOpen && (
        <div className="agent-dock__effort-menu" role="menu">
          {THINKING_EFFORTS.map((e) => (
            <button
              key={e}
              type="button"
              role="menuitemradio"
              aria-checked={effort === e}
              onClick={() => {
                onEffortChange(e);
                setMenuOpen(false);
              }}
            >
              <span>{effortLabel(t, e)}</span>
              {effort === e && <Check size={13} strokeWidth={2.5} />}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** token 数缩写（1234 → 1.2k，1500000 → 1.5M），用于无上限时的用量展示 */
function humanizeTokens(n: number): string {
  if (n >= 1_000_000) {
    const v = n / 1_000_000;
    return `${Number.isInteger(v) ? v : v.toFixed(1)}M`;
  }
  if (n >= 1_000) {
    const v = n / 1_000;
    return `${Number.isInteger(v) ? v : v.toFixed(1)}k`;
  }
  return String(n);
}

/**
 * 上下文用量指示：有 max 显示环形进度 + 百分比（≥85% 警示色）；
 * 无 max 有 total 显示缩写；usage 为 null 不渲染。tooltip 给 input/output/total 明细。
 */
export function ContextUsage({ usage }: { usage: AgentUsage | null }) {
  const t = useT();
  if (!usage) return null;
  const { input, output, total, max } = usage;
  const used = total ?? (input != null && output != null ? input + output : undefined);
  const pct = max != null && max > 0 && used != null ? Math.min(used / max, 1) : null;
  if (pct == null && total == null) return null;
  const detail = t('agent.status.input-input-output-output-total-total-ma', {
    input: input ?? '—',
    output: output ?? '—',
    total: total ?? '—',
    maxPart: max != null ? t('agent.status.limit-max', { max }) : '',
  });
  const hot = pct != null && pct >= 0.85;
  const radius = 6;
  const circumference = 2 * Math.PI * radius;
  return (
    <span className={`agent-dock__usage${hot ? ' is-hot' : ''}`} title={detail}>
      {pct != null ? (
        <>
          <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
            <circle className="agent-dock__usage-track" cx="8" cy="8" r={radius} />
            <circle
              className="agent-dock__usage-arc"
              cx="8"
              cy="8"
              r={radius}
              strokeDasharray={`${circumference * pct} ${circumference}`}
            />
          </svg>
          <span className="agent-dock__usage-pct">{Math.round(pct * 100)}%</span>
        </>
      ) : (
        <span className="agent-dock__usage-total">{humanizeTokens(total!)}</span>
      )}
    </span>
  );
}

// ===== 运行中子任务胶囊（后台子进程 / 子 Agent / 生成 / MCP）=====

interface RunningTask {
  kind: string;
  id: string;
  label: string;
  elapsed_secs: number;
  /** 子 Agent：最新 RunStatus（serde 名） */
  detail?: string | null;
  /** 子 Agent：最近一次工具调用（"tool · args"） */
  last_tool?: string | null;
  /** 子 Agent：所属会话（关联发起委托的对话卡片） */
  session_id?: string | null;
  /** 子 Agent：父会话当前模型名（v1 子 Agent 与父 Run 同模型） */
  model?: string | null;
  /** 进程：工作目录（胶囊显示目录名，tooltip 显示全路径） */
  root?: string | null;
  /** 进程：日志中检测到的本地服务地址（如 http://localhost:5173/） */
  urls?: string[];
}

const KIND_LABEL: Record<string, string> = {
  process: 'agent.task.process',
  subagent: 'agent.task.subagent',
  generation: 'agent.task.generation',
  mcp: 'MCP',
};

/** 从本地服务地址提取短标识：http://localhost:5173/ → :5173 */
function urlBadge(url: string): string | null {
  const m = url.match(/:(\d{2,5})(?:[/?#]|$)/);
  return m ? `:${m[1]}` : null;
}

/** 路径短标识：只取最后一段目录名 */
function rootBadge(root: string): string {
  const parts = root.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? root;
}

/**
 * 运行中子任务胶囊条：显示在输入框上方（对话框外），每个胶囊 =
 * 类型 + 标识（进程：端口/目录；子 Agent：模型）+ 取消。无任务不渲染。
 */
export function RunningSubtasks() {
  // 注意：本组件内 `t` 已被任务参数占用，翻译函数用 tr
  const tr = useT();
  const [tasks, setTasks] = useState<RunningTask[]>([]);

  useEffect(() => {
    let alive = true;
    const poll = async () => {
      try {
        const list = await invoke<RunningTask[]>('agent_tasks_running');
        if (!alive) return;
        setTasks(list);
      } catch {
        // 后端不可用（纯 web 调试）时静默，不打扰对话
      }
    };
    void poll();
    const poller = setInterval(poll, 3000);
    return () => {
      alive = false;
      clearInterval(poller);
    };
  }, []);

  if (tasks.length === 0) return null;

  const cancel = async (t: RunningTask) => {
    setTasks((list) => list.filter((x) => !(x.kind === t.kind && x.id === t.id)));
    try {
      await invoke('agent_task_cancel', { kind: t.kind, id: t.id });
    } catch (e) {
      useAgentStore.getState().setError(tr('agent.status.failed-to-cancel-error', { error: String(e) }));
      void invoke<RunningTask[]>('agent_tasks_running').then((l) => setTasks(l)).catch(() => {});
    }
  };

  return (
    <div className="agent-subtasks">
      <span className="agent-subtasks__label">{tr('agent.status.running-2')}</span>
      {tasks.map((t) => {
        const kind = tr(KIND_LABEL[t.kind] ?? t.kind);
        // 进程标识优先级：端口 > 目录名；tooltip 给全量信息
        const badge =
          t.kind === 'process'
            ? (t.urls?.length ? urlBadge(t.urls[0]) : null) ??
              (t.root ? rootBadge(t.root) : null)
            : null;
        const title = [
          t.label,
          t.root,
          t.urls?.join(' '),
          t.kind === 'subagent' ? t.detail : null,
          t.kind === 'subagent' ? t.last_tool : null,
        ]
          .filter(Boolean)
          .join(' · ');
        return (
          <span key={`${t.kind}:${t.id}`} className="agent-subtasks__chip" title={title}>
            <Loader2 size={11} strokeWidth={2} className="agent-subtasks__spin" />
            <span className="agent-subtasks__kind">{kind}</span>
            {badge && <span className="agent-subtasks__badge" title={t.urls?.join(' ')}>{badge}</span>}
            {t.model && <span className="agent-subtasks__model" title={t.model}>{t.model}</span>}
            <button
              type="button"
              className="agent-subtasks__stop"
              aria-label={tr('agent.status.cancel-kind-task', { kind })}
              title={tr('agent.status.cancel-this-task')}
              onClick={() => void cancel(t)}
            >
              <X size={11} strokeWidth={2} />
            </button>
          </span>
        );
      })}
    </div>
  );
}
