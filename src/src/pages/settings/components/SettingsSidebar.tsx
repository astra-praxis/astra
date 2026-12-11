/**
 * 设置中心左侧导航：偏好设置 / 开发环境（站内分类）+ 管理与资源（跨页入口）
 */
import { Link } from 'react-router';
import { Blocks, FolderOpen, GraduationCap, Server, Smartphone } from 'lucide-react';
import { DEV_SECTIONS, PREFERENCE_SECTIONS, RESOURCE_LINKS } from '../sections';
import { RESOURCE_ICONS, SECTION_ICONS } from '../settings-icons';
import { useT } from '@/lib/i18n';

interface Props {
  active: string;
}

/** 集成与工具：以弹框形式打开的功能（不再是左侧一级菜单） */
const INTEGRATION_LINKS = [
  { label: 'settings.nav.link-serve', to: '/serve', icon: Server },
  { label: 'settings.nav.link-remote', to: '/remote', icon: Smartphone },
  { label: 'settings.nav.link-extensions', to: '/market/mcp', icon: Blocks },
  { label: 'settings.nav.link-skills', to: '/market/skills', icon: GraduationCap },
  { label: 'settings.nav.link-workspaces', to: '/workspace', icon: FolderOpen },
];

export default function SettingsSidebar({ active }: Props) {
  const t = useT();
  return (
    <nav className="settings-nav">
      <div className="nav-group">
        <div className="nav-group-label">{t('settings.nav.preferences')}</div>
        {PREFERENCE_SECTIONS.map((s) => {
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

      <div className="nav-group">
        <div className="nav-group-label">{t('settings.nav.development')}</div>
        {DEV_SECTIONS.map((s) => {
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

      <div className="nav-group">
        <div className="nav-group-label">{t('settings.nav.integrations-tools')}</div>
        {INTEGRATION_LINKS.map((l) => {
          const Icon = l.icon;
          return (
            <Link key={l.to} to={l.to} className="nav-item">
              <span className="nav-item-icon"><Icon size={15} strokeWidth={1.8} /></span>
              <span className="nav-item-label">{t(l.label)}</span>
              <span className="nav-item-arrow">›</span>
            </Link>
          );
        })}
      </div>

      <div className="nav-group">
        <div className="nav-group-label">{t('settings.nav.management-resources')}</div>
        {RESOURCE_LINKS.map((l) => {
          const Icon = RESOURCE_ICONS[l.to];
          return (
            <Link key={l.to} to={l.to} className="nav-item">
              <span className="nav-item-icon">{Icon && <Icon size={15} strokeWidth={1.8} />}</span>
              <span className="nav-item-label">{t(l.label)}</span>
              <span className="nav-item-arrow">›</span>
            </Link>
          );
        })}
      </div>
    </nav>
  );
}
