/** SDK v2 event payload; metadata is arbitrary JSON at the protocol boundary. */
export interface SdkArtifact {
  id: string;
  kind: string;
  location: string;
  metadata?: unknown;
  preview?: string | null;
}

export interface LegacyArtifact {
  path: string;
  kind: string;
}

export type Artifact = SdkArtifact | LegacyArtifact;

/** media_read_asset 返回的负载（协议边界，字段宽松校验） */
export interface MediaAssetPayload {
  data_url?: unknown;
  mime_type?: unknown;
  byte_size?: unknown;
}

/**
 * 从 media_read_asset 负载中提取可渲染的图片 data URL。
 * 后端对未知/损坏内容按 octet-stream 嗅探，非 image/* 一律返回 null，
 * 由调用方展示明确的格式错误占位（不静默吞掉、不把坏图交给 <img>）。
 */
export function imageDataUrl(payload: MediaAssetPayload | null | undefined): string | null {
  const url = payload?.data_url;
  return typeof url === 'string' && url.startsWith('data:image/') ? url : null;
}

const kindLabels: Record<string, string> = {
  file_change: 'agent.artifact-kind.file-change',
  file_created: 'agent.artifact-kind.file-created',
  file_modified: 'agent.artifact-kind.file-modified',
  document: 'agent.artifact-kind.document',
  pdf: 'agent.artifact-kind.pdf',
  image: 'agent.artifact-kind.image',
  video: 'agent.artifact-kind.video',
  command_output: 'agent.artifact-kind.command-output',
  data: 'agent.artifact-kind.data',
  generic: 'agent.artifact-kind.generic',
};
const modeLabels: Record<string, string> = {
  create: 'agent.artifact-mode.create',
  overwrite: 'agent.artifact-mode.overwrite',
  edit: 'agent.artifact-mode.edit',
  copy: 'agent.artifact-mode.copy',
  move: 'agent.artifact-mode.move',
  delete: 'agent.artifact-mode.delete',
  undo: 'agent.artifact-mode.undo',
};

function labelFor(labels: Record<string, string>, key: string): string | undefined {
  return Object.hasOwn(labels, key) ? labels[key] : undefined;
}

function count(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
    ? value : undefined;
}

/** 翻译函数（组件侧传 useT 的 t；纯模块调用时默认为恒等，便于单测与复用） */
type Translate = (key: string, vars?: Record<string, string | number>) => string;
const identity: Translate = (key) => key;

export function describeArtifact(artifact: Artifact, t: Translate = identity) {
  const sdk = 'location' in artifact;
  const rawMetadata = sdk ? artifact.metadata : undefined;
  const metadata = rawMetadata && typeof rawMetadata === 'object' && !Array.isArray(rawMetadata)
    ? rawMetadata as Record<string, unknown> : {};
  const fileChange = ['file_change', 'file_created', 'file_modified'].includes(artifact.kind);
  const statistics: string[] = [];
  if (fileChange) {
    const insertions = count(metadata.insertions);
    const deletions = count(metadata.deletions);
    const bytes = count(metadata.bytes);
    if (insertions !== undefined)
      statistics.push(t('agent.artifact-stats.insertions', { n: insertions }));
    if (deletions !== undefined)
      statistics.push(t('agent.artifact-stats.deletions', { n: deletions }));
    if (bytes !== undefined) statistics.push(t('agent.artifact-stats.bytes', { n: bytes }));
  }
  if (artifact.kind === 'image') {
    const width = count(metadata.width);
    const height = count(metadata.height);
    const bytes = count(metadata.encoded_bytes);
    if (metadata.normalized_mime === 'image/png')
      statistics.push(t('agent.artifact-stats.png-model-input'));
    if (width && height) statistics.push(`${width} × ${height} px`);
    if (bytes !== undefined)
      statistics.push(t('agent.artifact-stats.encoded-bytes', { n: bytes }));
  }
  // 生成资产（task_result 的媒体输出）：metadata 带 asset_id/mime_type/byte_size
  const assetId = typeof metadata.asset_id === 'string' && metadata.asset_id
    ? metadata.asset_id : undefined;
  if (assetId) {
    if (typeof metadata.mime_type === 'string' && metadata.mime_type) {
      statistics.push(metadata.mime_type);
    }
    const bytes = count(metadata.byte_size);
    if (bytes !== undefined) statistics.push(t('agent.artifact-stats.bytes', { n: bytes }));
  }
  return {
    location: sdk ? artifact.location : artifact.path,
    label: t(labelFor(kindLabels, artifact.kind) ?? 'agent.artifact-kind.unknown'),
    mode: fileChange && typeof metadata.mode === 'string'
      ? t(labelFor(modeLabels, metadata.mode) ?? '') : undefined,
    from: fileChange && typeof metadata.from === 'string' ? metadata.from : undefined,
    statistics,
    preview: sdk && typeof artifact.preview === 'string' ? artifact.preview : undefined,
    assetId,
  };
}
