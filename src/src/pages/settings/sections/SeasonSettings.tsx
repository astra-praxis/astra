/**
 * 季节氛围：一键切换 24 节气场景（自动 / 关闭 / 手动预览）。
 * 设置立即生效（不走底部保存栏）。
 */
import { SOLAR_TERMS, SEASON_LABEL, currentTermId, termName } from '@/lib/seasonScenes';
import { useSeasonSceneStore } from '@/stores/seasonScene';
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';

export default function SeasonSettings() {
  const mode = useSeasonSceneStore((s) => s.mode);
  const setMode = useSeasonSceneStore((s) => s.setMode);

  const autoName = termName(currentTermId());
  const isManual = mode !== 'auto' && mode !== 'off';

  return (
    <SettingsSection
      iconId="season"
      title="季节氛围"
      desc="对话框的粒子与节气氛围效果；默认跟随当前节气，也可以手动挑选预览。"
    >
      <SettingsRow
        title="模式"
        desc={`自动会按当前节气切换（现在：${autoName}）。关闭后不渲染任何粒子与覆盖层。`}
      >
        <select
          value={isManual ? '__manual' : mode}
          onChange={(e) => {
            if (e.target.value === '__manual') return;
            setMode(e.target.value);
          }}
          className="agent-perm-input agent-perm-input--select"
        >
          <option value="auto">自动（跟随节气 · {autoName}）</option>
          <option value="off">关闭</option>
          {isManual && <option value="__manual">手动：{termName(mode)}</option>}
        </select>
      </SettingsRow>

      <SettingsRow
        title="24 节气"
        desc="点选立即应用并预览；选回上方「自动」即恢复跟随当前节气。"
        stacked
      >
        <div className="season-grid">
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
