/**
 * 设置中心统一壳子（Step 2B 设计规范）
 *
 * 4 个原子组件 + 1 个标准开关，全部样式集中在 settings.scss。
 * 只有 models 允许二级主从布局（SettingsPageShell layout="master"）。
 */
export { default as SettingsPageShell } from './SettingsPageShell';
export { default as SettingGroup } from './SettingGroup';
export { default as SettingRow } from './SettingRow';
export { default as StatusBanner } from './StatusBanner';
export { default as Switch } from './Switch';
export type { SettingsLayout, SectionProps } from './types';
export type { StatusTone } from './StatusBanner';
