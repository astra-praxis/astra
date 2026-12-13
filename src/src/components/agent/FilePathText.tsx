/**
 * 对话中的文件路径文本：仅原样渲染，不再自动识别/点击预览。
 *
 * 路径点击在真实对话里误判较多（相对路径基准、路径含空格/标点等），
 * 已按需求移除；仍需打开文件时请使用明确的产物/粘贴文件入口。
 */
import { useFilePreviewStore } from '@/stores/filePreview';
import { useAgentStore } from '@/stores/agent';
import { useWorkspaceStore } from '@/stores/workspace';

/** 当前解析基准：优先当前 Agent 会话的项目根，其次活动工作空间。 */
function currentBaseDir(): string | null {
  return useAgentStore.getState().projectPath || useWorkspaceStore.getState().activePath || null;
}

/** 把相对路径按当前项目根解析为绝对路径（规范化 . / .. / 重复分隔符）。 */
export function resolvePathForOpen(path: string): string {
  if (/^(?:[A-Za-z]:[\\/]|\/)/.test(path)) return path;
  const base = currentBaseDir();
  if (!base) return path;
  const sep = base.includes('\\') && !base.includes('/') ? '\\' : '/';
  const combined = `${base}${sep}${path}`.replace(/[\\/]+/g, sep);
  const isWin = /^[A-Za-z]:/.test(combined);
  const root = isWin ? combined.slice(0, 2) : '';
  const rest = isWin ? combined.slice(2) : combined;
  const out: string[] = [];
  for (const seg of rest.split(/[\\/]/)) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      out.pop();
      continue;
    }
    out.push(seg);
  }
  return isWin ? `${root}${sep}${out.join(sep)}` : `/${out.join('/')}`;
}

/** 供明确的文件入口（产物、粘贴文件 chip）复用。 */
export function openFilePath(path: string) {
  useFilePreviewStore.getState().openFile(resolvePathForOpen(path));
}

interface FilePathTextProps {
  text: string;
}

export default function FilePathText({ text }: FilePathTextProps) {
  return <>{text}</>;
}
