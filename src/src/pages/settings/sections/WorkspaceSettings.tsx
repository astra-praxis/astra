/**
 * 工作空间：添加 / 切换 / 移除，操作后立即执行（不经过保存栏）
 */
import { Folder, X } from 'lucide-react';
import SettingsSection from '../components/SettingsSection';
import { useWorkspaceSettings } from '../hooks/useWorkspaceSettings';
import { useT } from '@/lib/i18n';

export default function WorkspaceSettings() {
  const t = useT();
  const { workspaces, activeWorkspace, addWorkspace, removeWorkspace, setActiveWorkspace } =
    useWorkspaceSettings();

  return (
    <SettingsSection iconId="workspace" title={t('settings.workspace.workspaces')} desc={t('settings.workspace.add-multiple-workspace-directories-and-s')}>
      {workspaces.length > 0 ? (
        <div className="ws-list">
          {workspaces.map((ws) => (
            <div
              key={ws.path}
              className={`ws-item${ws.path === activeWorkspace ? ' active' : ''}`}
            >
              <div className="ws-item-left">
                <Folder size={16} strokeWidth={2} />
                <div className="ws-item-info">
                  <span className="ws-item-name">{ws.name}</span>
                  <span className="ws-item-path">{ws.path}</span>
                </div>
              </div>
              <div className="ws-item-actions">
                {ws.path !== activeWorkspace ? (
                  <button
                    className="ws-btn-activate"
                    onClick={() => void setActiveWorkspace(ws.path)}
                    title={t('settings.workspace.switch-to-this-workspace')}
                  >
                    {t('settings.workspace.switch')}
                  </button>
                ) : (
                  <span className="ws-badge-active">{t('settings.workspace.current')}</span>
                )}
                <button
                  className="ws-btn-remove"
                  onClick={() => void removeWorkspace(ws.path)}
                  title={t('settings.workspace.remove')}
                >
                  <X size={14} strokeWidth={2.5} />
                </button>
              </div>
            </div>
          ))}
        </div>
      ) : (
        <div className="ws-empty">
          <span>{t('settings.workspace.no-workspaces-added-yet')}</span>
        </div>
      )}

      <button className="btn-select-folder" onClick={() => void addWorkspace()}>
        <Folder size={18} strokeWidth={2} />
        {t('settings.workspace.add-workspace')}
      </button>
    </SettingsSection>
  );
}
