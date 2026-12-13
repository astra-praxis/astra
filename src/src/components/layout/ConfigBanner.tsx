/**
 * 顶栏配置告警条
 *
 * - 红：config.toml 语法级损坏 → 已回退默认配置 + 锁写回 + [打开文件]
 * - 黄：单段降级（某段字段写错） → 可手动 × 忽略（按内容签名记忆）
 */
import { FileCode2, TriangleAlert, X } from 'lucide-react';
import { useConfigStatusStore } from '@/stores/configStatus';
import { useWorkspaceStore } from '@/stores/workspace';
import { openWithDefaultApp, openWithEditor } from '@/lib/openService';
import { useT } from '@/lib/i18n';

export default function ConfigBanner() {
  const t = useT();
  const path = useConfigStatusStore((s) => s.path);
  const error = useConfigStatusStore((s) => s.error);
  const warnings = useConfigStatusStore((s) => s.warnings);
  const dismissed = useConfigStatusStore((s) => s.dismissed);
  const dismiss = useConfigStatusStore((s) => s.dismiss);

  if (!path) return null;

  function openConfigFile() {
    const editor = useWorkspaceStore.getState().editor.command;
    if (editor) {
      openWithEditor(path, editor).catch(() => openWithDefaultApp(path).catch(() => {}));
      return;
    }
    openWithDefaultApp(path).catch(() => {});
  }

  if (error) {
    return (
      <div className="config-banner is-error" role="alert">
        <TriangleAlert size={14} strokeWidth={2.2} />
        <span className="config-banner__text">
          {t('config.banner.syntax-error', { error })}
        </span>
        <button type="button" className="config-banner__action" onClick={openConfigFile}>
          <FileCode2 size={12} strokeWidth={2} />
          {t('config.banner.open-file')}
        </button>
      </div>
    );
  }

  if (dismissed || warnings.length === 0) return null;

  const shown = warnings.slice(0, 3);
  return (
    <div className="config-banner is-warning" role="status">
      <TriangleAlert size={14} strokeWidth={2.2} />
      <span className="config-banner__text">
        {t('config.banner.section-fallback', { detail: shown.join('；') })}
      </span>
      <button type="button" className="config-banner__action" onClick={openConfigFile}>
        <FileCode2 size={12} strokeWidth={2} />
        {t('config.banner.open-file')}
      </button>
      <button
        type="button"
        className="config-banner__close"
        onClick={dismiss}
        aria-label={t('config.banner.dismiss')}
        title={t('config.banner.dismiss')}
      >
        <X size={13} strokeWidth={2.2} />
      </button>
    </div>
  );
}
