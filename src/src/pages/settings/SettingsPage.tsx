/**
 * 设置中心外壳：左侧分类导航 + 右侧统一内容区。
 *
 * 右侧每个分类自己渲染 <SettingsPageShell>（标题 + 版式 + 最大宽度），
 * 本页只负责导航、加载与右下角的自动保存轻提示 —— 没有底部保存按钮。
 */
import { useEffect } from 'react';
import { Navigate, useParams } from 'react-router';
import { Check, TriangleAlert } from 'lucide-react';
import SettingsSidebar from './components/SettingsSidebar';
import { ALL_SECTIONS } from './sections';
import { useSettingsStore } from './hooks/useSettings';
import { useT } from '@/lib/i18n';
import '@/components/settings/settings.scss';
import './SettingsPage.scss';

export default function SettingsPage() {
  const { section } = useParams<{ section: string }>();
  const t = useT();

  const load = useSettingsStore((s) => s.load);
  const loaded = useSettingsStore((s) => s.loaded);
  const loadError = useSettingsStore((s) => s.loadError);
  const saving = useSettingsStore((s) => s.saving);
  const savedFlash = useSettingsStore((s) => s.savedFlash);
  const saveError = useSettingsStore((s) => s.saveError);

  useEffect(() => {
    void load();
  }, [load]);

  const activeId = section ?? 'general';
  const active = ALL_SECTIONS.find((s) => s.id === activeId);
  if (!active) {
    return <Navigate to="/settings/general" replace />;
  }

  const ActiveComponent = active.component;

  return (
    <div className="settings-page">
      <aside className="settings-sidebar">
        <div className="sidebar-brand">
          <h1>{t('settings.page.settings')}</h1>
          <p>{t('settings.page.configure-how-astra-works-its-model-beha')}</p>
        </div>
        <SettingsSidebar active={active.id} />
      </aside>

      <div className="settings-main">
        <div className="settings-content" key={active.id}>
          {loadError && (
            <div className="load-error">{t('settings.page.failed-to-load-settings-error', { error: loadError })}</div>
          )}
          {loaded && (
            <ActiveComponent
              title={t(active.label)}
              desc={t(active.desc)}
              layout={active.layout}
            />
          )}
        </div>

        {/* 自动保存轻提示：成功一闪而过，失败常驻到下一次改动 */}
        {saveError ? (
          <div className="ss-autosave is-error" role="alert">
            <TriangleAlert size={12} strokeWidth={2.2} />
            {saveError}
          </div>
        ) : (
          (savedFlash || saving) && (
            <div className="ss-autosave" role="status">
              <Check size={12} strokeWidth={2.6} />
              {saving ? t('settings.models.saving') : t('settings.models.saved')}
            </div>
          )
        )}
      </div>
    </div>
  );
}
