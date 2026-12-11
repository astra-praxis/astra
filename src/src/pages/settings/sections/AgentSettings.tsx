/**
 * Agent 行为：多级放权 / 自动压缩 / 图片识别。
 * 全部经 agent store 即时生效（localStorage 持久化，放权级别同步后端），
 * 不走底部保存栏 —— 与主题同属「即时生效」类。
 * 轮数 / 工具调用等防循环预算不在此暴露：后端内部兑底 9999，避免任务被预算报错打断。
 */
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';
import { useAgentStore, type AutoMode } from '@/stores/agent';
import { useT } from '@/lib/i18n';

const AUTO_MODE_OPTIONS: { value: AutoMode; label: string; desc: string }[] = [
  {
    value: 'off',
    label: 'settings.agent.mode-off',
    desc: 'settings.agent.mode-off.desc',
  },
  {
    value: 'project',
    label: 'settings.agent.mode-project',
    desc: 'settings.agent.mode-project.desc',
  },
  {
    value: 'workspace',
    label: 'settings.agent.mode-workspace',
    desc: 'settings.agent.mode-workspace.desc',
  },
  {
    value: 'all',
    label: 'settings.agent.mode-all',
    desc: 'settings.agent.mode-all.desc',
  },
];

function Switch({ on, onToggle, title }: { on: boolean; onToggle: () => void; title: string }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      className={`agent-perm-switch${on ? ' is-on' : ''}`}
      title={title}
      onClick={onToggle}
    >
      <span className="agent-perm-knob" />
    </button>
  );
}

export default function AgentSettings() {
  const t = useT();
  const autoMode = useAgentStore((s) => s.autoMode);
  const setAutoMode = useAgentStore((s) => s.setAutoMode);
  const autoCompactTokens = useAgentStore((s) => s.autoCompactTokens);
  const setAutoCompactTokens = useAgentStore((s) => s.setAutoCompactTokens);
  const imageRecognition = useAgentStore((s) => s.imageRecognition);
  const setImageRecognition = useAgentStore((s) => s.setImageRecognition);

  const activeOption = AUTO_MODE_OPTIONS.find((o) => o.value === autoMode);

  return (
    <SettingsSection iconId="agent" title={t('settings.agent.agent-behavior')} desc={t('settings.agent.control-the-agent-s-confirmation-policy')}>
      <SettingsRow
        title={t('settings.agent.autonomy-mode')}
        desc={t('settings.agent.controls-which-confirmation-requiring-ac')}
        stacked
      >
        <div className="agent-perm-stack">
          <div className="agent-perm-segments" role="radiogroup" aria-label={t('settings.agent.autonomy-mode')}>
            {AUTO_MODE_OPTIONS.map((opt) => (
              <button
                key={opt.value}
                type="button"
                role="radio"
                aria-checked={autoMode === opt.value}
                className={`agent-perm-segment${autoMode === opt.value ? ' is-active' : ''}`}
                onClick={() => setAutoMode(opt.value)}
              >
                {t(opt.label)}
              </button>
            ))}
          </div>
          <p className="agent-perm-hint">
            {activeOption && t(activeOption.desc)}
          </p>
        </div>
      </SettingsRow>

      <SettingsRow
        title={t('settings.agent.automatic-context-compaction')}
        desc={t('settings.agent.when-a-long-conversation-exceeds-this-es')}
      >
        <input
          type="number"
          min={0}
          max={1000000}
          step={1000}
          value={autoCompactTokens}
          className="agent-perm-input"
          onChange={(e) => {
            const n = Number(e.target.value);
            if (Number.isFinite(n) && n >= 0) setAutoCompactTokens(n);
          }}
        />
      </SettingsRow>

      <SettingsRow
        title={t('settings.agent.image-recognition')}
        desc={t('settings.agent.enabling-confirms-that-the-selected-mode')}
      >
        <Switch
          on={imageRecognition}
          onToggle={() => setImageRecognition(!imageRecognition)}
          title={imageRecognition ? t('settings.agent.on-new-sessions-can-read-images-model-su') : t('settings.agent.off-click-to-enable')}
        />
      </SettingsRow>
    </SettingsSection>
  );
}
