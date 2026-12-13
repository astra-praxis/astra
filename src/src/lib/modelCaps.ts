/**
 * 模型能力的读取工具（纯函数）
 *
 * 能力来自后端：`list_providers` 返回每个候选模型的能力（字典推导 + TOML
 * 内联表覆盖后的结果）。前端只做三件事：
 * - 取当前选中模型的能力（视觉门控 / 思考胶囊 / 上下文展示）
 * - 上下文窗口 → 自动压缩阈值（用户填 0 时按 75% 推导）
 */
import type { ModelCaps, ProviderConfig } from '@/stores/chatToolbar';

/** 找当前生效模型的能力：优先显式选择的模型，其次 provider 的默认模型。 */
export function activeModelCaps(
  providers: ProviderConfig[],
  providerId: string | null,
  modelName: string | null,
): ModelCaps | null {
  const provider = providers.find((p) => p.id === providerId);
  if (!provider) return null;
  const model = modelName ?? provider.active_model;
  if (!model) return null;
  return provider.models.find((m) => m.id === model) ?? null;
}

/** 自动压缩阈值：用户显式填了就用；填 0 = 跟随模型上下文（75%）。 */
export function effectiveAutoCompact(userValue: number, caps: ModelCaps | null): number {
  if (userValue > 0) return userValue;
  return Math.round((caps?.context_window ?? 128_000) * 0.75);
}

/** 上下文窗口的人读格式：128k / 1M */
export function formatContextWindow(tokens: number): string {
  if (tokens >= 1_000_000) {
    const m = tokens / 1_000_000;
    return `${Number.isInteger(m) ? m : m.toFixed(1)}M`;
  }
  return `${Math.round(tokens / 1000)}k`;
}
