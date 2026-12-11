/**
 * 记忆：Agent 总结开关（重启生效）+ 总结用模型来源（条件展示）
 */
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';
import { useSettingsStore } from '../hooks/useSettings';
import { useT } from '@/lib/i18n';

export default function MemorySettings() {
  const t = useT();
  const draft = useSettingsStore((s) => s.draft);
  const providers = useSettingsStore((s) => s.providers);
  const update = useSettingsStore((s) => s.update);

  if (!draft) return null;

  return (
    <SettingsSection iconId="memory" title={t('settings.memory.memory')} desc={t('settings.memory.how-session-memory-is-summarized-and-whe')}>
      <SettingsRow
        title={t('settings.memory.memory-agent-summary')}
        desc={t('settings.memory.when-on-the-model-summarizes-sessions-an')}
      >
        <button
          type="button"
          role="switch"
          aria-checked={draft.memoryAgentSummary}
          className={`agent-perm-switch${draft.memoryAgentSummary ? ' is-on' : ''}`}
          title={draft.memoryAgentSummary ? t('settings.memory.on-model-summarizes-sessions') : t('settings.memory.off-rule-based-merge')}
          onClick={() => update({ memoryAgentSummary: !draft.memoryAgentSummary })}
        >
          <span className="agent-perm-knob" />
        </button>
      </SettingsRow>

      {draft.memoryAgentSummary && (
        <SettingsRow
          title={t('settings.memory.model-source-for-summaries')}
          desc={t('settings.memory.the-provider-and-active-model-used-for-s')}
        >
          <select
            value={draft.memorySummaryProviderId ?? ''}
            className="agent-perm-input agent-perm-input--select"
            onChange={(e) => update({ memorySummaryProviderId: e.target.value || null })}
          >
            <option value="">{t('settings.memory.auto-first-available')}</option>
            {providers.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
                {p.active_model ? `（${p.active_model}）` : ''}
              </option>
            ))}
          </select>
        </SettingsRow>
      )}
    </SettingsSection>
  );
}
