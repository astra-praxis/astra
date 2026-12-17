/**
 * 预览面板复制选区的记录与匹配（粘贴转文件行范围引用）。
 *
 * 用户在文件预览的文本/代码视图里选中多行并复制时，面板记录
 * { 文件路径, 行范围, 文本 }；粘贴进 Agent 输入框时若剪贴板纯文本与
 * 记录一致，则插入「@相对路径:起-止」引用而不是整段内容。
 *
 * 零 import：保持可被 node:test（vm realm）直接加载。
 * 正确性靠三重守卫，不追求跨应用溯源：
 * - 内容一致（选区 toString 与剪贴板 text/plain 的空白序列化在引擎间不一致：
 *   块级行容器的换行增删、尾部换行、CRLF——逐字节比对会漏配，故比对前
 *   剥除全部空白只比非空白内容；记录只可能来自面板正文区，且面板外
 *   复制会清栏，误配风险可忽略）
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

/** 比对前剥除全部空白：免疫选区 toString 与剪贴板序列化的空白差异（见文件头） */
function stripWs(s: string): string {
  return s.replace(/\s+/g, '');
}

/**
 * 粘贴时匹配：剪贴板文本与最近记录的多行选区内容一致（剥空白后比对）时返回记录，
 * 否则返回 null（走普通粘贴）。
 */
export function matchCopiedSelection(text: string): CopiedSelection | null {
  if (!copied) return null;
  if (copied.endLine <= copied.startLine) return null;
  if (Date.now() - copied.at > COPY_REF_TTL_MS) return null;
  if (stripWs(copied.text) !== stripWs(text)) return null;
  return copied;
}
