/**
 * 后端 ChatMessage JSON → 前端条目（纯函数）。
 *
 * 供回退恢复（agent_rewind_to_user_message）等历史回退能力重建会话视图。
 * 内容块形状与 astra-model MessageContent 的 serde 序列化对齐
 * （tag = "type"，snake_case）：text / image / tool_use / tool_result / tool_image。
 *
 * 恢复约束（MULTIMODAL.md §7）：
 * - tool_result 文本与 tool_image 图片都必须还原，不静默丢块；
 * - 不重建工具参数（argsSummary 留空，用户重发时由新的执行产生）；
 * - 工具卡落位在携带其结果的 user 消息处，与实时会话的视觉顺序一致；
 * - 单个块损坏只跳过该块，不影响整条消息渲染。
 */
import { withId, type Entry, type ToolStatus, type UserImage } from '@/stores/agent';

/** MessageContent::Image / ToolImage 的 image 字段（ImageContent JSON：规范 PNG base64） */
function inlineImage(value: unknown): UserImage | null {
  if (!value || typeof value !== 'object') return null;
  const img = value as Record<string, unknown>;
  return typeof img['data'] === 'string' && typeof img['width'] === 'number' && typeof img['height'] === 'number'
    ? { data: img['data'], width: img['width'], height: img['height'] }
    : null;
}

/** 还原中的工具调用：tool_use 注册名字，tool_result / tool_image 补充结果 */
interface RestoredCall {
  toolName: string;
  status: ToolStatus;
  result?: string;
  images: UserImage[];
}

export function chatMessageToEntries(messages: Array<Record<string, unknown>>): Entry[] {
  const entries: Entry[] = [];
  // callId → 调用信息；Map 保持插入序 = 首见序，工具卡按此顺序落位
  const calls = new Map<string, RestoredCall>();
  const callOf = (id: string): RestoredCall => {
    let c = calls.get(id);
    if (!c) {
      c = { toolName: 'tool', status: 'interrupted', images: [] };
      calls.set(id, c);
    }
    return c;
  };
  // 有结果（或至少带回图片）的调用落成工具卡；悬挂调用留到最后按 interrupted 落卡
  const flushResolved = () => {
    for (const [id, c] of [...calls]) {
      if (c.status === 'interrupted' && c.result === undefined && c.images.length === 0) continue;
      entries.push(
        withId({
          kind: 'tool' as const,
          callId: id,
          toolName: c.toolName,
          argsSummary: '',
          status: c.status,
          ...(c.result !== undefined ? { result: c.result } : {}),
          ...(c.images.length > 0 ? { images: c.images } : {}),
        }),
      );
      calls.delete(id);
    }
  };

  for (const message of messages) {
    const role = message['role'];
    const content = message['content'];
    if (!Array.isArray(content)) continue;
    const textParts: string[] = [];
    const images: UserImage[] = [];
    let hasToolBlocks = false;
    for (const block of content) {
      if (!block || typeof block !== 'object') continue;
      const b = block as Record<string, unknown>;
      if (typeof b['text'] === 'string') {
        textParts.push(b['text']);
      } else if (b['type'] === 'image') {
        const img = inlineImage(b['image']);
        if (img) images.push(img);
      } else if (b['type'] === 'tool_use') {
        const call = b['call'];
        if (call && typeof call === 'object') {
          const c = call as Record<string, unknown>;
          const id = c['id'];
          if (typeof id === 'string' && id) {
            const name = c['name'];
            if (typeof name === 'string' && name) callOf(id).toolName = name;
            else callOf(id);
          }
        }
      } else if (b['type'] === 'tool_result') {
        const id = b['call_id'];
        if (typeof id !== 'string' || !id) continue;
        const c = callOf(id);
        if (typeof b['content'] === 'string') c.result = b['content'];
        c.status = b['is_error'] === true ? 'failed' : 'completed';
        hasToolBlocks = true;
      } else if (b['type'] === 'tool_image') {
        const img = inlineImage(b['image']);
        if (!img) continue;
        const id = b['call_id'];
        if (typeof id !== 'string' || !id) continue;
        callOf(id).images.push(img);
        hasToolBlocks = true;
      }
    }
    const text = textParts.join('');
    if (role === 'user') {
      if (hasToolBlocks) flushResolved();
      if (!text && images.length === 0) continue;
      entries.push(withId(images.length > 0 ? { kind: 'user' as const, text, images } : { kind: 'user' as const, text }));
    } else if (role === 'assistant' && text) {
      entries.push(withId({ kind: 'assistant' as const, text, streaming: false }));
    }
  }
  // 尾部悬挂：注册了调用但从未收到结果（中断/崩溃的历史）→ interrupted 卡片
  for (const [id, c] of calls) {
    entries.push(
      withId({
        kind: 'tool' as const,
        callId: id,
        toolName: c.toolName,
        argsSummary: '',
        status: 'interrupted' as const,
        ...(c.images.length > 0 ? { images: c.images } : {}),
      }),
    );
  }
  return entries;
}
