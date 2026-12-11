/**
 * 24 节气场景表（数据驱动）。
 *
 * 一个引擎（SeasonCanvas）+ 24 份 SceneSpec：
 * - particle：粒子形态 / 数量 / 尺寸 / 速度 / 漂移 / 风
 * - accumulation：堆积物（雪 / 落叶 / 水）
 * - overlay：覆盖层（霜 / 雾 / 露 / 光 / 夜 / 风 / 闪电）
 * - palette：粒子与光晕颜色
 *
 * 新增/调整某个节气只需要改这里的对象，不写新动画代码。
 */

export type SeasonId = 'spring' | 'summer' | 'autumn' | 'winter';

export type ParticleKind =
  | 'snow'
  | 'rain'
  | 'petal'
  | 'leaf'
  | 'firefly'
  | 'pollen'
  | 'seed'
  | 'droplet'
  | 'ember'
  | 'star'
  | 'dust';

export type OverlayKind =
  | 'frost'
  | 'ice-side'
  | 'haze'
  | 'dew'
  | 'rays'
  | 'night'
  | 'wind'
  | 'lightning'
  | 'none';

export type Material = 'snow' | 'leaf' | 'water' | 'none';

export interface ParticleSpec {
  kind: ParticleKind;
  count: number;
  /** 尺寸范围 [min, max] px */
  size: [number, number];
  /** 纵向速度 px/s：正=下落，负=上升 */
  speed: [number, number];
  /** 水平摆动幅度 px/s */
  drift: number;
  /** 基础横向风速 px/s（正=向右） */
  wind?: number;
  /** 拖尾长度 px（雨/余烬） */
  trail?: number;
  /** 闪烁（萤火/星星） */
  twinkle?: boolean;
}

export interface AccumSpec {
  material: Material;
  maxHeight: number;
  gain: number;
  melt: number;
}

export interface SceneSpec {
  id: string;
  name: string;
  season: SeasonId;
  particle: ParticleSpec;
  palette: { particle: string; glow?: string };
  accumulation?: AccumSpec;
  overlay: OverlayKind;
  /** 覆盖层基础强度 0–1（默认 1），用来区分同一类覆盖层的程度 */
  overlayStrength?: number;
  /** 覆盖层主色（霜 / 冰的描边与内发光） */
  overlayTint?: string;
}

const C = {
  snow: 'rgba(255, 255, 255, 0.92)',
  rain: 'rgba(178, 210, 255, 0.55)',
  petal: 'rgba(255, 178, 196, 0.92)',
  petalPale: 'rgba(255, 218, 226, 0.9)',
  leafGold: 'rgba(214, 160, 72, 0.92)',
  leafRed: 'rgba(196, 96, 64, 0.92)',
  firefly: 'rgba(196, 255, 150, 0.95)',
  pollen: 'rgba(255, 236, 170, 0.72)',
  seed: 'rgba(244, 244, 234, 0.85)',
  droplet: 'rgba(184, 222, 255, 0.8)',
  ember: 'rgba(255, 168, 92, 0.95)',
  star: 'rgba(255, 255, 255, 0.9)',
  dust: 'rgba(232, 222, 190, 0.38)',
};

const SNOW_ACCUM: AccumSpec = { material: 'snow', maxHeight: 16, gain: 0.6, melt: 0.5 };
const LEAF_ACCUM: AccumSpec = { material: 'leaf', maxHeight: 10, gain: 0.5, melt: 0.2 };

/** 按公历顺序（小寒 → 冬至）排列，便于当前节气解析 */
/**
 * 说明：节气 name 是**数据自带的中文兜底**，界面不直接显示；
 * 渲染按 id 取词 `settings.season.term.<id>`，季节按 `settings.season.season-<season>`。
 */
export const SOLAR_TERMS: SceneSpec[] = [
  // ===== 春 =====
  {
    id: 'lichun',
    name: '立春',
    season: 'spring',
    particle: { kind: 'pollen', count: 48, size: [0.8, 1.8], speed: [-3, -10], drift: 12, wind: 8 },
    palette: { particle: C.pollen },
    overlay: 'haze',
  },
  {
    id: 'yushui',
    name: '雨水',
    season: 'spring',
    particle: { kind: 'rain', count: 90, size: [0.6, 1.1], speed: [180, 260], drift: 0, wind: -26, trail: 12 },
    palette: { particle: C.rain },
    overlay: 'dew',
  },
  {
    id: 'jingzhe',
    name: '惊蛰',
    season: 'spring',
    particle: { kind: 'rain', count: 78, size: [0.7, 1.2], speed: [160, 240], drift: 0, wind: -18, trail: 10 },
    palette: { particle: C.rain },
    overlay: 'lightning',
  },
  {
    id: 'chunfen',
    name: '春分',
    season: 'spring',
    particle: { kind: 'petal', count: 46, size: [2, 3.6], speed: [18, 40], drift: 20 },
    palette: { particle: C.petal },
    overlay: 'rays',
  },
  {
    id: 'qingming',
    name: '清明',
    season: 'spring',
    particle: { kind: 'seed', count: 58, size: [1, 2.2], speed: [8, 22], drift: 26 },
    palette: { particle: C.seed },
    overlay: 'haze',
  },
  {
    id: 'guyu',
    name: '谷雨',
    season: 'spring',
    particle: { kind: 'rain', count: 104, size: [0.7, 1.3], speed: [140, 220], drift: 0, wind: -10, trail: 8 },
    palette: { particle: C.rain },
    overlay: 'haze',
  },

  // ===== 夏 =====
  {
    id: 'lixia',
    name: '立夏',
    season: 'summer',
    particle: { kind: 'seed', count: 40, size: [1, 2.2], speed: [-8, -22], drift: 16 },
    palette: { particle: C.seed },
    overlay: 'rays',
  },
  {
    id: 'xiaoman',
    name: '小满',
    season: 'summer',
    particle: { kind: 'dust', count: 56, size: [0.8, 1.6], speed: [2, 8], drift: 16, wind: 14 },
    palette: { particle: C.dust },
    overlay: 'haze',
  },
  {
    id: 'mangzhong',
    name: '芒种',
    season: 'summer',
    particle: { kind: 'firefly', count: 42, size: [1.2, 2.2], speed: [1, 6], drift: 28, twinkle: true },
    palette: { particle: C.firefly, glow: 'rgba(160, 255, 120, 0.35)' },
    overlay: 'night',
  },
  {
    id: 'xiazhi',
    name: '夏至',
    season: 'summer',
    particle: { kind: 'dust', count: 60, size: [0.8, 1.8], speed: [-6, -18], drift: 10 },
    palette: { particle: 'rgba(255, 246, 210, 0.5)' },
    overlay: 'rays',
  },
  {
    id: 'xiaoshu',
    name: '小暑',
    season: 'summer',
    particle: { kind: 'dust', count: 50, size: [0.7, 1.5], speed: [-14, -30], drift: 8 },
    palette: { particle: 'rgba(255, 228, 180, 0.4)' },
    overlay: 'haze',
  },
  {
    id: 'dashu',
    name: '大暑',
    season: 'summer',
    particle: { kind: 'ember', count: 40, size: [1, 2], speed: [-20, -44], drift: 6, trail: 3 },
    palette: { particle: C.ember, glow: 'rgba(255, 120, 60, 0.35)' },
    overlay: 'haze',
  },

  // ===== 秋 =====
  {
    id: 'liqiu',
    name: '立秋',
    season: 'autumn',
    particle: { kind: 'leaf', count: 30, size: [2, 3.6], speed: [20, 42], drift: 16 },
    palette: { particle: C.leafGold },
    accumulation: LEAF_ACCUM,
    overlay: 'rays',
  },
  {
    id: 'chushu',
    name: '处暑',
    season: 'autumn',
    particle: { kind: 'leaf', count: 28, size: [2, 3.8], speed: [24, 48], drift: 12, wind: 16 },
    palette: { particle: C.leafGold },
    accumulation: LEAF_ACCUM,
    overlay: 'haze',
  },
  {
    id: 'bailu',
    name: '白露',
    season: 'autumn',
    particle: { kind: 'droplet', count: 36, size: [1, 2.2], speed: [30, 70], drift: 2, trail: 2 },
    palette: { particle: C.droplet },
    overlay: 'dew',
  },
  {
    id: 'qiufen',
    name: '秋分',
    season: 'autumn',
    particle: { kind: 'leaf', count: 36, size: [2, 4], speed: [18, 40], drift: 20 },
    palette: { particle: C.leafRed },
    accumulation: LEAF_ACCUM,
    overlay: 'rays',
  },
  {
    id: 'hanlu',
    name: '寒露',
    season: 'autumn',
    particle: { kind: 'droplet', count: 30, size: [1, 2.2], speed: [26, 60], drift: 2, trail: 2 },
    palette: { particle: C.droplet },
    overlay: 'frost',
    overlayStrength: 0.35,
    overlayTint: '#bfe4ff',
  },
  {
    id: 'shuangjiang',
    name: '霜降',
    season: 'autumn',
    particle: { kind: 'leaf', count: 26, size: [2, 3.8], speed: [20, 44], drift: 12 },
    palette: { particle: C.leafGold },
    accumulation: LEAF_ACCUM,
    overlay: 'frost',
    overlayStrength: 0.6,
    overlayTint: '#b6dcff',
  },

  // ===== 冬 =====
  {
    id: 'lidong',
    name: '立冬',
    season: 'winter',
    particle: { kind: 'snow', count: 52, size: [0.8, 1.8], speed: [14, 34], drift: 8 },
    palette: { particle: C.snow },
    accumulation: SNOW_ACCUM,
    overlay: 'frost',
    overlayStrength: 0.45,
    overlayTint: '#bfe4ff',
  },
  {
    id: 'xiaoxue',
    name: '小雪',
    season: 'winter',
    particle: { kind: 'snow', count: 80, size: [0.8, 2], speed: [14, 40], drift: 10 },
    palette: { particle: C.snow },
    accumulation: SNOW_ACCUM,
    overlay: 'frost',
    overlayStrength: 0.65,
    overlayTint: '#b8ddff',
  },
  {
    id: 'daxue',
    name: '大雪',
    season: 'winter',
    particle: { kind: 'snow', count: 120, size: [1, 2.4], speed: [18, 48], drift: 6, wind: 6 },
    palette: { particle: C.snow },
    accumulation: { ...SNOW_ACCUM, maxHeight: 22 },
    overlay: 'ice-side',
    overlayStrength: 0.9,
    overlayTint: '#a7d4ff',
  },
  {
    id: 'dongzhi',
    name: '冬至',
    season: 'winter',
    particle: { kind: 'snow', count: 70, size: [0.8, 2], speed: [12, 32], drift: 8 },
    palette: { particle: C.snow },
    accumulation: SNOW_ACCUM,
    overlay: 'night',
    overlayStrength: 0.8,
  },
  {
    id: 'xiaohan',
    name: '小寒',
    season: 'winter',
    particle: { kind: 'snow', count: 92, size: [0.9, 2.2], speed: [18, 46], drift: 4, wind: 26 },
    palette: { particle: C.snow },
    accumulation: SNOW_ACCUM,
    overlay: 'wind',
    overlayStrength: 0.7,
    overlayTint: '#cfe8ff',
  },
  {
    id: 'dahan',
    name: '大寒',
    season: 'winter',
    particle: { kind: 'snow', count: 140, size: [1, 2.6], speed: [24, 58], drift: 3, wind: 34 },
    palette: { particle: C.snow },
    accumulation: { ...SNOW_ACCUM, maxHeight: 24 },
    overlay: 'ice-side',
    overlayStrength: 1,
    overlayTint: '#9ccbff',
  },
];

const BY_ID = new Map(SOLAR_TERMS.map((t) => [t.id, t]));

export const SEASON_LABEL: Record<SeasonId, string> = {
  spring: '春',
  summer: '夏',
  autumn: '秋',
  winter: '冬',
};

/** 节气近似起始日（月/日，逐年误差约 1 天，足够用作氛围切换） */
const TERM_START: Array<[string, number, number]> = [
  ['xiaohan', 1, 5],
  ['dahan', 1, 20],
  ['lichun', 2, 4],
  ['yushui', 2, 19],
  ['jingzhe', 3, 5],
  ['chunfen', 3, 20],
  ['qingming', 4, 4],
  ['guyu', 4, 20],
  ['lixia', 5, 5],
  ['xiaoman', 5, 21],
  ['mangzhong', 6, 5],
  ['xiazhi', 6, 21],
  ['xiaoshu', 7, 7],
  ['dashu', 7, 22],
  ['liqiu', 8, 7],
  ['chushu', 8, 23],
  ['bailu', 9, 7],
  ['qiufen', 9, 22],
  ['hanlu', 10, 8],
  ['shuangjiang', 10, 23],
  ['lidong', 11, 7],
  ['xiaoxue', 11, 22],
  ['daxue', 12, 7],
  ['dongzhi', 12, 21],
];

/** 当前节气 id（以近似起始日判定；1/5 之前算上一年冬至） */
export function currentTermId(date: Date = new Date()): string {
  const m = date.getMonth() + 1;
  const d = date.getDate();
  let current = 'dongzhi';
  for (const [id, tm, td] of TERM_START) {
    if (m > tm || (m === tm && d >= td)) current = id;
    else break;
  }
  return current;
}

/** 解析当前应使用的场景；off 返回 null */
export function resolveScene(mode: string): SceneSpec | null {
  if (mode === 'off') return null;
  if (mode === 'auto') return BY_ID.get(currentTermId()) ?? SOLAR_TERMS[0];
  return BY_ID.get(mode) ?? null;
}

export function termName(id: string): string {
  return BY_ID.get(id)?.name ?? id;
}
