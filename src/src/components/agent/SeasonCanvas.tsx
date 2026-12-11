/**
 * 节气场景引擎（数据驱动）：24 节气共用一套粒子/堆积/覆盖层实现。
 * - canvas：按 SceneSpec 渲染粒子，落到对话框顶边堆积
 * - overlay：DOM 覆盖层，按 --scene-level（0–1）驱动霜/雾/光/夜/风强度
 *
 * 性能：单 rAF、DPR 上限 2、粒子数由 spec 控制；prefers-reduced-motion 下只画静态帧。
 */
import { useEffect, useMemo, useRef } from 'react';
import { resolveScene, type SceneSpec } from '@/lib/seasonScenes';
import { useSeasonSceneStore } from '@/stores/seasonScene';
import './SeasonCanvas.scss';

interface P {
  x: number;
  y: number;
  vx: number;
  vy: number;
  size: number;
  rot: number;
  rotV: number;
  phase: number;
}

const BUCKETS = 120;
const rand = (a: number, b: number) => a + Math.random() * (b - a);

export default function SeasonCanvas() {
  const mode = useSeasonSceneStore((s) => s.mode);
  const spec = useMemo(() => resolveScene(mode), [mode]);

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const overlayRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!spec) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const reduce =
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches;

    const ps = spec.particle;
    const accum = spec.accumulation;

    let w = 1;
    let h = 1;
    let dpr = 1;
    let particles: P[] = [];
    const pile = new Float32Array(BUCKETS);
    let running = true;
    let raf = 0;
    let last = 0;
    let level = 0;
    let applied = -1;

    const taper = (i: number) => {
      const t = i / (BUCKETS - 1);
      const d = Math.min(t, 1 - t);
      return Math.min(1, d / 0.1);
    };

    const resize = () => {
      const rect = canvas.getBoundingClientRect();
      dpr = Math.min(window.devicePixelRatio || 1, 2);
      w = Math.max(1, rect.width);
      h = Math.max(1, rect.height);
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    };

    const spawn = (initial: boolean): P => {
      const vy = rand(ps.speed[0], ps.speed[1]);
      const rising = vy < 0;
      const y = initial
        ? Math.random() * h
        : rising
          ? h + Math.random() * h * 0.3
          : -Math.random() * h * 0.7;
      return {
        x: Math.random() * w,
        y,
        vx: ps.wind ?? 0,
        vy,
        size: rand(ps.size[0], ps.size[1]),
        rot: Math.random() * Math.PI * 2,
        rotV: (Math.random() - 0.5) * 2.4,
        phase: Math.random() * Math.PI * 2,
      };
    };

    const bucketOf = (x: number) =>
      Math.max(0, Math.min(BUCKETS - 1, Math.floor((x / w) * BUCKETS)));

    // 安息角松弛：相邻桶位高差超过阈值时向两侧滑落，消除尖峰与锯齿
    const relaxPile = () => {
      if (!accum) return;
      const maxSlope = accum.material === 'water' ? 0.15 : 0.85;
      const rate = 0.25;
      for (let i = 0; i < BUCKETS - 1; i++) {
        const diff = pile[i] - pile[i + 1];
        if (Math.abs(diff) > maxSlope) {
          const delta = (Math.abs(diff) - maxSlope) * rate;
          if (diff > 0) {
            pile[i] -= delta;
            pile[i + 1] += delta;
          } else {
            pile[i + 1] -= delta;
            pile[i] += delta;
          }
        }
      }
    };

    // 落地扩散：按权重分配到左右各 2 个桶位，避免单点隆起
    const depositSnow = (x: number, amount: number) => {
      if (!accum) return;
      const center = bucketOf(x);
      const weights = [0.15, 0.25, 0.4, 0.25, 0.15];
      for (let o = -2; o <= 2; o++) {
        const idx = center + o;
        if (idx >= 0 && idx < BUCKETS) {
          pile[idx] = Math.min(accum.maxHeight, pile[idx] + amount * weights[o + 2]);
        }
      }
    };

    const drawGround = () => {
      if (!accum) return;
      const step = w / (BUCKETS - 1);

      // 预计算平滑后的高度点
      const pts: { x: number; y: number }[] = [];
      for (let i = 0; i < BUCKETS; i++) {
        const hgt = pile[i] * taper(i);
        // 轻微起伏，避免雪面像一条直尺线（小于 1px，不影响碰撞）
        const wobble = hgt > 0.6 ? Math.sin(i * 0.7) * 0.9 : 0;
        pts.push({ x: i * step, y: h - hgt - wobble });
      }

      // 相邻中点作为控制点的二次贝塞尔曲线（当前点已定位到 pts[0]）
      const buildTop = () => {
        for (let i = 0; i < pts.length - 1; i++) {
          const xc = (pts[i].x + pts[i + 1].x) * 0.5;
          const yc = (pts[i].y + pts[i + 1].y) * 0.5;
          ctx.quadraticCurveTo(pts[i].x, pts[i].y, xc, yc);
        }
        const last = pts[pts.length - 1];
        ctx.lineTo(last.x, last.y);
      };

      ctx.beginPath();
      ctx.moveTo(0, h);
      ctx.lineTo(pts[0].x, pts[0].y);
      buildTop();
      ctx.lineTo(w, h);
      ctx.closePath();

      if (accum.material === 'water') {
        ctx.fillStyle = 'rgba(170, 212, 255, 0.22)';
        ctx.fill();
        return;
      }

      // 主体渐变：偏冷的蓝白，保证在纯白对话框上也能看见体积
      const g = ctx.createLinearGradient(0, h - accum.maxHeight - 6, 0, h);
      if (accum.material === 'snow') {
        g.addColorStop(0, 'rgba(248, 252, 255, 0.96)');
        g.addColorStop(0.55, 'rgba(226, 241, 255, 0.93)');
        g.addColorStop(1, 'rgba(178, 212, 246, 0.86)');
      } else {
        g.addColorStop(0, 'rgba(218, 165, 82, 0.94)');
        g.addColorStop(1, 'rgba(148, 96, 44, 0.72)');
      }
      // 柔和冷色投影代替白色描边：与对话框拉开层次，不出现硬白线
      ctx.save();
      if (accum.material === 'snow') {
        ctx.shadowColor = 'rgba(120, 170, 225, 0.35)';
        ctx.shadowBlur = 5;
        ctx.shadowOffsetY = 2;
      }
      ctx.fillStyle = g;
      ctx.fill();
      ctx.restore();
    };

    const drawParticle = (p: P) => {
      const color = spec.palette.particle;
      const glow = spec.palette.glow;
      ctx.save();
      switch (ps.kind) {
        case 'rain': {
          const len = ps.trail ?? 10;
          const slant = (ps.wind ?? 0) * 0.06;
          ctx.strokeStyle = color;
          ctx.lineWidth = p.size;
          ctx.lineCap = 'round';
          ctx.beginPath();
          ctx.moveTo(p.x, p.y);
          ctx.lineTo(p.x + slant, p.y - len);
          ctx.stroke();
          break;
        }
        case 'petal':
        case 'leaf': {
          ctx.translate(p.x, p.y);
          ctx.rotate(p.rot);
          ctx.fillStyle = color;
          ctx.beginPath();
          ctx.ellipse(0, 0, p.size * 1.7, p.size * 0.85, 0, 0, Math.PI * 2);
          ctx.fill();
          break;
        }
        case 'firefly':
        case 'star': {
          const tw = ps.twinkle ? 0.5 + 0.5 * Math.sin(p.phase * 2) : 1;
          ctx.globalAlpha = tw;
          ctx.fillStyle = color;
          ctx.beginPath();
          ctx.arc(p.x, p.y, p.size, 0, Math.PI * 2);
          ctx.fill();
          if (glow) {
            ctx.globalAlpha = tw * 0.35;
            ctx.fillStyle = glow;
            ctx.beginPath();
            ctx.arc(p.x, p.y, p.size * 3.2, 0, Math.PI * 2);
            ctx.fill();
          }
          break;
        }
        case 'seed': {
          ctx.strokeStyle = color;
          ctx.fillStyle = color;
          ctx.lineWidth = 0.6;
          ctx.beginPath();
          ctx.arc(p.x, p.y, p.size, 0, Math.PI * 2);
          ctx.fill();
          for (let k = 0; k < 3; k++) {
            const a = p.phase + (k * Math.PI * 2) / 3;
            ctx.beginPath();
            ctx.moveTo(p.x, p.y);
            ctx.lineTo(p.x + Math.cos(a) * p.size * 2.4, p.y + Math.sin(a) * p.size * 2.4);
            ctx.stroke();
          }
          break;
        }
        case 'droplet': {
          ctx.strokeStyle = color;
          ctx.lineWidth = p.size;
          ctx.lineCap = 'round';
          ctx.beginPath();
          ctx.moveTo(p.x, p.y);
          ctx.lineTo(p.x, p.y - p.size * 2.6);
          ctx.stroke();
          break;
        }
        case 'ember': {
          const len = ps.trail ?? 3;
          ctx.strokeStyle = color;
          ctx.lineWidth = p.size * 0.9;
          ctx.lineCap = 'round';
          ctx.beginPath();
          ctx.moveTo(p.x, p.y);
          ctx.lineTo(p.x, p.y + len);
          ctx.stroke();
          if (glow) {
            ctx.globalAlpha = 0.4;
            ctx.fillStyle = glow;
            ctx.beginPath();
            ctx.arc(p.x, p.y, p.size * 2.6, 0, Math.PI * 2);
            ctx.fill();
          }
          break;
        }
        default: {
          ctx.fillStyle = color;
          ctx.beginPath();
          ctx.arc(p.x, p.y, p.size, 0, Math.PI * 2);
          ctx.fill();
          break;
        }
      }
      ctx.restore();
    };

    const applyLevel = () => {
      const scaled = level * (spec.overlayStrength ?? 1);
      if (Math.abs(scaled - applied) <= 0.015) return;
      applied = scaled;
      overlayRef.current?.style.setProperty('--scene-level', scaled.toFixed(3));
    };

    const frame = (now: number) => {
      if (!running) return;
      const dt = last ? Math.min((now - last) / 1000, 0.05) : 0.016;
      last = now;

      ctx.clearRect(0, 0, w, h);

      if (accum) {
        for (let i = 0; i < BUCKETS; i++) {
          if (pile[i] > 0) pile[i] = Math.max(0, pile[i] - dt * accum.melt);
        }
        relaxPile();
      }

      for (let i = 0; i < particles.length; i++) {
        const p = particles[i];
        p.phase += dt * (ps.twinkle ? 3.2 : 1.2);
        p.y += p.vy * dt;
        p.x += (p.vx + Math.sin(p.phase) * ps.drift) * dt;
        p.rot += p.rotV * dt;

        if (p.vy >= 0 && accum) {
          const b = bucketOf(p.x);
          // 略微下沉判定，模拟雪花嵌入雪面而非悬空消失
          const ground = h - pile[b] * taper(b) + p.size * 0.5;
          if (p.y >= ground) {
            depositSnow(p.x, accum.gain);
            particles[i] = spawn(false);
            continue;
          }
        } else if (p.vy > 0 && p.y > h + 12) {
          particles[i] = spawn(false);
          continue;
        } else if (p.vy < 0 && p.y < -12) {
          particles[i] = spawn(false);
          continue;
        }

        if (p.x < -14) p.x = w + 14;
        else if (p.x > w + 14) p.x = -14;

        drawParticle(p);
      }

      drawGround();

      // 有堆积：结冰/覆盖强度随堆积量增长；无堆积：固定中等强度
      if (accum) {
        let sum = 0;
        for (let i = 0; i < BUCKETS; i++) sum += pile[i] * taper(i);
        const target = 0.3 + 0.7 * Math.min(1, sum / BUCKETS / (accum.maxHeight * 0.5));
        level += (target - level) * Math.min(1, dt * 6);
      } else {
        level += (0.6 - level) * Math.min(1, dt * 6);
      }
      applyLevel();

      raf = requestAnimationFrame(frame);
    };

    const drawStatic = () => {
      resize();
      ctx.clearRect(0, 0, w, h);
      if (accum) {
        for (let i = 0; i < BUCKETS; i++) {
          pile[i] = accum.maxHeight * 0.35 * (0.5 + 0.5 * Math.sin(i * 0.65));
        }
      }
      const n = Math.min(18, ps.count);
      for (let i = 0; i < n; i++) {
        const p = spawn(true);
        p.y = Math.random() * h;
        drawParticle(p);
      }
      drawGround();
      level = 0.6;
      applyLevel();
    };

    resize();
    overlayRef.current?.style.setProperty('--scene-tint', spec.overlayTint ?? '#b8ddff');
    if (reduce) {
      drawStatic();
    } else {
      particles = Array.from({ length: ps.count }, () => spawn(true));
      last = 0;
      raf = requestAnimationFrame(frame);
    }

    const ro = new ResizeObserver(() => {
      resize();
      if (reduce) drawStatic();
    });
    ro.observe(canvas);

    return () => {
      running = false;
      cancelAnimationFrame(raf);
      ro.disconnect();
    };
  }, [spec]);

  if (!spec) return null;

  return (
    <>
      <canvas ref={canvasRef} className="season-canvas" aria-hidden="true" />
      <div
        ref={overlayRef}
        className={`season-overlay is-${spec.overlay}`}
        aria-hidden="true"
      />
    </>
  );
}
