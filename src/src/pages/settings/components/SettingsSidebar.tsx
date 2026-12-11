/**
 * 设置中心左侧导航：偏好设置 / 开发环境（站内分类）+ 管理与资源（跨页入口）
 */
import { Link } from 'react-router';
import { Blocks, FolderOpen, GraduationCap, Server, Smartphone } from 'lucide-react';
import { DEV_SECTIONS, PREFERENCE_SECTIONS, RESOURCE_LINKS } from '../sections';
import { RESOURCE_ICONS, SECTION_ICONS } from '../settings-icons';

interface Props {
  active: string;
}

/** 集成与工具：以弹框形式打开的功能（不再是左侧一级菜单） */
const INTEGRATION_LINKS = [
  { label: 'Agent 服务', to: '/serve', icon: Server },
  { label: '手机遥控', to: '/remote', icon: Smartphone },
  { label: '扩展管理（MCP）', to: '/market/mcp', icon: Blocks },
  { label: '技能管理', to: '/market/skills', icon: GraduationCap },
  { label: '工作空间', to: '/workspace', icon: FolderOpen },
];

export default function SettingsSidebar({ active }: Props) {
  return (
    <nav className="settings-nav">
      <div className="nav-group">
        <div className="nav-group-label">偏好设置</div>
        {PREFERENCE_SECTIONS.map((s) => {
          const Icon = SECTION_ICONS[s.id];
          return (
            <Link
              key={s.id}
              to={`/settings/${s.id}`}
              className={`nav-item${active === s.id ? ' active' : ''}`}
            >
              <span className="nav-item-icon">{Icon && <Icon size={15} strokeWidth={1.8} />}</span>
              <span className="nav-item-label">{s.label}</span>
            </Link>
          );
        })}
      </div>

      <div className="nav-group">
        <div className="nav-group-label">开发环境</div>
        {DEV_SECTIONS.map((s) => {
          const Icon = SECTION_ICONS[s.id];
          return (
            <Link
              key={s.id}
              to={`/settings/${s.id}`}
              className={`nav-item${active === s.id ? ' active' : ''}`}
            >
              <span className="nav-item-icon">{Icon && <Icon size={15} strokeWidth={1.8} />}</span>
              <span className="nav-item-label">{s.label}</span>
            </Link>
          );
        })}
      </div>

      <div className="nav-group">
        <div className="nav-group-label">集成与工具</div>
        {INTEGRATION_LINKS.map((l) => {
          const Icon = l.icon;
          return (
            <Link key={l.to} to={l.to} className="nav-item">
              <span className="nav-item-icon"><Icon size={15} strokeWidth={1.8} /></span>
              <span className="nav-item-label">{l.label}</span>
              <span className="nav-item-arrow">›</span>
            </Link>
          );
        })}
      </div>

      <div className="nav-group">
        <div className="nav-group-label">管理与资源</div>
        {RESOURCE_LINKS.map((l) => {
          const Icon = RESOURCE_ICONS[l.to];
          return (
            <Link key={l.to} to={l.to} className="nav-item">
              <span className="nav-item-icon">{Icon && <Icon size={15} strokeWidth={1.8} />}</span>
              <span className="nav-item-label">{l.label}</span>
              <span className="nav-item-arrow">›</span>
            </Link>
          );
        })}
      </div>
    </nav>
  );
}
