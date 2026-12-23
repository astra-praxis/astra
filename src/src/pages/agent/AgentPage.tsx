/**
 * Agent 对话页（阶段 3：Zed 式 Agent 交互 MVP）
 *
 * 与 chat 页的关系：
 * - 复用 chatToolbar store（标题栏选择 provider / 本地模型对本页同样生效）
 * - 复用 workspace store 的项目列表；选择项目 → 后端注册文件工具（读=自动，写=确认卡）
 * - 事件流：Tauri `agent-event`（Envelope：type 标签 + snake_case 载荷）
 * - 权限确认卡：批准/拒绝 → agent_permission_decide，UI 状态由 permission_decided 事件回写
 */
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type DragEvent } from 'react';
import { useNavigate } from 'react-router';
import { Virtuoso, type ListRange, type VirtuosoHandle } from 'react-virtuoso';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import { openWithDefaultApp, openWithEditor } from '@/lib/openService';
import { AlertTriangle, ArrowRight, AtSign, ChevronDown, ChevronRight, CircleAlert, FileText, FolderOpen, FolderTree, GripVertical, HelpCircle, Loader2, Paperclip, Pencil, Play, Plug, Plus, RotateCcw, ShieldAlert, Sparkles, Trash, X } from 'lucide-react';
import OrbArt from '@/components/illustrations/OrbArt';

import { useChatToolbarStore } from '@/stores/chatToolbar';
import { useAgentStore, ensureAgentListeners, refreshAgentStatus, nextQueuedFor, type QueuedMessage, type UserImage } from '@/stores/agent';
import { broadcastUserMessage } from '@/stores/mobile';
import { useWorkspaceStore } from '@/stores/workspace';
import { useProjectExplorerStore } from '@/stores/projectExplorer';
import { isSendEnter } from '@/hooks/useMention';
import { EntryView, EntriesFooter, ToolGroupView, userMsgPreview, VIRTUOSO_COMPONENTS } from './EntryView';
import { buildDisplayItems, collectPendingAttention, type DisplayItem, type PermissionScope } from './toolGroups';
import { chatMessageToEntries } from './chatEntries';
import { MAX_AUTO_RETRIES, RETRY_DELAY_MS, bannerView, finishAction, isDeadRun, nextAutoAttempt } from './retry';
import { ContextUsage, RunningSubtasks } from './StatusWidgets';
import { SessionTaskGroups } from './TaskGroupCard';
import AutonomyPicker, { blockedProjectGrantSet, usePermissionPolicies } from '@/components/agent/AutonomyPicker';
import ModelPicker from '@/components/agent/ModelPicker';
import ProjectExplorer from '@/components/layout/ProjectExplorer';
import { useAgentThemeStore } from '@/lib/agentTheme';
import { useLangStore, useT } from '@/lib/i18n';

import MentionInput, { type MentionInputHandle } from '../chat/MentionInput';
import SettingsSheet from '../chat/SettingsSheet';
import { parseSlashCommand, type UserSkillLite } from '@/hooks/useSlash';
import FilePreviewPanel, { type PreviewPayload } from './FilePreviewPanel';
import { useFilePreviewStore, relativeToWorkspace } from '@/stores/filePreview';
import { activeModelCaps, effectiveAutoCompact } from '@/lib/modelCaps';
import type { CopiedSelection } from '@/lib/fileCopyRef';
import { findLineRange } from '@/lib/pasteLineMatch';
import { openFilePath } from '@/components/agent/FilePathText';

import './AgentPage.scss';

// 事件模型与条目类型见 stores/agent.ts（全局会话状态的唯一事实来源）
// ChatMessage → 条目的历史回退转换见 ./chatEntries（含 tool_result / tool_image 还原）

// Virtuoso 的 props 必须保持引用稳定：内核 Root 在无 deps 的 useLayoutEffect 里把全部
// props 发布进 urx 系统并通知 useSyncExternalStore 订阅者。任何每次渲染都新建的回调 /
// 对象字面量（scrollerRef、itemContent、increaseViewportBy）都会触发「发布 → 强制重渲染
// → 再发布」的嵌套循环；大会话下超过 React 更新深度上限（error 185）整树卸载白屏。
const VIRTUOSO_INCREASE_VIEWPORT = { top: 480, bottom: 480 };

export default function AgentPage() {
  const t = useT();
  const navigate = useNavigate();
  // 语言在会话加载后只拉一次（auto 时由后端给出与 TextPack 一致的有效语言）
  const langLoaded = useLangStore((s) => s.loaded);
  useEffect(() => {
    if (!langLoaded) void useLangStore.getState().reload();
  }, [langLoaded]);
  // ===== 全局会话状态（zustand；切页不丢，事件由模块级单例监听持续写入） =====
  const sessionId = useAgentStore((s) => s.sessionId);
  const entries = useAgentStore((s) => s.entries);
  const input = useAgentStore((s) => s.input);
  const setInput = useAgentStore((s) => s.setInput);
  const running = useAgentStore((s) => s.running || s.sessionBusy);
  const settling = useAgentStore((s) => s.settling || s.sessionBusy);
  const error = useAgentStore((s) => s.error);
  const setError = useAgentStore((s) => s.setError);
  const projectPath = useAgentStore((s) => s.projectPath);
  const openDraftForProject = useAgentStore((s) => s.openDraftForProject);
  const refreshSessions = useAgentStore((s) => s.refreshSessions);
  const usage = useAgentStore((s) => s.usage);

  const pushUser = useAgentStore((s) => s.pushUser);
  const setRunState = useAgentStore((s) => s.setRunState);
  const runError = useAgentStore((s) => s.runError);
  // 宿主按 HTTP 状态给出的「是否值得自动重试」；非重试性失败（401/403/404/400）
  // 不进自动重试序列，直接常驻横幅等用户处理（否则白等 3 × 5s 并把队列烧掉）
  const runRetryable = useAgentStore((s) => s.runRetryable);
  const setRunError = useAgentStore((s) => s.setRunError);
  /** Run 正在流式产出（raw running 且未进入结算屏障）：此时 Run 自身就是状态信号，
   *  横幅一律隐藏 —— 防御「Agent 在上方作答、下面还挂着错误 + 重试」 */
  const runStreaming = useAgentStore((s) => s.running && !s.settling);
  const queue = useAgentStore((s) => s.queue);
  const enqueueMessage = useAgentStore((s) => s.enqueueMessage);
  const removeQueued = useAgentStore((s) => s.removeQueued);
  const reorderQueued = useAgentStore((s) => s.reorderQueued);
  /** 队列拖拽排序：draggingQueuedId 为被拖条目，queueDropTarget 为落点（after 决定插到目标前 / 后） */
  const [draggingQueuedId, setDraggingQueuedId] = useState<string | null>(null);
  const [queueDropTarget, setQueueDropTarget] = useState<{ id: string; after: boolean } | null>(null);
  /** 当前会话的排队消息（队列全局共享，切 tab 回来仍可见） */
  const queuedHere = useMemo(() => queue.filter((q) => q.sessionId === sessionId), [queue, sessionId]);

  // 事件监听为模块级单例：首次进入本页时挂载，卸载后不拆除（切页对话继续）
  useEffect(() => {
    void ensureAgentListeners().then(() => refreshAgentStatus()).catch((error) => setError(t('agent.page.failed-to-attach-event-listener-error', { error: String(error) })));
  }, [setError, t]);

  // 应用重启后同步放权级别到后端（切换时 setAutoMode 已实时同步）
  useEffect(() => {
    invoke('agent_set_auto_mode', { mode: useAgentStore.getState().autoMode }).catch(() => {});
  }, []);

  // ===== 运行时权限策略快照（后端单一事实来源，供底栏控制器与审批卡作用域校验共用） =====
  const policySnapshot = usePermissionPolicies(projectPath);
  const projectGrantBlockedTools = useMemo(() => blockedProjectGrantSet(policySnapshot), [policySnapshot]);

  // ===== 项目选择（绑定在 store；顶部工具栏选择文件夹，@ 只负责引用文件） =====
  const projects = useWorkspaceStore((s) => s.projects);
  const editor = useWorkspaceStore((s) => s.editor);

  // ===== 项目文件列表（@ 引用候选；随项目切换重新加载） =====
  const [files, setFiles] = useState<string[]>([]);
  useEffect(() => {
    if (!projectPath) {
      setFiles([]);
      return;
    }
    let cancelled = false;
    invoke<string[]>('list_project_files', { path: projectPath })
      .then((list) => {
        if (!cancelled) setFiles(list);
      })
      .catch(() => {
        // 扫描失败（无权限/目录消失）时回退为空候选，不阻塞输入
        if (!cancelled) setFiles([]);
      });
    return () => {
      cancelled = true;
    };
  }, [projectPath]);

  // ===== 预览面板已打开文件置顶 @ 候选 + 粘贴转行范围引用 =====
  const previewTabs = useFilePreviewStore((s) => s.tabs);
  // tabs（绝对路径）→ 相对路径且命中项目文件列表的置顶，其余顺序不变；
  // 不在项目内 / 列表未收录的 tab 不影响候选（@ 引用须命中列表才能 chip 化）
  const orderedFiles = useMemo(() => {
    if (previewTabs.length === 0) return files;
    const fileSet = new Set(files);
    const opened = previewTabs
      .map((abs) => relativeToWorkspace(abs))
      .filter((rel): rel is string => !!rel && fileSet.has(rel));
    if (opened.length === 0) return files;
    const openedSet = new Set(opened);
    return [...opened, ...files.filter((f) => !openedSet.has(f))];
  }, [files, previewTabs]);

  /** 预览面板多行复制 → 「@相对路径:起-止」；能解析出工作区内相对路径即可——
   *  文件能被打开预览就有权转引用（dist/build 等不在 @ 候选列表的文件也一样） */
  const resolveCopiedRef = useCallback((sel: CopiedSelection): string | null => {
    const rel = relativeToWorkspace(sel.path);
    return rel ? `@${rel}:${sel.startLine}-${sel.endLine}` : null;
  }, []);

  /**
   * 选区记录兜底：多行粘贴文本直接与打开的预览 tab 内容做序列匹配。
   * 复制侧记录在 WKWebView 里不可靠（原生菜单 copy 事件不保证派发、
   * 选区 toString 与剪贴板序列化空白不一致），粘贴侧反查是确定性路径。
   * 活动 tab 优先，命中即返回「@相对路径:起-止」；仅匹配 text/code 视图。
   */
  const resolvePastedTextRef = useCallback(async (text: string): Promise<string | null> => {
    const { tabs, activePath } = useFilePreviewStore.getState();
    const ordered = [activePath, ...tabs.filter((p) => p !== activePath)].filter(Boolean);
    for (const p of ordered) {
      try {
        const payload = await invoke<PreviewPayload>('preview_read_file', { path: p });
        if ((payload.kind !== 'text' && payload.kind !== 'code') || !payload.text) continue;
        const range = findLineRange(payload.text, text);
        if (!range) continue;
        const rel = relativeToWorkspace(p);
        if (rel) return `@${rel}:${range.start}-${range.end}`;
      } catch {
        // 读取失败（文件已删/权限）：跳过该 tab
      }
    }
    return null;
  }, []);

  // ===== / 技能调用（用户技能库；/技能名 指定技能，后端注入技能内容） =====
  const [skills, setSkills] = useState<UserSkillLite[]>([]);
  useEffect(() => {
    invoke<UserSkillLite[]>('list_user_skills')
      .then((list) =>
        setSkills(list.map((s) => ({ name: s.name, description: s.description }))),
      )
      .catch(() => {
        // 后端不可用（本地调试）时忽略
      });
  }, []);

  // 气泡/输入框 @文件 chip 解析用的文件集合：@ 候选列表 + 打开的预览 tab。
  // 后者让不在候选列表的文件（dist/build 等跳过目录、超候选上限）复制转引用
  // 也能 chip 化——能打开预览的文件就是合法引用目标
  const openedRels = useMemo(
    () => previewTabs.map(relativeToWorkspace).filter((rel): rel is string => !!rel),
    [previewTabs],
  );
  const fileSet = useMemo(() => new Set([...files, ...openedRels]), [files, openedRels]);

  // 输入框（contenteditable chip 编辑器，@/ 弹层与 tag 渲染均内聚在组件内）
  const composerRef = useRef<MentionInputHandle | null>(null);

  // ===== 粘贴落盘（SpillPaste）：超长粘贴改写为文件，发送时让 Agent 先读全文 =====
  // 仅页面级状态（切 tab 换会话时重置），不进全局 store；有项目时写在
  // <project>/.astra/pastes/，纯聊天时写在 ~/.astra/pastes/（后者的文件工具
  // 以主目录为 root，read_file 可直接读），均 Allow 级可读
  const [spill, setSpill] = useState<{ path: string; size: number } | null>(null);
  // ===== 粘贴文件（Finder/资源管理器复制的文件 → 复制到 .astra/pastes/） =====
  // 同为页面级状态，切会话重置；导入后的文件与 spill 同目录，read_file Allow 级可读
  const [pastedFiles, setPastedFiles] = useState<{ path: string; name: string; size: number }[]>([]);
  useEffect(() => {
    setSpill(null);
    setPastedFiles([]);
  }, [sessionId]);

  const handleSpillPaste = useCallback(
    async (content: string): Promise<boolean> => {
      try {
        const res = await invoke<{ spilled: boolean; path: string | null; size: number }>(
          'agent_spill_paste',
          { projectRoot: projectPath || null, content },
        );
        if (!res.spilled || !res.path) return false;
        setSpill({ path: res.path, size: res.size });
        return true;
      } catch (e) {
        setError(t('agent.page.failed-to-save-pasted-content-error', { error: String(e) }));
        return false;
      }
    },
    [projectPath, setError, t],
  );

  /** 系统文件粘贴导入：把剪贴板里的文件复制到粘贴目录，返回导入结果。
   *  空列表 = 剪贴板没有文件 URL（截图等图片数据），输入框降级为文本粘贴 */
  const handlePasteFiles = useCallback(async (): Promise<{ path: string; name: string; size: number }[]> => {
    try {
      const res = await invoke<{ path: string; name: string; size: number }[]>(
        'agent_import_pasted_files',
        { projectRoot: projectPath || null },
      );
      if (res.length > 0) {
        setPastedFiles((prev) => [...prev, ...res.filter((f) => !prev.some((p) => p.path === f.path))]);
      }
      return res;
    } catch (e) {
      setError(t('agent.page.failed-to-import-pasted-files-error', { error: String(e) }));
      return [];
    }
  }, [projectPath, setError, t]);

  // ===== 拖拽文件导入（OS 级拖拽 → Tauri webview 事件，支持一次多个）=====
  // 与粘贴文件共用 pastedFiles 暂存与发送链路；拖入的是文件本体，无需复制到粘贴目录。
  // 目录与不可访问的路径经 file_meta 校验过滤；整窗皆为目标区域，无视觉浮层
  const handleDroppedPaths = useCallback(
    async (paths: string[]) => {
      if (paths.length === 0) return;
      const metas = await Promise.all(
        paths.map(async (p) => {
          try {
            return await invoke<{ path: string; name: string; size: number; is_dir: boolean }>('file_meta', { path: p });
          } catch {
            return null; // 路径不存在/不可访问，跳过
          }
        }),
      );
      const valid = metas.filter((m): m is { path: string; name: string; size: number; is_dir: boolean } => m != null && !m.is_dir);
      if (valid.length === 0) return;
      setPastedFiles((prev) => {
        const next = [...prev];
        for (const f of valid) {
          if (!next.some((p) => p.path === f.path)) next.push({ path: f.path, name: f.name, size: f.size });
        }
        return next;
      });
    },
    [],
  );
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    void getCurrentWebview()
      .onDragDropEvent((event) => {
        if (event.payload.type === 'drop') void handleDroppedPaths(event.payload.paths);
      })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [handleDroppedPaths]);

  /** 发送前组装粘贴文件：正文换为「先读文件再处理指令」，并取走暂存列表。
   *  displaySuffix 追加到会话气泡展示文本，保留粘贴的可见痕迹 */
  const takePastedFiles = useCallback(
    (text: string): { text: string; displaySuffix: string } => {
      if (pastedFiles.length === 0) return { text, displaySuffix: '' };
      const list = pastedFiles.map((f) => f.path).join('\n');
      const names = pastedFiles.map((f) => f.name).join('、');
      setPastedFiles([]);
      return {
        text: t('agent.page.the-user-pasted-count-file-s-copied-to-l',
          { count: pastedFiles.length, list, text },
        ),
        displaySuffix: t('agent.page.attached-files-names-the-agent-will-read', { names }),
      };
    },
    [pastedFiles, t],
  );

  /** 发送前组装：有暂存粘贴时把正文换成「先读文件再处理指令」，并取走暂存。
   *  displaySuffix 追加到会话气泡展示文本，保留粘贴的可见痕迹 */
  const takeSpill = useCallback(
    (text: string): { text: string; displaySuffix: string } => {
      if (!spill) return { text, displaySuffix: '' };
      const kb = Math.max(1, Math.round(spill.size / 1024));
      const name = spill.path.split(/[\\/]/).pop() ?? spill.path;
      setSpill(null);
      return {
        text: t('agent.page.the-user-pasted-a-very-long-text-kb-kb-s',
          { kb, path: spill.path, text },
        ),
        displaySuffix: t('agent.page.long-paste-saved-as-name-kb-kb-the-agent', {
          name,
          kb,
        }),
      };
    },
    [spill, t],
  );

  const agentTheme = useAgentThemeStore((s) => s.id);

  // 文件预览面板（产物 / 粘贴文件入口）
  const filePreviewOpen = useFilePreviewStore((s) => s.open);

  useEffect(() => {
    void refreshSessions();
  }, [refreshSessions]);

  // ===== 模型来源（复用标题栏 toolbar 的选择） =====
  const selectedProviderId = useChatToolbarStore((s) => s.selectedProviderId);
  const overrideModelName = useChatToolbarStore((s) => s.overrideModelName);
  const providers = useChatToolbarStore((s) => s.providers);
  const showSettings = useChatToolbarStore((s) => s.showSettings);

  // ===== 参数（SettingsSheet；system_prompt 传给 agent_start_run，温度/token 后端暂不支持已移除）
  // 状态在 chatToolbar store：手机直发（stores/mobile.ts）要与队列续发读到同一份 systemPrompt =====
  const systemPrompt = useChatToolbarStore((s) => s.systemPrompt);
  const setSystemPrompt = useChatToolbarStore((s) => s.setSystemPrompt);

  const selectedProvider = providers.find((p) => p.id === selectedProviderId) ?? null;
  const modelName = overrideModelName ?? selectedProvider?.active_model ?? null;

  // P3 并发运行：每个会话独立跑 Run，其他 tab 的运行不再阻塞本会话发送
  const canSend = !running && input.trim().length > 0 && !!selectedProviderId && !!modelName;

  // ===== 事件订阅：见 stores/agent.ts 的模块级单例（ensureAgentListeners） =====

  // ===== 滚动（react-virtuoso 虚拟化）：只渲染视口内条目；followOutput 承担粘底跟随，
  // 上滚离开底部自动暂停、滚回底部自动恢复（Zed 列表 Tail 语义），取代手写 outputScroll =====
  const virtuosoRef = useRef<VirtuosoHandle>(null);
  const [follow, setFollow] = useState(true);

  // ===== 滚到底后的可滚动余量（约半屏）=====
  // 只在内容超过一屏时生效：静置仍然贴底（followOutput 只对齐最后一条数据条目，
  // Footer 余量留在可视区外），但可以继续往下滚，把最后一条顶到屏幕上半部分。
  // 高度走 CSS 变量 --agent-overscroll（放在 .agent-main 上供 Footer 继承）。
  const [scrollerEl, setScrollerEl] = useState<HTMLElement | null>(null);
  // scrollerRef 必须引用稳定（见 VIRTUOSO_INCREASE_VIEWPORT 上方注释）
  const handleScrollerRef = useCallback((ref: HTMLElement | Window | null) => {
    setScrollerEl(ref instanceof HTMLElement ? ref : null);
  }, []);
  const [overscroll, setOverscroll] = useState(0);
  const overscrollRef = useRef(0);

  useEffect(() => {
    overscrollRef.current = overscroll;
  }, [overscroll]);

  // 内容高度 - 余量 = 真实内容高度；超过视口才给半屏余量（内容短则保持 0，不产生滚动条）
  useEffect(() => {
    if (!scrollerEl) return;
    const owner = scrollerEl;
    const measure = () => {
      const content = owner.scrollHeight - overscrollRef.current;
      const next = content > owner.clientHeight + 8 ? Math.round(owner.clientHeight * 0.5) : 0;
      setOverscroll((prev) => (Math.abs(prev - next) < 4 ? prev : next));
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(owner);
    const inner = owner.querySelector<HTMLElement>('[data-viewport-type="element"]');
    if (inner) ro.observe(inner);
    return () => ro.disconnect();
  }, [scrollerEl, sessionId]);

  // 粘底判定：自己算距离（Virtuoso 的 atBottom 会把尾部余量也算进去，
  // 静置时永远到不了底，会误关粘底跟随）
  useEffect(() => {
    if (!scrollerEl) return;
    const owner = scrollerEl;
    const onScroll = () => {
      const gap = owner.scrollHeight - owner.clientHeight - owner.scrollTop;
      const atContentEnd = gap <= overscrollRef.current + 32;
      setFollow((prev) => (prev === atContentEnd ? prev : atContentEnd));
    };
    owner.addEventListener('scroll', onScroll, { passive: true });
    return () => owner.removeEventListener('scroll', onScroll);
  }, [scrollerEl]);

  // 语义分组后的 Virtuoso 展示序列（连续只读探索工具合并折叠 + 末尾状态行哨兵）
  const { items: displayItems, entryIndexToDisplayIndex } = useMemo(
    () => buildDisplayItems(entries, running),
    [entries, running],
  );

  // 统一待处理提醒（区分权限授权与用户提问）
  const pendingAttention = useMemo(
    () => collectPendingAttention(entries, entryIndexToDisplayIndex),
    [entries, entryIndexToDisplayIndex],
  );
  const [visibleRange, setVisibleRange] = useState<ListRange>({ startIndex: 0, endIndex: 0 });
  const offscreenPending = useMemo(() => {
    if (pendingAttention.length === 0) return null;
    const firstOffscreen = pendingAttention.find(
      (p) => p.displayIndex < visibleRange.startIndex || p.displayIndex > visibleRange.endIndex,
    );
    return firstOffscreen ?? null;
  }, [pendingAttention, visibleRange]);

  // ===== 右侧圆点导轨：用户消息快速定位 =====
  const userMsgIdx = useMemo(
    () => entries.map((e, i) => (e.kind === 'user' ? i : -1)).filter((i) => i >= 0),
    [entries],
  );

  /**
   * 每条助手消息对应的「本轮完整回复」：一个 Run 里助手输出会被工具调用/思考块
   * 切成多段 assistant 条目，复制时按 Run（相邻两条用户消息之间）聚合所有段。
   * 仅多段时写入 map；单段直接用 entry.text 即可。
   * lastAssistantOfRun：每个 Run 的最后一条 assistant 条目索引（只有它展示底部「复制全文」）。
   */
  const { fullRunTexts, lastAssistantOfRun } = useMemo(() => {
    const map = new Map<number, string>();
    const lastAssistantOfRun = new Set<number>();
    let runStart = 0;
    const flush = (end: number) => {
      const texts: string[] = [];
      let lastIdx = -1;
      for (let i = runStart; i < end; i++) {
        const e = entries[i];
        if (e.kind === 'assistant' && e.text.trim()) {
          texts.push(e.text);
          lastIdx = i;
        }
      }
      if (lastIdx >= 0) lastAssistantOfRun.add(lastIdx);
      if (texts.length > 1) {
        const joined = texts.join('\n\n');
        for (let i = runStart; i < end; i++) {
          if (entries[i].kind === 'assistant') map.set(i, joined);
        }
      }
      runStart = end + 1;
    };
    for (let i = 0; i < entries.length; i++) {
      if (entries[i].kind === 'user') flush(i);
    }
    flush(entries.length);
    return { fullRunTexts: map, lastAssistantOfRun };
  }, [entries]);
  const [activeDot, setActiveDot] = useState(-1);

  /** 可见范围变化时同步活动提问与视口区间（供吸顶待处理提醒判断卡片是否已滚出视口） */
  const handleRangeChanged = useCallback(
    (range: ListRange) => {
      setVisibleRange(range);
      let active = -1;
      for (let n = 0; n < userMsgIdx.length; n++) {
        const dIdx = entryIndexToDisplayIndex.get(userMsgIdx[n]) ?? userMsgIdx[n];
        if (dIdx <= range.startIndex) active = n;
        else break;
      }
      setActiveDot(active);
    },
    [userMsgIdx, entryIndexToDisplayIndex],
  );

  /** 点击圆点或吸顶提醒：脱离粘底跟随并定位到对应条目 */
  const jumpToEntry = useCallback(
    (entryIdx: number, align: 'start' | 'center' = 'start') => {
      setFollow(false);
      const displayIdx = entryIndexToDisplayIndex.get(entryIdx) ?? entryIdx;
      virtuosoRef.current?.scrollToIndex({ index: displayIdx, align, behavior: 'smooth' });
    },
    [entryIndexToDisplayIndex],
  );

  // 会话切换：重置粘底跟随（Virtuoso 由 initialTopMostItemIndex 定位到末尾）
  useEffect(() => {
    setFollow(true);
  }, [sessionId]);

  /** /技能名 前缀解析：命中已知技能 → 剥离前缀；/xxx 非法 → 提示并返回 null */
  const parseSendInput = useCallback(
    (raw: string): { text: string; skill: string | null } | null => {
      if (!raw.startsWith('/')) return { text: raw, skill: null };
      const parsed = parseSlashCommand(raw, skills);
      if (parsed) {
        if (!parsed.rest) {
          setError(t('agent.page.enter-a-task-e-g-demo-turn-the-requireme'));
          return null;
        }
        return { text: parsed.rest, skill: parsed.skill };
      }
      const name = raw.match(/^\/([\w\u4e00-\u9fff.-]+)/)?.[1] ?? '';
      setError(t('agent.page.unknown-skill-name-create-or-import-it-u', { name }));
      return null;
    },
    [skills, setError],
  );

  // ===== 编辑重发（回退是延迟的：确认时只记意图，发送时才真正回退，取消零损失） =====
  // turnsBack：目标用户消息是倒数第几条（1 = 最后一条）；
  // images：被编辑消息的原图随意图静默携带（桌面输入区暂无图片 UI），发送时透传不丢图
  const [editing, setEditing] = useState<{ turnsBack: number; original: string; images?: UserImage[] } | null>(null);
  // 会话切换即放弃编辑意图（输入框内容随会话驻留，不会误发到别的会话）
  useEffect(() => {
    setEditing(null);
  }, [sessionId]);

  /** 回退到倒数第 N 条用户消息之前并重建会话视图（后端截断 thread + 落盘） */
  const rewindToUserTurn = useCallback(
    async (turnsBack: number, restoreWorkspace: boolean) => {
      const result = await invoke<{
        thread_seq: number;
        workspace_restored: boolean;
        messages: Array<Record<string, unknown>>;
      }>('agent_rewind_to_user_message', { sessionId, turnsBack, restoreWorkspace });
      useAgentStore.getState().restoreEntries(sessionId, chatMessageToEntries(result.messages));
      void useAgentStore.getState().saveSession(sessionId);
      return result;
    },
    [sessionId],
  );

  /** 失败重试的请求记忆：记录最近一次实际发出的请求（自动重试静默重发同一次，
   *  手动重试优先用它精确重发失败的那次）。会话切换即清空，避免跨会话重发 */
  const lastRunRef = useRef<{ text: string; skill: string | null } | null>(null);
  /** 本「失败事件」内已用掉的自动重试次数。只有 Run 正常结束（成功）或用户新发消息
   *  才归零；手动重试不重置 —— 否则「点一下又白送 3 次」，看起来像无限循环 */
  const retryBudgetRef = useRef(0);
  /** 本次重试的 Run 是否已真正起跑（看到 running/settling 翻转）。「成功」判定必须等它：
   *  否则重试调度后、起跑前的空闲瞬间会被误判为成功，序列提前结束（旧版「报错清了又出现」） */
  const retryStartedRef = useRef(false);
  /** 自动重试调度定时器（存 ref 而非 effect cleanup，避免 effect 重跑时把未到点的定时器清掉） */
  const autoRetryTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** 自动重试进行中的第 N 次（null = 未在自动重试）；同时作为横幅「自动重试中（n/3）」的展示状态 */
  const [autoRetry, setAutoRetry] = useState<number | null>(null);
  /** 重试期间横幅要显示的错误原文：重试真正发出时会清掉 runError（否则「Agent 正在上面
   *  作答、下面还挂着上次的错误横幅」），文案单独存一份给「自动重试中（n/3）：…」用 */
  const [retryError, setRetryError] = useState<string | null>(null);
  /** retryError 的 ref 镜像：effect/定时器闭包里取最新值用（state 拿不到） */
  const retryErrorRef = useRef<string | null>(null);
  const rememberRetryError = useCallback((value: string | null) => {
    retryErrorRef.current = value;
    setRetryError(value);
  }, []);
  const resetRetryState = useCallback(() => {
    retryBudgetRef.current = 0;
    retryStartedRef.current = false;
    if (autoRetryTimerRef.current !== null) {
      clearTimeout(autoRetryTimerRef.current);
      autoRetryTimerRef.current = null;
    }
    lastRunRef.current = null;
    setAutoRetry(null);
    rememberRetryError(null);
  }, [rememberRetryError]);
  useEffect(() => {
    resetRetryState();
  }, [sessionId, resetRetryState]);
  /** 失败横幅的展示状态（纯函数裁定，见 ./retry.ts）：Run 正在流式产出时一律隐藏
   *  （其自身就是状态信号）；重试中显示进度；否则显示常驻错误 + 继续/重试/× */
  const runBanner = useMemo(
    () => bannerView(autoRetry, runError, retryError, runStreaming),
    [autoRetry, runError, retryError, runStreaming],
  );

  /** 构建 agent_start_run 请求体（手动发送 / 队列续发 / 隐形继续 / 重试共用）。
   *  发送者不再进请求体：user_message 镜像改由前端按下发送时广播（broadcastUserMessage） */
  const buildRunReq = useCallback(
    (text: string, skillName: string | null, images?: UserImage[]) => {
      const st = useChatToolbarStore.getState();
      return {
        session_id: sessionId,
        user_text: text,
        images: images ?? [],
        skill: skillName,
        provider_id: st.selectedProviderId,
        model: st.overrideModelName ?? selectedProvider?.active_model ?? null,
        project_root: projectPath || null,
        system_prompt: systemPrompt.trim() || null,
        auto_compact_tokens: effectiveAutoCompact(
          useAgentStore.getState().autoCompactTokens,
          activeModelCaps(st.providers, st.selectedProviderId, st.overrideModelName),
        ),
        image_recognition: useAgentStore.getState().imageRecognition,
        thinking_enabled: useAgentStore.getState().thinkingEnabled,
        thinking_effort: useAgentStore.getState().thinkingEffort,
      };
    },
    [sessionId, projectPath, systemPrompt, selectedProvider],
  );

  /** 启动 Run 的公共骨架（手动发送 / 队列续发 / 隐形继续 / 重试共用）：
   *  校验 → 监听 → 守卫 → 清失败横幅 → 记录最近请求 → 调后端。
   *  返回是否真正发出；失败横幅（runError）由 startRun 与事件监听层共同维护：
   *  启动前清除（新动作接管），invoke 立即失败或 run_failed 事件时重新点亮。
   *  visible = 前端展示动作：pushUser + 清输入框；隐形（继续/重试）不动输入框、不进对话流
   *  opts.keepInput = 保留输入框草稿：队列续发的消息不是「当前输入框里的内容」，
   *  用户可能正在打字，清掉就等于丢弃草稿（历史 bug：队列恰好触发时输入被清空） */
  const startRun = useCallback(
    async (
      raw: string,
      skillName: string | null,
      text: string,
      visible: boolean,
      onAdmitted?: () => void,
      opts?: { keepInput?: boolean; sender?: string; originMsgId?: string; images?: UserImage[] },
    ): Promise<boolean> => {
      const st = useChatToolbarStore.getState();
      // 图片来源优先级：显式传入（队列续发/手机路径）> 编辑重发携带的原图 > 无图。
      // 编辑重发的原图随 editing 意图透传，门控/对话流镜像/请求体三处同一份图片
      const images = opts?.images ?? (visible && editing ? editing.images : undefined);
      {
        const provider = st.providers.find((p) => p.id === st.selectedProviderId) ?? null;
        const name = st.overrideModelName ?? provider?.active_model ?? null;
        if (!provider) {
          setError(t('agent.page.pick-an-api-provider-below-the-input-fir'));
          return false;
        }
        if (!name) {
          setError(t('agent.page.pick-a-model-below-the-input-first'));
          return false;
        }
        // 视觉门控：当前模型不支持图片输入时不发图
        const caps = activeModelCaps(st.providers, st.selectedProviderId, name);
        if ((images?.length ?? 0) > 0 && caps && !caps.vision) {
          setError(t('agent.page.model-does-not-support-images', { model: name }));
          return false;
        }
      }

      try {
        await ensureAgentListeners();
      } catch (error) {
        setError(t('agent.page.failed-to-attach-event-listener-error', { error: String(error) }));
        return false;
      }
      if (useAgentStore.getState().running || useAgentStore.getState().sessionBusy || useAgentStore.getState().sessionId !== sessionId) return false;
      // 编辑重发：真正发送前才执行回退（取消编辑则什么都不丢）。失败时不发送、
      // 保留编辑意图，用户可直接重试
      if (visible && editing) {
        try {
          await rewindToUserTurn(editing.turnsBack, false);
        } catch (e) {
          setError(t('agent.page.rollback-failed-message-not-sent-error', { error: String(e) }));
          return false;
        }
        setEditing(null);
      }
      // 记录最近请求（隐形继续/重试也更新，供下一次自动重试与手动重试使用）
      lastRunRef.current = { text, skill: skillName };
      setFollow(true);
      if (visible) {
        // 新消息 = 新意图接管：清掉旧的失败横幅
        // 隐形继续/重试不清 runError —— 报错要保留到真正成功
        // （run_completed / run_cancelled 由监听层清 runError）才消失，
        // 避免「报错后没提示成功就把报错清了」的假无限循环
        setRunError(null);
        if (!opts?.keepInput) setInput('');
        setError('');
        onAdmitted?.();
        // sender：手机遥控发送的设备名（落盘后多设备共享历史时展示来源）
        pushUser(raw, images, opts?.sender); // 会话记录保留原始 /技能名 文本，回放时可读
        // 按下发送即镜像 user_message 给所有手机（不等 Run 准入）；sender 标来源，
        // originMsgId 是手机 send 命令的 msg_id（手机端收养的精确匹配键）
        broadcastUserMessage(sessionId, text, opts?.sender, opts?.originMsgId, images);
      }
      setRunState(true, 'analyzing');
      // 准入即算「已起跑」：不依赖观察到 running 翻转（React 把 setRunState(true)
      // 与随后的失败回滚批到同一次提交时，翻转效应可能不跑，导致重试永远卡在第 1 次）。
      // 此时 running 刚被置真，「成功」判定仍不可能提前成立
      retryStartedRef.current = true;

      try {
        await invoke('agent_start_run', { req: buildRunReq(text, skillName, images) });
        return true;
      } catch (e) {
        setRunState(false, null);
        setRunError(String(e));
        return false;
      }
    },
    [sessionId, setError, setRunError, setInput, setFollow, pushUser, setRunState, editing, rewindToUserTurn, setEditing, buildRunReq],
  );

  /** 实际发送（队列续发与手动发送共用）：onAdmitted 在全部守卫通过、
   *  即将开跑时调用 —— 队列路径借此保证「先准入后出队」，守卫拦截时消息不丢。
   *  opts.keepInput 透传给 startRun：队列路径必须保留输入框草稿 */
  const doSend = useCallback(
    async (
      raw: string,
      skillName: string | null,
      text: string,
      onAdmitted?: () => void,
      opts?: { keepInput?: boolean; sender?: string; originMsgId?: string; images?: UserImage[] },
    ) => {
      // 用户手动发送 = 新意图接管：重置重试配额（下次失败重新获得 3 次）
      resetRetryState();
      await startRun(raw, skillName, text, true, onAdmitted, opts);
    },
    [startRun, resetRetryState],
  );

  /** 隐形继续 / 重试（Zed 式）：不改动当前对话、不在对话框内展示，
   *  直接把请求追加到后端线程（模型上下文保留失败现场）。
   *  清失败横幅后开跑；成功由 run_completed 事件收尾，失败重新点亮横幅 */
  const resendRun = useCallback(
    async (text: string, skillName: string | null): Promise<boolean> => startRun('', skillName, text, false),
    [startRun],
  );

  /** 手动重试（横幅「继续 / 重试」或 ×后重新发起）：运行中直接忽略（不做静默无效动作）；
   *  发出前清掉失败横幅 —— 重试过程中由 Run 自身状态表达，避免「作答中 + 错误横幅并存」；
   *  若这次也失败，terminal 事件会把错误重新点亮 */
  const startManualRetry = useCallback(
    (text: string, skillName: string | null) => {
      const st = useAgentStore.getState();
      if (st.running || st.settling || st.sessionBusy) return;
      retryStartedRef.current = false;
      setRunError(null);
      void resendRun(text, skillName);
    },
    [resendRun, setRunError],
  );

  /** 错误横幅「重试」：优先重发最近一次失败请求（lastRunRef 精确记录），
   *  切回停靠会话等 lastRunRef 为空时从最后一条用户消息推导 */
  const handleRetryBanner = useCallback(() => {
    const last = lastRunRef.current;
    if (last) {
      startManualRetry(last.text, last.skill);
      return;
    }
    for (let i = entries.length - 1; i >= 0; i--) {
      const e = entries[i];
      if (e.kind === 'user') {
        const parsed = parseSendInput(e.text);
        if (parsed) startManualRetry(parsed.text, parsed.skill);
        return;
      }
    }
  }, [startManualRetry, entries, parseSendInput]);

  const handleSend = useCallback(async () => {
    const raw = input.trim();
    if (!raw) return;
    if (running) return;
    // 有文本时照常走 /技能名 解析
    const parsed = parseSendInput(raw);
    if (!parsed) return;
    const spilled = takeSpill(parsed.text);
    const withFiles = takePastedFiles(spilled.text);
    await doSend(raw + spilled.displaySuffix + withFiles.displaySuffix, parsed.skill, withFiles.text);
  }, [input, running, parseSendInput, doSend, takeSpill, takePastedFiles]);

  // ===== 失败自动重试（Zed 式，隐形，最多 3 次）=====
  //  语义：一次 Run 失败 = 一个「失败事件」，事件内最多自动重试 3 次；Run 正常结束
  //  （成功）或用户新发消息才重置配额，手动重试不重置。
  //  四条不变式（历史 bug 都出在这里）：
  //  1. 重试真正发出时必须清掉 runError —— 否则「Agent 正在上面流式作答、下面还挂着
  //     上次的错误横幅 + 重试按钮」；文案转存 retryError 供「自动重试中（n/3）」显示
  //  2. 「成功」判定必须等 Run 真起跑（retryStartedRef）—— 否则调度后、起跑前的空闲
  //     瞬间会被当成成功，序列提前结束（旧版的「报错清了又出现」假循环）
  //  3. 收尾只在 Run 结算（!running && !settling）后推进，且直接续下一次（1→2→3
  //     不经过 null），横幅不闪断
  //  4. 看门狗只认「已起跑但一个事件都没到」（lastSequence === 0）的死 Run；长任务
  //     （>30s 仍在输出）绝不能被误伤 —— 旧版 30s 无条件清 autoRetry，导致作答途中
  //     横幅退回「常驻错误 + 重试按钮」
  const resendRunRef = useRef(resendRun);
  resendRunRef.current = resendRun;
  /** 状态机视图：纯决策函数（./retry.ts）的入参，ref 的当前值在这里统一读 */
  const retryState = () => ({
    autoRetry,
    started: retryStartedRef.current,
    budget: retryBudgetRef.current,
    hasLastRun: lastRunRef.current !== null,
    runError,
    runRetryable,
    running,
    settling,
  });
  // 起跑标记：调度后看到 running/settling 翻转，才算这次尝试真的跑起来了
  useEffect(() => {
    if (autoRetry !== null && (running || settling)) retryStartedRef.current = true;
  }, [autoRetry, running, settling]);
  // 判定：空闲 + 有失败 + 配额未用尽 → 进入（或续）自动重试
  useEffect(() => {
    const attempt = nextAutoAttempt(retryState());
    if (attempt === null) return;
    retryBudgetRef.current = attempt;
    rememberRetryError(runError);
    setAutoRetry(attempt);
  }, [runError, running, settling, autoRetry, runRetryable, rememberRetryError]);
  // 发送：autoRetry 每变化一次（1→2→3）调度一次隐形重发（不进对话流）；
  // RETRY_DELAY_MS（5s，对齐 Zed 的瞬时网络错误固定退避）在退避窗口内显示进度徽标，
  // attempt 真正开跑后徽标由 runStreaming 隐藏
  useEffect(() => {
    if (autoRetry === null) return;
    const last = lastRunRef.current;
    if (!last) return;
    retryStartedRef.current = false;
    const timer = setTimeout(() => {
      autoRetryTimerRef.current = null;
      // 重试真正发出前清掉上次的失败横幅（文案已在 retryError 里）
      setRunError(null);
      void resendRunRef.current(last.text, last.skill).then(
        (ok) => {
          // 守卫拦截未发出（会话被切换等）：结束序列并把错误横幅还原，
          // 否则「重试没发出去 + 横幅也没了」会让用户完全失去失败信息
          if (ok) return;
          retryStartedRef.current = false;
          setAutoRetry(null);
          setRunError(retryErrorRef.current);
        },
        () => {
          retryStartedRef.current = false;
          setAutoRetry(null);
          setRunError(retryErrorRef.current);
        },
      );
    }, RETRY_DELAY_MS);
    autoRetryTimerRef.current = timer;
    return () => {
      if (autoRetryTimerRef.current === timer) autoRetryTimerRef.current = null;
      clearTimeout(timer);
    };
  }, [autoRetry]);
  // 收尾：尝试真正起跑、Run 结算后 → 失败则续下一次 / 成功或配额用尽则结束
  useEffect(() => {
    const action = finishAction(retryState());
    if (action === null) return;
    retryStartedRef.current = false;
    if (action === 'success') {
      // 成功：重置配额，横幅随 runError / autoRetry 一起消失
      retryBudgetRef.current = 0;
      rememberRetryError(null);
      setAutoRetry(null);
      return;
    }
    if (action === 'exhausted') {
      setAutoRetry(null); // 配额用尽：横幅回到常驻错误 + 继续/重试
      return;
    }
    const next = retryBudgetRef.current + 1;
    retryBudgetRef.current = next;
    rememberRetryError(runError);
    setAutoRetry(next); // 直接续下一次，横幅不闪断
  }, [autoRetry, running, settling, runError, rememberRetryError]);
  // 死 Run 看门狗：重试已起跑、30s 内一个事件都没到（lastSequence === 0）→ 后端没接上。
  // 只在「零事件」时触发，正常长任务（>30s 仍在流式输出）不会误伤
  useEffect(() => {
    if (!isDeadRun(retryState(), useAgentStore.getState().lastSequence)) return;
    const timer = setTimeout(() => {
      if (useAgentStore.getState().lastSequence > 0) return; // 已起跑，交回收尾逻辑
      retryStartedRef.current = false;
      setAutoRetry(null);
      setRunState(false, null);
      // 死 Run = 后端根本没接上，继续自动重试只会每次再挂 30s；
      // 直接打满配额，把控制权交回用户（横幅常驻 + 手动重试）
      retryBudgetRef.current = MAX_AUTO_RETRIES;
      setRunError(t('agent.page.run-did-not-start-no-events-within-30s'));
    }, 30_000);
    return () => clearTimeout(timer);
  }, [autoRetry, running, settling, runError, setRunState, setRunError]);

  /** 历史用户消息「编辑重发」：只记回退意图并回填输入框（真正回退发生在发送时，
   *  取消零损失）。其后有值得保留的内容（成功回复 / 完成终态）时弹确认 */
  const handleEditUserMessage = useCallback(
    (idx: number) => {
      if (running || settling) return;
      const pos = userMsgIdx.indexOf(idx);
      const entry = entries[idx];
      if (pos < 0 || entry.kind !== 'user') return;
      const turnsBack = userMsgIdx.length - pos;
      const dropsContent = entries
        .slice(idx + 1)
        .some(
          (e) =>
            (e.kind === 'assistant' && e.text.trim()) ||
            e.kind === 'terminal',
        );
      if (dropsContent) {
        const turns = turnsBack - 1;
        const ok = window.confirm(
          turns > 0
            ? t('agent.page.editing-this-message-drops-the-turns-tur', { turns })
            : t('agent.page.this-will-roll-back-the-current-turn-and'),
        );
        if (!ok) return;
      }
      setEditing({ turnsBack, original: entry.text, images: entry.images });
      setInput(entry.text);
      requestAnimationFrame(() => composerRef.current?.focusEnd());
    },
    [running, settling, sessionId, userMsgIdx, entries, setInput],
  );

  /** 取消编辑：只清意图与输入框，对话不做任何回退 */
  const cancelEditing = useCallback(() => {
    setEditing(null);
    setInput('');
  }, [setInput]);

  /** Run 进行中把输入排队（回答结束后由队列续发 effect 自动发出） */
  const handleQueueSend = useCallback(() => {
    const raw = input.trim();
    if (!raw) return;
    const parsed = parseSendInput(raw);
    if (!parsed) return;
    setEditing(null); // 排队新消息 = 放弃挂起的编辑意图（不回退）
    const spilled = takeSpill(parsed.text);
    const withFiles = takePastedFiles(spilled.text);
    enqueueMessage(raw + spilled.displaySuffix + withFiles.displaySuffix, withFiles.text, parsed.skill);
    setInput('');
  }, [input, parseSendInput, enqueueMessage, setInput, takeSpill, takePastedFiles]);

  /** 打断并优先发送：当前 Run 取消 + 本条插到会话队首，settle 后立即续发。
   *  别的会话占用后端时不能打断（cancel 是全局单活动 Run），退化为普通排队 */
  const handleInterruptSend = useCallback(async () => {
    const raw = input.trim();
    if (!raw) return;
    const parsed = parseSendInput(raw);
    if (!parsed) return;
    setEditing(null); // 插队新消息 = 放弃挂起的编辑意图（不回退）
    const st = useAgentStore.getState();
    const interruptible = st.running && !st.settling;
    const spilled = takeSpill(parsed.text);
    const withFiles = takePastedFiles(spilled.text);
    enqueueMessage(raw + spilled.displaySuffix + withFiles.displaySuffix, withFiles.text, parsed.skill, { front: interruptible });
    setInput('');
    if (interruptible) {
      try {
        await invoke('agent_cancel', { sessionId });
      } catch (error) {
        setError(t('agent.page.failed-to-stop-error', { error: String(error) }));
      }
    }
  }, [input, parseSendInput, enqueueMessage, setInput, setError, sessionId, takeSpill, takePastedFiles]);

  /** 编辑排队消息（Zed move_queued_message_to_main_editor 语义）：
   *  从队列移除，原文回填主输入框并聚焦到末尾，改完再自行发送 */
  const editQueued = useCallback((q: QueuedMessage) => {
    removeQueued(q.id);
    setInput(q.raw);
    requestAnimationFrame(() => {
      composerRef.current?.focusEnd();
    });
  }, [removeQueued, setInput]);

  // ===== 队列拖拽排序 =====
  //  拖拽把手在条目最左侧，整行可拖；落点以条目垂直中线为界（上半插入前、下半插入后）
  const queueDragStart = useCallback((e: DragEvent<HTMLDivElement>, id: string) => {
    setDraggingQueuedId(id);
    setQueueDropTarget(null);
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('application/x-astra-queue', id); // Firefox 不 setData 不会真正起拖；不用 text/plain 以免拖到输入框时粘出 id
  }, []);

  const queueDragOver = useCallback((e: DragEvent<HTMLDivElement>, id: string) => {
    if (!draggingQueuedId || draggingQueuedId === id) return;
    e.preventDefault(); // 不 preventDefault 则不允许放置
    e.dataTransfer.dropEffect = 'move';
    const rect = e.currentTarget.getBoundingClientRect();
    const after = e.clientY > rect.top + rect.height / 2;
    setQueueDropTarget((cur) => (cur && cur.id === id && cur.after === after ? cur : { id, after }));
  }, [draggingQueuedId]);

  const queueDropOn = useCallback((e: DragEvent<HTMLDivElement>, id: string) => {
    e.preventDefault();
    if (draggingQueuedId && draggingQueuedId !== id) {
      const after = queueDropTarget?.id === id ? queueDropTarget.after : false;
      reorderQueued(draggingQueuedId, id, after);
    }
    setDraggingQueuedId(null);
    setQueueDropTarget(null);
  }, [draggingQueuedId, queueDropTarget, reorderQueued]);

  const queueDragEnd = useCallback(() => {
    setDraggingQueuedId(null);
    setQueueDropTarget(null);
  }, []);

  /** 立即发送指定排队消息（Zed send_queued_message_now 语义）：
   *  本会话空闲时直接发；本会话运行中则取消当前 Run 后立即发（消息插队首，
   *  settled 后由续发 effect 发出）。其他会话的运行与本会话无关（P3 并发） */
  const sendQueuedNow = useCallback(async (q: QueuedMessage) => {
    const st = useAgentStore.getState();
    const interruptible = st.running && !st.settling;
    setEditing(null); // 手动发队首 = 放弃挂起的编辑意图（不回退）
    removeQueued(q.id);
    if (interruptible) {
      enqueueMessage(q.raw, q.text, q.skill, { front: true });
      try {
        await invoke('agent_cancel', { sessionId: q.sessionId });
      } catch (error) {
        setError(t('agent.page.failed-to-stop-error', { error: String(error) }));
      }
    } else if (!st.running && !st.settling && !st.sessionBusy) {
      // 立即发送的是一条排队消息，输入框里可能是用户正在打的新草稿 → 不清空
      void doSend(q.raw, q.skill, q.text, undefined, { keepInput: true });
    } else {
      enqueueMessage(q.raw, q.text, q.skill, { front: true });
    }
  }, [removeQueued, enqueueMessage, doSend, setError]);

  // ===== 队列续发：Run 结束后自动发出当前会话的队首消息。
  //  失败横幅（runError）挂着时暂停自动续发（防模型配置错误时连环烧完队列），
  //  用户手动发送 / 隐形继续 成功后恢复。其他会话的运行与本会话无关（P3 并发），
  //  不再阻塞续发。
  const doSendRef = useRef(doSend);
  doSendRef.current = doSend;
  useEffect(() => {
    if (running || settling || runError || editing) return;
    const head = nextQueuedFor(useAgentStore.getState().queue, sessionId);
    if (!head) return;
    const timer = setTimeout(() => {
      const st = useAgentStore.getState();
      if (st.running || st.settling || st.sessionBusy) return;
      if (st.queue.find((q) => q.id === head.id) == null) return; // 排队期间被删除
      st.removeQueued(head.id);
      // keepInput：续发的是队列里的旧消息，不能清掉用户此刻正在打字的草稿；
      // sender：手机入队的消息续发时也带发送者（与直接发送路径一致）
      void doSendRef.current(head.raw, head.skill, head.text, undefined, { keepInput: true, sender: head.sender, originMsgId: head.originMsgId, images: head.images });
    }, 120);
    return () => clearTimeout(timer);
  }, [running, settling, queue, sessionId, runError, editing]);

  const handleStop = useCallback(async () => {
    if (useAgentStore.getState().settling || useAgentStore.getState().sessionBusy) return;
    try {
      // 只取消本会话的 Run（P3 并发：其他 tab 的运行不受影响）。
      // 启动准备阶段（checkpoint / 存储写入）尚未登记 active 时取消是空操作：
      // 明确告知而不是静默失败，让用户知道为什么没有反应。
      const cancelled = await invoke<boolean>('agent_cancel', { sessionId });
      if (!cancelled) setError(t('agent.page.nothing-running-to-stop-if-you-just-sent'));
    } catch (error) {
      setError(t('agent.page.failed-to-stop-error', { error: String(error) }));
    }
    // Keep admission occupied until agent-run-settled, including cancellation drain.
  }, [setError, sessionId]);

  const handleDecide = useCallback(
    async (callId: string, allow: boolean, scope: PermissionScope = 'once') => {
      try {
        await invoke('agent_permission_decide', {
          toolCallId: callId,
          decision: allow ? 'allow' : 'deny',
          scope,
        });
      } catch (e) {
        setError(String(e));
      }
    },
    [setError],
  );

  const handleAnswer = useCallback(
    (questionId: string, answer: string | null) => {
      void useAgentStore.getState().answerQuestion(questionId, answer);
    },
    [],
  );

  /** Phase 5：Task Group 视图点击「继续分析」，回填上下文提示并聚焦输入框 */
  const handleContinueAnalysis = useCallback(
    (prompt: string) => {
      setInput(prompt);
      requestAnimationFrame(() => composerRef.current?.focusEnd());
    },
    [setInput],
  );

  // ===== 项目目录操作 =====
  const openProjectInFolder = useCallback(async () => {
    if (!projectPath) return;
    try {
      await openWithDefaultApp(projectPath);
    } catch (e) {
      setError(t('agent.page.failed-to-open-folder-error', { error: String(e) }));
    }
  }, [projectPath]);

  const openProjectInEditor = useCallback(() => {
    if (!projectPath) return;
    if (!editor.command) {
      setError(t('agent.page.configure-a-default-editor-in-settings-f'));
      return;
    }
    openWithEditor(projectPath, editor.command).catch((e) => {
      setError(t('agent.page.failed-to-open-editor-error', { error: e }));
    });
  }, [projectPath, editor]);

  // 最近使用文件夹（localStorage）；去重置顶，上限 8 条
  const recordRecentProject = useCallback((path: string) => {
    try {
      const recents: string[] = JSON.parse(localStorage.getItem('astra.recentProjects') ?? '[]');
      const next = [path, ...recents.filter((p) => p !== path)].slice(0, 8);
      localStorage.setItem('astra.recentProjects', JSON.stringify(next));
    } catch {
      localStorage.setItem('astra.recentProjects', JSON.stringify([path]));
    }
  }, []);

  // 一键选择文件夹：系统目录选择器，选中即绑定（记录到最近使用）
  const pickProjectFolder = useCallback(async () => {
    try {
      const picked = await openDialog({
        directory: true,
        multiple: false,
        title: t('agent.page.choose-project-folder'),
      });
      if (picked) {
        recordRecentProject(picked);
        openDraftForProject(picked);
        setError('');
      }
    } catch (e) {
      setError(t('agent.page.failed-to-choose-folder-error', { error: String(e) }));
    }
  }, [openDraftForProject, recordRecentProject, setError]);

  // ===== 项目目录可访问性校验（复用现有 file_meta，区分已绑定 / 未绑定 / 不可访问三态） =====
  const [projectAccessible, setProjectAccessible] = useState<boolean | null>(null);
  const checkProjectAccess = useCallback(async (path: string) => {
    if (!path) {
      setProjectAccessible(null);
      return;
    }
    try {
      const meta = await invoke<{ is_dir: boolean }>('file_meta', { path });
      setProjectAccessible(Boolean(meta?.is_dir));
    } catch {
      setProjectAccessible(false);
    }
  }, []);
  useEffect(() => {
    let cancelled = false;
    if (!projectPath) {
      setProjectAccessible(null);
      return;
    }
    invoke<{ is_dir: boolean }>('file_meta', { path: projectPath })
      .then((meta) => {
        if (!cancelled) setProjectAccessible(Boolean(meta?.is_dir));
      })
      .catch(() => {
        if (!cancelled) setProjectAccessible(false);
      });
    return () => {
      cancelled = true;
    };
  }, [projectPath]);

  // ===== MCP 真实启用数量（来自 extensions_list 的 enabled 字段，仅用于状态导航展示） =====
  const [enabledMcpCount, setEnabledMcpCount] = useState<number | null>(null);
  const refreshMcpCount = useCallback(async () => {
    try {
      const res = await invoke<{ mcp?: Array<{ enabled?: boolean }> }>('extensions_list');
      const count = (res?.mcp ?? []).filter((m) => m.enabled === true).length;
      setEnabledMcpCount(count);
    } catch {
      setEnabledMcpCount(0);
    }
  }, []);
  useEffect(() => {
    void refreshMcpCount();
  }, [refreshMcpCount]);

  // ===== + 消息增强菜单（仅影响当前输入：本地文件 / @ 引用 / / Skill / MCP 导航） =====
  const [addMenuOpen, setAddMenuOpen] = useState(false);
  const addRootRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (!addMenuOpen) return;
    function onDown(e: MouseEvent) {
      if (!addRootRef.current?.contains(e.target as Node)) setAddMenuOpen(false);
    }
    function onKey(e: KeyboardEvent) {
      if (e.key === 'Escape') setAddMenuOpen(false);
    }
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [addMenuOpen]);

  /** 本地文件选择器：直接复用 handleDroppedPaths → pastedFiles 附件链路 */
  const pickLocalFiles = useCallback(async () => {
    try {
      const picked = await openDialog({
        directory: false,
        multiple: true,
        title: t('agent.page.add-menu.choose-files'),
      });
      if (!picked) return;
      const paths = Array.isArray(picked) ? picked : [picked];
      await handleDroppedPaths(paths);
      setError('');
    } catch (e) {
      setError(t('agent.page.add-menu.failed-to-choose-files-error', { error: String(e) }));
    }
  }, [handleDroppedPaths, setError, t]);

  const toggleAddMenu = useCallback(() => {
    setFolderMenuOpen(false);
    setAddMenuOpen((prev) => {
      const next = !prev;
      if (next) void refreshMcpCount();
      return next;
    });
  }, [refreshMcpCount]);

  // ===== 文件夹选择（会话项目上下文）：区分 已绑定 / 未选择 / 目录不可访问 三态 =====
  const [folderMenuOpen, setFolderMenuOpen] = useState(false);
  const folderRootRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (!folderMenuOpen) return;
    function onDown(e: MouseEvent) {
      if (!folderRootRef.current?.contains(e.target as Node)) setFolderMenuOpen(false);
    }
    function onKey(e: KeyboardEvent) {
      if (e.key === 'Escape') setFolderMenuOpen(false);
    }
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [folderMenuOpen]);

  /** 打开菜单：合并工作空间已知项目 + 最近使用记录（点击项直接绑定，不再确认） */
  const openFolderMenu = useCallback(() => {
    setAddMenuOpen(false);
    if (folderMenuOpen) {
      setFolderMenuOpen(false);
      return;
    }
    const known = projects.map((p) => ({ name: p.name, path: p.path }));
    let recents: string[] = [];
    try {
      recents = JSON.parse(localStorage.getItem('astra.recentProjects') ?? '[]');
    } catch {
      recents = [];
    }
    const seen = new Set(known.map((p) => p.path));
    const extras = (Array.isArray(recents) ? recents : [])
      .filter((p) => typeof p === 'string' && p && !seen.has(p))
      .map((p) => ({ name: p.split('/').pop() || p, path: p }));
    setRecentPicks([...known, ...extras]);
    if (projectPath) void checkProjectAccess(projectPath);
    setFolderMenuOpen(true);
  }, [projects, folderMenuOpen, projectPath, checkProjectAccess]);
  const [recentPicks, setRecentPicks] = useState<{ name: string; path: string }[]>([]);

  /** Virtuoso 条目渲染（useCallback：引用必须稳定，原因见 VIRTUOSO_INCREASE_VIEWPORT 注释） */
  const renderVirtuosoItem = useCallback(
    (i: number, item: DisplayItem) => {
      const body =
        item.kind === 'status' ? (
          <EntriesFooter />
        ) : item.kind === 'tool_group' ? (
          <ToolGroupView
            items={item.items}
            hasProject={!!projectPath}
            projectGrantBlockedTools={projectGrantBlockedTools}
            onDecide={handleDecide}
          />
        ) : (
          <EntryView
            entry={item.entry}
            index={item.entryIndex}
            fullText={fullRunTexts.get(item.entryIndex)}
            isRunFinalAssistant={lastAssistantOfRun.has(item.entryIndex)}
            hasProject={!!projectPath}
            projectGrantBlockedTools={projectGrantBlockedTools}
            onDecide={handleDecide}
            onAnswer={handleAnswer}
            onEdit={handleEditUserMessage}
            onContinueAnalysis={handleContinueAnalysis}
            skills={skills}
            fileSet={fileSet}
            linkPreview
          />
        );
      // 末尾留白挂在最后一条上：随内容一起被 Virtuoso 测量，
      // 滚动到底 / 跟随输出时都保留这段呼吸距离
      return i === displayItems.length - 1 ? (
        <div className="agent-entries__tail">{body}</div>
      ) : (
        body
      );
    },
    [
      displayItems.length,
      projectPath,
      projectGrantBlockedTools,
      handleDecide,
      handleAnswer,
      handleEditUserMessage,
      handleContinueAnalysis,
      skills,
      fileSet,
      fullRunTexts,
      lastAssistantOfRun,
    ],
  );

  // ===== 渲染 =====
  return (
    <div className="agent-root" data-agent-theme={agentTheme}>
      {/* 右列：对话流 */}
      <div className="agent-col">
        <div
          className="agent-main"
          style={{ '--agent-overscroll': `${overscroll}px` } as CSSProperties}
        >
          {entries.length === 0 ? (
            // 空会话不需要虚拟化：保留原布局（flex 撑满 + 内容居中）
            <div className="agent-entries" tabIndex={0}>
              <div className="agent-entries__content">
                <div className="agent-empty">
                  <div className="agent-empty__art">
                    <OrbArt size={128} />
                  </div>
                  <h2>{t('agent.page.agent-mode')}</h2>
                  <p>
                    {t('agent.page.pick-a-project-folder-then-use-to-refere')}
                    <br />
                    {t('agent.page.file-writes-ask-for-confirmation-first-w')}
                  </p>
                </div>
              </div>
            </div>
          ) : (
            <>
              {/* 统一待处理吸顶提醒：权限授权 / 用户提问滚出视口时浮现，点击精准跳转 */}
              {offscreenPending && (
                <button
                  type="button"
                  className={`agent-pending-bar is-${offscreenPending.kind}`}
                  onClick={() => jumpToEntry(offscreenPending.entryIndex, 'center')}
                >
                  {offscreenPending.kind === 'permission' ? (
                    <ShieldAlert size={14} strokeWidth={2} />
                  ) : (
                    <HelpCircle size={14} strokeWidth={2} />
                  )}
                  <span className="agent-pending-bar__kind">
                    {offscreenPending.kind === 'permission'
                      ? t('agent.pending.permission')
                      : t('agent.pending.question')}
                  </span>
                  <span className="agent-pending-bar__text">
                    {offscreenPending.toolName ? `${offscreenPending.toolName} · ` : ''}
                    {offscreenPending.summary}
                  </span>
                  {pendingAttention.length > 1 && (
                    <span className="agent-pending-bar__count">
                      {t('agent.pending.count', { count: pendingAttention.length })}
                    </span>
                  )}
                  <span className="agent-pending-bar__cta">{t('agent.pending.jump')}</span>
                </button>
              )}
              <Virtuoso
                key={sessionId}
                ref={virtuosoRef}
                className="agent-entries"
                tabIndex={0}
                data={displayItems}
                initialTopMostItemIndex={displayItems.length - 1}
                scrollerRef={handleScrollerRef}
                rangeChanged={handleRangeChanged}
                followOutput={follow ? 'auto' : false}
                increaseViewportBy={VIRTUOSO_INCREASE_VIEWPORT}
                components={VIRTUOSO_COMPONENTS}
                itemContent={renderVirtuosoItem}
              />
            </>
          )}

          {/* 右侧圆点导轨：每个用户消息一颗，点击快速定位（悬停预览原文） */}
          {userMsgIdx.length > 0 && (
            <div className="agent-rail" role="navigation" aria-label={t('agent.page.user-message-navigation')}>
              {userMsgIdx.map((idx, n) => (
                <div key={idx} className="agent-rail__slot">
                  <span className="agent-rail__tip">{userMsgPreview(entries[idx]?.kind === 'user' ? entries[idx].text : undefined)}</span>
                  <button
                    type="button"
                    className={`agent-rail__dot${activeDot === n ? ' is-active' : ''}`}
                    title={t('agent.page.question-n', { n: n + 1 })}
                    aria-label={t('agent.page.jump-to-question-n', { n: n + 1 })}
                    onClick={() => jumpToEntry(idx)}
                  />
                </div>
              ))}
            </div>
          )}

          {/* 参数设置面板（悬浮在输入区上方）；图片识别开关在全局设置页 */}
          {showSettings && (
            <SettingsSheet
              systemPrompt={systemPrompt}
              disabled={running}
              onSystemPromptChange={setSystemPrompt}
            />
          )}

          {/* 输入区（@ 提及 / / 技能弹层内聚在 MentionInput 内，浮层绝对定位于输入框上方） */}
          <SessionTaskGroups
            sessionId={sessionId}
            agentRunning={running}
            onContinueAnalysis={handleContinueAnalysis}
          />
          <RunningSubtasks />
          <div className="agent-dock-wrap">
            <div className="agent-dock">
              {/* 错误提示：与编辑/排队/粘贴 chip 同层，展示在对话框最上方 */}
              {error && (
                <div className="agent-warn">
                  <CircleAlert size={14} strokeWidth={1.8} />
                  {error}
                  <button type="button" onClick={() => setError('')}>
                    <X size={12} strokeWidth={2} />
                  </button>
                </div>
              )}
              {/* Run 失败横幅（Zed 式）：不进对话流，挂在输入框上方；
                  自动重试中显示进度徽标（runError 被短暂清掉时也保持显示），
                  重试耗尽后常驻，右侧 继续/重试/× */}
              {(runBanner.kind !== 'hidden') && (
                <div className={`agent-run-error${runBanner.kind === 'retrying' ? ' is-retrying' : ''}`} role="alert">
                  {runBanner.kind === 'retrying' ? (
                    <Loader2 size={14} strokeWidth={1.8} className="is-spinning" />
                  ) : (
                    <CircleAlert size={14} strokeWidth={1.8} />
                  )}
                  <span className="agent-run-error__msg">
                    {runBanner.kind === 'retrying'
                      ? t('agent.page.auto-retrying-attempt-max-message', {
                          attempt: runBanner.attempt,
                          max: MAX_AUTO_RETRIES,
                          message: runBanner.message,
                        })
                      : runBanner.message}
                  </span>
                  {runBanner.kind === 'failed' && (
                    <div className="agent-run-error__actions">
                      <button
                        type="button"
                        onClick={() => startManualRetry(t('agent.page.continue'), null)}
                        title={t('agent.page.continue-keeps-the-conversation-not-show')}
                      >
                        <Play size={12} strokeWidth={2} /> {t('agent.page.continue')}
                      </button>
                      <button
                        type="button"
                        onClick={handleRetryBanner}
                        title={t('agent.page.run-the-failed-task-again')}
                      >
                        <RotateCcw size={12} strokeWidth={2} /> {t('agent.page.retry')}
                      </button>
                      <button
                        type="button"
                        className="is-close"
                        onClick={() => {
                          // 关掉横幅 = 放弃本失败事件的自动重试（配额打满），
                          // 避免“关掉了又自己弹回来”
                          retryStartedRef.current = false;
                          retryBudgetRef.current = MAX_AUTO_RETRIES;
                          setRunError(null);
                          setAutoRetry(null);
                          rememberRetryError(null);
                        }}
                        aria-label={t('agent.page.close')}
                        title={t('agent.page.close')}
                      >
                        <X size={12} strokeWidth={2} />
                      </button>
                    </div>
                  )}
                </div>
              )}
              {editing && (
                <div className="agent-dock__editing" role="status">
                  <Pencil size={12} strokeWidth={1.8} />
                  <span>
                    {editing.turnsBack > 1
                      ? t('agent.page.editing-an-earlier-message-sending-will', {
                          turns: editing.turnsBack - 1,
                        })
                      : t('agent.page.editing-the-last-message-sending-will-re')}
                  </span>
                  <button
                    type="button"
                    onClick={cancelEditing}
                    aria-label={t('agent.page.cancel-editing')}
                    title={t('agent.page.cancel-editing-no-rollback')}
                  >
                    <X size={12} strokeWidth={2} />
                  </button>
                </div>
              )}
              {queuedHere.length > 0 && (
                <div className="agent-dock__queue" role="list" aria-label={t('agent.page.queued-messages')}>
                  {queuedHere.map((q, i) => (
                    <div
                      key={q.id}
                      className={`agent-dock__queue-item${draggingQueuedId === q.id ? ' is-dragging' : ''}${queueDropTarget?.id === q.id ? (queueDropTarget.after ? ' is-drop-after' : ' is-drop-before') : ''}`}
                      role="listitem"
                      draggable
                      onDragStart={(e) => queueDragStart(e, q.id)}
                      onDragEnd={queueDragEnd}
                      onDragOver={(e) => queueDragOver(e, q.id)}
                      onDrop={(e) => queueDropOn(e, q.id)}
                    >
                      <span className="agent-dock__queue-handle" title={t('agent.page.drag-to-reorder')}>
                        <GripVertical size={14} strokeWidth={1.8} />
                      </span>
                      <span className="agent-dock__queue-badge">{i === 0 ? t('agent.page.next') : `#${i + 1}`}</span>
                      <span className="agent-dock__queue-text" title={q.raw}>{q.text || q.raw}</span>
                      <div className="agent-dock__queue-actions">
                        <button
                          type="button"
                          className="agent-dock__queue-btn"
                          onClick={() => editQueued(q)}
                          aria-label={t('agent.page.edit-queued-message')}
                          title={t('agent.page.edit-back-to-the-input')}
                        >
                          <Pencil size={14} strokeWidth={1.8} />
                        </button>
                        <button
                          type="button"
                          className="agent-dock__queue-btn is-danger"
                          onClick={() => removeQueued(q.id)}
                          aria-label={t('agent.page.remove-queued-message')}
                          title={t('agent.page.remove')}
                        >
                          <Trash size={14} strokeWidth={1.8} />
                        </button>
                        <button
                          type="button"
                          className={`agent-dock__queue-send${i === 0 ? ' is-next' : ''}`}
                          disabled={settling}
                          onClick={() => void sendQueuedNow(q)}
                          aria-label={t('agent.page.send-now')}
                          title={
                            running
                              ? t('agent.page.interrupt-the-current-answer-and-send-no')
                              : t('agent.page.send-now')
                          }
                        >
                          {t('agent.page.send-now')}
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
              )}
              {/* 附件文件 chips（粘贴 / 拖入 / 超长落盘共用）：外观与输入框内 @ 文件 chip 一致 */}
              {(spill || pastedFiles.length > 0) && (
                <div className="agent-dock__files">
                  {spill && (
                    <div className="agent-dock__spill" role="status">
                      <FileText size={11} strokeWidth={2} />
                      <span
                        title={t('agent.page.pasted-content-saved-as-name-kb-kb-the-a', {
                          name: spill.path.split(/[\\/]/).pop() ?? spill.path,
                          kb: Math.max(1, Math.round(spill.size / 1024)),
                        })}
                        className="agent-dock__spill-path"
                        onClick={() => openFilePath(spill.path)}
                      >
                        {spill.path.split(/[\\/]/).pop() ?? spill.path}
                      </span>
                      <button
                        type="button"
                        onClick={() => setSpill(null)}
                        aria-label={t('agent.page.remove-pasted-file')}
                        title={t('agent.page.remove-the-file-stays-in-astra-pastes-an')}
                      >
                        <X size={10} strokeWidth={2.5} />
                      </button>
                    </div>
                  )}
                  {pastedFiles.map((f) => (
                    <div key={f.path} className="agent-dock__spill" role="status">
                      <FileText size={11} strokeWidth={2} />
                      <span
                        title={t('agent.page.pasted-file-name-kb-kb-the-agent-reads-i', {
                          name: f.name,
                          kb: Math.max(1, Math.round(f.size / 1024)),
                        })}
                        className="agent-dock__spill-path"
                        onClick={() => openFilePath(f.path)}
                      >
                        {f.name}
                      </span>
                      <button
                        type="button"
                        onClick={() => setPastedFiles((prev) => prev.filter((p) => p.path !== f.path))}
                        aria-label={t('agent.page.remove-pasted-file')}
                        title={t('agent.page.remove-the-file-stays-in-astra-pastes-an')}
                      >
                        <X size={10} strokeWidth={2.5} />
                      </button>
                    </div>
                  ))}
                </div>
              )}
              <MentionInput
                ref={composerRef}
                value={input}
                onChange={setInput}
                files={orderedFiles}
                skills={skills}
                onPasteFiles={handlePasteFiles}
                onSpillPaste={handleSpillPaste}
                resolveCopiedRef={resolveCopiedRef}
                resolvePastedTextRef={resolvePastedTextRef}
                placeholder={
                  running
                    ? t('agent.page.agent-is-replying-enter-to-queue-ctrl-en')
                    : projectPath
                      ? t('agent.page.describe-the-task-e-g-read-spec-md-and-s')
                      : t('agent.page.plain-chat-mode-pick-a-folder-below-to-u')
                }
                onKeyDown={(e) => {
                  // Zed 式：输入框为空时按 ↑ 把队尾消息拉回编辑器（等价 move_to_main_editor）
                  if (e.key === 'ArrowUp' && input.length === 0 && queuedHere.length > 0) {
                    e.preventDefault();
                    editQueued(queuedHere[queuedHere.length - 1]);
                    return;
                  }
                  if (isSendEnter(e)) {
                    e.preventDefault();
                    if (e.metaKey || e.ctrlKey) {
                      void handleInterruptSend();
                    } else if (running) {
                      handleQueueSend();
                    } else {
                      void handleSend();
                    }
                  }
                }}
              />
              {/* 底栏（Zed thread_view 式 justify-between 两组）：左 = + 消息增强 / 📁 项目上下文 / 🛡️ 权限模式，右 = 用量 + 模型 + 发送 */}
              <div className="agent-dock__bar">
                <div className="agent-dock__bar-left">
                  {/* 1. + 消息增强入口（仅影响当前输入：本地文件 / @ 引用 / / Skill / MCP 导航） */}
                  <div className="agent-dock__addwrap" ref={addRootRef}>
                    <button
                      type="button"
                      className={`agent-dock__iconbtn agent-dock__add-btn${addMenuOpen ? ' is-active' : ''}`}
                      onClick={toggleAddMenu}
                      title={t('agent.page.add-menu.trigger')}
                      aria-label={t('agent.page.add-menu.trigger')}
                      aria-haspopup="menu"
                      aria-expanded={addMenuOpen}
                    >
                      <Plus size={15} strokeWidth={2} />
                    </button>
                    {addMenuOpen && (
                      <div className="agent-dock__add-menu" role="menu">
                        <button
                          type="button"
                          role="menuitem"
                          className="agent-dock__add-item"
                          title={t('agent.page.add-menu.attach-files-hint')}
                          onClick={() => {
                            setAddMenuOpen(false);
                            void pickLocalFiles();
                          }}
                        >
                          <Paperclip size={13} strokeWidth={1.9} />
                          <span className="agent-dock__add-label">{t('agent.page.add-menu.attach-files')}</span>
                        </button>
                        <button
                          type="button"
                          role="menuitem"
                          className="agent-dock__add-item"
                          disabled={!projectPath || projectAccessible === false || files.length === 0}
                          title={
                            !projectPath || projectAccessible === false
                              ? t('agent.page.add-menu.reference-file-need-project')
                              : t('agent.page.add-menu.reference-file')
                          }
                          onClick={() => {
                            setAddMenuOpen(false);
                            composerRef.current?.openMention();
                          }}
                        >
                          <AtSign size={13} strokeWidth={1.9} />
                          <span className="agent-dock__add-label">{t('agent.page.add-menu.reference-file')}</span>
                          <span className="agent-dock__add-shortcut">@</span>
                        </button>
                        <button
                          type="button"
                          role="menuitem"
                          className="agent-dock__add-item"
                          disabled={skills.length === 0}
                          title={
                            skills.length === 0
                              ? t('agent.page.add-menu.invoke-skill-empty')
                              : t('agent.page.add-menu.invoke-skill')
                          }
                          onClick={() => {
                            setAddMenuOpen(false);
                            composerRef.current?.openSlash();
                          }}
                        >
                          <Sparkles size={13} strokeWidth={1.9} />
                          <span className="agent-dock__add-label">{t('agent.page.add-menu.invoke-skill')}</span>
                          <span className="agent-dock__add-shortcut">/</span>
                        </button>
                        <div className="agent-dock__folder-sep" />
                        <button
                          type="button"
                          role="menuitem"
                          className="agent-dock__add-item agent-dock__add-mcp"
                          title={t('agent.page.add-menu.mcp-manage-hint')}
                          onClick={() => {
                            setAddMenuOpen(false);
                            navigate('/settings/extensions');
                          }}
                        >
                          <Plug size={13} strokeWidth={1.9} />
                          <span className="agent-dock__add-label">{t('agent.page.add-menu.mcp-extensions')}</span>
                          <span className="agent-dock__add-badge">
                            {t('agent.page.add-menu.mcp-enabled-count', { count: enabledMcpCount ?? 0 })}
                          </span>
                          <ChevronRight size={12} strokeWidth={2} className="agent-dock__add-arrow" />
                        </button>
                      </div>
                    )}
                  </div>

                  {/* 2. 📁 项目上下文选择器（区分：已绑定 / 未选择 / 目录不可访问 三态） */}
                  <div className="agent-dock__folderwrap" ref={folderRootRef}>
                    {(() => {
                      const projectInvalid = Boolean(projectPath) && projectAccessible === false;
                      const projectLabel = projectPath
                        ? projects.find((p) => p.path === projectPath)?.name ?? projectPath.split('/').pop()
                        : t('agent.page.project.select-project');
                      return (
                        <button
                          type="button"
                          className={`agent-dock__folder-btn${projectInvalid ? ' is-invalid' : projectPath ? ' is-bound' : ''}${folderMenuOpen ? ' is-open' : ''}`}
                          onClick={openFolderMenu}
                          title={
                            projectInvalid
                              ? `${projectPath} — ${t('agent.page.project.inaccessible-badge')}`
                              : projectPath || t('agent.page.project.select-project')
                          }
                          aria-haspopup="menu"
                          aria-expanded={folderMenuOpen}
                        >
                          {projectInvalid ? (
                            <AlertTriangle size={14} strokeWidth={2} />
                          ) : (
                            <FolderOpen size={14} strokeWidth={1.9} />
                          )}
                          <span className="agent-dock__folder-name">{projectLabel}</span>
                          {projectInvalid && (
                            <span className="agent-dock__folder-invalid-tag">
                              {t('agent.page.project.inaccessible-badge')}
                            </span>
                          )}
                          <ChevronDown size={11} strokeWidth={2.2} className={`agent-dock__folder-chevron${folderMenuOpen ? ' is-open' : ''}`} />
                        </button>
                      );
                    })()}
                    {folderMenuOpen && (
                      <div className="agent-dock__folder-menu" role="menu">
                        {projectPath && (
                          <div className="agent-dock__folder-current" title={projectPath}>
                            {projects.find((p) => p.path === projectPath)?.name ?? projectPath.split('/').pop()}
                          </div>
                        )}
                        {projectPath && projectAccessible === false && (
                          <div className="agent-dock__folder-warn" role="alert">
                            <AlertTriangle size={13} strokeWidth={2} />
                            <span>{t('agent.page.project.inaccessible-banner')}</span>
                          </div>
                        )}
                        {recentPicks.length > 0 && (
                          <div className="agent-dock__folder-list">
                            {recentPicks
                              .filter((p) => p.path !== projectPath)
                              .map((p) => (
                                <button
                                  key={p.path}
                                  type="button"
                                  role="menuitem"
                                  className="agent-dock__folder-item"
                                  title={p.path}
                                  disabled={running}
                                  onClick={() => {
                                    setFolderMenuOpen(false);
                                    openDraftForProject(p.path);
                                    setError('');
                                  }}
                                >
                                  <FolderOpen size={13} strokeWidth={1.8} />
                                  <span className="agent-dock__folder-item-name">{p.name}</span>
                                  <span className="agent-dock__folder-item-path">{p.path}</span>
                                </button>
                              ))}
                          </div>
                        )}
                        <div className="agent-dock__folder-sep" />
                        <button
                          type="button"
                          role="menuitem"
                          className="agent-dock__folder-item"
                          onClick={() => {
                            setFolderMenuOpen(false);
                            void pickProjectFolder();
                          }}
                        >
                          <FolderOpen size={13} strokeWidth={1.8} />
                          {t('agent.page.choose-another-folder')}
                        </button>
                        {projectPath && (
                          <button
                            type="button"
                            role="menuitem"
                            className="agent-dock__folder-item"
                            disabled={projectAccessible === false}
                            onClick={() => {
                              setFolderMenuOpen(false);
                              useProjectExplorerStore.getState().openFor(projectPath);
                            }}
                          >
                            <FolderTree size={13} strokeWidth={1.8} />
                            {t('agent.page.browse-project-files')}
                          </button>
                        )}
                        {projectPath && (
                          <button
                            type="button"
                            role="menuitem"
                            className="agent-dock__folder-item"
                            disabled={projectAccessible === false}
                            onClick={() => {
                              setFolderMenuOpen(false);
                              void openProjectInFolder();
                            }}
                          >
                            <FolderOpen size={13} strokeWidth={1.8} />
                            {t('agent.page.reveal-in-finder')}
                          </button>
                        )}
                        {projectPath && (
                          <button
                            type="button"
                            role="menuitem"
                            className="agent-dock__folder-item"
                            disabled={projectAccessible === false}
                            onClick={() => {
                              setFolderMenuOpen(false);
                              openProjectInEditor();
                            }}
                          >
                            <FolderOpen size={13} strokeWidth={1.8} />
                            {t('agent.page.open-in-editor')}
                          </button>
                        )}
                        {projectPath && (
                          <button
                            type="button"
                            role="menuitem"
                            className="agent-dock__folder-item is-danger"
                            disabled={running}
                            onClick={() => {
                              setFolderMenuOpen(false);
                              openDraftForProject('');
                            }}
                          >
                            {t('agent.page.remove-current-folder-switch-to-plain-ch')}
                          </button>
                        )}
                        {entries.length > 0 && (
                          <div className="agent-dock__folder-note">
                            {t('agent.page.project.new-tab-note')}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                  {/* 3. 🛡️ 运行时权限模式控制器（常驻底栏，与项目上下文同区） */}
                  <AutonomyPicker snapshot={policySnapshot} />
                </div>
                <div className="agent-dock__bar-right">
                  <ContextUsage usage={usage} />
                  <ModelPicker />
                  {running ? (
                    <>
                      {input.trim() && (
                        <button
                          type="button"
                          className="agent-dock__send"
                          disabled={settling}
                          onClick={handleQueueSend}
                          aria-label={t('agent.page.queue')}
                          title={t('agent.page.queue-sent-automatically-after-the-curre')}
                        >
                          <ArrowRight size={16} strokeWidth={2.5} />
                        </button>
                      )}
                      <button type="button" className="agent-dock__stop" disabled={settling} onClick={() => void handleStop()}>
                        <span className="agent-dock__stop-square" />
                        {t('agent.page.stop')}
                      </button>
                    </>
                  ) : (
                    <button
                      type="button"
                      className="agent-dock__send"
                      disabled={!canSend}
                      onClick={() => void handleSend()}
                      aria-label={t('agent.page.send')}
                      title={t('agent.page.enter-to-send-shift-enter-for-newline-to')}
                    >
                      <ArrowRight size={16} strokeWidth={2.5} />
                    </button>
                  )}
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>

      {/* 项目文件浏览器（停靠在预览左侧） */}
      <ProjectExplorer />

      {/* 文件预览面板：产物条目点击「预览」后在此打开（单窗口，新开替换旧内容） */}
      {filePreviewOpen && <FilePreviewPanel />}
    </div>
  );
}
