/**
 * 文件变更卡片（FileChanges）
 *
 * 展示一次 Agent Run 实际修改了哪些文件。数据边界：
 * - 卡片条目由 store 在 Run 终态时从工具 artifacts 聚合（宿主事实，
 *   不经模型自述），本组件只负责呈现；可恢复性（restorable）在挂载后
 *   从宿主命令 agent_change_sets 补全，未确认前隐藏恢复入口。
 * - 「查看差异 / 恢复修改」按需调用宿主命令（agent_change_sets /
 *   agent_change_diff / agent_change_restore），不在消息里内联 diff 数据。
 * - restorable=false 的文件（无快照，如目录/超大文件）隐藏恢复入口。
 */
import { Suspense, lazy, useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import {
  CheckCheck,
  ChevronDown,
  ChevronRight,
  CircleCheck,
  Diff,
  ExternalLink,
  FileEdit,
  FilePlus,
  FileMinus,
  LoaderCircle,
  Undo2,
} from 'lucide-react';
import Modal from '@/components/ui/Modal';
import { useAgentStore } from '@/stores/agent';
import type { FileChangeItem } from '@/stores/agent';
import { useWorkspaceStore } from '@/stores/workspace';
import { openWithEditor } from '@/lib/openService';
import { useT } from '@/lib/i18n';
import { DIFF_LANGUAGE } from './monacoLanguages';
import './FileChangesCard.scss';

// Monaco 体积大（VSCode 核心编辑器），懒加载成独立 chunk，仅打开差异时加载
const MonacoView = lazy(() => import('./MonacoView'));

const KIND_META: Record<FileChangeItem['kind'], { label: string; icon: typeof FileEdit }> = {
  created: { label: 'agent.file-changes.created', icon: FilePlus },
  modified: { label: 'agent.file-changes.modified', icon: FileEdit },
  deleted: { label: 'agent.file-changes.deleted', icon: FileMinus },
  moved: { label: 'agent.file-changes.moved', icon: FileEdit },
};

interface DiffState {
  path: string;
  diff: string;
  loading: boolean;
  error?: string;
}

interface FileChangesCardProps {
  runId: string;
  files: FileChangeItem[];
}

export function FileChangesCard({ runId, files }: FileChangesCardProps) {
  const t = useT();
  const sessionId = useAgentStore((s) => s.sessionId);
  const running = useAgentStore((s) => s.running || s.sessionBusy);
  const editor = useWorkspaceStore((s) => s.editor);
  const activePath = useWorkspaceStore((s) => s.activePath);
  const [expanded, setExpanded] = useState(files.length <= 6);
  // 宿主确认的可恢复路径集合；null 表示尚未拉取，此时不显示恢复入口（安全降级）
  const [restorableSet, setRestorableSet] = useState<Set<string> | null>(null);
  const [diff, setDiff] = useState<DiffState | null>(null);
  const [confirm, setConfirm] = useState<FileChangeItem[] | null>(null);
  const [restoreBusy, setRestoreBusy] = useState(false);
  const [feedback, setFeedback] = useState<{ ok: boolean; text: string } | null>(null);

  const totals = useMemo(
    () =>
      files.reduce(
        (acc, f) => ({ add: acc.add + f.insertions, del: acc.del + f.deletions }),
        { add: 0, del: 0 },
      ),
    [files],
  );
  useEffect(() => {
    let cancelled = false;
    invoke<{ run_id: string; files: { path: string; restorable: boolean }[] }[]>(
      'agent_change_sets',
      { sessionId },
    )
      .then((sets) => {
        if (cancelled) return;
        const mine = sets.find((s) => s.run_id === runId);
        setRestorableSet(new Set((mine?.files ?? []).filter((f) => f.restorable).map((f) => f.path)));
      })
      .catch(() => {
        if (!cancelled) setRestorableSet(new Set());
      });
    return () => {
      cancelled = true;
    };
  }, [sessionId, runId]);

  const restorable = useMemo(
    () => (restorableSet ? files.filter((f) => restorableSet.has(f.path)) : []),
    [files, restorableSet],
  );

  async function openDiff(path: string) {
    setDiff({ path, diff: '', loading: true });
    try {
      const res = await invoke<{ path: string; diff: string; insertions: number; deletions: number }>(
        'agent_change_diff',
        { sessionId, runId, path },
      );
      setDiff({
        path,
        diff: res.diff || t('agent.file-changes.content-is-unchanged-no-differences'),
        loading: false,
      });
    } catch (e) {
      setDiff({ path, diff: '', loading: false, error: String(e) });
    }
  }

  async function doRestore(targets: FileChangeItem[]) {
    setRestoreBusy(true);
    setFeedback(null);
    try {
      const res = await invoke<{
        restored: { path: string; action: string }[];
        conflicts: { path: string; reason: string }[];
      }>('agent_change_restore', {
        sessionId,
        runId,
        paths: targets.map((t) => t.path),
        force: false,
      });
      const parts: string[] = [];
      if (res.restored.length > 0) {
        parts.push(t('agent.file-changes.restored-n-files', { n: res.restored.length }));
      }
      if (res.conflicts.length > 0) {
        parts.push(t('agent.file-changes.n-rejected-path-reason', { n: res.conflicts.length, path: res.conflicts[0].path, reason: res.conflicts[0].reason }));
      }
      setFeedback({ ok: res.conflicts.length === 0, text: parts.join('；') || t('agent.file-changes.no-files-to-restore') });
      setConfirm(null);
    } catch (e) {
      setFeedback({ ok: false, text: String(e) });
      setConfirm(null);
    } finally {
      setRestoreBusy(false);
    }
  }

  /** 「使用编辑器打开」：调用配置的外部编辑器（open_in_editor 宿主命令） */
  async function openInEditor(f: FileChangeItem) {
    if (!editor.command) {
      setFeedback({ ok: false, text: t('agent.file-changes.configure-a-default-editor-in-settings-f') });
      return;
    }
    try {
      await openWithEditor(f.path, editor.command, activePath || undefined);
      setFeedback({ ok: true, text: t('agent.file-changes.opened-in-editor', { editor: editor.name || editor.command }) });
    } catch (e) {
      setFeedback({ ok: false, text: t('agent.file-changes.failed-to-open-editor-error', { error: String(e) }) });
    }
  }

  return (
    <div className="fcard" data-run={runId}>
      <button
        type="button"
        className="fcard__head"
        onClick={() => setExpanded((v) => !v)}
        aria-expanded={expanded}
      >
        {expanded ? <ChevronDown size={14} strokeWidth={1.8} /> : <ChevronRight size={14} strokeWidth={1.8} />}
        <FileEdit size={14} strokeWidth={1.8} />
        <span className="fcard__title">{t('agent.file-changes.changed-n-files', { n: files.length })}</span>
        <span className="fcard__state">
          <CircleCheck size={12} strokeWidth={2} />
          {t('agent.file-changes.completed')}
        </span>
        <span className="fcard__stats">
          <span className="fcard__add">+{totals.add}</span>
          <span className="fcard__del">−{totals.del}</span>
        </span>
      </button>
      {expanded && (
        <ul className="fcard__list">
          {files.map((f) => {
            const meta = KIND_META[f.kind];
            const Icon = meta.icon;
            return (
              <li key={f.path} className="fcard__row">
                <Icon size={13} strokeWidth={1.8} className={`fcard__kind is-${f.kind}`} />
                <code className="fcard__path" title={f.from ? `${f.from} → ${f.path}` : f.path}>
                  {f.path}
                </code>
                <span className={`fcard__badge is-${f.kind}`}>{t(meta.label)}</span>
                {f.insertions > 0 && <span className="fcard__add">+{f.insertions}</span>}
                {f.deletions > 0 && <span className="fcard__del">−{f.deletions}</span>}
                <span className="fcard__actions">
                  <button
                    type="button"
                    className="fcard__act"
                    disabled={diff?.loading}
                    onClick={() => void openDiff(f.path)}
                  >
                    <Diff size={12} strokeWidth={1.8} />
                    {t('agent.file-changes.view-diff')}
                  </button>
                  <button
                    type="button"
                    className="fcard__act"
                    title={
                      editor.command
                        ? t('agent.file-changes.open-in-editor', { editor: editor.name || editor.command })
                        : t('agent.file-changes.no-editor-configured-set-one-in-settings')
                    }
                    onClick={() => void openInEditor(f)}
                  >
                    <ExternalLink size={12} strokeWidth={1.8} />
                    {t('agent.file-changes.open-in-editor-2')}
                  </button>
                  {restorableSet?.has(f.path) && (
                    <button
                      type="button"
                      className="fcard__act"
                      disabled={running || restoreBusy}
                      title={running ? t('agent.file-changes.the-session-is-running-restore-is-unavai') : undefined}
                      onClick={() => setConfirm([f])}
                    >
                      <Undo2 size={12} strokeWidth={1.8} />
                      {t('agent.file-changes.restore-changes')}
                    </button>
                  )}
                </span>
              </li>
            );
          })}
        </ul>
      )}
      {expanded && restorable.length > 1 && (
        <div className="fcard__foot">
          {feedback && (
            <span className={`fcard__feedback is-${feedback.ok ? 'ok' : 'err'}`}>{feedback.text}</span>
          )}
          <button
            type="button"
            className="fcard__restore-all"
            disabled={running || restoreBusy}
            onClick={() => setConfirm(restorable)}
          >
            {restoreBusy ? (
              <LoaderCircle size={12} strokeWidth={2} className="is-spin" />
            ) : (
              <CheckCheck size={12} strokeWidth={1.8} />
            )}
            {t('agent.file-changes.restore-all-changes')}
          </button>
        </div>
      )}
      {expanded && feedback && restorable.length <= 1 && (
        <div className="fcard__foot">
          <span className={`fcard__feedback is-${feedback.ok ? 'ok' : 'err'}`}>{feedback.text}</span>
        </div>
      )}

      <Modal
        open={diff !== null}
        onClose={() => setDiff(null)}
        title={diff ? t('agent.file-changes.diff-path', { path: diff.path }) : t('agent.file-changes.view-diff')}
        variant="wide"
      >
        {diff?.loading && (
          <div className="fcard__diff-loading">
            <LoaderCircle size={16} strokeWidth={2} className="is-spin" />
            {t('agent.file-changes.loading-diff')}
          </div>
        )}
        {diff && !diff.loading && diff.error && <div className="fcard__diff-error">{diff.error}</div>}
        {diff && !diff.loading && !diff.error && (
          <div className="fcard__diff">
            <Suspense
              fallback={
                <div className="fcard__diff-loading">
                  <LoaderCircle size={16} strokeWidth={2} className="is-spin" />
                  {t('agent.file-changes.loading-editor')}
                </div>
              }
            >
              {/* key 变化时 Monaco 重建（每次打开新文件的差异） */}
              <MonacoView key={diff.path} content={diff.diff} language={DIFF_LANGUAGE} path={diff.path} />
            </Suspense>
          </div>
        )}
      </Modal>

      <Modal
        open={confirm !== null}
        onClose={() => setConfirm(null)}
        title={t('agent.file-changes.restore-changes')}
        variant="confirm"
        footer={
          <>
            <button type="button" className="fcard__btn" onClick={() => setConfirm(null)}>
              {t('agent.file-changes.cancel')}
            </button>
            <button
              type="button"
              className="fcard__btn is-primary"
              disabled={restoreBusy}
              onClick={() => confirm && void doRestore(confirm)}
            >
              {t('agent.file-changes.restore')}
            </button>
          </>
        }
      >
        <div className="fcard__confirm">
          {t('agent.file-changes.restore-the-following-n-files-to-their-s', { n: confirm?.length ?? 0 })}
          <ul>
            {confirm?.map((f) => (
              <li key={f.path}>
                <code>{f.path}</code>
              </li>
            ))}
          </ul>
          {t('agent.file-changes.files-changed-since-then-will-be-rejecte')}
        </div>
      </Modal>
    </div>
  );
}
