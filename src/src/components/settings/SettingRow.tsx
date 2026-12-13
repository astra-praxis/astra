/**
 * 设置行契约
 *
 * - 默认（左文右控）：标题 + 一行浅色说明在左，控件固定宽度在右
 *   （Switch / Select 200px / 短 Input 260px / 次级按钮）。
 * - `stacked`：控件换到说明下方占满行宽 —— 只允许路径列表、主题网格、
 *   多字段组合这类「宽控件」使用。
 */
import type { ReactNode } from 'react';

interface Props {
  title: string;
  desc?: string;
  /** 控件宽度档位：switch | select | input | button；stacked 时忽略 */
  width?: 'switch' | 'select' | 'input' | 'button';
  stacked?: boolean;
  children: ReactNode;
}

export default function SettingRow({
  title,
  desc,
  width = 'switch',
  stacked = false,
  children,
}: Props) {
  return (
    <div className={`ss-row${stacked ? ' is-stacked' : ''}`}>
      <div className="ss-row__text">
        <span className="ss-row__title">{title}</span>
        {desc && <span className="ss-row__desc">{desc}</span>}
      </div>
      <div className={`ss-row__control is-${width}`}>{children}</div>
    </div>
  );
}
