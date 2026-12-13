/**
 * 技能文档抽屉：在扩展页内直接查看 SKILL.md，不再跳独立路由。
 */
import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import rehypeHighlight from 'rehype-highlight';
import Modal from '@/components/ui/Modal';
import { useT } from '@/lib/i18n';
import 'highlight.js/styles/github-dark.css';
import './SkillDrawer.scss';

interface SkillCard {
  name: string;
  description: string;
  path: string;
  version: string;
}

interface UserSkillMeta {
  name: string;
  display_name: string;
  description: string;
  path: string;
  available: boolean;
}

/** 剥离 YAML frontmatter */
function stripFrontmatter(content: string): string {
  const trimmed = content.trimStart();
  if (trimmed.startsWith('---')) {
    const end = trimmed.indexOf('---', 3);
    if (end !== -1) {
      return trimmed.slice(end + 3);
    }
  }
  return content;
}

interface Props {
  name: string | null;
  onClose: () => void;
}

export default function SkillDrawer({ name, onClose }: Props) {
  const t = useT();
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const [skill, setSkill] = useState<SkillCard | null>(null);
  const [doc, setDoc] = useState('');

  useEffect(() => {
    if (!name) return;
    let disposed = false;
    setLoading(true);
    setError('');
    setSkill(null);
    setDoc('');

    async function load() {
      try {
        let found: SkillCard | undefined;
        const userSkills = await invoke<UserSkillMeta[]>('list_user_skills');
        const u = userSkills.find((s) => s.name === name);
        if (u) {
          found = { name: u.name, description: u.description, path: u.path, version: '' };
        }
        if (!found) {
          const all = await invoke<SkillCard[]>('list_skills');
          found = all.find((s) => s.name === name);
        }
        if (!found) {
          if (!disposed) setError(t('skills.detail.skill-name-not-found', { name: name ?? '' }));
          return;
        }
        if (disposed) return;
        setSkill(found);
        const content = await invoke<string>('read_skill_doc', { path: found.path });
        if (!disposed) setDoc(stripFrontmatter(content));
      } catch (e) {
        if (!disposed) setError(t('skills.detail.failed-to-load-error', { error: String(e) }));
      } finally {
        if (!disposed) setLoading(false);
      }
    }

    void load();
    return () => {
      disposed = true;
    };
  }, [name, t]);

  return (
    <Modal open={name !== null} onClose={onClose} title={skill?.name ?? name ?? ''} variant="wide">
      <div className="skill-drawer">
        {loading && (
          <div className="skill-drawer__loading">
            <div className="spinner" />
            <span>{t('skills.detail.loading')}</span>
          </div>
        )}
        {error && <div className="skill-drawer__error">{error}</div>}
        {skill?.description && <p className="skill-drawer__desc">{skill.description}</p>}
        {!loading && !error && (
          <div className="skill-drawer__doc markdown-body">
            <ReactMarkdown remarkPlugins={[remarkGfm]} rehypePlugins={[rehypeHighlight]}>
              {doc}
            </ReactMarkdown>
          </div>
        )}
      </div>
    </Modal>
  );
}
