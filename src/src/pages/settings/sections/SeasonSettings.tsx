/**
 * 季节氛围：开关式启停 + 24 节气手动预览（点「自动」恢复跟随当前节气）。
 * 设置立即生效（不走底部保存栏）。
 */
import { SOLAR_TERMS, SEASON_LABEL, currentTermId, termName } from '@/lib/seasonScenes';
import { useSeasonSceneStore } from '@/stores/seasonScene';
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';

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

export default function SeasonSettings() {
  const mode = useSeasonSceneStore((s) => s.mode);
  const setMode = useSeasonSceneStore((s) => s.setMode);

  const enabled = mode !== 'off';
  const autoName = termName(currentTermId());
  const isManual = mode !== 'auto' && mode !== 'off';

  const desc = !enabled
    ? '已关闭：不渲染任何粒子与覆盖层。'
    : isManual
      ? `手动预览：${termName(mode)}（点下方「自动」恢复跟随节气）。`
      : `跟随当前节气（现在：${autoName}）。`;

  return (
    <SettingsSection
      iconId="season"
      title="季节氛围"
      desc="对话框的粒子与节气氛围效果；可一键关闭，也可以手动挑选某个节气预览。"
    >
      <SettingsRow title="启用季节氛围" desc={desc}>
        <Switch
          on={enabled}
          title={enabled ? '关闭季节氛围' : '开启季节氛围'}
          onToggle={() => setMode(enabled ? 'off' : 'auto')}
        />
      </SettingsRow>

      <SettingsRow
        title="节气预览"
        desc="点选立即切换为该节气；点「自动」恢复跟随当前节气。"
        stacked
      >
        <div className="season-grid">
          <button
            type="button"
            className={`season-chip${mode === 'auto' ? ' is-active' : ''}`}
            onClick={() => setMode('auto')}
          >
            <span className="season-chip__name">自动</span>
            <span className="season-chip__season">跟随</span>
          </button>
          {SOLAR_TERMS.map((t) => (
            <button
              key={t.id}
              type="button"
              className={`season-chip${mode === t.id ? ' is-active' : ''}`}
              onClick={() => setMode(t.id)}
            >
              <span className="season-chip__name">{t.name}</span>
              <span className="season-chip__season">{SEASON_LABEL[t.season]}</span>
            </button>
          ))}
        </div>
      </SettingsRow>
    </SettingsSection>
  );
}
