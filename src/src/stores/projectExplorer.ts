/**
 * 项目文件浏览器开关（顶栏图标 / 输入框「+」菜单共用）。
 */
import { create } from 'zustand';

interface ProjectExplorerState {
  open: boolean;
  root: string;
  openFor: (root: string) => void;
  toggle: (root: string) => void;
  close: () => void;
}

export const useProjectExplorerStore = create<ProjectExplorerState>((set) => ({
  open: false,
  root: '',
  openFor: (root) => set({ open: true, root }),
  toggle: (root) =>
    set((s) => (s.open && s.root === root ? { open: false } : { open: true, root })),
  close: () => set({ open: false }),
}));
