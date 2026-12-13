/**
 * 设置分组：一个圆角细线容器，行与行之间由极浅分割线连接。
 * 一个分类下最多 2~3 个 Group，Group 之间留 28px 呼吸。
 */
import type { ReactNode } from 'react';

interface Props {
  /** 分组小标题（可省略：紧跟页头时不需要重复） */
  title?: string;
  desc?: string;
  children: ReactNode;
}

export default function SettingGroup({ title, desc, children }: Props) {
  return (
    <section className="ss-group">
      {(title || desc) && (
        <header className="ss-group__head">
          {title && <h3>{title}</h3>}
          {desc && <p>{desc}</p>}
        </header>
      )}
      <div className="ss-group__body">{children}</div>
    </section>
  );
}
