/**
 * Astra 星仪多核插画（空状态 / 品牌视觉核心）
 *
 * 设计语言：「精密星仪 × 多 Agent 协作轨道」
 * - 外圈精密刻度环与双层异步遥测弧，呼应 Astra（星辰）与精密工程工具感
 * - 双倾斜 3D 轨道 + 三颗协作节点卫星，象征主核与多 Agent 协同运转
 * - 中心透光晶球内嵌四芒星仪核心，具备立体高光与边缘折射光
 * - 全部配色由 OrbArt.scss 内部的 --orb-* 令牌派生自全局主题变量，亮/暗模式与各 Agent 主题均保持高质感对比
 * - 动画仅操作 transform / opacity（GPU 合成层友好），完整遵循 prefers-reduced-motion
 */
import { useId } from 'react';
import './OrbArt.scss';

export interface OrbArtProps {
  /** 渲染尺寸（正方形，px），默认 128 */
  size?: number;
  className?: string;
  /** 是否启用动效，默认 true */
  animated?: boolean;
}

// 外圈 12 个精密刻度（每 30° 一格，0°/90°/180°/270° 为主轴长刻度）
const DIAL_TICKS = Array.from({ length: 12 }, (_, idx) => {
  const deg = idx * 30;
  const rad = (deg * Math.PI) / 180;
  const isCardinal = idx % 3 === 0;
  const rOuter = 86;
  const rInner = isCardinal ? 79.5 : 82.5;
  return {
    key: deg,
    isCardinal,
    x1: +(100 + rInner * Math.cos(rad)).toFixed(2),
    y1: +(100 + rInner * Math.sin(rad)).toFixed(2),
    x2: +(100 + rOuter * Math.cos(rad)).toFixed(2),
    y2: +(100 + rOuter * Math.sin(rad)).toFixed(2),
  };
});

export default function OrbArt({
  size = 128,
  className = '',
  animated = true,
}: OrbArtProps) {
  const uid = useId();
  const id = uid.replace(/[^a-zA-Z0-9_-]/g, '');

  const auraGrad = `orb-aura-${id}`;
  const orbGrad = `orb-sphere-${id}`;
  const rimGrad = `orb-rim-${id}`;
  const orbitGradA = `orb-orbit-a-${id}`;
  const orbitGradB = `orb-orbit-b-${id}`;
  const starLightGrad = `orb-star-l-${id}`;
  const starShadeGrad = `orb-star-s-${id}`;
  const coreHaloGrad = `orb-core-halo-${id}`;

  return (
    <svg
      className={`orbart${animated ? '' : ' is-static'}${className ? ` ${className}` : ''}`}
      width={size}
      height={size}
      viewBox="0 0 200 200"
      fill="none"
      role="img"
      aria-label="Astra"
    >
      <defs>
        {/* 1. 背景柔光星云 */}
        <radialGradient id={auraGrad} cx="50%" cy="50%" r="50%">
          <stop offset="0%" style={{ stopColor: 'var(--orb-aura-inner)', stopOpacity: 0.52 }} />
          <stop offset="52%" style={{ stopColor: 'var(--orb-aura-mid)', stopOpacity: 0.18 }} />
          <stop offset="100%" style={{ stopColor: 'var(--orb-aura-mid)', stopOpacity: 0 }} />
        </radialGradient>

        {/* 2. 中心核心柔光底晕 */}
        <radialGradient id={coreHaloGrad} cx="50%" cy="50%" r="50%">
          <stop offset="0%" style={{ stopColor: 'var(--orb-core-bright)', stopOpacity: 0.45 }} />
          <stop offset="65%" style={{ stopColor: 'var(--orb-core-mid)', stopOpacity: 0.14 }} />
          <stop offset="100%" style={{ stopColor: 'var(--orb-core-mid)', stopOpacity: 0 }} />
        </radialGradient>

        {/* 3. 中心透光晶球：左上天青亮部 → 靛蓝主色 → 深邃蓝紫暗部 */}
        <radialGradient id={orbGrad} cx="32%" cy="28%" r="76%">
          <stop offset="0%" style={{ stopColor: 'var(--orb-core-bright)' }} />
          <stop offset="48%" style={{ stopColor: 'var(--orb-core-mid)' }} />
          <stop offset="100%" style={{ stopColor: 'var(--orb-core-deep)' }} />
        </radialGradient>

        {/* 4. 晶球边缘折射高光描边 */}
        <linearGradient id={rimGrad} x1="20%" y1="12%" x2="84%" y2="88%">
          <stop offset="0%" style={{ stopColor: 'var(--orb-specular)', stopOpacity: 0.92 }} />
          <stop offset="45%" style={{ stopColor: 'var(--orb-core-bright)', stopOpacity: 0.35 }} />
          <stop offset="100%" style={{ stopColor: 'var(--orb-specular)', stopOpacity: 0.6 }} />
        </linearGradient>

        {/* 5. 倾斜轨道 A / B：明暗渐变营造前后景深 */}
        <linearGradient id={orbitGradA} x1="0%" y1="20%" x2="100%" y2="80%">
          <stop offset="0%" style={{ stopColor: 'var(--orb-orbit-accent)', stopOpacity: 0.85 }} />
          <stop offset="50%" style={{ stopColor: 'var(--orb-orbit-muted)', stopOpacity: 0.16 }} />
          <stop offset="100%" style={{ stopColor: 'var(--orb-orbit-bright)', stopOpacity: 0.72 }} />
        </linearGradient>

        <linearGradient id={orbitGradB} x1="100%" y1="15%" x2="0%" y2="85%">
          <stop offset="0%" style={{ stopColor: 'var(--orb-orbit-bright)', stopOpacity: 0.72 }} />
          <stop offset="50%" style={{ stopColor: 'var(--orb-orbit-muted)', stopOpacity: 0.14 }} />
          <stop offset="100%" style={{ stopColor: 'var(--orb-orbit-accent)', stopOpacity: 0.6 }} />
        </linearGradient>

        {/* 6. 中心四芒星：受光面与背光面双色立体切面 */}
        <linearGradient id={starLightGrad} x1="20%" y1="10%" x2="80%" y2="90%">
          <stop offset="0%" style={{ stopColor: 'var(--orb-star-light)' }} />
          <stop offset="100%" style={{ stopColor: 'var(--orb-star-mid)' }} />
        </linearGradient>

        <linearGradient id={starShadeGrad} x1="0%" y1="0%" x2="100%" y2="100%">
          <stop offset="0%" style={{ stopColor: 'var(--orb-star-mid)' }} />
          <stop offset="100%" style={{ stopColor: 'var(--orb-star-shade)' }} />
        </linearGradient>
      </defs>

      {/* Layer 1: 环境呼吸光晕 */}
      <circle className="orbart__aura" cx="100" cy="100" r="88" fill={`url(#${auraGrad})`} />

      {/* Layer 2: 精密星仪外刻度盘（超慢速顺时针旋转） */}
      <g className="orbart__dial">
        <circle className="orbart__dial-ring" cx="100" cy="100" r="83" />
        {DIAL_TICKS.map((tk) => (
          <line
            key={tk.key}
            className={tk.isCardinal ? 'orbart__tick is-cardinal' : 'orbart__tick'}
            x1={tk.x1}
            y1={tk.y1}
            x2={tk.x2}
            y2={tk.y2}
          />
        ))}
      </g>

      {/* Layer 3: 内层非对称遥测断弧（逆时针慢旋） */}
      <g className="orbart__telemetry">
        <circle className="orbart__arc orbart__arc--outer" cx="100" cy="100" r="68" />
        <circle className="orbart__arc orbart__arc--inner" cx="100" cy="100" r="54" />
      </g>

      {/* Layer 4: 双倾斜 3D 轨道平面 */}
      <g className="orbart__planes">
        <ellipse
          className="orbart__plane orbart__plane--a"
          cx="100"
          cy="100"
          rx="76"
          ry="26"
          stroke={`url(#${orbitGradA})`}
          transform="rotate(-26 100 100)"
        />
        <ellipse
          className="orbart__plane orbart__plane--b"
          cx="100"
          cy="100"
          rx="72"
          ry="24"
          stroke={`url(#${orbitGradB})`}
          transform="rotate(28 100 100)"
        />
      </g>

      {/* Layer 5: 中心悬浮星核（玻璃晶球 + 折射边 + 四芒星仪） */}
      <g className="orbart__core-group">
        <circle className="orbart__core-halo" cx="100" cy="100" r="44" fill={`url(#${coreHaloGrad})`} />

        {/* 晶球主体 */}
        <circle className="orbart__sphere" cx="100" cy="100" r="32" fill={`url(#${orbGrad})`} />
        <circle
          className="orbart__sphere-rim"
          cx="100"
          cy="100"
          r="31.3"
          stroke={`url(#${rimGrad})`}
        />

        {/* 左上玻璃高光与右下内反射弧 */}
        <ellipse
          className="orbart__specular"
          cx="88"
          cy="86"
          rx="11"
          ry="5.5"
          transform="rotate(-32 88 86)"
        />
        <path
          className="orbart__inner-arc"
          d="M 81 118 A 24 24 0 0 0 119 112"
        />

        {/* 精密内圈准星环 */}
        <circle className="orbart__reticle" cx="100" cy="100" r="19" />

        {/* 四芒星仪（双切面立体光影） */}
        <g className="orbart__star">
          {/* 完整星体受光面 */}
          <path
            d="M 100 79 C 101.6 93 107 98.4 121 100 C 107 101.6 101.6 107 100 121 C 98.4 107 93 101.6 79 100 C 93 98.4 98.4 93 100 79 Z"
            fill={`url(#${starLightGrad})`}
          />
          {/* 右下半区背光切面，增强棱镜立体感 */}
          <path
            d="M 100 79 C 101.6 93 107 98.4 121 100 C 107 101.6 101.6 107 100 121 L 100 100 Z"
            fill={`url(#${starShadeGrad})`}
            opacity="0.45"
          />
          {/* 中心脉冲核点 */}
          <circle className="orbart__nucleus" cx="100" cy="100" r="2.6" />
        </g>
      </g>

      {/* Layer 6: 多 Agent 协作卫星节点（三轨道不同速度与方向） */}
      <g className="orbart__orbit orbart__orbit--primary">
        <circle className="orbart__node-halo" cx="100" cy="32" r="7.5" />
        <circle className="orbart__node orbart__node--primary" cx="100" cy="32" r="3.6" />
      </g>

      <g className="orbart__orbit orbart__orbit--secondary">
        <circle className="orbart__node-halo orbart__node-halo--soft" cx="154" cy="100" r="6" />
        <circle className="orbart__node orbart__node--secondary" cx="154" cy="100" r="2.8" />
      </g>

      <g className="orbart__orbit orbart__orbit--tertiary">
        <circle className="orbart__node orbart__node--tertiary" cx="100" cy="183" r="2.2" />
      </g>

      {/* Layer 7: 四角微光星点（非对称黄金构图，错峰闪烁） */}
      <path
        className="orbart__glint orbart__glint--1"
        d="M 32 52 Q 33.4 58.6 40 60 Q 33.4 61.4 32 68 Q 30.6 61.4 24 60 Q 30.6 58.6 32 52 Z"
      />
      <path
        className="orbart__glint orbart__glint--2"
        d="M 166 132 Q 167 137 172 138 Q 167 139 166 144 Q 165 139 160 138 Q 165 137 166 132 Z"
      />
      <path
        className="orbart__glint orbart__glint--3"
        d="M 154 34 Q 154.8 38.2 159 39 Q 154.8 39.8 154 44 Q 153.2 39.8 149 39 Q 153.2 38.2 154 34 Z"
      />
      <circle className="orbart__glint orbart__glint--dot" cx="44" cy="148" r="1.6" />
    </svg>
  );
}
