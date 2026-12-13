/**
 * 设置中心左侧导航：六类收敛（不再分组、不再有跨页入口）
 *
 * 低频配置全在这里；高频动作（手机扫码配对）在顶栏。
 */
import { Link } from 'react-router';
import { ALL_SECTIONS } from '../sections';
import { SECTION_ICONS } from '../settings-icons';
import { useT } from '@/lib/i18n';

interface Props {
  active: string;
}

export default function SettingsSidebar({ active }: Props) {
  const t = useT();
  return (
    <nav className="settings-nav">
      <div className="nav-group">
        {ALL_SECTIONS.map((s) => {
          const Icon = SECTION_ICONS[s.id];
          return (
            <Link
              key={s.id}
              to={`/settings/${s.id}`}
              className={`nav-item${active === s.id ? ' active' : ''}`}
            >
              <span className="nav-item-icon">{Icon && <Icon size={15} strokeWidth={1.8} />}</span>
              <span className="nav-item-label">{t(s.label)}</span>
            </Link>
          );
        })}
      </div>
    </nav>
  );
}
