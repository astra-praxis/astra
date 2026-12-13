/**
 * 配置文件健康状态（config.toml）
 *
 * - `error` 非空 = 整份 TOML 不可解析：运行时已回退默认配置，前端必须锁住设置写回，
 *   否则会把用户正在编辑的半份文件冲掉。
 * - `warnings` = 单段字段写错被分段降级（`[providers]` 写错不连带关掉 `[mcp]`）。
 * - 监听后端 `config-changed`（外部编辑器保存 / notify watcher）后自动刷新。
 */
import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export interface ConfigStatusPayload {
  path: string;
  warnings: string[];
  error: string | null;
}

interface ConfigStatusState extends ConfigStatusPayload {
  loaded: boolean;
  dismissed: boolean;
  refresh: () => Promise<void>;
  dismiss: () => void;
}

const DISMISS_KEY = 'astra.config.banner.dismissed';

function signature(payload: ConfigStatusPayload): string {
  return JSON.stringify({ error: payload.error, warnings: payload.warnings });
}

export const useConfigStatusStore = create<ConfigStatusState>((set, get) => ({
  path: '',
  warnings: [],
  error: null,
  loaded: false,
  dismissed: false,

  refresh: async () => {
    try {
      const status = await invoke<ConfigStatusPayload>('config_status');
      let dismissed = false;
      try {
        dismissed = localStorage.getItem(DISMISS_KEY) === signature(status);
      } catch {
        /* localStorage 不可用：不记住忽略状态 */
      }
      set({
        ...status,
        loaded: true,
        // 硬错误不允许被「忽略」记忆屏蔽
        dismissed: dismissed && !status.error,
      });
    } catch {
      set({ loaded: true });
    }
  },

  dismiss: () => {
    const { path, error, warnings } = get();
    // 语法级错误不允许关闭：用户必须知道配置处于回退状态
    if (error) return;
    try {
      localStorage.setItem(DISMISS_KEY, signature({ path, error, warnings }));
    } catch {
      /* 忽略持久化失败 */
    }
    set({ dismissed: true });
  },
}));

let wired = false;

/** 应用启动时调用一次：拉一次状态 + 订阅 config-changed（幂等）。 */
export async function initConfigStatus(): Promise<void> {
  await useConfigStatusStore.getState().refresh();
  if (wired) return;
  wired = true;
  try {
    await listen('config-changed', () => {
      void useConfigStatusStore.getState().refresh();
    });
  } catch {
    /* 非 Tauri 环境（浏览器预览）忽略 */
  }
}

/** 配置写回是否被锁定（TOML 语法级损坏时为 true）。 */
export function configWriteLocked(): boolean {
  return Boolean(useConfigStatusStore.getState().error);
}
