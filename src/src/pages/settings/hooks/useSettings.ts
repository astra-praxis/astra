/**
 * 设置中心状态层（zustand，模块级单例）
 *
 * 保存策略（Step 2B 起 100% 统一）：**没有底部保存按钮**。
 * - Switch / Select / Input：`update(patch)` 立即写草稿并 350ms 去抖落盘；
 *   Input 由组件在失焦/回车时调用同一个 update（React onChange 已足够，
 *   去抖保证不会每敲一个字符就写盘）。
 * - 主题 / Agent 行为仍由各自的 store 即时生效（不经此层）。
 * - 工作空间增删：即时 invoke，返回后同步列表。
 *
 * 落盘内容：`save_settings`（ui-state + [tools.search] + [model].summary）
 * 与 `generation_set_config`（[tools.image_gen] + secrets）。
 */
import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { useLangStore, tx } from '@/lib/i18n';
import { configWriteLocked } from '@/stores/configStatus';
import type {
  AppSettings,
  EditorSetting,
  GenerationConfigState,
  ProviderInfo,
  SettingsValues,
  WorkspaceConfig,
} from '../settings.types';

interface SettingsState {
  loaded: boolean;
  loadError: string;
  draft: SettingsValues | null;
  editors: EditorSetting[];
  providers: ProviderInfo[];
  workspaces: WorkspaceConfig[];
  activeWorkspace: string | null;
  saving: boolean;
  /** 落盘成功后的轻提示（1.6s 后自动消失） */
  savedFlash: boolean;
  saveError: string;
  /** 载入时的语言，保存后据此决定是否刷新全局文案 */
  savedLanguage: SettingsValues['language'] | null;

  load: () => Promise<void>;
  update: (patch: Partial<SettingsValues>) => void;
  /** 工作空间即时操作返回新 AppSettings 后同步列表 */
  applyWorkspaceResult: (s: AppSettings) => void;
}

const SAVE_DEBOUNCE_MS = 350;
let saveTimer: number | null = null;

export const useSettingsStore = create<SettingsState>((set, get) => ({
  loaded: false,
  loadError: '',
  draft: null,
  editors: [],
  providers: [],
  workspaces: [],
  activeWorkspace: null,
  saving: false,
  savedFlash: false,
  saveError: '',
  savedLanguage: null,

  async load() {
    if (get().loaded) return;
    try {
      const [settings, presetEditors, gen, providerList] = await Promise.all([
        invoke<AppSettings>('get_settings'),
        invoke<EditorSetting[]>('get_preset_editors'),
        invoke<GenerationConfigState>('generation_get_config'),
        invoke<ProviderInfo[]>('list_providers').catch(() => [] as ProviderInfo[]),
      ]);

      // 当前编辑器是否为预设（否则视为自定义命令）
      const matched = presetEditors.find((e) => e.command === settings.editor.command);
      const language =
        settings.language === 'zh' || settings.language === 'en' ? settings.language : 'auto';
      const values: SettingsValues = {
        editorName: matched ? matched.name : settings.editor.name || tx('settings.general.custom-editor'),
        editorCommand: settings.editor.command,
        useCustomEditor: !matched,
        // 旧设置只配了 search_endpoint 而未选引擎 → 实际走 SearXNG，如实回显
        searchEngine: settings.search_engine ?? (settings.search_endpoint ? 'searxng' : 'bing'),
        searchEndpoint: settings.search_endpoint ?? '',
        memoryAgentSummary: settings.memory_agent_summary ?? false,
        memorySummaryProviderId: settings.memory_summary_provider_id ?? null,
        genConfig: gen,
        language,
      };

      set({
        loaded: true,
        draft: values,
        editors: presetEditors,
        providers: providerList,
        workspaces: settings.workspaces,
        activeWorkspace: settings.active_workspace,
        savedLanguage: language,
      });
    } catch (e) {
      console.error('加载设置失败:', e);
      set({ loadError: String(e) });
    }
  },

  update(patch) {
    const draft = get().draft;
    if (!draft) return;
    set({ draft: { ...draft, ...patch }, saveError: '' });
    scheduleSave();
  },

  applyWorkspaceResult(result) {
    set({
      workspaces: result.workspaces,
      activeWorkspace: result.active_workspace ?? null,
    });
  },
}));

/** 350ms 去抖：连续输入只落盘一次 */
function scheduleSave() {
  if (saveTimer !== null) window.clearTimeout(saveTimer);
  saveTimer = window.setTimeout(() => {
    saveTimer = null;
    void persist();
  }, SAVE_DEBOUNCE_MS);
}

async function persist() {
  const { draft, workspaces, activeWorkspace, saving } = useSettingsStore.getState();
  if (!draft || saving) return;

  // config.toml 语法级损坏：锁写回，避免把用户正在编辑的半份文件冲掉
  if (configWriteLocked()) {
    useSettingsStore.setState({ saveError: tx('settings.save-bar.config-locked') });
    return;
  }

  useSettingsStore.setState({ saving: true, saveError: '' });
  try {
    // 先读全量再改字段：ui-state.json 里还有不经本页编辑的字段
    const current = await invoke<AppSettings>('get_settings');
    await invoke('save_settings', {
      settings: {
        ...current,
        editor: {
          name: draft.useCustomEditor ? tx('settings.general.custom-editor') : draft.editorName,
          command: draft.editorCommand.trim(),
        },
        workspaces,
        active_workspace: activeWorkspace,
        search_engine: draft.searchEngine,
        search_endpoint: draft.searchEndpoint.trim() || null,
        memory_agent_summary: draft.memoryAgentSummary,
        memory_summary_provider_id: draft.memorySummaryProviderId,
        language: draft.language === 'auto' ? null : draft.language,
      },
    });
    await invoke('generation_set_config', { config: draft.genConfig });

    const languageChanged = useSettingsStore.getState().savedLanguage !== draft.language;
    useSettingsStore.setState({
      saving: false,
      savedFlash: true,
      savedLanguage: draft.language,
    });
    if (languageChanged) void useLangStore.getState().reload();
    window.setTimeout(() => {
      if (useSettingsStore.getState().savedFlash) {
        useSettingsStore.setState({ savedFlash: false });
      }
    }, 1600);
  } catch (e) {
    console.error('保存设置失败:', e);
    // 保留草稿，用户改一下会再次触发保存
    useSettingsStore.setState({
      saving: false,
      saveError: tx('settings.save-bar.save-failed', { error: String(e) }),
    });
  }
}
