/**
 * 顶栏「工作空间」Quick Switcher（替代独立的 /workspace 页面）
 *
 * - 列出 ui-state.json 里的最近工作区，高亮当前项，× 移除记录
 * - 底部：打开本地文件夹…（系统目录选择框 + add_workspace）
 *        新建项目…（复用 create_project，建完直接在 Agent 页开草稿会话）
 */
import { useEffect, useRef, useState } from 'react';
import { useNavigate } from 'react-router';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { Check, FolderOpen, FolderPlus, Loader2, Plus, X } from 'lucide-react';
import { useWorkspaceStore } from '@/stores/workspace';
import { useAgentStore } from '@/stores/agent';
import { useT } from '@/lib/i18n';

interface Props {
  /** 浮层展开方向：标题栏向下、侧栏底部向上 */
  side?: 'down' | 'up';
}

export default function WorkspaceSwitcher({ side = 'down' }: Props) {
  const t = useT();
  const navigate = useNavigate();
  const workspaces = useWorkspaceStore((s) => s.workspaces);
  const activePath = useWorkspaceStore((s) => s.activePath);

  const [open_, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [creating, setCreating] = useState(false);
  const [folderName, setFolderName] = useState('');
  const [projectName, setProjectName] = useState('');
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open_) return;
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
  }, [open_]);

  async function refresh() {
    await useWorkspaceStore.getState().loadFromSettings();
  }

  async function switchTo(path: string) {
    setBusy(true);
    setError('');
    try {
      await useWorkspaceStore.getState().switchWorkspace(path);
      setOpen(false);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function addFolder() {
    setError('');
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        title: t('layout.workspace.pick-folder'),
      });
      if (!picked || typeof picked !== 'string') return;
      const name = picked.split(/[\\/]/).filter(Boolean).pop() || picked;
      await invoke('add_workspace', { name, path: picked });
      await refresh();
      await switchTo(picked);
    } catch (e) {
      setError(String(e));
    }
  }

  async function removeWorkspace(path: string) {
    setError('');
    try {
      await invoke('remove_workspace', { path });
      await refresh();
    } catch (e) {
      setError(String(e));
    }
  }

  async function createProject() {
    if (!activePath) {
      setError(t('layout.workspace.need-workspace'));
      return;
    }
    setBusy(true);
    setError('');
    try {
      const created = await invoke<{ path: string }>('create_project', {
        workspacePath: activePath,
        folderName: folderName.trim(),
        projectName: projectName.trim(),
      });
      setOpen(false);
      setCreating(false);
      setFolderName('');
      setProjectName('');
      useAgentStore.getState().openDraftForProject(created.path);
      navigate('/agent');
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="ws-switch" ref={rootRef}>
      <button
        type="button"
        className={`titlebar-workspace${open_ ? ' is-active' : ''}`}
        onClick={() => setOpen((v) => !v)}
        title={t('settings.nav.workspaces')}
        aria-label={t('settings.nav.workspaces')}
        aria-expanded={open_}
      >
        <FolderOpen size={14} strokeWidth={1.9} />
      </button>

      {open_ && (
        <div className={`ws-switch__pop is-${side}`} role="menu">
          <div className="ws-switch__head">{t('layout.workspace.recent')}</div>

          <div className="ws-switch__list">
            {workspaces.length === 0 && (
              <div className="ws-switch__empty">{t('layout.workspace.empty')}</div>
            )}
            {workspaces.map((ws) => {
              const active = ws.path === activePath;
              return (
                <div key={ws.path} className={`ws-switch__row${active ? ' is-active' : ''}`}>
                  <button
                    type="button"
                    className="ws-switch__item"
                    onClick={() => void switchTo(ws.path)}
                    disabled={busy}
                    title={ws.path}
                  >
                    <span className="ws-switch__icon">
                      {active ? <Check size={12} strokeWidth={2.4} /> : <FolderOpen size={12} strokeWidth={1.9} />}
                    </span>
                    <span className="ws-switch__name">{ws.name}</span>
                  </button>
                  <button
                    type="button"
                    className="ws-switch__remove"
                    onClick={() => void removeWorkspace(ws.path)}
                    title={t('layout.workspace.remove')}
                    aria-label={t('layout.workspace.remove')}
                  >
                    <X size={11} strokeWidth={2.2} />
                  </button>
                </div>
              );
            })}
          </div>

          {creating ? (
            <div className="ws-switch__create">
              <input
                autoFocus
                value={folderName}
                onChange={(e) => setFolderName(e.target.value)}
                placeholder={t('layout.workspace.folder-name')}
                spellCheck={false}
              />
              <input
                value={projectName}
                onChange={(e) => setProjectName(e.target.value)}
                placeholder={t('layout.workspace.project-name')}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && folderName.trim()) {
                    e.preventDefault();
                    void createProject();
                  }
                }}
              />
              <div className="ws-switch__create-actions">
                <button type="button" className="ws-switch__ghost" onClick={() => setCreating(false)}>
                  {t('layout.workspace.cancel')}
                </button>
                <button
                  type="button"
                  className="ws-switch__primary"
                  onClick={() => void createProject()}
                  disabled={busy || !folderName.trim()}
                >
                  {busy ? <Loader2 size={12} className="spin" /> : <Plus size={12} strokeWidth={2.4} />}
                  {t('layout.workspace.create')}
                </button>
              </div>
            </div>
          ) : (
            <div className="ws-switch__footer">
              <button type="button" className="ws-switch__action" onClick={() => void addFolder()}>
                <FolderPlus size={13} strokeWidth={1.9} />
                {t('layout.workspace.open-folder')}
              </button>
              <button
                type="button"
                className="ws-switch__action"
                onClick={() => setCreating(true)}
                disabled={!activePath}
                title={activePath ? undefined : t('layout.workspace.need-workspace')}
              >
                <Plus size={13} strokeWidth={2.2} />
                {t('layout.workspace.new-project')}
              </button>
            </div>
          )}

          {error && <div className="ws-switch__error">{error}</div>}
        </div>
      )}
    </div>
  );
}
