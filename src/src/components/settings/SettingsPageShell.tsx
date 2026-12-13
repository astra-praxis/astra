/**
 * 设置中心统一外壳（全 6 类共用）
 *
 * 只负责三件事：页头（标题 18px + 一行浅色说明）、内容最大宽度、右侧主操作槽。
 * 版式只有 3 种：
 * - form   普通表单流，max-width 680px
 * - wide   带列表/日志的分类，max-width 860px
 * - master 唯一的主从面板（models），max-width 960px
 */
import type { ReactNode } from 'react';
import type { SettingsLayout } from './types';

interface Props {
  title: string;
  desc: string;
  layout?: SettingsLayout;
  /** 页头右侧：分段 Tab / 主操作按钮（每屏最多 1 个主色按钮） */
  actions?: ReactNode;
  children: ReactNode;
}

export default function SettingsPageShell({
  title,
  desc,
  layout = 'form',
  actions,
  children,
}: Props) {
  return (
    <div className={`ss-shell is-${layout}`}>
      <header className="ss-header">
        <div className="ss-header__text">
          <h2>{title}</h2>
          <p>{desc}</p>
        </div>
        {actions && <div className="ss-header__actions">{actions}</div>}
      </header>
      <div className="ss-body">{children}</div>
    </div>
  );
}
