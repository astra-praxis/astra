/**
 * 常规：外观主题（即时生效）+ 项目扫描深度（草稿保存）
 */
import { Check } from 'lucide-react';
import { useThemeStore } from '@/lib/theme';
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';
import AgentThemeGrid from '../components/AgentThemeGrid';
import { useSettingsStore } from '../hooks/useSettings';
import { useT } from '@/lib/i18n';

const themeOptions: { value: 'light' | 'dark' | 'system'; label: string }[] = [
  { value: 'light', label: 'settings.general.theme-light' },
  { value: 'dark', label: 'settings.general.theme-dark' },
  { value: 'system', label: 'settings.general.theme-system' },
];

export default function GeneralSettings() {
  const t = useT();
  const currentTheme = useThemeStore((s) => s.mode);
  const setThemeMode = useThemeStore((s) => s.setMode);

  const draft = useSettingsStore((s) => s.draft);
  const update = useSettingsStore((s) => s.update);

  return (
    <SettingsSection iconId="general" title={t('settings.general.general')} desc={t('settings.general.adjust-appearance-and-default-project-sc')}>
      <SettingsRow stacked title={t('settings.general.appearance-theme')} desc={t('settings.general.choose-the-app-s-display-mode-switches-t')}>
        <div className="theme-grid" role="radiogroup" aria-label={t('settings.general.appearance-theme')}>
          {themeOptions.map((opt) => (
            <button
              key={opt.value}
              role="radio"
              aria-checked={currentTheme === opt.value}
              className={`theme-option${currentTheme === opt.value ? ' selected' : ''}`}
              onClick={() => setThemeMode(opt.value)}
            >
              {/* 迷你主题预览：固定色值展示目标主题外观，不随当前主题变化 */}
              <span className={`theme-preview theme-preview--${opt.value}`}>
                <span className="theme-preview-bar">
                  <i /><i /><i />
                </span>
                <span className="theme-preview-body">
                  <span className="theme-preview-hero" />
                  <span className="theme-preview-line" />
                  <span className="theme-preview-line short" />
                </span>
              </span>
              <span className="theme-meta">
                <span className="theme-name">{t(opt.label)}</span>
                {currentTheme === opt.value && <Check size={15} strokeWidth={2.5} className="theme-check" />}
              </span>
            </button>
          ))}
        </div>
      </SettingsRow>

      <SettingsRow
        title={t('settings.general.language')}
        desc={t('settings.general.language-for-the-ui-and-runtime-text-aut')}
      >
        <select
          value={draft?.language ?? 'auto'}
          className="agent-perm-input agent-perm-input--select"
          onChange={(e) =>
            update({ language: e.target.value as 'auto' | 'zh' | 'en' })
          }
        >
          <option value="auto">{t('settings.general.auto-follow-system')}</option>
          <option value="zh">{t('settings.general.chinese')}</option>
          <option value="en">English</option>
        </select>
      </SettingsRow>

      <SettingsRow
        stacked
        title={t('settings.general.agent-chat-theme')}
        desc={t('settings.general.applies-to-the-agent-chat-page-only-othe')}
      >
        <AgentThemeGrid />
      </SettingsRow>

      <SettingsRow
        title={t('settings.general.project-scan-depth')}
        desc={t('settings.general.maximum-recursion-depth-when-scanning-su')}
      >
        <input
          type="number"
          min={1}
          max={5}
          value={draft?.scanDepth ?? 3}
          className="agent-perm-input"
          onChange={(e) => {
            const n = Number(e.target.value);
            if (Number.isFinite(n)) update({ scanDepth: Math.min(5, Math.max(1, Math.floor(n))) });
          }}
        />
      </SettingsRow>
    </SettingsSection>
  );
}
