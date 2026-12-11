/**
 * 底部保存栏：三态（已同步 / 未保存 / 失败）+ 保存成功闪现。
 * 草稿为空（尚未加载完成）时不渲染。
 */
import { Check, RotateCcw, Save, TriangleAlert } from 'lucide-react';
import { settingsEqual, useSettingsStore } from '../hooks/useSettings';
import { useT } from '@/lib/i18n';

export default function SettingsSaveBar() {
  const t = useT();
  const draft = useSettingsStore((s) => s.draft);
  const baseline = useSettingsStore((s) => s.baseline);
  const saving = useSettingsStore((s) => s.saving);
  const savedFlash = useSettingsStore((s) => s.savedFlash);
  const saveError = useSettingsStore((s) => s.saveError);
  const save = useSettingsStore((s) => s.save);
  const discard = useSettingsStore((s) => s.discard);

  if (!draft || !baseline) return null;

  const dirty = !settingsEqual(draft, baseline);
  const hasError = saveError.length > 0;

  let dotClass = '';
  let statusText = t('settings.save-bar.settings-are-in-sync-with-the-current-co');
  if (hasError) {
    dotClass = ' error';
    statusText = saveError;
  } else if (dirty) {
    dotClass = ' dirty';
    statusText = t('settings.save-bar.you-have-unsaved-changes-they-take-effec');
  } else if (savedFlash) {
    dotClass = ' saved';
    statusText = t('settings.save-bar.saved');
  }

  return (
    <footer className={`settings-savebar${dirty ? ' is-dirty' : ''}`}>
      <div className="savebar-status">
        <span className={`savebar-dot${dotClass}`} />
        <span className="savebar-text">{statusText}</span>
      </div>
      {(dirty || hasError) && (
        <div className="savebar-actions">
          <button className="btn-discard" onClick={discard} disabled={saving}>
            <RotateCcw size={14} strokeWidth={2} />
            {t('settings.save-bar.discard-changes')}
          </button>
          <button className="btn-save" onClick={() => void save()} disabled={saving}>
            {saving ? (
              t('settings.save-bar.saving')
            ) : savedFlash ? (
              <>
                <Check size={16} strokeWidth={3} />
                {t('settings.save-bar.saved-2')}
              </>
            ) : (
              <>
                <Save size={16} strokeWidth={2.5} />
                {t('settings.save-bar.save-settings')}
              </>
            )}
          </button>
        </div>
      )}
      {!dirty && !hasError && savedFlash && (
        <div className="savebar-actions">
          <span className="savebar-saved-hint">
            <Check size={14} strokeWidth={3} />
          </span>
        </div>
      )}
      {hasError && !dirty && (
        <div className="savebar-actions">
          <span className="savebar-error-hint">
            <TriangleAlert size={14} strokeWidth={2} />
            {t('settings.save-bar.your-changes-are-not-lost-fix-and-retry')}
          </span>
        </div>
      )}
    </footer>
  );
}
