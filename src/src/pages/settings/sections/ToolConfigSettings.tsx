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
import type { ToolConfigDir, ToolConfigEntry } from '../settings.types';

export default function ToolConfigSettings() {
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
        title: `选择「${entry.label}」的配置目录`,
        defaultPath: overrideMap.get(entry.id) ?? entry.default_path,
      });
      if (typeof selected === 'string') setOverride(entry.id, selected);
    },
    [overrideMap, setOverride],
  );

  const openDir = useCallback((path: string) => {
    void invoke('tool_config_open_dir', { path }).catch((e) => setError(String(e)));
  }, []);

  if (!draft) return null;

  const overrideCount = overrideMap.size;

  return (
    <SettingsSection
      iconId="tool-config"
      title="工具配置目录"
      desc="统一查看并切换各个 Agent 工具使用的配置目录；Astra 自身目录始终保留，可随时回退。"
    >
      <div className="tool-config-intro">
        <p>
          为某个工具选择目录后，Astra 会记录该路径；点「恢复默认」即可切回 Astra
          或该工具自己的默认目录。更改随底部保存栏一并生效。
        </p>
        {overrideCount > 0 && (
          <button type="button" className="tool-config-reset-all" onClick={resetAll}>
            <RotateCcw size={13} strokeWidth={2.4} />
            全部恢复默认
          </button>
        )}
      </div>

      {error && (
        <div className="tool-config-error" role="alert">
          {error}
        </div>
      )}

      {loading && <div className="tool-config-loading">正在探测本机目录…</div>}

      {catalog.map((entry) => {
        const override = overrideMap.get(entry.id) ?? null;
        const current = override ?? entry.default_path;
        let desc = entry.exists ? '已检测到默认目录' : '未检测到默认目录，可自定义';
        if (entry.is_astra) desc = 'Astra 自有配置目录（只读，始终保留）';
        else if (override) desc = '已切换到自定义目录';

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
                      自有
                    </span>
                  )}
                  {override && <span className="tool-config-tag tool-config-tag--custom">自定义</span>}
                  {!entry.is_astra && !override && !entry.exists && (
                    <span className="tool-config-tag tool-config-tag--missing">未创建</span>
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
                    选择目录
                  </button>
                )}
                {!entry.is_astra && override && (
                  <button
                    type="button"
                    className="tool-config-btn"
                    onClick={() => setOverride(entry.id, null)}
                  >
                    <RotateCcw size={13} strokeWidth={2.2} />
                    恢复默认
                  </button>
                )}
                <button
                  type="button"
                  className="tool-config-btn tool-config-btn--ghost"
                  onClick={() => openDir(current)}
                >
                  <FolderCog size={13} strokeWidth={2.2} />
                  打开
                </button>
              </div>
            </div>
            {override && <div className="tool-config-default">默认目录：{entry.default_path}</div>}
          </SettingsRow>
        );
      })}
    </SettingsSection>
  );
}
