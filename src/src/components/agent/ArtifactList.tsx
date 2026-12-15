import { useEffect, useId, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ImageOff, Loader2 } from 'lucide-react';
import { describeArtifact, imageDataUrl, type Artifact, type MediaAssetPayload } from './artifact';
import { useFilePreviewStore } from '@/stores/filePreview';
import { useT } from '@/lib/i18n';
import Modal from '@/components/ui/Modal';
import './ArtifactList.scss';

export type { Artifact, LegacyArtifact, SdkArtifact } from './artifact';

export interface ArtifactListProps {
  artifacts: readonly Artifact[];
}

type CopyStatus = 'idle' | 'pending' | 'success' | 'error';
type OpenStatus = 'idle' | 'pending' | 'error';

/** 生成资产（image/video）内联预览：data URL 经 media_read_asset 惰性加载 */
function MediaPreview({ assetId, mediaKind }: { assetId: string; mediaKind: string }) {
  const t = useT();
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const previewId = useId();
  const [expanded, setExpanded] = useState(false);

  async function toggle() {
    const next = !expanded;
    setExpanded(next);
    if (!next || url || error) return;
    try {
      const payload = await invoke<{ data_url: string }>('media_read_asset', { assetId });
      setUrl(payload.data_url);
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <div className="artifact-list__media">
      <button
        type="button"
        className="artifact-list__toggle"
        aria-expanded={expanded}
        aria-controls={previewId}
        onClick={toggle}
      >
        {expanded ? t('agent.artifact-list.hide-preview') : t('agent.artifact-list.show-preview')}
      </button>
      <div id={previewId} hidden={!expanded}>
        {url && mediaKind === 'image' ? (
          <img className="artifact-list__image" src={url} alt={t('agent.artifact-list.generated-image-preview')} />
        ) : null}
        {url && mediaKind === 'video' ? (
          <video className="artifact-list__video" src={url} controls preload="metadata" />
        ) : null}
        {error ? <div className="artifact-list__media-error">{t('agent.artifact-list.failed-to-load-preview-error', { error })}</div> : null}
      </div>
    </div>
  );
}

type ThumbState =
  | { phase: 'idle' | 'loading' }
  | { phase: 'ready'; url: string }
  | { phase: 'error'; reason: string };

/**
 * 图片 Artifact 内联缩略图：经 media_read_asset 惰性加载，点击放大预览。
 * 加载失败（命令报错 / 非 image 数据 / 解码失败）显示明确占位并可重试，不静默丢图。
 */
function ImageThumbnail({ assetId }: { assetId: string }) {
  const t = useT();
  const [state, setState] = useState<ThumbState>({ phase: 'idle' });
  const [zoomed, setZoomed] = useState(false);
  const requested = useRef(false);
  const mounted = useRef(false);
  const containerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  async function load() {
    if (requested.current) return;
    requested.current = true;
    setState({ phase: 'loading' });
    let payload: MediaAssetPayload;
    try {
      payload = await invoke<MediaAssetPayload>('media_read_asset', { assetId });
    } catch (e) {
      requested.current = false;
      if (mounted.current) setState({ phase: 'error', reason: String(e) });
      return;
    }
    const url = imageDataUrl(payload);
    if (!url) {
      requested.current = false;
      if (mounted.current) {
        setState({ phase: 'error', reason: t('agent.artifact-list.image-unsupported-format') });
      }
      return;
    }
    if (mounted.current) setState({ phase: 'ready', url });
  }

  useEffect(() => {
    const node = containerRef.current;
    if (!node || typeof IntersectionObserver === 'undefined') {
      void load();
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          observer.disconnect();
          void load();
        }
      },
      { rootMargin: '200px' },
    );
    observer.observe(node);
    return () => observer.disconnect();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- load 仅依赖 assetId，挂载时触发一次
  }, [assetId]);

  function retry() {
    requested.current = false;
    void load();
  }

  return (
    <div className="artifact-list__media" ref={containerRef}>
      {state.phase === 'ready' ? (
        <>
          <button
            type="button"
            className="artifact-list__thumb-btn"
            onClick={() => setZoomed(true)}
            aria-label={t('agent.artifact-list.zoom-image')}
          >
            <img
              className="artifact-list__thumb"
              src={state.url}
              alt={t('agent.artifact-list.generated-image-preview')}
              onError={() => {
                requested.current = false;
                if (mounted.current) {
                  setState({ phase: 'error', reason: t('agent.artifact-list.image-decode-failed') });
                }
              }}
            />
          </button>
          <Modal
            open={zoomed}
            onClose={() => setZoomed(false)}
            variant="wide"
            title={t('agent.artifact-list.generated-image-preview')}
          >
            <img
              className="artifact-list__zoom-image"
              src={state.url}
              alt={t('agent.artifact-list.generated-image-preview')}
            />
          </Modal>
        </>
      ) : null}
      {state.phase === 'error' ? (
        <div className="artifact-list__thumb-error" role="alert">
          <ImageOff size={14} strokeWidth={1.8} aria-hidden />
          <span>{state.reason}</span>
          <button type="button" className="artifact-list__retry" onClick={retry}>
            {t('agent.artifact-list.retry')}
          </button>
        </div>
      ) : null}
      {state.phase === 'idle' || state.phase === 'loading' ? (
        <div className="artifact-list__thumb-placeholder" role="status">
          <Loader2 size={14} strokeWidth={1.8} aria-hidden className="artifact-list__thumb-spinner" />
          <span>{t('agent.artifact-list.image-loading')}</span>
        </div>
      ) : null}
    </div>
  );
}

function OpenAssetButton({ assetId }: { assetId: string }) {
  const t = useT();
  const [status, setStatus] = useState<OpenStatus>('idle');
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  async function open() {
    if (status === 'pending') return;
    setStatus('pending');
    try {
      await invoke('media_open_asset', { assetId });
      if (mounted.current) setStatus('idle');
    } catch {
      if (mounted.current) setStatus('error');
    }
  }
  return (
    <>
      <button
        type="button"
        className="artifact-list__copy"
        onClick={open}
        disabled={status === 'pending'}
      >
        {status === 'pending' ? t('agent.artifact-list.opening') : t('agent.artifact-list.open')}
      </button>
      <span className="artifact-list__feedback" role="status" aria-live="polite">
        {status === 'error' ? t('agent.artifact-list.failed-to-open-please-try-again') : null}
      </span>
    </>
  );
}

function ArtifactItem({ artifact }: { artifact: Artifact }) {
  const t = useT();
  const { location, label, mode, from, statistics, preview, assetId } = describeArtifact(artifact, t);
  const [expanded, setExpanded] = useState(false);
  const [copyStatus, setCopyStatus] = useState<CopyStatus>('idle');
  const previewId = useId();
  const statusId = useId();
  const mounted = useRef(false);
  const copying = useRef(false);

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  async function copyLocation() {
    if (copying.current || !location) return;
    copying.current = true;
    setCopyStatus('pending');
    try {
      if (!navigator.clipboard?.writeText) throw new Error('Clipboard unavailable');
      await navigator.clipboard.writeText(location);
      if (mounted.current) setCopyStatus('success');
    } catch {
      if (mounted.current) setCopyStatus('error');
    } finally {
      copying.current = false;
    }
  }

  return (
    <li className="artifact-list__item">
      <div className="artifact-list__header">
        <span className="artifact-list__kind" title={artifact.kind}>{label}</span>
        {mode ? <span className="artifact-list__mode">{mode}</span> : null}
        {location ? (
          <button
            type="button"
            className="artifact-list__copy"
            onClick={() => useFilePreviewStore.getState().openFile(location)}
            aria-label={t('agent.artifact-list.preview-file-path', { path: location })}
          >
            {t('agent.artifact-list.preview')}
          </button>
        ) : null}
        {assetId ? <OpenAssetButton assetId={assetId} /> : null}
        <button
          type="button"
          className="artifact-list__copy"
          onClick={copyLocation}
          disabled={!location || copyStatus === 'pending'}
          aria-label={t('agent.artifact-list.copy-path-path', { path: location })}
          aria-describedby={statusId}
        >
          {copyStatus === 'pending' ? t('agent.artifact-list.copying') : t('agent.artifact-list.copy-path')}
        </button>
      </div>
      <code className="artifact-list__path">{location || t('agent.artifact-list.no-path-provided')}</code>
      {from ? <div className="artifact-list__from">{t('agent.artifact-list.from')}<code>{from}</code></div> : null}
      {statistics.length > 0 ? (
        <div className="artifact-list__statistics">{statistics.join(' · ')}</div>
      ) : null}
      <span id={statusId} className="artifact-list__feedback" role="status" aria-live="polite">
        {copyStatus === 'success' ? t('agent.artifact-list.path-copied') : null}
        {copyStatus === 'error' ? t('agent.artifact-list.copy-failed-select-the-path-above-to-cop') : null}
      </span>
      {preview ? (
        <div className="artifact-list__preview">
          <button
            type="button"
            className="artifact-list__toggle"
            aria-expanded={expanded}
            aria-controls={previewId}
            onClick={() => setExpanded((value) => !value)}
          >
            {expanded ? t('agent.artifact-list.hide-preview') : t('agent.artifact-list.show-preview')}
          </button>
          <div id={previewId} hidden={!expanded}>
            {expanded ? <pre className="artifact-list__text" tabIndex={0} aria-label={t('agent.artifact-list.artifact-plain-text-preview')}>{preview}</pre> : null}
          </div>
        </div>
      ) : null}
      {assetId && artifact.kind === 'image' ? (
        <ImageThumbnail assetId={assetId} />
      ) : null}
      {assetId && artifact.kind === 'video' ? (
        <MediaPreview assetId={assetId} mediaKind={artifact.kind} />
      ) : null}
    </li>
  );
}

/**
 * 产物条目：展示元数据，不直接读写文件。点击「预览」只负责把路径交给
 * 全局文件预览面板（FilePreviewPanel），读取与渲染都由面板经后端命令完成。
 */
export function ArtifactList({ artifacts }: ArtifactListProps) {
  const t = useT();
  if (artifacts.length === 0) return null;
  const occurrences = new Map<string, number>();
  return (
    <ul className="artifact-list" aria-label={t('agent.artifact-list.tool-artifacts')}>
      {artifacts.map((artifact) => {
        const identity = 'location' in artifact
          ? JSON.stringify(['sdk', artifact.id, artifact.location])
          : JSON.stringify(['legacy', artifact.kind, artifact.path]);
        const occurrence = occurrences.get(identity) ?? 0;
        occurrences.set(identity, occurrence + 1);
        return <ArtifactItem key={`${identity}:${occurrence}`} artifact={artifact} />;
      })}
    </ul>
  );
}
