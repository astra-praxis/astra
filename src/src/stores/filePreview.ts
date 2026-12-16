/**
 * Agent 页文件预览面板的全局状态（多 tab）。
 *
 * Agent 产出单文件产物（写文件 / 文档生成等）或用户从项目浏览器点击文件时，
 * 聊天内产物条目点击「预览」调用 openFile，在对话框右侧的文件预览面板
 * （FilePreviewPanel）内以 tab 形式打开：文本直出（带行号）、Markdown 渲染、
 * 代码高亮、图片 / 视频 / PDF 内嵌，不支持的类型（docx 等）引导「使用默认应用打开」。
 *
 * 多 tab 语义：tabs 按打开顺序排列，同一文件重复打开只激活不新建；
 * 面板关闭（close）仅隐藏面板，tabs 保留以便再次打开时恢复；
 * closeTab 逐个关闭，最后一个 tab 关闭后面板一并隐藏。
 *
 * @ 排序语义：tabs 里已打开的文件在 @ 提及候选中置顶（AgentPage 消费）。
 */
import { create } from 'zustand';
import { useWorkspaceStore } from './workspace';

/** 面板宽度范围与默认值（拖拽分隔条时 clamp），与链接预览面板一致 */
export const FILE_PREVIEW_WIDTH = { min: 320, max: 920, default: 480 } as const;

/** 绝对路径判定：POSIX `/`、Windows 盘符 `C:\`、UNC `\\server`；file:// 等协议前缀不算 */
function isAbsolutePath(p: string): boolean {
  if (/^[A-Za-z]:[\\/]/.test(p) || p.startsWith('/') || p.startsWith('\\\\')) return true;
  return false;
}

/**
 * 相对路径解析：以当前活跃工作空间为基准 join 成绝对路径。
 * 解析不了（无基准）返回原值——预览面板读取失败时自会给出引导卡片，不在此静默丢路径。
 * 分隔符跟随基准目录（Windows 基准用 \ join），Rust 侧 std 对混用分隔符也能正确处理。
 */
function resolveAgainstWorkspace(path: string): string {
  if (isAbsolutePath(path) || path.includes('://')) return path;
  const base = useWorkspaceStore.getState().activePath;
  if (!base) return path;
  const sep = base.includes('\\') ? '\\' : '/';
  const trimmed = base.endsWith('/') || base.endsWith('\\') ? base.slice(0, -1) : base;
  return `${trimmed}${sep}${path}`;
}

/** 反向换算：绝对路径 → 相对活跃工作空间的相对路径；不在基准内返回 null */
export function relativeToWorkspace(path: string): string | null {
  const base = useWorkspaceStore.getState().activePath;
  if (!base) return null;
  const trimmed = base.endsWith('/') || base.endsWith('\\') ? base.slice(0, -1) : base;
  if (path === trimmed) return null;
  const sep = base.includes('\\') ? '\\' : '/';
  if (path.startsWith(trimmed + sep)) return path.slice(trimmed.length + 1);
  return null;
}

interface FilePreviewState {
  open: boolean;
  /** 打开的 tab（绝对路径），顺序即打开顺序；close() 隐藏面板时保留 */
  tabs: string[];
  /** 当前激活 tab（绝对路径） */
  activePath: string;
  /** 每 tab 重读版本号：path 相同但内容被 Agent 重写时靠它触发重读 */
  versions: Record<string, number>;
  /** 预览面板宽度（px），拖拽分隔条调整；开合面板后保持 */
  width: number;
  openFile: (path: string) => void;
  activateTab: (path: string) => void;
  closeTab: (path: string) => void;
  reload: () => void;
  close: () => void;
  setWidth: (w: number) => void;
}

export const useFilePreviewStore = create<FilePreviewState>((set) => ({
  open: false,
  tabs: [],
  activePath: '',
  versions: {},
  width: FILE_PREVIEW_WIDTH.default,

  openFile: (rawPath) => {
    // Agent 产物 location / 链接文本可能是相对路径：先解析成绝对路径再入 store
    const path = resolveAgainstWorkspace(rawPath);
    set((s) => ({
      open: true,
      tabs: s.tabs.includes(path) ? s.tabs : [...s.tabs, path],
      activePath: path,
      versions: { ...s.versions, [path]: (s.versions[path] ?? 0) + 1 },
    }));
  },
  activateTab: (path) =>
    set((s) => (s.activePath === path ? s : { activePath: path })),
  closeTab: (path) =>
    set((s) => {
      const idx = s.tabs.indexOf(path);
      if (idx === -1) return s;
      const tabs = s.tabs.filter((t) => t !== path);
      const versions = { ...s.versions };
      delete versions[path];
      if (tabs.length === 0) return { open: false, tabs, activePath: '', versions };
      const wasActive = s.activePath === path;
      // 关闭的是激活 tab → 激活相邻（优先左侧）tab；非激活 tab 仅移除
      const nextActive = wasActive ? (tabs[Math.max(0, idx - 1)] ?? tabs[0]) : s.activePath;
      return { tabs, activePath: nextActive, versions };
    }),
  reload: () =>
    set((s) => {
      if (!s.activePath) return s;
      return { versions: { ...s.versions, [s.activePath]: (s.versions[s.activePath] ?? 0) + 1 } };
    }),
  // 仅隐藏面板；tabs 保留，再次 openFile 时原样恢复
  close: () => set({ open: false }),
  setWidth: (w) =>
    set(() => ({
      width: Math.max(
        FILE_PREVIEW_WIDTH.min,
        Math.min(FILE_PREVIEW_WIDTH.max, Math.round(w)),
      ),
    })),
}));
