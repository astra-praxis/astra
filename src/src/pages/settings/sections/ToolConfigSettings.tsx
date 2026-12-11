/**
 * 工具配置目录：统一查看并切换各 Agent 工具（Claude Code / Codex /
 * OpenCode / Gemini CLI / Qwen Code / Trae / WorkBuddy）使用的配置目录。
 *
 * Astra 自身目录始终作为第一项只读保留，任何自定义都可一键恢复默认
 * （即切回 Astra 或该工具自己的目录）。选择结果写入 AppSettings 草稿，
 * 由底部保存栏统一落盘。
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import { FolderCog, FolderOpen, RotateCcw, ShieldCheck } from 'lucide-react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';
import { useSettingsStore } from '../hooks/useSettings';
import { useT } from '@/lib/i18n';
import type { ToolConfigDir, ToolConfigEntry } from '../settings.types';

export default function ToolConfigSettings() {
  const t = useT();
  const draft = useSettingsStore((s) => s.draft);
  const update = useSettingsStore((s) => s.update);

  const [catalog, setCatalog] = useState<ToolConfigEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');

  useEffect(() => {
    let alive = true;
    invoke<ToolConfigEntry[]>('tool_config_catalog')
      .then((list) => {
        if (alive) setCatalog(list);
      })
      .catch((e) => {
        if (alive) setError(String(e));
      })
      .finally(() => {
        if (alive) setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, []);

  /** id → 自定义目录（仅含有覆盖的项） */
  const overrideMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const d of draft?.toolConfigDirs ?? []) {
      if (d.path) map.set(d.id, d.path);
    }
    return map;
  }, [draft?.toolConfigDirs]);

  const setOverride = useCallback(
    (id: string, path: string | null) => {
      const current = useSettingsStore.getState().draft;
      if (!current) return;
      const rest = current.toolConfigDirs.filter((d) => d.id !== id);
      const next: ToolConfigDir[] = path ? [...rest, { id, path }] : rest;
      update({ toolConfigDirs: next });
    },
    [update],
  );

  const resetAll = useCallback(() => update({ toolConfigDirs: [] }), [update]);

  const pickDir = useCallback(
    async (entry: ToolConfigEntry) => {
      const selected = await open({
        directory: true,
        multiple: false,
        title: t('settings.tool-config.choose-the-config-directory-for-label', { label: entry.label }),
        defaultPath: overrideMap.get(entry.id) ?? entry.default_path,
      });
      if (typeof selected === 'string') setOverride(entry.id, selected);
    },
    [overrideMap, setOverride, t],
  );

  const openDir = useCallback((path: string) => {
    void invoke('tool_config_open_dir', { path }).catch((e) => setError(String(e)));
  }, []);

  if (!draft) return null;

  const overrideCount = overrideMap.size;

  return (
    <SettingsSection
      iconId="tool-config"
      title={t('settings.tool-config.tool-config-directories')}
      desc={t('settings.tool-config.view-and-switch-the-config-directory-use')}
    >
      <div className="tool-config-intro">
        <p>
          {t('settings.tool-config.after-choosing-a-directory-for-a-tool-as')}
        </p>
        {overrideCount > 0 && (
          <button type="button" className="tool-config-reset-all" onClick={resetAll}>
            <RotateCcw size={13} strokeWidth={2.4} />
            {t('settings.tool-config.restore-all-defaults')}
          </button>
        )}
      </div>

      {error && (
        <div className="tool-config-error" role="alert">
          {error}
        </div>
      )}

      {loading && <div className="tool-config-loading">{t('settings.tool-config.detecting-local-directories')}</div>}

      {catalog.map((entry) => {
        const override = overrideMap.get(entry.id) ?? null;
        const current = override ?? entry.default_path;
        let desc = entry.exists ? t('settings.tool-config.default-directory-detected') : t('settings.tool-config.default-directory-not-found-you-can-cust');
        if (entry.is_astra) desc = t('settings.tool-config.astra-s-own-config-directory-read-only-a');
        else if (override) desc = t('settings.tool-config.switched-to-a-custom-directory');

        return (
          <SettingsRow key={entry.id} title={entry.label} desc={desc} stacked>
            <div className="tool-config-row">
              <div className="tool-config-path">
                <code className="tool-config-path-text" title={current}>
                  {current}
                </code>
                <span className="tool-config-tags">
                  {entry.is_astra && (
                    <span className="tool-config-tag tool-config-tag--own">
                      <ShieldCheck size={11} strokeWidth={2.4} />
                      {t('settings.tool-config.own')}
                    </span>
                  )}
                  {override && <span className="tool-config-tag tool-config-tag--custom">{t('settings.tool-config.custom')}</span>}
                  {!entry.is_astra && !override && !entry.exists && (
                    <span className="tool-config-tag tool-config-tag--missing">{t('settings.tool-config.not-created')}</span>
                  )}
                </span>
              </div>
              <div className="tool-config-actions">
                {!entry.is_astra && (
                  <button
                    type="button"
                    className="tool-config-btn"
                    onClick={() => void pickDir(entry)}
                  >
                    <FolderOpen size={13} strokeWidth={2.2} />
                    {t('settings.tool-config.choose-directory')}
                  </button>
                )}
                {!entry.is_astra && override && (
                  <button
                    type="button"
                    className="tool-config-btn"
                    onClick={() => setOverride(entry.id, null)}
                  >
                    <RotateCcw size={13} strokeWidth={2.2} />
                    {t('settings.tool-config.restore-default')}
                  </button>
                )}
                <button
                  type="button"
                  className="tool-config-btn tool-config-btn--ghost"
                  onClick={() => openDir(current)}
                >
                  <FolderCog size={13} strokeWidth={2.2} />
                  {t('settings.tool-config.open')}
                </button>
              </div>
            </div>
            {override && <div className="tool-config-default">{t('settings.tool-config.default-directory-path', { path: entry.default_path })}</div>}
          </SettingsRow>
        );
      })}
    </SettingsSection>
  );
}
