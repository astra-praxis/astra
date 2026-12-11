/**
 * 全局侧栏：会话历史列表（搜索已移到顶栏按钮 + 搜索弹窗）。
 *
 * - 时间分桶：今天 / 昨天 / 更早；归档项默认隐藏
 * - 点击会话切换 Agent 会话；悬停显示归档按钮
 */
import { useEffect, useMemo } from 'react';
import { useNavigate } from 'react-router';
import { Archive, Bot, Loader2, Search } from 'lucide-react';
import { hasPendingDecision, useAgentStore } from '@/stores/agent';
import { useT } from '@/lib/i18n';
import type { AgentSessionMeta } from '@/pages/agent/AgentHistoryPanel';

type Bucket = '今天' | '昨天' | '更早';

const BUCKET_ORDER: Bucket[] = ['今天', '昨天', '更早'];

/** 分桶名只用于分组逻辑，展示时按 key 翻译 */
const BUCKET_KEY: Record<Bucket, string> = {
  今天: 'layout.sidebar.today',
  昨天: 'layout.sidebar.yesterday',
  更早: 'layout.sidebar.earlier',
};

function bucketOf(ts: number): Bucket {
  const d = new Date(ts * 1000);
  const today = new Date();
  const start = new Date(today.getFullYear(), today.getMonth(), today.getDate()).getTime();
  if (d.getTime() >= start) return '今天';
  if (d.getTime() >= start - 86400_000) return '昨天';
  return '更早';
}

function formatTime(ts: number): string {
  const d = new Date(ts * 1000);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  if (bucketOf(ts) === '今天') return `${hh}:${mm}`;
  return `${d.getMonth() + 1}/${d.getDate()} ${hh}:${mm}`;
}

interface Props {
  /** 非 macOS 无自定义标题栏时，在侧栏顶部提供搜索入口 */
  onSearch?: () => void;
  showSearchButton?: boolean;
}

export default function SidebarPanel({ onSearch, showSearchButton }: Props) {
  const navigate = useNavigate();
  const t = useT();

  const sessions = useAgentStore((s) => s.sessions);
  const sessionId = useAgentStore((s) => s.sessionId);
  const parked = useAgentStore((s) => s.parked);
  const openTabs = useAgentStore((s) => s.openTabs);
  const running = useAgentStore((s) => s.running);
  const entries = useAgentStore((s) => s.entries);
  const refreshSessions = useAgentStore((s) => s.refreshSessions);

  useEffect(() => {
    void refreshSessions();
  }, [refreshSessions]);

  const buckets = useMemo(() => {
    const base = sessions.filter((s) => !s.archived);
    const map = new Map<Bucket, AgentSessionMeta[]>();
    for (const s of base) {
      const key = bucketOf(s.updated_at);
      const list = map.get(key) ?? [];
      list.push(s);
      map.set(key, list);
    }
    return BUCKET_ORDER.filter((b) => map.has(b)).map((b) => ({ name: b, items: map.get(b)! }));
  }, [sessions]);

  function openSession(s: AgentSessionMeta) {
    const st = useAgentStore.getState();
    if (st.sessionBusy) return;
    if (s.id !== st.sessionId) {
      if (st.entries.length > 0) void st.saveSession(st.sessionId).catch(() => {});
      st.activateSession(s);
    }
    navigate('/agent');
  }

  function archive(id: string, archived: boolean) {
    void useAgentStore.getState().archiveSession(id, archived);
  }

  const empty = buckets.length === 0;

  return (
    <div className="side-panel">
      {showSearchButton && onSearch && (
        <button type="button" className="side-search-entry" onClick={onSearch} title={t('layout.sidebar.search-k')}>
          <Search size={13} strokeWidth={1.9} />
          {t('layout.sidebar.search-conversations-or-workspaces')}
        </button>
      )}

      <div className="side-list">
        {buckets.map((b) => (
          <div key={b.name} className="side-group">
            <div className="side-group__name">{t(BUCKET_KEY[b.name])}</div>
            {b.items.map((s) => {
              const p = parked[s.id];
              const isFlat = s.id === sessionId;
              const runningHere = isFlat ? running : (p?.running ?? false);
              const waiting = hasPendingDecision(isFlat ? entries : (p?.entries ?? []));
              const open = isFlat || openTabs.includes(s.id);
              return (
                <div
                  key={s.id}
                  role="button"
                  tabIndex={0}
                  className={`side-item${s.id === sessionId ? ' is-current' : ''}`}
                  onClick={() => openSession(s)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' || e.key === ' ') {
                      e.preventDefault();
                      openSession(s);
                    }
                  }}
                  title={s.title}
                >
                  <span className="side-item__title">{s.title || t('layout.sidebar.agent-session')}</span>
                  <span className="side-item__meta">
                    {s.project_name || (s.project_path ? s.project_path.split('/').pop() : '') || t('layout.sidebar.plain-chat')}
                    <span className="side-item__sep">·</span>
                    {formatTime(s.updated_at)}
                    {runningHere ? (
                      <span className="side-item__state is-running">
                        <Loader2 size={9} strokeWidth={2.4} className="side-item__spin" />
                        {t('layout.sidebar.running')}
                      </span>
                    ) : waiting ? (
                      <span className="side-item__state is-waiting">{t('layout.sidebar.needs-attention')}</span>
                    ) : open ? (
                      <span className="side-item__state">{t('layout.sidebar.open')}</span>
                    ) : null}
                  </span>
                  <span
                    className="side-item__act"
                    role="button"
                    tabIndex={-1}
                    onClick={(e) => {
                      e.stopPropagation();
                      archive(s.id, !s.archived);
                    }}
                    title={t('layout.sidebar.archive-kept-recoverable-under-archived')}
                  >
                    <Archive size={11} strokeWidth={1.8} />
                  </span>
                </div>
              );
            })}
          </div>
        ))}

        {empty && (
          <div className="side-empty">
            <Bot size={20} strokeWidth={1.5} />
            <p>{t('layout.sidebar.no-sessions-yet')}</p>
          </div>
        )}
      </div>
    </div>
  );
}
