/**
 * 设置分类注册表：导航与路由都从这里取定义。
 *
 * 五类 + 3 种版式（只有 models 允许主从）：
 * 1. general    通用与外观（语言 / 主题 / 编辑器 / 工作空间）   form
 * 2. remote     手机中继 ★                                     form
 * 3. models     模型与服务商                                    master
 * 4. agent      智能体与规则                                    form
 * 5. extensions 扩展与技能（MCP / Skills / 内置工具）           wide
 */
import type { ComponentType } from 'react';
import type { SectionProps, SettingsLayout } from '@/components/settings';
import GeneralBundle from './GeneralBundle';
import RelayBundle from './RelayBundle';
import ModelsSettings from './ModelsSettings';
import AgentBundle from './AgentBundle';
import ExtensionsBundle from './ExtensionsBundle';

export interface SettingsSectionDef {
  id: string;
  label: string;
  desc: string;
  layout: SettingsLayout;
  component: ComponentType<SectionProps>;
}

export const ALL_SECTIONS: SettingsSectionDef[] = [
  {
    id: 'general',
    label: 'settings.nav.general',
    desc: 'settings.nav.general.desc',
    layout: 'form',
    component: GeneralBundle,
  },
  {
    id: 'remote',
    label: 'settings.nav.remote',
    desc: 'settings.nav.remote.desc',
    layout: 'form',
    component: RelayBundle,
  },
  {
    id: 'models',
    label: 'settings.nav.models',
    desc: 'settings.nav.models.desc',
    layout: 'master',
    component: ModelsSettings,
  },
  {
    id: 'agent',
    label: 'settings.nav.agent',
    desc: 'settings.nav.agent.desc',
    layout: 'form',
    component: AgentBundle,
  },
  {
    id: 'extensions',
    label: 'settings.nav.extensions',
    desc: 'settings.nav.extensions.desc',
    layout: 'wide',
    component: ExtensionsBundle,
  },
];
