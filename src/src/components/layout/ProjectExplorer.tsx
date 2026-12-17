/**
 * 项目文件浏览器（停靠面板，非弹框）：位于对话与文件预览之间。
 * - 目录树懒加载，目录可展开/收起
 * - 点击文件 → 右侧 FilePreviewPanel 预览（面板本身保持打开，便于继续点别的文件）
 * - 标题栏可在系统文件管理器中打开项目根目录
 */
import { useEffect, useState } from 'react';
import {
  ChevronDown,
  ChevronRight,
  FileText,
  Folder,
  FolderOpen,
  Loader2,
} from 'lucide-react';
import { invoke } from '@tauri-apps/api/core';
import { openWithDefaultApp } from '@/lib/openService';
import { useProjectExplorerStore } from '@/stores/projectExplorer';
import { useFilePreviewStore } from '@/stores/filePreview';
import { useT } from '@/lib/i18n';

interface Entry {
  name: string;
  path: string;
  is_dir: boolean;
}

export default function ProjectExplorer() {
  const open = useProjectExplorerStore((s) => s.open);
  const root = useProjectExplorerStore((s) => s.root);
  const t = useT();

  const [children, setChildren] = useState<Record<string, Entry[]>>({});
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [loading, setLoading] = useState<Set<string>>(new Set());
  const [error, setError] = useState('');

  async function load(path: string) {
    setLoading((s) => new Set(s).add(path));
    try {
      const list = await invoke<Entry[]>('list_dir_entries', { path });
      setChildren((c) => ({ ...c, [path]: list }));
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading((s) => {
        const n = new Set(s);
        n.delete(path);
        return n;
      });
    }
  }

  // 打开时重置并加载根目录
  useEffect(() => {
    if (!open || !root) return;
    setChildren({});
    setExpanded(new Set());
    setLoading(new Set());
    setError('');
    void load(root);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, root]);

  function toggle(path: string) {
    setExpanded((s) => {
      const n = new Set(s);
      if (n.has(path)) {
        n.delete(path);
      } else {
        n.add(path);
        if (!children[path]) void load(path);
      }
      return n;
    });
  }

  function pickFile(path: string) {
    useFilePreviewStore.getState().openFile(path);
  }

  function openInFinder() {
    if (!root) return;
    openWithDefaultApp(root).catch((e) => setError(String(e)));
  }

  if (!open || !root) return null;

  const rootName = root.split(/[\\/]/).filter(Boolean).pop() || root;

  function renderEntries(entries: Entry[], depth: number) {
    return (
      <div className="pex__level">
        {entries.map((e) => {
          const isOpen = expanded.has(e.path);
          const isLoading = loading.has(e.path);
          return (
            <div key={e.path} className="pex__node">
              <div
                className={`pex__row${e.is_dir ? ' is-dir' : ''}`}
                style={{ paddingLeft: 6 + depth * 14 }}
                title={e.path}
                role="button"
                tabIndex={0}
                onClick={() => {
                  if (e.is_dir) {
                    // 目录：树内展开/收起 + 在预览面板打开目录卡片视图
                    toggle(e.path);
                    useFilePreviewStore.getState().openFile(e.path);
                  } else {
                    pickFile(e.path);
                  }
                }}
                onKeyDown={(ev) => {
                  if (ev.key === 'Enter') {
                    ev.preventDefault();
                    if (e.is_dir) {
                      toggle(e.path);
                      useFilePreviewStore.getState().openFile(e.path);
                    } else {
                      pickFile(e.path);
                    }
                  }
                }}
              >
                <span className="pex__chev">
                  {e.is_dir ? (
                    isLoading ? (
                      <Loader2 size={11} strokeWidth={2} className="pex__spin" />
                    ) : isOpen ? (
                      <ChevronDown size={11} strokeWidth={2} />
                    ) : (
                      <ChevronRight size={11} strokeWidth={2} />
                    )
                  ) : null}
                </span>
                {e.is_dir ? (
                  isOpen ? (
                    <FolderOpen size={13} strokeWidth={1.8} />
                  ) : (
                    <Folder size={13} strokeWidth={1.8} />
                  )
                ) : (
                  <FileText size={13} strokeWidth={1.8} />
                )}
                <span className="pex__name">{e.name}</span>
              </div>
              {e.is_dir && isOpen && children[e.path] && renderEntries(children[e.path], depth + 1)}
            </div>
          );
        })}
      </div>
    );
  }

  return (
    <aside className="pex" aria-label={t('layout.explorer.project-files')}>
      <header className="pex__head">
        <span className="pex__title" title={root}>
          <FolderOpen size={14} strokeWidth={1.8} />
          {rootName}
        </span>
        <div className="pex__actions">
          <button type="button" onClick={openInFinder} title={t('layout.explorer.open-in-finder')} aria-label={t('layout.explorer.open-in-finder')}>
            <FolderOpen size={13} strokeWidth={1.8} />
          </button>
        </div>
      </header>
      <div className="pex__sub" title={root}>
        {root}
      </div>

      {error && <div className="pex__error">{error}</div>}

      <div className="pex__body">
        {children[root] ? (
          renderEntries(children[root], 0)
        ) : (
          <div className="pex__loading">
            <Loader2 size={13} className="pex__spin" />
            {t('layout.explorer.loading')}
          </div>
        )}
      </div>
    </aside>
  );
}
