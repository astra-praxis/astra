import { useEffect, useState } from 'react';
import { useNmStore, nmCache, type NodeModulesInfo } from '@/stores/nm';
import { formatBytes } from '@/lib/format';
import Modal from '@/components/ui/Modal';
import { useT } from '@/lib/i18n';
import { Activity, Play, RefreshCw, Trash2 } from 'lucide-react';
import './NodeModulesPanel.scss';

interface Props {
  /** 当前展示的项目路径（变化时自动从缓存恢复或重置） */
  projectPath: string;
  editorName: string;
  onOpenEditor: (path: string) => void;
}

export default function NodeModulesPanel({
  projectPath,
  editorName,
  onOpenEditor,
}: Props) {
  const t = useT();
  const scanning = useNmStore((s) => s.scanning);
  const cleaning = useNmStore((s) => s.cleaning);
  const progress = useNmStore((s) => s.progress);
  const startScan = useNmStore((s) => s.startScan);
  const cleanSingle = useNmStore((s) => s.cleanSingle);
  const cleanAll = useNmStore((s) => s.cleanAll);

  const [nodeModulesList, setNodeModulesList] = useState<NodeModulesInfo[]>([]);
  const [nodeModulesScannedPath, setNodeModulesScannedPath] = useState<string | null>(null);
  const [nodeModulesError, setNodeModulesError] = useState('');
  const [deletingPath, setDeletingPath] = useState<string | null>(null);

  // 切换项目时：有缓存直接展示，无缓存清空等待手动扫描
  useEffect(() => {
    const cached = nmCache.get(projectPath);
    if (cached) {
      setNodeModulesList(cached);
      setNodeModulesScannedPath(projectPath);
    } else {
      setNodeModulesList([]);
      setNodeModulesScannedPath(null);
    }
    setNodeModulesError('');
  }, [projectPath]);

  const nmProjectCount = new Set(nodeModulesList.map((r) => r.project_name)).size;
  const totalNodeModulesSize = nodeModulesList.reduce(
    (sum, r) => sum + r.size_bytes,
    0,
  );

  async function scanNodeModules() {
    if (scanning) return;
    setNodeModulesList([]);
    setNodeModulesError('');
    const result = await startScan(projectPath);
    setNodeModulesList(result || []);
    setNodeModulesScannedPath(projectPath);
    const err = useNmStore.getState().error;
    if (err) setNodeModulesError(err);
  }

  async function doDeleteNodeModule() {
    if (!deletingPath) return;
    const target = deletingPath;
    const cleaned = await cleanSingle(target);
    setNodeModulesList((prev) => {
      const next = prev.filter((r) => !cleaned.includes(r.path));
      nmCache.set(projectPath, next);
      return next;
    });
    const err = useNmStore.getState().error;
    if (err) setNodeModulesError(err);
    setDeletingPath(null);
  }

  async function cleanAllNodeModules() {
    if (nodeModulesList.length === 0 || cleaning) return;
    const cleaned = await cleanAll(nodeModulesList.map((r) => r.path));
    if (cleaned) {
      setNodeModulesList((prev) => {
        const next = prev.filter((r) => !cleaned.includes(r.path));
        nmCache.set(projectPath, next);
        return next;
      });
    }
    const err = useNmStore.getState().error;
    if (err) setNodeModulesError(err);
  }

  return (
    <>
      <div className="nm-panel">
        <div className="nm-panel__section-header">
          <div className="nm-panel__section-title">
            <Activity size={16} strokeWidth={2} />
            <span>{t('home.node-modules.node-modules-cleanup')}</span>
          </div>
          <button
            className="nm-panel__scan-btn"
            onClick={scanNodeModules}
            disabled={scanning}
          >
            {scanning ? (
              <>
                <span className="nm-panel__btn-spinner" />
                {t('home.node-modules.scanning')}
              </>
            ) : (
              <>
                <RefreshCw size={14} strokeWidth={2} />
                {nodeModulesScannedPath === projectPath ? t('home.node-modules.rescan') : t('home.node-modules.scan-node-modules')}
              </>
            )}
          </button>
        </div>

        {scanning && progress && (
          <div className="nm-panel__scan-progress">
            <div className="nm-panel__scan-progress-spinner" />
            <span className="nm-panel__scan-progress-text" title={progress}>
              {progress}
            </span>
          </div>
        )}

        {nodeModulesScannedPath === projectPath && !scanning && (
          <>
            {nodeModulesError && <div className="nm-panel__error">{nodeModulesError}</div>}

            {nodeModulesList.length === 0 ? (
              <div className="nm-panel__empty">
                <span>📦</span>
                <span>{t('home.node-modules.no-node-modules-folders-found-in-this-pr')}</span>
              </div>
            ) : (
              <>
                <div className="nm-panel__summary">
                  <span className="nm-panel__stat">
                    <strong>{nmProjectCount}</strong> {t('home.node-modules.projects')}{' '}
                    <strong>{nodeModulesList.length}</strong> {t('home.node-modules.node-modules')}
                  </span>
                  <span className="nm-panel__stat">
                    {t('home.node-modules.total')} <strong>{formatBytes(totalNodeModulesSize)}</strong>
                  </span>
                  <button
                    className="nm-panel__clean-btn"
                    onClick={cleanAllNodeModules}
                    disabled={cleaning}
                  >
                    {cleaning ? (
                      <>
                        <span className="nm-panel__btn-spinner" />
                        {t('home.node-modules.cleaning')}
                      </>
                    ) : (
                      <>
                        <Trash2 size={13} strokeWidth={2} />
                        {t('home.node-modules.clean-all')}
                      </>
                    )}
                  </button>
                </div>

                <div className="nm-panel__list">
                  {nodeModulesList.map((nmItem) => (
                    <div key={nmItem.path} className="nm-panel__item">
                      <div className="nm-panel__item-content">
                        <div className="nm-panel__item-path" title={nmItem.path}>
                          {nmItem.path}
                        </div>
                        <div className="nm-panel__item-right">
                          <button
                            className="nm-panel__item-open-btn"
                            onClick={() => onOpenEditor(nmItem.project_path)}
                            title={t('home.node-modules.open-in-editor', { editor: editorName || t('home.node-modules.editor') })}
                            aria-label={t('home.node-modules.open-in-editor-2')}
                          >
                            <Play size={13} strokeWidth={2} />
                          </button>
                          <span className="nm-panel__item-size">{nmItem.size_display}</span>
                        </div>
                      </div>
                      <button
                        className="nm-panel__item-delete-btn"
                        onClick={() => setDeletingPath(nmItem.path)}
                        title={t('home.node-modules.delete-this-node-modules')}
                      >
                        <Trash2 size={12} strokeWidth={2} />
                      </button>
                    </div>
                  ))}
                </div>
              </>
            )}
          </>
        )}
      </div>

      {deletingPath && (
        <Modal
          open
          title={t('home.node-modules.delete')}
          variant="confirm"
          onClose={() => setDeletingPath(null)}
          closeOnOverlay={false}
          footer={
            <button
              className="nm-panel__confirm-delete-btn"
              onClick={doDeleteNodeModule}
              disabled={cleaning}
            >
              {cleaning ? (
                <>
                  <span className="nm-panel__btn-spinner" />
                  {t('home.node-modules.deleting')}
                </>
              ) : (
                t('home.node-modules.delete')
              )}
            </button>
          }
        >
          <div className="nm-panel__confirm-body">
            <p>{t('home.node-modules.delete-the-following-node-modules')}</p>
            <p className="nm-panel__confirm-path">{deletingPath.replace(projectPath, '.')}</p>
          </div>
        </Modal>
      )}
    </>
  );
}
