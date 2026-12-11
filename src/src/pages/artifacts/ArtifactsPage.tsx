/**
 * 产物库页面：浏览 Agent 会话产出的文件产物（ARTIFACT_SPEC）。
 *
 * 数据来自 agent_artifact_list（SqliteArtifactRegistry，location-based
 * 元数据登记）。记录只证明「写入时产物存在于 location」，文件可能已被
 * 覆盖或删除——页面不做存活判断，仅提供打开/复制入口。
 *
 * 版本链在前端按 artifact_key 分组（registry 无分页，spec §4）。
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import { Link } from 'react-router';
import { invoke } from '@tauri-apps/api/core';
import {
  ChevronLeft,
  Copy,
  Check,
  ExternalLink,
  FileText,
  History,
} from 'lucide-react';
import { describeArtifact, type Artifact } from '@/components/agent/artifact';
import { openWithEditor } from '@/lib/openService';
import { useT } from '@/lib/i18n';
import { useWorkspaceStore } from '@/stores/workspace';
import './ArtifactsPage.scss';

/** agent.rs AgentArtifactInfo 的前端镜像（camelCase 由后端直接序列化） */
interface AgentArtifactInfo {
  id: string;
  threadId: string;
  artifactKey: string;
  kind: string;
  location: string;
  preview: string | null;
  metadata: unknown;
  version: number;
  previousId: string | null;
  createdAt: number;
  status: string;
}

/** agent_sessions.rs AgentSession 的前端镜像（只取列表展示字段） */
interface AgentSessionBrief {
  id: string;
  title: string;
  projectName: string;
  updatedAt: number;
}

interface ArtifactGroup {
  key: string;
  latest: AgentArtifactInfo;
  history: AgentArtifactInfo[];
}

function groupArtifacts(records: AgentArtifactInfo[]): ArtifactGroup[] {
  const byKey = new Map<string, ArtifactGroup>();
  // list 返回 created_at 升序；升序遍历 + 覆盖 latest 即得每组最新版本
  for (const record of records) {
    const group = byKey.get(record.artifactKey) ?? {
      key: record.artifactKey,
      latest: record,
      history: [],
    };
    group.history.push(record);
    group.latest = record;
    byKey.set(record.artifactKey, group);
  }
  return [...byKey.values()].sort(
    (a, b) => b.latest.createdAt - a.latest.createdAt
  );
}

function describeRecord(
  record: AgentArtifactInfo,
  t: (key: string, vars?: Record<string, string | number>) => string,
) {
  // 复用聊天内 ArtifactList 的种类/模式文案（形状兼容 SDK artifact）
  const sdk: Artifact = {
    id: record.id,
    kind: record.kind,
    location: record.location,
    metadata: record.metadata,
    preview: record.preview,
  };
  return describeArtifact(sdk, t);
}

function formatTime(ms: number): string {
  if (!ms) return '—';
  return new Date(ms).toLocaleString();
}

export default function ArtifactsPage() {
  const t = useT();
  const [sessions, setSessions] = useState<AgentSessionBrief[]>([]);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [records, setRecords] = useState<AgentArtifactInfo[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [copiedId, setCopiedId] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    invoke<AgentSessionBrief[]>('list_agent_sessions')
      .then((list) => {
        if (!cancelled) setSessions(list);
      })
      .catch((e) => {
        if (!cancelled) setError(String(e));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const loadArtifacts = useCallback(async (id: string) => {
    setLoading(true);
    setError(null);
    setExpanded(new Set());
    try {
      const list = await invoke<AgentArtifactInfo[]>('agent_artifact_list', {
        sessionId: id,
      });
      setRecords(list);
    } catch (e) {
      setError(String(e));
      setRecords([]);
    } finally {
      setLoading(false);
    }
  }, []);

  const selectSession = useCallback(
    (id: string) => {
      setSessionId(id);
      void loadArtifacts(id);
    },
    [loadArtifacts]
  );

  const groups = useMemo(() => groupArtifacts(records), [records]);

  const toggleHistory = useCallback((key: string) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);

  const copyLocation = useCallback(async (record: AgentArtifactInfo) => {
    try {
      await navigator.clipboard.writeText(record.location);
      setCopiedId(record.id);
      setTimeout(() => setCopiedId((cur) => (cur === record.id ? null : cur)), 1500);
    } catch {
      /* 剪贴板不可用时静默（与聊天内 ArtifactList 一致） */
    }
  }, []);

  const openInEditor = useCallback(async (record: AgentArtifactInfo) => {
    // 读取当前配置的默认编辑器与活跃工作空间（原先 editorCommand 传空必然启动失败且被静默吞掉）
    const ws = useWorkspaceStore.getState();
    if (!ws.editor.command) return;
    try {
      await openWithEditor(record.location, ws.editor.command, ws.activePath || undefined);
    } catch {
      /* 打开失败静默；location 可能已失效（见页面顶部说明） */
    }
  }, []);

  const activeSession = sessions.find((s) => s.id === sessionId);

  return (
    <div className="artifacts-page">
      <div className="artifacts-header">
        <div className="artifacts-title-row">
          <Link to="/settings" className="btn-back" title={t('artifacts.page.back-to-settings')}>
            <ChevronLeft size={14} strokeWidth={2.5} />
            {t('artifacts.page.back-to-settings')}
          </Link>
          <div className="artifacts-titles">
            <h1>{t('artifacts.page.artifacts')}</h1>
            <p className="artifacts-subtitle">
              {t('artifacts.page.files-registered-as-session-artifacts-pa')}
            </p>
          </div>
        </div>
      </div>

      <div className="artifacts-body">
        <aside className="session-list">
          {sessions.length === 0 && !error ? (
            <div className="session-empty">{t('artifacts.page.no-agent-sessions-yet')}</div>
          ) : (
            sessions.map((s) => (
              <button
                key={s.id}
                type="button"
                className={`session-item${s.id === sessionId ? ' is-active' : ''}`}
                onClick={() => selectSession(s.id)}
              >
                <span className="session-title">{s.title || t('artifacts.page.untitled-session')}</span>
                <span className="session-meta">
                  {s.projectName || t('artifacts.page.plain-chat')} · {formatTime(s.updatedAt)}
                </span>
              </button>
            ))
          )}
        </aside>

        <main className="artifact-detail">
          {error ? <div className="artifacts-error">{error}</div> : null}

          {!sessionId && !error ? (
            <div className="artifact-placeholder">
              <FileText size={28} strokeWidth={1.6} />
              <p>{t('artifacts.page.select-a-session-on-the-left-to-view-its')}</p>
            </div>
          ) : null}

          {sessionId && loading ? (
            <div className="artifact-placeholder">{t('artifacts.page.loading')}</div>
          ) : null}

          {sessionId && !loading && groups.length === 0 && !error ? (
            <div className="artifact-placeholder">
              <FileText size={28} strokeWidth={1.6} />
              <p>{t('artifacts.page.no-artifacts-registered-for-this-session')}</p>
              <p className="artifact-hint">
                {t('artifacts.page.artifacts-are-registered-when-a-tool-suc'
                )}
              </p>
            </div>
          ) : null}

          {sessionId && !loading && groups.length > 0 ? (
            <>
              <div className="artifact-context">
                {activeSession
                  ? t('artifacts.page.name-count-artifacts', {
                      name: activeSession.title || t('artifacts.page.untitled-session'),
                      count: groups.length,
                    })
                  : t('artifacts.page.n-artifacts', { n: groups.length })}
              </div>
              <ul className="artifact-groups">
                {groups.map((group) => {
                  const described = describeRecord(group.latest, t);
                  return (
                    <li key={group.key} className="artifact-group">
                      <div className="artifact-group__header">
                        <span className="artifact-kind">{described.label}</span>
                        <code className="artifact-path">{group.latest.location}</code>
                        <span className="artifact-version">v{group.latest.version}</span>
                      </div>
                      <div className="artifact-group__actions">
                        <button
                          type="button"
                          onClick={() => copyLocation(group.latest)}
                          title={t('artifacts.page.copy-path')}
                        >
                          {copiedId === group.latest.id ? (
                            <Check size={14} />
                          ) : (
                            <Copy size={14} />
                          )}
                          {copiedId === group.latest.id ? t('artifacts.page.copied') : t('artifacts.page.copy-path')}
                        </button>
                        <button type="button" onClick={() => openInEditor(group.latest)}>
                          <ExternalLink size={14} />
                          {t('artifacts.page.open-in-editor')}
                        </button>
                        {group.history.length > 1 ? (
                          <button
                            type="button"
                            className="artifact-history-toggle"
                            onClick={() => toggleHistory(group.key)}
                          >
                            <History size={14} />
                            {expanded.has(group.key)
                              ? t('artifacts.page.hide-history')
                              : t('artifacts.page.history-n-versions', { n: group.history.length })}
                          </button>
                        ) : null}
                      </div>
                      {group.latest.preview ? (
                        <details className="artifact-preview">
                          <summary>{t('artifacts.page.preview')}</summary>
                          <pre>{group.latest.preview}</pre>
                        </details>
                      ) : null}
                      {expanded.has(group.key) ? (
                        <ul className="artifact-history">
                          {[...group.history].reverse().map((record) => {
                            const info = describeRecord(record, t);
                            return (
                              <li key={record.id} className="artifact-history__item">
                                <span className="artifact-kind">{info.label}</span>
                                <code>{record.location}</code>
                                <span>v{record.version}</span>
                                <span className="artifact-time">
                                  {formatTime(record.createdAt)}
                                </span>
                              </li>
                            );
                          })}
                        </ul>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
            </>
          ) : null}
        </main>
      </div>
    </div>
  );
}
