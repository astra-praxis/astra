/**
 * 对话页工具栏共享状态
 * ChatToolbar（标题栏）与 Chat 页面之间共享模型/Provider 选择与回调。
 */
import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';

// ===== 类型 =====

export interface ProviderConfig {
  id: string;
  name: string;
  base_url: string;
  api_key: string;
  active_model: string | null;
  kind: 'openai' | 'anthropic';
  /** 候选模型（含后端推导/覆盖后的能力） */
  models: ModelCaps[];
}

/** 模型能力（后端字典推导 + 内联表覆盖后的结果） */
export interface ModelCaps {
  id: string;
  context_window: number;
  max_output_tokens?: number | null;
  tools: boolean;
  vision: boolean;
  reasoning: boolean;
  /** true = TOML 里是内联表（有覆盖项） */
  detailed?: boolean;
}

export interface ModelInfo {
  id: string;
  name?: string;
}

interface ChatToolbarState {
  selectedProviderId: string | null;
  overrideModelName: string | null;
  isSending: boolean;
  showSettings: boolean;
  /** 系统提示词（SettingsSheet 编辑；agent_start_run 的 system_prompt）。
   *  放 store 而非页面组件：手机直发（stores/mobile.ts）要与队列续发读到同一份 */
  systemPrompt: string;

  providers: ProviderConfig[];
  providerModels: ModelInfo[];
  modelsLoading: boolean;
  sessionsCount: number;

  // 回调（由 chat 页面设置）
  onClear: () => void;
  onToggleSidebar: () => void;

  // actions
  selectProvider: (id: string) => void;
  setOverrideModelName: (name: string | null) => void;
  setIsSending: (v: boolean) => void;
  setShowSettings: (v: boolean) => void;
  setSystemPrompt: (v: string) => void;
  setSessionsCount: (n: number) => void;
  setOnClear: (fn: () => void) => void;
  setOnToggleSidebar: (fn: () => void) => void;
  fetchProviderModels: () => Promise<void>;
  loadProviders: () => Promise<void>;
  loadInitial: () => Promise<void>;
}

export const useChatToolbarStore = create<ChatToolbarState>((set, get) => ({
  selectedProviderId: null,
  overrideModelName: null,
  isSending: false,
  showSettings: false,
  systemPrompt: '',

  providers: [],
  providerModels: [],
  modelsLoading: false,
  sessionsCount: 0,

  onClear: () => {},
  onToggleSidebar: () => {},

  selectProvider: (id) => {
    set({ selectedProviderId: id, overrideModelName: null });
    // 切换 provider 后自动拉取模型并回退到该 provider 的 active_model
    get().fetchProviderModels();
  },
  setOverrideModelName: (name) => set({ overrideModelName: name }),
  setIsSending: (v) => set({ isSending: v }),
  setShowSettings: (v) => set({ showSettings: v }),
  setSystemPrompt: (v) => set({ systemPrompt: v }),
  setSessionsCount: (n) => set({ sessionsCount: n }),
  setOnClear: (fn) => set({ onClear: fn }),
  setOnToggleSidebar: (fn) => set({ onToggleSidebar: fn }),

  fetchProviderModels: async () => {
    const { providers, selectedProviderId } = get();
    const provider = providers.find((p) => p.id === selectedProviderId);
    if (!provider) return;
    set({ modelsLoading: true });
    try {
      const models = await invoke<ModelInfo[]>('fetch_provider_models', {
        baseUrl: provider.base_url,
        apiKey: provider.api_key,
        kind: provider.kind,
      });
      const validIds = new Set(models.map((m) => m.id));
      const override = get().overrideModelName;
      // 如果 overrideModelName 不在新列表里，用 provider 的 active_model 或第一个模型回退
      if (!override || !validIds.has(override)) {
        set({
          providerModels: models,
          overrideModelName:
            provider.active_model && validIds.has(provider.active_model)
              ? provider.active_model
              : models[0]?.id ?? null,
        });
      } else {
        set({ providerModels: models });
      }
    } catch (e) {
      console.error('获取模型失败:', e);
    } finally {
      set({ modelsLoading: false });
    }
  },

  loadProviders: async () => {
    try {
      const providers = await invoke<ProviderConfig[]>('list_providers');
      set({ providers });
      if (providers.length > 0 && !get().selectedProviderId) {
        set({ selectedProviderId: providers[0].id });
        get().fetchProviderModels();
      }
    } catch (e) {
      console.error('加载 providers 失败:', e);
    }
  },

  /** 加载初始数据（providers），应用启动时调用一次 */
  loadInitial: async () => {
    await get().loadProviders();
  },
}));
