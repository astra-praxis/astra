/**
 * 智能体与规则：版式 A（标准表单流，680px）
 *
 * 两个 Group：「执行与审批」（放权级别 / 自动压缩 / 图片识别）与
 * 「记忆系统」（Agent 摘要开关 + 摘要模型）。
 * 全部经各自 store 即时生效（localStorage / 后端），无保存按钮。
 */
import {
  SettingGroup,
  SettingRow,
  SettingsPageShell,
  Switch,
  type SectionProps,
} from '@/components/settings';
import { useAgentStore, type AutoMode } from '@/stores/agent';
import { useSettingsStore } from '../hooks/useSettings';
import { useT } from '@/lib/i18n';

const AUTO_MODE_OPTIONS: { value: AutoMode; label: string; desc: string }[] = [
  { value: 'off', label: 'settings.agent.mode-off', desc: 'settings.agent.mode-off.desc' },
  { value: 'project', label: 'settings.agent.mode-project', desc: 'settings.agent.mode-project.desc' },
  { value: 'workspace', label: 'settings.agent.mode-workspace', desc: 'settings.agent.mode-workspace.desc' },
  { value: 'all', label: 'settings.agent.mode-all', desc: 'settings.agent.mode-all.desc' },
];

export default function AgentBundle({ title, desc, layout }: SectionProps) {
  const t = useT();
  const autoMode = useAgentStore((s) => s.autoMode);
  const setAutoMode = useAgentStore((s) => s.setAutoMode);
  const autoCompactTokens = useAgentStore((s) => s.autoCompactTokens);
  const setAutoCompactTokens = useAgentStore((s) => s.setAutoCompactTokens);
  const imageRecognition = useAgentStore((s) => s.imageRecognition);
  const setImageRecognition = useAgentStore((s) => s.setImageRecognition);

  const draft = useSettingsStore((s) => s.draft);
  const providers = useSettingsStore((s) => s.providers);
  const update = useSettingsStore((s) => s.update);

  const activeMode = AUTO_MODE_OPTIONS.find((o) => o.value === autoMode);

  return (
    <SettingsPageShell title={title} desc={desc} layout={layout}>
      <SettingGroup title={t('settings.agent.agent-behavior')}>
        {/* 策略细节放悬停提示（title），不在页面上占一行解释 */}
        <SettingRow stacked title={t('settings.agent.autonomy-mode')}>
          <div
            className="ss-seg"
            role="radiogroup"
            aria-label={t('settings.agent.autonomy-mode')}
            title={activeMode ? t(activeMode.desc) : undefined}
          >
            {AUTO_MODE_OPTIONS.map((opt) => (
              <button
                key={opt.value}
                type="button"
                role="radio"
                aria-checked={autoMode === opt.value}
                className={autoMode === opt.value ? 'is-active' : ''}
                title={t(opt.desc)}
                onClick={() => setAutoMode(opt.value)}
              >
                {t(opt.label)}
              </button>
            ))}
          </div>
        </SettingRow>

        <SettingRow
          title={t('settings.agent.automatic-context-compaction')}
          width="input"
        >
          <input
            type="number"
            min={0}
            max={1000000}
            step={1000}
            value={autoCompactTokens > 0 ? autoCompactTokens : ''}
            placeholder={t('settings.agent.auto-compact-auto')}
            onChange={(e) => {
              const raw = e.target.value.trim();
              const n = raw === '' ? 0 : Number(raw);
              if (Number.isFinite(n) && n >= 0) setAutoCompactTokens(Math.floor(n));
            }}
          />
        </SettingRow>

        <SettingRow title={t('settings.agent.image-recognition')}>
          <Switch
            on={imageRecognition}
            onChange={setImageRecognition}
            title={
              imageRecognition
                ? t('settings.agent.on-new-sessions-can-read-images-model-su')
                : t('settings.agent.off-click-to-enable')
            }
          />
        </SettingRow>
      </SettingGroup>

      <SettingGroup title={t('settings.memory.memory')}>
        <SettingRow
          title={t('settings.memory.memory-agent-summary')}
        >
          <Switch
            on={draft?.memoryAgentSummary ?? false}
            onChange={(next) => update({ memoryAgentSummary: next })}
            title={
              draft?.memoryAgentSummary
                ? t('settings.memory.on-model-summarizes-sessions')
                : t('settings.memory.off-rule-based-merge')
            }
          />
        </SettingRow>

        {draft?.memoryAgentSummary && (
          <SettingRow
            title={t('settings.memory.model-source-for-summaries')}
            width="select"
          >
            <select
              value={draft.memorySummaryProviderId ?? ''}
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
          </SettingRow>
        )}
      </SettingGroup>
    </SettingsPageShell>
  );
}
