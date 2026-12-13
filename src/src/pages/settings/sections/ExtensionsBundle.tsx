/**
 * 扩展与技能：版式 B（宽列表，860px）
 *
 * 页头右侧是胶囊分段器（MCP | Skills | 内置工具）。
 * - MCP / Skills：列表由 MarketPage 嵌入式渲染（同一套行容器）
 * - 内置工具：标准 SettingGroup（搜索 / 图片生成）
 */
import { useState } from 'react';
import { Eye, EyeOff } from 'lucide-react';
import {
  SettingGroup,
  SettingRow,
  SettingsPageShell,
  Switch,
  type SectionProps,
} from '@/components/settings';
import MarketPage from '@/pages/market/MarketPage';
import { useSettingsStore } from '../hooks/useSettings';
import { useT } from '@/lib/i18n';

type Tab = 'mcp' | 'skills' | 'builtin';

export default function ExtensionsBundle({ title, desc, layout }: SectionProps) {
  const t = useT();
  const [tab, setTab] = useState<Tab>('mcp');

  const tabs = (
    <div className="ss-seg" role="tablist">
      <button
        type="button"
        role="tab"
        aria-selected={tab === 'mcp'}
        className={tab === 'mcp' ? 'is-active' : ''}
        onClick={() => setTab('mcp')}
      >
        {t('market.page.mcp-extension')}
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={tab === 'skills'}
        className={tab === 'skills' ? 'is-active' : ''}
        onClick={() => setTab('skills')}
      >
        {t('settings.nav.skills')}
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={tab === 'builtin'}
        className={tab === 'builtin' ? 'is-active' : ''}
        onClick={() => setTab('builtin')}
      >
        {t('extensions.tab.builtin')}
      </button>
    </div>
  );

  return (
    <SettingsPageShell title={title} desc={desc} layout={layout} actions={tabs}>
      {tab === 'mcp' && <MarketPage kind="mcp" embedded />}
      {tab === 'skills' && <MarketPage kind="skill" embedded />}
      {tab === 'builtin' && <BuiltinTools />}
    </SettingsPageShell>
  );
}

/** 内置工具：Agent 自带能力的开关（不是 MCP 扩展） */
function BuiltinTools() {
  const t = useT();
  const draft = useSettingsStore((s) => s.draft);
  const update = useSettingsStore((s) => s.update);
  const [showKey, setShowKey] = useState(false);

  if (!draft) return null;
  const gen = draft.genConfig;
  const setGen = (patch: Partial<typeof gen>) => update({ genConfig: { ...gen, ...patch } });

  return (
    <>
      <SettingGroup title={t('settings.search.search')}>
        <SettingRow
          title={t('settings.search.search-engine')}
          width="select"
        >
          <select value={draft.searchEngine} onChange={(e) => update({ searchEngine: e.target.value })}>
            <option value="bing">{t('settings.search.bing-default')}</option>
            <option value="duckduckgo">DuckDuckGo</option>
            <option value="searxng">{t('settings.search.searxng-self-hosted')}</option>
          </select>
        </SettingRow>

        {draft.searchEngine === 'searxng' && (
          <SettingRow
            title={t('settings.search.searxng-instance-url')}
            stacked
          >
            <input
              type="text"
              value={draft.searchEndpoint}
              placeholder="https://searx.example.org"
              onChange={(e) => update({ searchEndpoint: e.target.value })}
            />
          </SettingRow>
        )}
      </SettingGroup>

      <SettingGroup
        title={t('settings.image-gen.image-generation')}
      >
        <SettingRow title={t('settings.image-gen.enable-image-generation')}>
          <Switch
            on={gen.enabled}
            onChange={(next) => setGen({ enabled: next })}
            title={
              gen.enabled
                ? t('settings.image-gen.on-new-sessions-register-the-generate-im')
                : t('settings.image-gen.off-click-to-enable')
            }
          />
        </SettingRow>

        {gen.enabled && (
          <>
            <SettingRow
              title={t('settings.image-gen.generation-gateway-url')}
              width="input"
            >
              <input
                type="text"
                value={gen.base_url}
                placeholder="https://api.openai.com/v1"
                onChange={(e) => setGen({ base_url: e.target.value })}
              />
            </SettingRow>
            <SettingRow title={t('settings.image-gen.generation-model')} width="input">
              <input
                type="text"
                value={gen.model_id}
                placeholder="gpt-image-1"
                onChange={(e) => setGen({ model_id: e.target.value })}
              />
            </SettingRow>
            <SettingRow title="API Key" width="input">
              <input
                type={showKey ? 'text' : 'password'}
                value={gen.api_key}
                placeholder="sk-..."
                autoComplete="off"
                onChange={(e) => setGen({ api_key: e.target.value })}
              />
              <button
                type="button"
                className="ss-btn is-ghost"
                onClick={() => setShowKey((v) => !v)}
                title={showKey ? t('settings.image-gen.hide-api-key') : t('settings.image-gen.show-api-key')}
              >
                {showKey ? <EyeOff size={13} strokeWidth={2} /> : <Eye size={13} strokeWidth={2} />}
              </button>
            </SettingRow>
          </>
        )}
      </SettingGroup>
    </>
  );
}
