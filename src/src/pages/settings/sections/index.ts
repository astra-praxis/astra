/**
 * 分类注册表：导航与路由都从这里取定义
 */
import type { ComponentType } from 'react';
import GeneralSettings from './GeneralSettings';
import AccountSettings from './AccountSettings';
import AgentSettings from './AgentSettings';
import MemorySettings from './MemorySettings';
import SearchSettings from './SearchSettings';
import ImageGenerationSettings from './ImageGenerationSettings';
import DevelopmentSettings from './DevelopmentSettings';
import WorkspaceSettings from './WorkspaceSettings';
import RemoteSettings from './RemoteSettings';
import ToolConfigSettings from './ToolConfigSettings';
import SeasonSettings from './SeasonSettings';

export interface SettingsSectionDef {
  id: string;
  label: string;
  /** 分类内容区顶部的描述文案 */
  desc: string;
  component: ComponentType;
}

export const PREFERENCE_SECTIONS: SettingsSectionDef[] = [
  {
    id: 'general',
    label: 'settings.nav.general',
    desc: 'settings.nav.general.desc',
    component: GeneralSettings,
  },
  {
    id: 'account',
    label: 'settings.nav.account',
    desc: 'settings.nav.account.desc',
    component: AccountSettings,
  },
  {
    id: 'agent',
    label: 'settings.nav.agent',
    desc: 'settings.nav.agent.desc',
    component: AgentSettings,
  },
  {
    id: 'memory',
    label: 'settings.nav.memory',
    desc: 'settings.nav.memory.desc',
    component: MemorySettings,
  },
  {
    id: 'search',
    label: 'settings.nav.search',
    desc: 'settings.nav.search.desc',
    component: SearchSettings,
  },
  {
    id: 'remote',
    label: 'settings.nav.remote',
    desc: 'settings.nav.remote.desc',
    component: RemoteSettings,
  },
  {
    id: 'tool-config',
    label: 'settings.nav.tool-config',
    desc: 'settings.nav.tool-config.desc',
    component: ToolConfigSettings,
  },
  {
    id: 'season',
    label: 'settings.nav.season',
    desc: 'settings.nav.season.desc',
    component: SeasonSettings,
  },
  {
    id: 'image-gen',
    label: 'settings.nav.image-gen',
    desc: 'settings.nav.image-gen.desc',
    component: ImageGenerationSettings,
  },
];

export const DEV_SECTIONS: SettingsSectionDef[] = [
  {
    id: 'editor',
    label: 'settings.nav.editor',
    desc: 'settings.nav.editor.desc',
    component: DevelopmentSettings,
  },
  {
    id: 'workspace',
    label: 'settings.nav.workspace',
    desc: 'settings.nav.workspace.desc',
    component: WorkspaceSettings,
  },
];

export const ALL_SECTIONS: SettingsSectionDef[] = [...PREFERENCE_SECTIONS, ...DEV_SECTIONS];

/** 管理与资源：独立管理页面的跨页入口，不是设置项（图标见 settings-icons.ts） */
export const RESOURCE_LINKS: { label: string; to: string }[] = [
  { label: 'settings.nav.models', to: '/models' },
  { label: 'settings.nav.providers', to: '/providers' },
  { label: 'settings.nav.tools', to: '/tools' },
];
