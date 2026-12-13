/**
 * 手机中继面板：桌面端开启局域网桥 → 出二维码 → 手机扫码即绑定。
 *
 * 从原 /remote 页面收编而来，现在作为顶栏「手机连接」浮层的内容，
 * 不再占用独立路由。高频操作（开关 / 扫码）在这里，低频中继配置在
 * 设置 → 设备与中继。
 */
import { useCallback, useEffect, useState } from 'react';
import { Check, Copy, Play, RefreshCw, Smartphone, Square, WifiOff } from 'lucide-react';
import { ensureMobileBridge, useMobileBridgeStore } from '@/stores/mobile';
import { useT } from '@/lib/i18n';
import './RemotePanel.scss';

export default function RemotePanel() {
  const t = useT();
  const info = useMobileBridgeStore((s) => s.info);
  const running = useMobileBridgeStore((s) => s.running);
  const paired = useMobileBridgeStore((s) => s.paired);
  const starting = useMobileBridgeStore((s) => s.starting);
  const error = useMobileBridgeStore((s) => s.error);
  const start = useMobileBridgeStore((s) => s.start);
  const stop = useMobileBridgeStore((s) => s.stop);
  const refresh = useMobileBridgeStore((s) => s.refresh);

  const [urlCopied, setUrlCopied] = useState(false);

  useEffect(() => {
    void ensureMobileBridge();
    void refresh();
  }, [refresh]);

  // 配对数变化由 pair 事件驱动；轮询兑底对账（如手机直接关页面）
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => void refresh(), 8000);
    return () => window.clearInterval(timer);
  }, [running, refresh]);

  const copyUrl = useCallback(async () => {
    if (!info?.url) return;
    try {
      await navigator.clipboard.writeText(info.url);
      setUrlCopied(true);
      window.setTimeout(() => setUrlCopied(false), 1500);
    } catch {
      // 剪贴板不可用时忽略
    }
  }, [info]);

  return (
    <div className="remote-page">
      <header className="remote-page__head">
        <h2>
          <Smartphone size={18} /> {t('remote.page.phone-remote')}
        </h2>
        <p>{t('remote.page.on-the-same-lan-scan-the-code-with-your')}</p>
      </header>

      {error && (
        <div className="remote-page__error" role="alert">
          {error}
        </div>
      )}

      {!running ? (
        <section className="remote-page__card remote-page__card--empty">
          <WifiOff size={28} strokeWidth={1.6} />
          <p>{t('remote.page.the-bridge-is-off-so-your-phone-cannot-c')}</p>
          <button
            type="button"
            className="remote-page__primary"
            disabled={starting}
            onClick={() => void start()}
          >
            <Play size={14} />
            {starting ? t('remote.page.starting') : t('remote.page.enable-phone-control')}
          </button>
        </section>
      ) : (
        <>
          <section className="remote-page__card remote-page__status">
            <span className={`remote-page__dot${paired > 0 ? ' is-on' : ''}`} />
            <span className="remote-page__state">
              {paired > 0
                ? t('remote.page.connected-phones-n', { n: paired })
                : t('remote.page.waiting-for-a-phone-to-scan')}
            </span>
            <span className="remote-page__lan">
              {info?.relay
                ? t('remote.page.relay-host-port', {
                    host: info.relay.host,
                    port: info.relay.data_port,
                  })
                : t('remote.page.lan-ip-port-port', {
                    ip: info?.lan_ip ?? '',
                    port: info?.port ?? '',
                  })}
            </span>
            <button
              type="button"
              className="remote-page__icon-btn"
              onClick={() => void refresh()}
              title={t('remote.page.refresh-status')}
            >
              <RefreshCw size={14} />
            </button>
            <button type="button" className="remote-page__danger" onClick={() => void stop()}>
              <Square size={12} strokeWidth={3} />
              {t('remote.page.stop')}
            </button>
          </section>

          <section className="remote-page__card remote-page__qr">
            <div
              className="remote-page__qr-box"
              // qrcode crate 生成的可信 SVG（内容是本页入口地址）
              dangerouslySetInnerHTML={{ __html: info?.qr_svg ?? '' }}
              aria-label={t('remote.page.qr-code-for-phone-pairing')}
            />
            <div className="remote-page__qr-side">
              <h3>{t('remote.page.temporary-scan-to-pair')}</h3>
              <ol className="remote-page__steps">
                <li>{t('remote.page.connect-your-phone-to-the-same-wi-fi-lan')}</li>
                <li>{t('remote.page.scan-the-qr-code-on-the-left-with-a-came')}</li>
                <li>{t('remote.page.open-it-in-a-browser-to-see-your-desktop')}</li>
              </ol>
              <div className="remote-page__url">
                <code className="remote-page__url-text">{info?.url}</code>
                <button
                  type="button"
                  className="remote-page__icon-btn"
                  onClick={() => void copyUrl()}
                  title={t('remote.page.copy-url')}
                >
                  {urlCopied ? <Check size={14} /> : <Copy size={14} />}
                </button>
              </div>
              <p className="remote-page__hint">
                {t('remote.page.temporary-pairing-expires-on-restart-sca')}
              </p>
            </div>
          </section>
        </>
      )}
    </div>
  );
}
