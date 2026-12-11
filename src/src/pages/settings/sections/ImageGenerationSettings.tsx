/**
 * 图片生成（generate_image）：启用开关 + 网关 / 模型 / API Key。
 * 配置纳入统一草稿，由底部保存栏提交（不再有独立保存按钮）；
 * 关闭开关不清空已填参数。API Key 用密码框并可切换明文。
 */
import { useState } from 'react';
import { Eye, EyeOff } from 'lucide-react';
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';
import { useSettingsStore } from '../hooks/useSettings';
import { useT } from '@/lib/i18n';

export default function ImageGenerationSettings() {
  const t = useT();
  const draft = useSettingsStore((s) => s.draft);
  const update = useSettingsStore((s) => s.update);
  const [showKey, setShowKey] = useState(false);

  if (!draft) return null;

  const gen = draft.genConfig;
  const setGen = (patch: Partial<typeof gen>) =>
    update({ genConfig: { ...gen, ...patch } });

  return (
    <SettingsSection
      iconId="image-gen"
      title={t('settings.image-gen.image-generation')}
      desc={t('settings.image-gen.gateway-and-model-config-for-the-generat')}
    >
      <SettingsRow
        title={t('settings.image-gen.enable-image-generation')}
        desc={t('settings.image-gen.when-on-the-agent-gets-the-generate-imag')}
      >
        <button
          type="button"
          role="switch"
          aria-checked={gen.enabled}
          className={`agent-perm-switch${gen.enabled ? ' is-on' : ''}`}
          title={gen.enabled ? t('settings.image-gen.on-new-sessions-register-the-generate-im') : t('settings.image-gen.off-click-to-enable')}
          onClick={() => setGen({ enabled: !gen.enabled })}
        >
          <span className="agent-perm-knob" />
        </button>
      </SettingsRow>

      {gen.enabled && (
        <>
          <SettingsRow
            title={t('settings.image-gen.generation-gateway-and-model')}
            desc={t('settings.image-gen.the-url-ends-with-v1-e-g-https-api-opena')}
            stacked
          >
            <div className="gen-field-group">
              <input
                type="text"
                value={gen.base_url}
                placeholder="https://api.openai.com/v1"
                className="gen-field-input"
                aria-label={t('settings.image-gen.generation-gateway-url')}
                onChange={(e) => setGen({ base_url: e.target.value })}
              />
              <input
                type="text"
                value={gen.model_id}
                placeholder="gpt-image-1"
                className="gen-field-input"
                aria-label={t('settings.image-gen.generation-model')}
                onChange={(e) => setGen({ model_id: e.target.value })}
              />
              <div className="gen-key-row">
                <input
                  type={showKey ? 'text' : 'password'}
                  value={gen.api_key}
                  placeholder={t('settings.image-gen.api-key-stored-locally-only')}
                  className="gen-field-input"
                  aria-label="API Key"
                  autoComplete="off"
                  onChange={(e) => setGen({ api_key: e.target.value })}
                />
                <button
                  type="button"
                  className="gen-key-toggle"
                  onClick={() => setShowKey((v) => !v)}
                  title={showKey ? t('settings.image-gen.hide-api-key') : t('settings.image-gen.show-api-key')}
                >
                  {showKey ? <EyeOff size={15} strokeWidth={2} /> : <Eye size={15} strokeWidth={2} />}
                </button>
              </div>
            </div>
          </SettingsRow>
        </>
      )}
    </SettingsSection>
  );
}
