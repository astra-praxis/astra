/**
 * 节气氛围模式：auto（跟随当前节气）/ off / 某个节气 id（手动预览）。
 */
import { create } from 'zustand';

const KEY = 'astra.season.scene';

function loadMode(): string {
  try {
    const v = localStorage.getItem(KEY);
    return v && v.length > 0 ? v : 'auto';
  } catch {
    return 'auto';
  }
}

interface SeasonSceneState {
  mode: string;
  setMode: (mode: string) => void;
}

export const useSeasonSceneStore = create<SeasonSceneState>((set) => ({
  mode: typeof localStorage !== 'undefined' ? loadMode() : 'auto',
  setMode: (mode) => {
    try {
      localStorage.setItem(KEY, mode);
    } catch {
      // 忽略存储失败
    }
    set({ mode });
  },
}));
