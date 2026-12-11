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
    label: '常规',
    desc: '调整外观和项目扫描的默认行为',
    component: GeneralSettings,
  },
  {
    id: 'account',
    label: '账户',
    desc: '本地多账户：创建账户、冷切换启动，首个账户自动迁移旧数据',
    component: AccountSettings,
  },
  {
    id: 'agent',
    label: 'Agent 行为',
    desc: '控制 Agent 执行任务时的确认策略与能力边界',
    component: AgentSettings,
  },
  {
    id: 'memory',
    label: '记忆',
    desc: '会话记忆的总结方式与模型来源',
    component: MemorySettings,
  },
  {
    id: 'search',
    label: '搜索',
    desc: 'Agent 联网搜索（search_web）使用的后端',
    component: SearchSettings,
  },
  {
    id: 'remote',
    label: '设备与中继',
    desc: '手机遥控的持久设备密钥与公网中继接入',
    component: RemoteSettings,
  },
  {
    id: 'tool-config',
    label: '工具配置目录',
    desc: '切换 Claude Code / Codex / OpenCode 等 Agent 工具使用的配置目录',
    component: ToolConfigSettings,
  },
  {
    id: 'season',
    label: '季节氛围',
    desc: '24 节气对应的对话框粒子与冰冻/雾/光效果',
    component: SeasonSettings,
  },
  {
    id: 'image-gen',
    label: '图片生成',
    desc: 'generate_image 工具的网关与模型配置',
    component: ImageGenerationSettings,
  },
];

export const DEV_SECTIONS: SettingsSectionDef[] = [
  {
    id: 'editor',
    label: '默认编辑器',
    desc: '点击工作空间的项目卡片时，使用此编辑器打开项目目录',
    component: DevelopmentSettings,
  },
  {
    id: 'workspace',
    label: '工作空间',
    desc: '添加多个工作空间目录，在主页可一键切换',
    component: WorkspaceSettings,
  },
];

export const ALL_SECTIONS: SettingsSectionDef[] = [...PREFERENCE_SECTIONS, ...DEV_SECTIONS];

/** 管理与资源：独立管理页面的跨页入口，不是设置项（图标见 settings-icons.ts） */
export const RESOURCE_LINKS: { label: string; to: string }[] = [
  { label: '模型管理', to: '/models' },
  { label: 'AI 服务商', to: '/providers' },
  { label: '工具箱', to: '/tools' },
];
