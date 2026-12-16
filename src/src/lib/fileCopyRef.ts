/**
 * 预览面板复制选区的记录与匹配（粘贴转文件行范围引用）。
 *
 * 用户在文件预览的文本/代码视图里选中多行并复制时，面板记录
 * { 文件路径, 行范围, 文本 }；粘贴进 Agent 输入框时若剪贴板纯文本与
 * 记录一致，则插入「@相对路径:起-止」引用而不是整段内容。
 *
 * 零 import：保持可被 node:test（vm realm）直接加载。
 * 正确性靠三重守卫，不追求跨应用溯源：
 * - 文本完全一致（复制其他内容会覆盖记录，面板外的应用内复制由
 *   面板的 document capture 监听清除）
 * - 仅多行选区生效（单行复制按普通文本粘贴）
 * - 5 分钟过期（切到别的应用复制粘贴的陈旧记录不误伤）
 */

export interface CopiedSelection {
  /** 文件绝对路径（面板里打开时的路径） */
  path: string;
  /** 选区纯文本（与剪贴板 text/plain 逐字节比对） */
  text: string;
  /** 起始行（1-based，含） */
  startLine: number;
  /** 结束行（1-based，含） */
  endLine: number;
  /** 记录时间（Date.now()） */
  at: number;
}

/** 记录有效期：超过后匹配直接失效 */
const COPY_REF_TTL_MS = 5 * 60_000;

let copied: CopiedSelection | null = null;

/** 面板复制多行选区时记录；传 null 清除（面板外复制/单行复制时调用） */
export function setCopiedSelection(sel: CopiedSelection | null): void {
  copied = sel;
}

/**
 * 粘贴时匹配：剪贴板文本与最近记录的多行选区一致时返回记录，
 * 否则返回 null（走普通粘贴）。
 */
export function matchCopiedSelection(text: string): CopiedSelection | null {
  if (!copied) return null;
  if (copied.endLine <= copied.startLine) return null;
  if (Date.now() - copied.at > COPY_REF_TTL_MS) return null;
  if (copied.text !== text) return null;
  return copied;
}
