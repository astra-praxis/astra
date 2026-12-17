/**
 * 粘贴文本 → 打开预览文件内容的多行序列匹配（行范围引用的兜底路径）。
 *
 * 复制侧的选区记录在 WKWebView 里不可靠（Cmd+C 走原生菜单时 DOM copy 事件
 * 不保证派发、选区 toString 与剪贴板序列化的空白不一致），故粘贴时直接把
 * 多行文本与打开的预览 tab 文件内容做连续子序列匹配，命中即得行范围。
 *
 * 逐行剥除首尾空白后比对：免疫行尾空白、软换行与 CRLF 差异。
 * 零 import：保持可被 node:test（vm realm）直接加载。
 */

export interface LineRange {
  /** 起始行（1-based，含） */
  start: number;
  /** 结束行（1-based，含） */
  end: number;
}

/**
 * 在 fileText 中查找 pasted 的连续多行匹配，返回行范围（首个命中）。
 * 单行粘贴不匹配（按普通文本走）；尾部空行剥除（WebKit 复制块级选区常追加尾换行）。
 */
export function findLineRange(fileText: string, pasted: string): LineRange | null {
  const want = pasted.split('\n').map((l) => l.trim());
  while (want.length > 0 && want[want.length - 1] === '') want.pop();
  // 至少两行且至少一行非空：全空行可匹配任意位置，视为不匹配
  if (want.length < 2 || !want.some((l) => l !== '')) return null;

  const have = fileText.split('\n').map((l) => l.trim());
  const n = want.length;
  for (let i = 0; i + n <= have.length; i++) {
    let ok = true;
    for (let j = 0; j < n; j++) {
      if (have[i + j] !== want[j]) {
        ok = false;
        break;
      }
    }
    if (ok) return { start: i + 1, end: i + n };
  }
  return null;
}
