/** 设置中心共享类型 */

/** 3 种版式：普通表单 / 宽列表 / 唯一主从（models） */
export type SettingsLayout = 'form' | 'wide' | 'master';

/** 注册表把页头信息与版式作为 props 交给分类组件 */
export interface SectionProps {
  title: string;
  desc: string;
  layout: SettingsLayout;
}
