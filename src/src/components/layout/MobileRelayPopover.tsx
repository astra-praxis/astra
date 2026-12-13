/**
 * 顶栏「手机连接」入口：状态灯 + 扫码配对小浮层。
 *
 * 手机中继是核心能力，不放二级菜单：
 * - 绿点 = 已连接手机；琥珀点 = 桥已开、等扫码；灰点 = 未开启
 * - 浮层里完成高频操作（开关 / 扫码 / 复制链接）
 * - 低频中继参数走底部「高级设置」直达 设置 → 设备与中继
 */
import { useState } from 'react';
import { useNavigate } from 'react-router';
import { ArrowRight, Smartphone } from 'lucide-react';
import Modal from '@/components/ui/Modal';
import RemotePanel from '@/components/mobile/RemotePanel';
import { useMobileBridgeStore } from '@/stores/mobile';
import { useT } from '@/lib/i18n';
import './MobileRelayPopover.scss';

export default function MobileRelayPopover() {
  const t = useT();
  const navigate = useNavigate();
  const [open, setOpen] = useState(false);
  const running = useMobileBridgeStore((s) => s.running);
  const paired = useMobileBridgeStore((s) => s.paired);

  const state = !running ? 'off' : paired > 0 ? 'connected' : 'waiting';
  const title =
    state === 'connected'
      ? t('relay.popover.connected-n', { n: paired })
      : state === 'waiting'
        ? t('relay.popover.waiting')
        : t('relay.popover.off');

  return (
    <>
      <button
        type="button"
        className={`titlebar-relay is-${state}`}
        onClick={() => setOpen(true)}
        title={t('relay.popover.open')}
        aria-label={t('relay.popover.open')}
      >
        <span className="titlebar-relay__icon">
          <Smartphone size={14} strokeWidth={1.9} />
          <span className="titlebar-relay__dot" />
        </span>
        <span className="titlebar-relay__label">{title}</span>
      </button>

      <Modal
        open={open}
        onClose={() => setOpen(false)}
        title={t('remote.page.phone-remote')}
        variant="wide"
        footer={
          <button
            type="button"
            className="relay-advanced"
            onClick={() => {
              setOpen(false);
              navigate('/settings/remote');
            }}
          >
            {t('relay.popover.advanced')}
            <ArrowRight size={13} strokeWidth={2.2} />
          </button>
        }
      >
        <RemotePanel />
      </Modal>
    </>
  );
}
