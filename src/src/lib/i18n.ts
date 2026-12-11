/**
 * 极简双语（中 / 英）：语义 key + 语言包，不引 i18n 框架。
 *
 * - 文案在 `locales/zh.json` / `locales/en.json`，key 形如 `模块.组件.语义`
 * - `t('agent.page.send')`：按当前语言取文案；插值用 `{}` 占位（`t(k, { n })`）
 * - 缺译文时依次回退：当前语言 → 中文 → key 本身（不会渲染成空白）
 * - 语言存 `~/.astra/settings.json` 的 `language`（auto | zh | en）；`auto` 的有效语言
 *   由后端 `get_effective_language` 给出，与运行时文案（agent-core 的 TextPack）一致
 */
import { useCallback } from 'react';
import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import type { AppSettings } from '@/pages/settings/settings.types';
import zh from '@/locales/zh.json';
import en from '@/locales/en.json';

export type Lang = 'zh' | 'en';
export type LangPref = 'auto' | Lang;

const DICT: Record<Lang, Record<string, string>> = { zh, en };

/** 取文案：当前语言 → 中文兜底 → key 本身 */
export function translate(
  lang: Lang,
  key: string,
  vars?: Record<string, string | number>,
): string {
  const template = DICT[lang][key] ?? DICT.zh[key] ?? key;
  if (!vars) return template;
  return template.replace(/\{(\w+)\}/g, (whole, name: string) =>
    vars[name] != null ? String(vars[name]) : whole,
  );
}

/** 前端兜底：后端取不到时的系统语言（只区分中 / 英） */
function detectSystemLang(): Lang {
  const nav = typeof navigator !== 'undefined' ? navigator.language || '' : '';
  return nav.toLowerCase().startsWith('zh') ? 'zh' : 'en';
}

interface LangState {
  /** 用户偏好（auto | zh | en） */
  pref: LangPref;
  /** 实际生效语言 */
  lang: Lang;
  loaded: boolean;
  reload: () => Promise<void>;
  /** 立即保存并生效（不经过设置页草稿） */
  setPref: (pref: LangPref) => Promise<void>;
}

export const useLangStore = create<LangState>((set) => ({
  pref: 'auto',
  lang: detectSystemLang(),
  loaded: false,

  async reload() {
    try {
      const [settings, effective] = await Promise.all([
        invoke<AppSettings>('get_settings').catch(() => null),
        invoke<string>('get_effective_language').catch(() => null),
      ]);
      const raw = settings?.language ?? null;
      const pref: LangPref = raw === 'zh' || raw === 'en' ? raw : 'auto';
      const lang: Lang =
        effective === 'zh' || effective === 'en' ? effective : detectSystemLang();
      set({ pref, lang, loaded: true });
    } catch {
      set({ loaded: true });
    }
  },

  async setPref(pref) {
    set((s) => ({ pref, lang: pref === 'auto' ? s.lang : pref }));
    try {
      // 读全量 → 改一个字段 → 原样写回，避免覆盖其他设置项
      const settings = await invoke<AppSettings>('get_settings');
      await invoke('save_settings', {
        settings: { ...settings, language: pref === 'auto' ? null : pref },
      });
      await useLangStore.getState().reload();
    } catch (e) {
      console.error('保存语言设置失败:', e);
    }
  },
}));

/** 非组件环境（store / 纯模块）取文案：直接读当前语言 */
export function tx(key: string, vars?: Record<string, string | number>): string {
  return translate(useLangStore.getState().lang, key, vars);
}

/** 组件内取翻译函数；语言变化时自动重渲染 */
export function useT() {
  const lang = useLangStore((s) => s.lang);
  return useCallback(
    (key: string, vars?: Record<string, string | number>) => translate(lang, key, vars),
    [lang],
  );
}
