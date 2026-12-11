/**
 * 搜索：搜索引擎选择；仅 SearXNG 时展示实例地址
 */
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';
import { useSettingsStore } from '../hooks/useSettings';
import { useT } from '@/lib/i18n';

export default function SearchSettings() {
  const t = useT();
  const draft = useSettingsStore((s) => s.draft);
  const update = useSettingsStore((s) => s.update);

  if (!draft) return null;

  return (
    <SettingsSection iconId="search" title={t('settings.search.search')} desc={t('settings.search.backend-used-by-the-agent-s-web-search-s')}>
      <SettingsRow
        title={t('settings.search.search-engine')}
        desc={t('settings.search.defaults-to-bing-usually-reachable-direc')}
      >
        <select
          value={draft.searchEngine}
          className="agent-perm-input agent-perm-input--select"
          onChange={(e) => update({ searchEngine: e.target.value })}
        >
          <option value="bing">{t('settings.search.bing-default')}</option>
          <option value="duckduckgo">DuckDuckGo</option>
          <option value="searxng">{t('settings.search.searxng-self-hosted')}</option>
        </select>
      </SettingsRow>

      {draft.searchEngine === 'searxng' && (
        <SettingsRow
          title={t('settings.search.searxng-instance-url')}
          desc={t('settings.search.base-url-of-the-searxng-instance-e-g-htt')}
        >
          <input
            type="text"
            value={draft.searchEndpoint}
            placeholder="https://searx.example.org"
            className="agent-perm-input agent-perm-input--wide"
            onChange={(e) => update({ searchEndpoint: e.target.value })}
          />
        </SettingsRow>
      )}
    </SettingsSection>
  );
}
