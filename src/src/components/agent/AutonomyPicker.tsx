/**
 * 运行时权限模式控制器（Composer 底栏常驻）：
 * - 直接展示当前 AutoMode 与风险色阶
 * - 点击展开后端 PermissionPolicySnapshot 生成的真实规则说明（允许 / 仍需审批 / 硬安全底线）
 * - 采用单列选项列表（名称 + 1 行摘要）+ 当前生效模式详情区，hover 不切换下方内容，彻底消除弹窗高度跳动
 */
import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import {
  AlertTriangle,
  Check,
  ChevronDown,
  Lock,
  Shield,
  ShieldAlert,
  ShieldCheck,
} from 'lucide-react';
import { AUTO_MODES, useAgentStore, type AutoMode } from '@/stores/agent';
import { useLangStore, useT } from '@/lib/i18n';

export interface AutoModePolicyDto {
  mode: AutoMode;
  label: string;
  summary: string;
  allowed: string[];
  requires_approval: string[];
  always_enforced: string[];
  escalation_warning?: string | null;
  risk_level: 'safe' | 'moderate' | 'elevated' | 'high';
}

export interface PermissionPolicySnapshot {
  current_mode: AutoMode;
  has_project: boolean;
  workspace_count: number;
  confirm_tools: string[];
  project_grant_blocked_tools: string[];
  modes: AutoModePolicyDto[];
}

const DEFAULT_BLOCKED_PROJECT_GRANT_TOOLS = [
  'shell_execute',
  'shell_background',
  'shell_kill',
  'mcp_config_write',
];

/** 拉取后端真实 PermissionPolicySnapshot（随 projectPath / autoMode / lang 自动刷新） */
export function usePermissionPolicies(projectPath: string): PermissionPolicySnapshot | null {
  const autoMode = useAgentStore((s) => s.autoMode);
  const lang = useLangStore((s) => s.lang);
  const [snapshot, setSnapshot] = useState<PermissionPolicySnapshot | null>(null);

  useEffect(() => {
    let cancelled = false;
    invoke<PermissionPolicySnapshot>('agent_permission_policies', {
      projectRoot: projectPath || null,
    })
      .then((res) => {
        if (!cancelled) setSnapshot(res);
      })
      .catch(() => {
        // 纯 web 调试无 Tauri 时保持 null，组件走轻量兜底展示
      });
    return () => {
      cancelled = true;
    };
  }, [projectPath, autoMode, lang]);

  return snapshot;
}

export function blockedProjectGrantSet(snapshot: PermissionPolicySnapshot | null): ReadonlySet<string> {
  return new Set(snapshot?.project_grant_blocked_tools ?? DEFAULT_BLOCKED_PROJECT_GRANT_TOOLS);
}

function ModeIcon({ mode, size = 13 }: { mode: AutoMode; size?: number }) {
  if (mode === 'off') return <ShieldCheck size={size} strokeWidth={2} />;
  if (mode === 'all') return <ShieldAlert size={size} strokeWidth={2} />;
  return <Shield size={size} strokeWidth={2} />;
}

const MODE_RISK_CLASS: Record<AutoMode, string> = {
  off: 'is-safe',
  project: 'is-moderate',
  workspace: 'is-elevated',
  all: 'is-high',
};

const FALLBACK_MODE_LABEL_KEY: Record<AutoMode, string> = {
  off: 'settings.agent.mode-off',
  project: 'settings.agent.mode-project',
  workspace: 'settings.agent.mode-workspace',
  all: 'settings.agent.mode-all',
};

const FALLBACK_MODE_DESC_KEY: Record<AutoMode, string> = {
  off: 'settings.agent.mode-off.desc',
  project: 'settings.agent.mode-project.desc',
  workspace: 'settings.agent.mode-workspace.desc',
  all: 'settings.agent.mode-all.desc',
};

export default function AutonomyPicker({
  snapshot,
  disabled = false,
}: {
  snapshot: PermissionPolicySnapshot | null;
  disabled?: boolean;
}) {
  const t = useT();
  const autoMode = useAgentStore((s) => s.autoMode);
  const setAutoMode = useAgentStore((s) => s.setAutoMode);
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    function onDown(e: MouseEvent) {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    }
    function onKey(e: KeyboardEvent) {
      if (e.key === 'Escape') setOpen(false);
    }
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open]);

  const activePolicy = snapshot?.modes.find((m) => m.mode === autoMode) ?? null;
  const activeLabel = activePolicy?.label ?? t(FALLBACK_MODE_LABEL_KEY[autoMode]);

  return (
    <div className="agent-autonomy" ref={rootRef}>
      <button
        type="button"
        className={`agent-autonomy__btn ${MODE_RISK_CLASS[autoMode]}${open ? ' is-open' : ''}`}
        disabled={disabled}
        onClick={() => setOpen((v) => !v)}
        title={activePolicy?.summary ?? t(FALLBACK_MODE_DESC_KEY[autoMode])}
        aria-haspopup="dialog"
        aria-expanded={open}
      >
        <ModeIcon mode={autoMode} size={13} />
        <span className="agent-autonomy__label">{activeLabel}</span>
        <ChevronDown
          size={11}
          strokeWidth={2.2}
          className={`agent-autonomy__chev${open ? ' is-open' : ''}`}
        />
      </button>

      {open && (
        <div
          className="agent-autonomy__popover"
          role="dialog"
          aria-label={t('agent.autonomy.title')}
        >
          <div className="agent-autonomy__head">
            <span className="agent-autonomy__title">{t('agent.autonomy.title')}</span>
            <span className={`agent-autonomy__badge ${MODE_RISK_CLASS[autoMode]}`}>
              {activeLabel}
            </span>
          </div>
          <p className="agent-autonomy__sub">{t('agent.autonomy.subtitle')}</p>

          <div className="agent-autonomy__modes" role="radiogroup" aria-label={t('agent.autonomy.title')}>
            {AUTO_MODES.map((m) => {
              const dto = snapshot?.modes.find((x) => x.mode === m);
              const selected = autoMode === m;
              const summary = dto?.summary ?? t(FALLBACK_MODE_DESC_KEY[m]);
              return (
                <button
                  key={m}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  className={`agent-autonomy__mode ${MODE_RISK_CLASS[m]}${selected ? ' is-active' : ''}`}
                  onClick={() => setAutoMode(m)}
                >
                  <span className="agent-autonomy__mode-top">
                    <ModeIcon mode={m} size={13} />
                    <span className="agent-autonomy__mode-name">
                      {dto?.label ?? t(FALLBACK_MODE_LABEL_KEY[m])}
                    </span>
                    {selected && <Check size={12} strokeWidth={2.4} className="agent-autonomy__check" />}
                  </span>
                  <span className="agent-autonomy__mode-desc">{summary}</span>
                </button>
              );
            })}
          </div>

          {activePolicy && (
            <div className="agent-autonomy__detail">
              <div className="agent-autonomy__section">
                <div className="agent-autonomy__sec-title">{t('agent.autonomy.allowed')}</div>
                <ul>
                  {activePolicy.allowed.map((line, i) => (
                    <li key={i}>{line}</li>
                  ))}
                </ul>
              </div>
              <div className="agent-autonomy__section">
                <div className="agent-autonomy__sec-title">{t('agent.autonomy.requires-approval')}</div>
                <ul>
                  {activePolicy.requires_approval.map((line, i) => (
                    <li key={i}>{line}</li>
                  ))}
                </ul>
              </div>
              {activePolicy.escalation_warning && (
                <div className={`agent-autonomy__warn ${MODE_RISK_CLASS[activePolicy.mode]}`}>
                  <AlertTriangle size={13} strokeWidth={2} />
                  <span>{activePolicy.escalation_warning}</span>
                </div>
              )}
              <div className="agent-autonomy__safety">
                <Lock size={11} strokeWidth={2} />
                <span>{activePolicy.always_enforced[0]}</span>
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
