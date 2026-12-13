/**
 * action:// 链接执行
 * 移植自 src/routes/chat/action-links.ts。
 * 原版通过直接操作链接 DOM（textContent/class）反馈状态；
 * React 版改为纯函数：解析 href + 执行命令 + 返回结果文案，
 * 由 MarkdownMessage 中的 ActionLink 组件驱动 UI 状态。
 *
 * 已实现命令：
 * - open_project?path=xxx  用配置的编辑器打开项目
 * - run_command?cmd=xxx    执行 shell 命令
 */
import { invoke } from '@tauri-apps/api/core';
import { tx } from '@/lib/i18n';
import { openWithEditor } from '@/lib/openService';
import { useWorkspaceStore } from '@/stores/workspace';

export interface ActionInfo {
  actionType: string;
  params: Record<string, string>;
}

/**
 * 解析 action:// 链接。
 * action://open_project?path=xxx → hostname 为命令类型。
 * 解析失败返回 null。
 */
export function parseActionHref(href: string): ActionInfo | null {
  try {
    const url = new URL(href);
    return { actionType: url.hostname, params: Object.fromEntries(url.searchParams) };
  } catch {
    return null;
  }
}

export interface ActionResult {
  ok: boolean;
  label: string;
}

function shortenError(err: unknown): string {
  return `❌ ${String(err).substring(0, 50)}`;
}

/** 执行 action 命令，返回结果与展示文案 */
export async function executeAction(info: ActionInfo): Promise<ActionResult> {
  const ws = useWorkspaceStore.getState();

  if (info.actionType === 'open_project' && info.params.path) {
    if (!ws.editor.command) {
      return { ok: false, label: tx('chat.action.editor-not-configured') };
    }
    try {
      // baseDir：相对路径以当前活跃工作空间为基准解析（与 run_command 的 cwd 同语义），
      // 缺基准时 Rust 侧报明确错误，不再静默落到编辑器自己的 cwd
      await openWithEditor(info.params.path, ws.editor.command, ws.activePath || undefined);
      return { ok: true, label: tx('chat.action.opened-with-editor', { editor: ws.editor.name }) };
    } catch (err) {
      return { ok: false, label: shortenError(err) };
    }
  }

  if (info.actionType === 'run_command' && info.params.cmd) {
    try {
      await invoke('run_command', {
        command: info.params.cmd,
        cwd: info.params.cwd || ws.activePath || undefined,
        timeoutSecs: 300,
      });
      return { ok: true, label: tx('chat.action.command-done') };
    } catch (err) {
      return { ok: false, label: shortenError(err) };
    }
  }

  return { ok: false, label: tx('chat.action.unknown-command', { action: info.actionType }) };
}
