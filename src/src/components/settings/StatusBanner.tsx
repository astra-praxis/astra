/**
 * 状态横条（remote / serve 复用）
 *
 * 一行高度、浅色底、左侧状态点 + 文案，右侧动作按钮。
 * 只用于「当前状态 + 与该状态直接相关的动作」，不承载表单。
 */
import type { ReactNode } from 'react';

export type StatusTone = 'on' | 'off' | 'warn';

interface Props {
  tone: StatusTone;
  label: ReactNode;
  /** 补充说明（可选，12px 浅色） */
  desc?: ReactNode;
  actions?: ReactNode;
}

export default function StatusBanner({ tone, label, desc, actions }: Props) {
  return (
    <div className={`ss-status is-${tone}`} role="status">
      <span className="ss-status__dot" />
      <div className="ss-status__text">
        <span className="ss-status__label">{label}</span>
        {desc && <span className="ss-status__desc">{desc}</span>}
      </div>
      {actions && <div className="ss-status__actions">{actions}</div>}
    </div>
  );
}
