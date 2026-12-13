/**
 * 手机中继：版式 A（标准表单流，680px）
 *
 * 顶部状态横条（连接状态 + 打开配对二维码），下方是中继配置与设备密钥。
 * 高频扫码仍在顶栏（MobileRelayPopover），这里不重复入口样式。
 */
import { useState } from 'react';
import { ArrowRight, Smartphone } from 'lucide-react';
import Modal from '@/components/ui/Modal';
import RemotePanel from '@/components/mobile/RemotePanel';
import {
  SettingsPageShell,
  StatusBanner,
  type SectionProps,
} from '@/components/settings';
import { useMobileBridgeStore } from '@/stores/mobile';
import RemoteSettings from './RemoteSettings';
import { useT } from '@/lib/i18n';

export default function RelayBundle({ title, desc, layout }: SectionProps) {
  const t = useT();
  const [pairing, setPairing] = useState(false);
  const running = useMobileBridgeStore((s) => s.running);
  const paired = useMobileBridgeStore((s) => s.paired);

  const state = !running ? 'off' : paired > 0 ? 'connected' : 'waiting';
  const label =
    state === 'connected'
      ? t('relay.popover.connected-n', { n: paired })
      : state === 'waiting'
        ? t('relay.popover.waiting')
        : t('relay.popover.off');

  return (
    <SettingsPageShell title={title} desc={desc} layout={layout}>
      <StatusBanner
        tone={state === 'connected' ? 'on' : state === 'waiting' ? 'warn' : 'off'}
        label={label}
        actions={
          <button type="button" className="ss-btn" onClick={() => setPairing(true)}>
            <Smartphone size={13} strokeWidth={1.9} />
            {t('settings.remote.open-pairing')}
          </button>
        }
      />

      <RemoteSettings />

      <Modal
        open={pairing}
        onClose={() => setPairing(false)}
        title={t('remote.page.phone-remote')}
        variant="wide"
        footer={
          <button
            type="button"
            className="relay-advanced"
            onClick={() => setPairing(false)}
          >
            {t('layout.app.back')}
            <ArrowRight size={13} strokeWidth={2.2} />
          </button>
        }
      >
        <RemotePanel />
      </Modal>
    </SettingsPageShell>
  );
}
