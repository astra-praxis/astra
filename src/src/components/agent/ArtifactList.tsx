import { useEffect, useId, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { describeArtifact, type Artifact } from './artifact';
import { useFilePreviewStore } from '@/stores/filePreview';
import { useT } from '@/lib/i18n';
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
      {assetId && (artifact.kind === 'image' || artifact.kind === 'video') ? (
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
