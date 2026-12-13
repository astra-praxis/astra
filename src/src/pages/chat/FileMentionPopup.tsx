/**
 * @ 文件引用弹层（Agent 页输入框）
 * 复用 mention-popup 的 SCSS 类（同 SlashPopup 的做法），条目为项目内文件相对路径。
 */
import { useEffect, useRef } from 'react';
import { FileText } from 'lucide-react';
import { useT } from '@/lib/i18n';
import './MentionPopup.scss';

interface Props {
  query: string;
  files: string[];
  selectedIndex: number;
  onSelect: (file: string, index: number) => void;
}

export default function FileMentionPopup({ query, files, selectedIndex, onSelect }: Props) {
  const t = useT();
  const listRef = useRef<HTMLDivElement | null>(null);

  // 选中项变化时滚动跟随（键盘导航/初始打开）
  useEffect(() => {
    const selectedEl = listRef.current?.querySelector('.mention-item.selected');
    if (selectedEl) {
      selectedEl.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    }
  }, [selectedIndex, files]);

  return (
    <div className="mention-popup">
      <div className="mention-header">
        <FileText size={12} strokeWidth={2.5} />
        <span>{t('chat.file-mention.reference-project-files')}</span>
        {query && <span className="mention-query">{t('chat.file-mention.search-query', { query })}</span>}
      </div>
      <div className="mention-list" ref={listRef}>
        {files.length === 0 ? (
          <div className="mention-empty">{t('chat.file-mention.no-matching-files')}</div>
        ) : (
          files.map((file, i) => {
            const slashIdx = file.lastIndexOf('/');
            return (
              <div
                key={file}
                className={`mention-item${i === selectedIndex ? ' selected' : ''}`}
                onClick={() => onSelect(file, i)}
                role="button"
                tabIndex={-1}
              >
                <span className="mention-item-icon">
                  <FileText size={14} strokeWidth={1.8} />
                </span>
                <div className="mention-item-content">
                  <span className="mention-item-name">
                    {slashIdx >= 0 ? file.slice(slashIdx + 1) : file}
                  </span>
                  {slashIdx >= 0 && (
                    <span className="mention-item-path" title={file}>
                      {file.slice(0, slashIdx)}
                    </span>
                  )}
                </div>
              </div>
            );
          })
        )}
      </div>
      <div className="mention-hint">
        <kbd>↑↓</kbd> {t('chat.file-mention.select')} · <kbd>Enter</kbd> {t('chat.file-mention.confirm')} · <kbd>Esc</kbd> {t('chat.file-mention.close')}
      </div>
    </div>
  );
}
