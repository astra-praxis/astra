/**
 * Agent 对话右侧的文件预览面板（产物预览，多 tab）。
 *
 * tab 栏在顶部：项目浏览器 / 产物条目 openFile 逐个开 tab，同一文件去重激活。
 * 正文只渲染激活 tab：
 * - 文本 → 行号 + 按行直出；代码 → 行号 + highlight.js 高亮（不换行，横向滚动）
 * - Markdown → MarkdownMessage 渲染；图片 / 视频 → data URL 内嵌；
 *   PDF → blob URL + iframe 内嵌
 * - 不支持内嵌的（docx / xlsx / zip 等）或读取失败 / 超限 →
 *   居中引导卡片，提供「使用默认应用打开」（openService openWithDefaultApp）
 *
 * 复制跟踪：文本/代码视图内选中多行复制时，记录 { 文件, 行范围, 文本 }
 * （fileCopyRef）；粘贴进 Agent 输入框命中即转「@路径:起-止」引用。
 * document capture 监听保证：预览外的任何复制都会清除记录。
 *
 * 结构对齐 LinkPreviewPanel：左缘分隔条拖拽调宽 + 工具条（刷新 /
 * 默认应用 / 关闭）。
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import hljs from 'highlight.js/lib/common';
import { openWithDefaultApp } from '@/lib/openService';
import { setCopiedSelection } from '@/lib/fileCopyRef';
import { useT } from '@/lib/i18n';
import {
  AppWindow,
  ChevronRight,
  FileText,
  Folder,
  RotateCw,
  TriangleAlert,
  X,
} from 'lucide-react';
import MarkdownMessage from '../chat/MarkdownMessage';
import { useFilePreviewStore, FILE_PREVIEW_WIDTH } from '@/stores/filePreview';
import './FilePreviewPanel.scss';

interface PreviewDirEntry {
  name: string;
  path: string;
  is_dir: boolean;
  size: number;
  previewable: boolean;
  thumbable: boolean;
}

export interface PreviewPayload {
  kind: 'text' | 'markdown' | 'code' | 'image' | 'video' | 'pdf' | 'directory' | 'unsupported';
  text: string | null;
  data_url: string | null;
  lang: string | null;
  mime: string;
  size: number;
  entries: PreviewDirEntry[] | null;
}

/** data URL → blob URL（PDF 的 data URL 在 webview iframe 里渲染不稳，blob 化最可靠） */
function dataUrlToBlobUrl(dataUrl: string): string {
  const comma = dataUrl.indexOf(',');
  const meta = dataUrl.slice(0, comma);
  const b64 = dataUrl.slice(comma + 1);
  const mime = /data:([^;]+)/.exec(meta)?.[1] ?? 'application/octet-stream';
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return URL.createObjectURL(new Blob([bytes], { type: mime }));
}

/** kind → 回退卡片图标（保留：fallback 卡片仍在用） */

/**
 * 目录视图：卡片网格展示一级条目。
 * - 目录卡：Folder 图标，点击切 tab 进入该目录
 * - 图片文件卡：惰性加载真实缩略图（preview_file_thumb，≤256px）
 * - 其他可预览文件卡：类型图标，点击打开预览；不可预览的置灰但可切 tab 看回退卡片
 * 加载失败的单卡降级为图标态，不影响整体网格。
 */
function DirectoryView({ entries, onOpen }: { entries: PreviewDirEntry[]; onOpen: (path: string) => void }) {
  const t = useT();
  const [thumbs, setThumbs] = useState<Record<string, string | 'error'>>({});

  useEffect(() => {
    // 惰性串行加载缩略图：避免大目录一次并发几十个 invoke
    let cancelled = false;
    const queue = entries.filter((e) => e.thumbable && !thumbs[e.path]);
    (async () => {
      for (const e of queue) {
        if (cancelled) return;
        try {
          const url = await invoke<string>('preview_file_thumb', { path: e.path });
          if (cancelled) return;
          setThumbs((m) => ({ ...m, [e.path]: url }));
        } catch {
          if (cancelled) return;
          setThumbs((m) => ({ ...m, [e.path]: 'error' }));
        }
      }
    })();
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [entries]);

  const fmtSize = (n: number) => (n >= 1024 * 1024 ? `${(n / 1024 / 1024).toFixed(1)} MB` : n >= 1024 ? `${(n / 1024).toFixed(1)} KB` : `${n} B`);

  return (
    <div className="file-preview__grid">
      {entries.map((e) => {
        const thumb = thumbs[e.path];
        return (
          <button
            key={e.path}
            type="button"
            className={`file-preview__card${e.is_dir ? ' is-dir' : ''}`}
            title={e.path}
            onClick={() => onOpen(e.path)}
          >
            <span className="file-preview__cardthumb">
              {e.is_dir ? (
                <Folder size={26} strokeWidth={1.5} />
              ) : e.thumbable && thumb && thumb !== 'error' ? (
                <img src={thumb} alt={e.name} loading="lazy" />
              ) : (
                <FileText size={22} strokeWidth={1.5} />
              )}
            </span>
            <span className="file-preview__cardname">{e.name}</span>
            <span className="file-preview__cardmeta">
              {e.is_dir ? t('agent.file-preview.folder') : fmtSize(e.size)}
            </span>
          </button>
        );
      })}
      {entries.length === 0 && <div className="file-preview__gridempty">{t('agent.file-preview.empty-folder')}</div>}
    </div>
  );
}

/**
 * 文本视图：行号 gutter + 按行直出（pre-wrap 可换行）。
 * 行号 user-select:none——复制选区不带行号，sel 文本与文件原文逐行对应。
 * 行记录在 DOM 上是 block 级 div：选区跨行时行号由锚点/焦点所在行直接得出。
 */
function TextView({ text, textRef }: { text: string; textRef: (el: HTMLDivElement | null) => void }) {
  const lines = useMemo(() => text.split('\n'), [text]);
  return (
    <div className="file-preview__lines" ref={textRef}>
      {lines.map((line, i) => (
        <div key={i} className="file-preview__lrow" data-line={i + 1}>
          <span className="file-preview__lineno">{i + 1}</span>
          <span className="file-preview__lcode">{line}</span>
        </div>
      ))}
    </div>
  );
}

/** 代码视图：行号 gutter + highlight.js 高亮；长行不换行横向滚动，保证行对齐 */
function CodeView({ text, lang, codeRef }: { text: string; lang: string | null; codeRef: (el: HTMLPreElement | null) => void }) {
  const lines = useMemo(() => text.split('\n'), [text]);
  const html = useMemo(() => {
    if (lang && hljs.getLanguage(lang)) return hljs.highlight(text, { language: lang }).value;
    return hljs.highlightAuto(text).value;
  }, [text, lang]);
  return (
    <div className="file-preview__codewrap">
      <div className="file-preview__gutter" aria-hidden="true">
        {lines.map((_, i) => (
          <span key={i}>{i + 1}</span>
        ))}
      </div>
      <pre className="file-preview__codepre" ref={codeRef}>
        {/* hljs 输出为受控转义 HTML（hljs.highlight 自带转义），仅注入高亮 span；
            code 挂 hljs class 复用全局 github-dark 主题（与聊内代码块同观感） */}
        <code
          className={`hljs${lang ? ` language-${lang}` : ''}`}
          dangerouslySetInnerHTML={{ __html: html }}
        />
      </pre>
    </div>
  );
}

/** 选区节点 → 所在行 div 的行号（ TextView 的行 div 是面板行容器的直接子节点） */
function lineOfRow(zone: HTMLElement, node: Node | null): number {
  let cur: Node | null = node;
  while (cur && cur.parentNode !== zone) cur = cur.parentNode;
  if (!cur || cur === zone) return -1;
  const row = cur as HTMLElement;
  const n = Number(row.dataset.line);
  return Number.isFinite(n) && n > 0 ? n : -1;
}

/** 代码视图选区：range 起点 → 相对 code 元素的文本偏移（跨高亮 span 求纯文本长度） */
function offsetInCode(pre: HTMLElement, r: Range, end: boolean): number {
  const prefix = document.createRange();
  prefix.selectNodeContents(pre);
  try {
    if (end) prefix.setEnd(r.endContainer, r.endOffset);
    else prefix.setEnd(r.startContainer, r.startOffset);
    return prefix.toString().length;
  } catch {
    return -1;
  }
}

export default function FilePreviewPanel() {
  const t = useT();
  const tabs = useFilePreviewStore((s) => s.tabs);
  const activePath = useFilePreviewStore((s) => s.activePath);
  const version = useFilePreviewStore((s) => s.versions[s.activePath] ?? 0);
  const width = useFilePreviewStore((s) => s.width);
  const setWidth = useFilePreviewStore((s) => s.setWidth);
  const activateTab = useFilePreviewStore((s) => s.activateTab);
  const closeTab = useFilePreviewStore((s) => s.closeTab);
  const reload = useFilePreviewStore((s) => s.reload);
  const close = useFilePreviewStore((s) => s.close);

  const name = useMemo(() => activePath.split(/[\\/]/).pop() || activePath, [activePath]);

  const [state, setState] = useState<{
    loading: boolean;
    error: string | null;
    payload: PreviewPayload | null;
  }>({ loading: true, error: null, payload: null });

  // 「使用默认应用打开」失败提示（原先 .catch(() => {}) 静默吞错，点了没反应无从排查）
  const [openError, setOpenError] = useState<string | null>(null);
  const handleOpenWithDefaultApp = useCallback(() => {
    setOpenError(null);
    openWithDefaultApp(activePath).catch((e) => setOpenError(t('agent.file-preview.failed-to-open-with-the-default-app-erro', { error: String(e) })));
  }, [activePath, t]);

  // 激活 tab / 刷新变化时重读文件（cancelled 守卫防乱序覆盖）
  useEffect(() => {
    if (!activePath) return;
    let cancelled = false;
    setState({ loading: true, error: null, payload: null });
    invoke<PreviewPayload>('preview_read_file', { path: activePath })
      .then((payload) => {
        if (!cancelled) setState({ loading: false, error: null, payload });
      })
      .catch((e) => {
        if (!cancelled) setState({ loading: false, error: String(e), payload: null });
      });
    return () => {
      cancelled = true;
    };
  }, [activePath, version]);

  // PDF：data URL → blob URL（每次 payload 更换时重建并 revoke 旧 URL）
  const [pdfUrl, setPdfUrl] = useState<string | null>(null);
  useEffect(() => {
    if (state.payload?.kind === 'pdf' && state.payload.data_url) {
      const url = dataUrlToBlobUrl(state.payload.data_url);
      setPdfUrl(url);
      return () => URL.revokeObjectURL(url);
    }
    setPdfUrl(null);
  }, [state.payload]);

  // ===== 复制选区跟踪（粘贴转 @路径:行范围 引用）=====
  const textZoneRef = useRef<HTMLDivElement | null>(null);
  const codeZoneRef = useRef<HTMLPreElement | null>(null);
  // 当前正文全文（行号换算的基准）；仅 text / code 视图非空
  const zoneTextRef = useRef<string>('');

  useEffect(() => {
    if (state.payload?.kind === 'text' || state.payload?.kind === 'code') {
      zoneTextRef.current = state.payload.text ?? '';
    } else {
      zoneTextRef.current = '';
    }
  }, [state.payload]);

  /**
   * 把当前 DOM 选区换算成复制记录（仅多行）。返回 true = 选区在正文区内已处理；
   * false = 选区与正文无关（调用方决定是否清栏）。
   */
  const recordSelection = useCallback(
    (sel: Selection): boolean => {
      const textZone = textZoneRef.current;
      const codeZone = codeZoneRef.current;
      const zone: HTMLElement | null = textZone ?? codeZone;
      if (
        !zone ||
        sel.rangeCount === 0 ||
        sel.isCollapsed ||
        !zone.contains(sel.anchorNode) ||
        !zone.contains(sel.focusNode)
      ) {
        return false;
      }
      const full = zoneTextRef.current;
      if (!full) return false;
      const r = sel.getRangeAt(0);
      let startLine = -1;
      let endLine = -1;
      if (textZone) {
        // 文本视图：锚点/焦点所在行即起止行（行 div 带 data-line）
        const a = lineOfRow(textZone, r.startContainer);
        const b = lineOfRow(textZone, r.endContainer);
        if (a === -1 || b === -1) return false;
        startLine = Math.min(a, b);
        endLine = Math.max(a, b);
      } else if (codeZone) {
        // 代码视图：选区端点换算为全文偏移再数换行
        const s = offsetInCode(codeZone, r, false);
        const en = offsetInCode(codeZone, r, true);
        if (s < 0 || en < 0) return false;
        startLine = full.slice(0, Math.min(s, en)).split('\n').length;
        endLine = startLine + full.slice(Math.min(s, en), Math.max(s, en)).split('\n').length - 1;
      }
      if (endLine <= startLine) {
        // 仅多行选区转引用；单行选区清除记录按普通文本走
        setCopiedSelection(null);
        return true;
      }
      setCopiedSelection({
        path: activePath,
        text: sel.toString(),
        startLine,
        endLine,
        at: Date.now(),
      });
      return true;
    },
    [activePath],
  );

  // copy 监听：正文区内刷新记录；区外复制清除陈旧记录，避免后续粘贴误转引用。
  // 不拦截默认行为：用户照常拿到复制的文本
  useEffect(() => {
    const onCopy = () => {
      const sel = window.getSelection();
      if (!sel || !recordSelection(sel)) setCopiedSelection(null);
    };
    document.addEventListener('copy', onCopy, true);
    return () => document.removeEventListener('copy', onCopy, true);
  }, [recordSelection]);

  // selectionchange 兑底：拖选/双击选区落定即记录，不依赖 copy 事件是否触发
  //（WKWebView 里 Cmd+C 走原生菜单时 DOM copy 事件不保证派发）；折叠/区外
  // 选区不动记录——清栏只由 copy 监听负责（粘贴前聚焦输入框会先折叠选区）
  useEffect(() => {
    const onSelChange = () => {
      const sel = window.getSelection();
      if (sel) recordSelection(sel);
    };
    document.addEventListener('selectionchange', onSelChange);
    return () => document.removeEventListener('selectionchange', onSelChange);
  }, [recordSelection]);

  // 拖拽分隔条调宽（与 LinkPreviewPanel 同款交互）
  const resizeRef = useRefOfResize(width, setWidth);

  const payload = state.payload;

  return (
    <aside className="file-preview" style={{ width }}>
      <div
        className="file-preview__resizer"
        role="separator"
        aria-orientation="vertical"
        aria-label={t('agent.file-preview.drag-to-resize-the-preview-panel')}
        title={t('agent.file-preview.drag-to-resize-double-click-to-reset')}
        onPointerDown={resizeRef.onDown}
        onPointerMove={resizeRef.onMove}
        onPointerUp={resizeRef.onUp}
        onPointerCancel={resizeRef.onUp}
        onDoubleClick={() => setWidth(FILE_PREVIEW_WIDTH.default)}
      />

      {tabs.length > 0 && (
        <div className="file-preview__tabs" role="tablist">
          {tabs.map((tab) => {
            const tabName = tab.split(/[\\/]/).pop() || tab;
            const isActive = tab === activePath;
            return (
              <div
                key={tab}
                className={`file-preview__tab${isActive ? ' is-active' : ''}`}
                role="tab"
                aria-selected={isActive}
                title={tab}
                onClick={() => activateTab(tab)}
                onMouseDown={(e) => {
                  // 中键关闭（浏览器 auxclick 语义）
                  if (e.button === 1) {
                    e.preventDefault();
                    closeTab(tab);
                  }
                }}
              >
                <span className="file-preview__tabname">{tabName}</span>
                <button
                  type="button"
                  className="file-preview__tabx"
                  title={t('agent.file-preview.close-tab')}
                  aria-label={t('agent.file-preview.close-tab', { name: tabName })}
                  onClick={(e) => {
                    e.stopPropagation();
                    closeTab(tab);
                  }}
                >
                  <X size={10} strokeWidth={2.2} />
                </button>
              </div>
            );
          })}
          <div className="file-preview__btns">
            <button type="button" onClick={reload} title={t('agent.file-preview.refresh')} aria-label={t('agent.file-preview.refresh')}>
              <RotateCw size={13} strokeWidth={2} />
            </button>
            <button
              type="button"
              onClick={handleOpenWithDefaultApp}
              title={t('agent.file-preview.open-with-default-app')}
              aria-label={t('agent.file-preview.open-with-default-app')}
            >
              <AppWindow size={13} strokeWidth={2} />
            </button>
            <button type="button" onClick={close} title={t('agent.file-preview.close-preview')} aria-label={t('agent.file-preview.close-preview')}>
              <X size={14} strokeWidth={2} />
            </button>
          </div>
        </div>
      )}

      {openError ? (
        <div className="file-preview__hint" role="alert">
          <span>{openError}</span>
          <button type="button" onClick={() => setOpenError(null)} aria-label={t('agent.file-preview.dismiss')}>
            <X size={11} strokeWidth={2} />
          </button>
        </div>
      ) : null}

      <div className="file-preview__body">
        {state.loading ? <div className="file-preview__loading">{t('agent.file-preview.loading')}</div> : null}

        {!state.loading && state.error ? (
          <div className="file-preview__fallback">
            <TriangleAlert size={22} strokeWidth={1.8} />
            <b>{t('agent.file-preview.cannot-preview-inline')}</b>
            <span>{state.error}</span>
            <button type="button" onClick={handleOpenWithDefaultApp}>
              <AppWindow size={13} strokeWidth={2} />
              {t('agent.file-preview.open-with-default-app')}
            </button>
          </div>
        ) : null}

        {!state.loading && !state.error && payload ? (
          <>
            {payload.kind === 'text' && payload.text ? (
              <TextView
                text={payload.text}
                textRef={(el) => {
                  textZoneRef.current = el;
                }}
              />
            ) : null}

            {payload.kind === 'code' && payload.text ? (
              <CodeView
                text={payload.text}
                lang={payload.lang}
                codeRef={(el) => {
                  codeZoneRef.current = el;
                }}
              />
            ) : null}

            {payload.kind === 'markdown' && payload.text ? (
              <div className="file-preview__md">
                <MarkdownMessage content={payload.text} />
              </div>
            ) : null}

            {payload.kind === 'image' && payload.data_url ? (
              <div className="file-preview__media">
                <img src={payload.data_url} alt={name} />
              </div>
            ) : null}

            {payload.kind === 'video' && payload.data_url ? (
              <div className="file-preview__media">
                <video src={payload.data_url} controls preload="metadata" />
              </div>
            ) : null}

            {payload.kind === 'pdf' ? (
              pdfUrl ? (
                <iframe className="file-preview__frame" src={pdfUrl} title={name} />
              ) : (
                <div className="file-preview__loading">{t('agent.file-preview.loading')}</div>
              )
            ) : null}

            {payload.kind === 'directory' && payload.entries ? (
              <DirectoryView
                entries={payload.entries}
                onOpen={(p) => useFilePreviewStore.getState().openFile(p)}
              />
            ) : null}

            {payload.kind === 'unsupported' ? (
              <div className="file-preview__fallback">
                <TriangleAlert size={22} strokeWidth={1.8} />
                <b>{t('agent.file-preview.inline-preview-not-supported')}</b>
                <span>
                  {t('agent.file-preview.this-file-type-mime-cannot-be-displayed', { mime: payload.mime })}
                </span>
                <button type="button" onClick={handleOpenWithDefaultApp}>
                  <AppWindow size={13} strokeWidth={2} />
                  {t('agent.file-preview.open-with-default-app')}
                </button>
              </div>
            ) : null}
          </>
        ) : null}
      </div>

      {/* PDF 内嵌失败兜底：iframe 被拦截时给用户明确出路 */}
      {payload?.kind === 'pdf' && pdfUrl ? (
        <div className="file-preview__hint">
          <span>{t('agent.file-preview.pdf-not-displaying-correctly')}</span>
          <button type="button" onClick={handleOpenWithDefaultApp}>
            <AppWindow size={11} strokeWidth={2} />
            {t('agent.file-preview.open-with-default-app')}
          </button>
        </div>
      ) : null}
    </aside>
  );
}

// ============================================================
// 分隔条拖拽（独立 hook 形态内聚在文件底部，状态不参与渲染）
// ============================================================

function useRefOfResize(width: number, setWidth: (w: number) => void) {
  const st = useRef<{ startX: number; startW: number } | null>(null);
  function onDown(e: React.PointerEvent) {
    if (e.button !== 0) return;
    e.preventDefault();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    st.current = { startX: e.clientX, startW: width };
    document.body.classList.add('is-file-preview-resizing');
  }
  function onMove(e: React.PointerEvent) {
    const cur = st.current;
    if (!cur) return;
    // 向左拖加宽；给对话列保留至少 380px
    const max = Math.min(FILE_PREVIEW_WIDTH.max, window.innerWidth - 380);
    setWidth(Math.max(FILE_PREVIEW_WIDTH.min, Math.min(max, cur.startW + (cur.startX - e.clientX))));
  }
  function onUp() {
    st.current = null;
    document.body.classList.remove('is-file-preview-resizing');
  }
  return { onDown, onMove, onUp };
}
