/**
 * 标准开关（role=switch）：全设置页共用，替换各页面自己实现的 className。
 */
interface Props {
  on: boolean;
  onChange: (next: boolean) => void;
  disabled?: boolean;
  title?: string;
}

export default function Switch({ on, onChange, disabled, title }: Props) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      className={`ss-switch${on ? ' is-on' : ''}`}
      title={title}
      disabled={disabled}
      onClick={() => onChange(!on)}
    >
      <span className="ss-switch__knob" />
    </button>
  );
}
