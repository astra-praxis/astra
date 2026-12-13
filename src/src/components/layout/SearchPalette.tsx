/**
 * 全局搜索弹窗（Spotlight 式）：
 * - 顶部大号搜索框（打开即聚焦），下方为结果，底部三张小卡片切换范围
 * - 范围：全部 / 历史 / 工作空间；工作空间默认当前活动空间，可点其他空间切换
 * - 点击会话切换 Agent 会话；点击项目把 Agent 绑定到该项目
 */
import { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useNavigate } from 'react-router';
import { Bot, FolderOpen, MessageSquare, Search, X } from 'lucide-react';
import { useAgentStore } from '@/stores/agent';
import { useWorkspaceStore, type ProjectItem, type WorkspaceConfig } from '@/stores/workspace';
import { useT } from '@/lib/i18n';
import type { AgentSessionMeta } from '@/pages/agent/AgentHistoryPanel';

type Mode = 'all' | 'history' | 'workspace';

const MODES: { id: Mode; label: string; hint: string }[] = [
  { id: 'all', label: 'layout.search.mode-all', hint: 'layout.search.mode-all.hint' },
  { id: 'history', label: 'layout.search.mode-history', hint: 'layout.search.mode-history.hint' },
  { id: 'workspace', label: 'layout.search.mode-workspace', hint: 'layout.search.mode-workspace.hint' },
];

type Result =
  | { kind: 'session'; s: AgentSessionMeta }
  | { kind: 'project'; p: ProjectItem }
  | { kind: 'workspace'; w: WorkspaceConfig };

function keyOf(r: Result): string {
  if (r.kind === 'session') return `s:${r.s.id}`;
  if (r.kind === 'project') return `p:${r.p.path}`;
  return `w:${r.w.path}`;
}

function shortTime(ts: number): string {
  const d = new Date(ts * 1000);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getMonth() + 1}/${d.getDate()} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export default function SearchPalette({ open, onClose }: { open: boolean; onClose: () => void }) {
  const navigate = useNavigate();
  const tr = useT();

  const sessions = useAgentStore((s) => s.sessions);
  const refreshSessions = useAgentStore((s) => s.refreshSessions);

  const workspaces = useWorkspaceStore((s) => s.workspaces);
  const projects = useWorkspaceStore((s) => s.projects);
  const activePath = useWorkspaceStore((s) => s.activePath);
  const activeName = useWorkspaceStore((s) => s.activeName);
  const switchWorkspace = useWorkspaceStore((s) => s.switchWorkspace);

  const [query, setQuery] = useState('');
  const [mode, setMode] = useState<Mode>('all');
  const [cursor, setCursor] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);

  // 打开时复位并聚焦（portal 挂载后下一帧 focus 更稳）
  useEffect(() => {
    if (!open) return;
    setQuery('');
    setMode('all');
    setCursor(0);
    void refreshSessions();
    const t = window.setTimeout(() => inputRef.current?.focus(), 30);
    return () => window.clearTimeout(t);
  }, [open, refreshSessions]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        onClose();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [open, onClose]);

  useEffect(() => {
    setCursor(0);
  }, [query, mode]);

  const q = query.trim().toLowerCase();

  const historyHits = useMemo(() => {
    const base = sessions.filter((s) => !s.archived);
    const list = q
      ? base.filter((s) => `${s.title} ${s.project_name}`.toLowerCase().includes(q))
      : base;
    return list.slice(0, 50);
  }, [sessions, q]);

  const workspaceHits = useMemo(() => {
    if (!q) return workspaces;
    return workspaces.filter((w) => `${w.name} ${w.path}`.toLowerCase().includes(q));
  }, [workspaces, q]);

  const projectHits = useMemo(() => {
    if (!q) return projects;
    return projects.filter((p) => `${p.name} ${p.path}`.toLowerCase().includes(q));
  }, [projects, q]);

  const showHistory = mode !== 'workspace';
  const showWorkspace = mode === 'workspace' || (mode === 'all' && q.length > 0);

  const flat: Result[] = useMemo(() => {
    const out: Result[] = [];
    if (showHistory) out.push(...historyHits.map((s) => ({ kind: 'session' as const, s })));
    if (showWorkspace) {
      out.push(...workspaceHits.map((w) => ({ kind: 'workspace' as const, w })));
      out.push(...projectHits.map((p) => ({ kind: 'project' as const, p })));
    }
    return out;
  }, [showHistory, showWorkspace, historyHits, workspaceHits, projectHits]);

  if (!open) return null;

  function openSession(s: AgentSessionMeta) {
    const st = useAgentStore.getState();
    if (st.sessionBusy) return;
    if (s.id !== st.sessionId) {
      if (st.entries.length > 0) void st.saveSession(st.sessionId).catch(() => {});
      st.activateSession(s);
    }
    onClose();
    navigate('/agent');
  }

  function openProject(path: string) {
    useAgentStore.getState().openDraftForProject(path);
    onClose();
    navigate('/agent');
  }

  async function pickWorkspace(path: string) {
    if (path !== activePath) await switchWorkspace(path);
  }

  function activate(r: Result) {
    if (r.kind === 'session') openSession(r.s);
    else if (r.kind === 'project') openProject(r.p.path);
    else void pickWorkspace(r.w.path);
  }

  const cursorKey = flat[cursor] ? keyOf(flat[cursor]) : '';

  let idx = -1;
  const nextIdx = () => {
    idx += 1;
    return idx;
  };

  return createPortal(
    <div className="sp-overlay" onMouseDown={onClose}>
      <div
        className="sp"
        role="dialog"
        aria-modal="true"
        aria-label={tr('layout.search.search')}
        onMouseDown={(e) => e.stopPropagation()}
      >
        {/* 大号搜索框 */}
        <div className="sp__bar">
          <Search size={19} strokeWidth={1.9} className="sp__bar-icon" />
          <input
            ref={inputRef}
            autoFocus
            value={query}
            placeholder={tr('layout.search.search-conversations-projects-or-workspa')}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown') {
                e.preventDefault();
                setCursor((c) => Math.min(c + 1, Math.max(flat.length - 1, 0)));
              } else if (e.key === 'ArrowUp') {
                e.preventDefault();
                setCursor((c) => Math.max(c - 1, 0));
              } else if (e.key === 'Enter') {
                e.preventDefault();
                const target = flat[cursor] ?? flat[0];
                if (target) activate(target);
              }
            }}
          />
          {query ? (
            <button type="button" className="sp__clear" onClick={() => setQuery('')} aria-label={tr('layout.search.clear')}>
              <X size={14} strokeWidth={2.2} />
            </button>
          ) : (
            <span className="sp__esc">ESC</span>
          )}
        </div>

        {/* 结果 */}
        <div className="sp__results">
          {showHistory && historyHits.length > 0 && (
            <div className="sp__group">
              <div className="sp__group-name">{tr('layout.search.conversation-history')}</div>
              {historyHits.map((s) => {
                const i = nextIdx();
                return (
                  <div
                    key={s.id}
                    role="button"
                    tabIndex={-1}
                    className={`sp__row${keyOf({ kind: 'session', s }) === cursorKey ? ' is-cursor' : ''}`}
                    onMouseEnter={() => setCursor(i)}
                    onClick={() => openSession(s)}
                  >
                    <span className="sp__row-icon"><MessageSquare size={14} strokeWidth={1.8} /></span>
                    <span className="sp__row-main">
                      <span className="sp__row-title">{s.title || tr('layout.search.agent-session')}</span>
                      <span className="sp__row-meta">
                        {s.project_name || (s.project_path ? s.project_path.split('/').pop() : '') || tr('layout.search.plain-chat')}
                        <span className="sp__dot">·</span>
                        {shortTime(s.updated_at)}
                      </span>
                    </span>
                  </div>
                );
              })}
            </div>
          )}

          {showWorkspace && workspaceHits.length > 0 && (
            <div className="sp__group">
              <div className="sp__group-name">{tr('layout.search.workspaces')}</div>
              {workspaceHits.map((w) => {
                const i = nextIdx();
                return (
                  <div
                    key={w.path}
                    role="button"
                    tabIndex={-1}
                    className={`sp__row${keyOf({ kind: 'workspace', w }) === cursorKey ? ' is-cursor' : ''}${w.path === activePath ? ' is-current' : ''}`}
                    onMouseEnter={() => setCursor(i)}
                    onClick={() => void pickWorkspace(w.path)}
                    title={w.path}
                  >
                    <span className="sp__row-icon"><FolderOpen size={14} strokeWidth={1.8} /></span>
                    <span className="sp__row-main">
                      <span className="sp__row-title">
                        {w.name || w.path.split('/').pop()}
                        {w.path === activePath && <span className="sp__badge">{tr('layout.search.current')}</span>}
                      </span>
                      <span className="sp__row-meta">{w.path}</span>
                    </span>
                  </div>
                );
              })}
            </div>
          )}

          {showWorkspace && projectHits.length > 0 && (
            <div className="sp__group">
              <div className="sp__group-name">
                {tr('layout.search.projects')}{activeName ? ` · ${activeName}` : ''}
              </div>
              {projectHits.map((p) => {
                const i = nextIdx();
                return (
                  <div
                    key={p.path}
                    role="button"
                    tabIndex={-1}
                    className={`sp__row${keyOf({ kind: 'project', p }) === cursorKey ? ' is-cursor' : ''}`}
                    onMouseEnter={() => setCursor(i)}
                    onClick={() => openProject(p.path)}
                    title={p.path}
                  >
                    <span className="sp__row-icon"><Bot size={14} strokeWidth={1.8} /></span>
                    <span className="sp__row-main">
                      <span className="sp__row-title">{p.name}</span>
                      <span className="sp__row-meta">{p.path}</span>
                    </span>
                  </div>
                );
              })}
            </div>
          )}

          {flat.length === 0 && (
            <div className="sp__empty">
              <Search size={20} strokeWidth={1.5} />
              <p>{q ? tr('layout.search.no-matches') : mode === 'workspace' ? tr('layout.search.no-projects-in-the-current-workspace') : tr('layout.search.no-sessions-yet')}</p>
            </div>
          )}
        </div>

        {/* 范围卡片 */}
        <div className="sp__modes">
          {MODES.map((m) => (
            <button
              key={m.id}
              type="button"
              className={`sp__mode${mode === m.id ? ' is-active' : ''}`}
              onClick={() => setMode(m.id)}
            >
              <span className="sp__mode-label">{tr(m.label)}</span>
              <span className="sp__mode-hint">{tr(m.hint)}</span>
            </button>
          ))}
        </div>
      </div>
    </div>,
    document.body,
  );
}
