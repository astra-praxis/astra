/**
 * / 技能调用弹出框（复用 mention-popup 的样式类，与 @ 提及弹层同视觉）
 */
import { useEffect, useRef } from 'react';
import { Sparkles } from 'lucide-react';
import type { UserSkillLite } from '@/hooks/useSlash';
import { useT } from '@/lib/i18n';
import './MentionPopup.scss';

interface Props {
  query: string;
  skills: UserSkillLite[];
  selectedIndex: number;
  onSelect: (skill: UserSkillLite, index: number) => void;
}

export default function SlashPopup({ query, skills, selectedIndex, onSelect }: Props) {
  const t = useT();
  const listRef = useRef<HTMLDivElement | null>(null);

  // 选中项变化时滚动跟随（键盘导航/初始打开）
  useEffect(() => {
    const selectedEl = listRef.current?.querySelector('.mention-item.selected');
    if (selectedEl) {
      selectedEl.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    }
  }, [selectedIndex, skills]);

  return (
    <div className="mention-popup">
      <div className="mention-header">
        <Sparkles size={12} strokeWidth={2.5} />
        <span>{t('chat.slash.choose-a-skill')}</span>
        {query && <span className="mention-query">{t('chat.slash.search-query', { query })}</span>}
      </div>
      <div className="mention-list" ref={listRef}>
        {skills.length === 0 ? (
          <div className="mention-empty">{t('chat.slash.no-matching-skills')}</div>
        ) : (
          skills.map((skill, i) => (
            <div
              key={skill.name}
              className={`mention-item${i === selectedIndex ? ' selected' : ''}`}
              onClick={() => onSelect(skill, i)}
              role="button"
              tabIndex={-1}
            >
              <span className="mention-item-icon">⚡</span>
              <div className="mention-item-content">
                <span className="mention-item-name">/{skill.name}</span>
                {skill.description && (
                  <span className="mention-item-path" title={skill.description}>
                    {skill.description}
                  </span>
                )}
              </div>
            </div>
          ))
        )}
      </div>
      <div className="mention-hint">
        <kbd>↑↓</kbd> {t('chat.slash.select')} · <kbd>Enter</kbd> {t('chat.slash.confirm')} · <kbd>Esc</kbd> {t('chat.slash.close')}
      </div>
    </div>
  );
}
