/**
 * 季节氛围：开关式启停 + 24 节气手动预览（点「自动」恢复跟随当前节气）。
 * 设置立即生效（不走底部保存栏）。
 */
import { SOLAR_TERMS, currentTermId } from '@/lib/seasonScenes';
import { useSeasonSceneStore } from '@/stores/seasonScene';
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';
import { useT } from '@/lib/i18n';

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
  const tr = useT();
  const mode = useSeasonSceneStore((s) => s.mode);
  const setMode = useSeasonSceneStore((s) => s.setMode);

  const enabled = mode !== 'off';
  const autoName = tr(`settings.season.term.${currentTermId()}`);
  const isManual = mode !== 'auto' && mode !== 'off';

  const desc = !enabled
    ? tr('settings.season.off-no-particles-or-overlays-are-rendere')
    : isManual
      ? tr('settings.season.manual-preview-term-click-auto-below-to', {
          term: tr(`settings.season.term.${mode}`),
        })
      : tr('settings.season.following-the-current-solar-term-now-ter', { term: autoName });

  return (
    <SettingsSection
      iconId="season"
      title={tr('settings.season.seasonal-ambience')}
      desc={tr('settings.season.particle-and-solar-term-ambience-effects')}
    >
      <SettingsRow title={tr('settings.season.enable-seasonal-ambience')} desc={desc}>
        <Switch
          on={enabled}
          title={enabled ? tr('settings.season.turn-off-seasonal-ambience') : tr('settings.season.turn-on-seasonal-ambience')}
          onToggle={() => setMode(enabled ? 'off' : 'auto')}
        />
      </SettingsRow>

      <SettingsRow
        title={tr('settings.season.solar-term-preview')}
        desc={tr('settings.season.click-to-switch-to-that-term-immediately')}
        stacked
      >
        <div className="season-grid">
          <button
            type="button"
            className={`season-chip${mode === 'auto' ? ' is-active' : ''}`}
            onClick={() => setMode('auto')}
          >
            <span className="season-chip__name">{tr('settings.season.auto')}</span>
            <span className="season-chip__season">{tr('settings.season.follow')}</span>
          </button>
          {SOLAR_TERMS.map((t) => (
            <button
              key={t.id}
              type="button"
              className={`season-chip${mode === t.id ? ' is-active' : ''}`}
              onClick={() => setMode(t.id)}
            >
              <span className="season-chip__name">{tr(`settings.season.term.${t.id}`)}</span>
              <span className="season-chip__season">{tr(`settings.season.season-${t.season}`)}</span>
            </button>
          ))}
        </div>
      </SettingsRow>
    </SettingsSection>
  );
}
