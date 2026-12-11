/**
 * 工具箱页面
 * 移植自 src/routes/tools/+page.svelte
 */
import { useState } from 'react';
import { Link, useNavigate } from 'react-router';
import { ChevronLeft, Search, X, ChevronRight } from 'lucide-react';
import { useT } from '@/lib/i18n';
import './ToolsPage.scss';

interface Tool {
  id: string;
  /** 名称 / 描述文案的词典 key（搜索也在当前语言文本上进行） */
  nameKey: string;
  descriptionKey: string;
  icon: string;
  path: string;
  status: 'stable' | 'beta' | 'alpha';
}

const tools: Tool[] = [
  {
    id: 'downloader',
    nameKey: 'tools.page.downloader.name',
    descriptionKey: 'tools.page.downloader.desc',
    icon: '📥',
    path: '/tools/downloader',
    status: 'stable',
  },
  {
    id: 'nm-clean',
    nameKey: 'tools.page.nm.name',
    descriptionKey: 'tools.page.nm.desc',
    icon: '🗑️',
    path: '/tools/nm',
    status: 'stable',
  },
];

function getStatusLabel(status: Tool['status']): { text: string; className: string } {
  switch (status) {
    case 'stable':
      return { text: 'tools.page.stage-stable', className: 'status-stable' };
    case 'beta':
      return { text: 'tools.page.stage-beta', className: 'status-beta' };
    case 'alpha':
      return { text: 'tools.page.stage-alpha', className: 'status-alpha' };
    default:
      return { text: '', className: '' };
  }
}

export default function ToolsPage() {
  const t = useT();
  const navigate = useNavigate();
  const [searchQuery, setSearchQuery] = useState('');

  const q = searchQuery.toLowerCase();
  const filteredTools = searchQuery.trim()
    ? tools.filter(
        (tool) =>
          t(tool.nameKey).toLowerCase().includes(q) ||
          t(tool.descriptionKey).toLowerCase().includes(q)
      )
    : tools;

  function openTool(tool: Tool) {
    navigate(tool.path);
  }

  return (
    <div className="tools-page">
      {/* 页头 */}
      <div className="page-header">
        <div className="header-left">
          <Link to="/settings" className="btn-back" title={t('tools.page.back-to-settings')}>
            <ChevronLeft size={14} strokeWidth={2.5} />
            {t('tools.page.back-to-settings')}
          </Link>
          <div className="header-titles">
            <h1>{t('tools.page.toolbox')}</h1>
            <p className="page-subtitle">{t('tools.page.download-manager-node-modules-cleanup')}</p>
          </div>
        </div>
      </div>

      {/* 搜索栏 */}
      <div className="search-section">
        <div className="search-box">
          <Search size={18} strokeWidth={2} className="search-icon" />
          <input
            type="text"
            placeholder={t('tools.page.search-tools')}
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
          />
          {searchQuery && (
            <button
              className="clear-btn"
              onClick={() => setSearchQuery('')}
              aria-label={t('tools.page.clear-search')}
            >
              <X size={16} strokeWidth={2} />
            </button>
          )}
        </div>
        <div className="tools-count">{t('tools.page.n-tools', { n: filteredTools.length })}</div>
      </div>

      {/* 工具卡片列表 */}
      <div className="tools-grid">
        {filteredTools.map((tool) => {
          const statusInfo = getStatusLabel(tool.status);
          return (
            <div
              key={tool.id}
              className="tool-card"
              onClick={() => openTool(tool)}
              role="button"
              tabIndex={0}
              onKeyDown={(e) => e.key === 'Enter' && openTool(tool)}
            >
              <div className="tool-header">
                <span className="tool-icon">{tool.icon}</span>
                <div className="tool-info">
                  <h3 className="tool-name">
                    {t(tool.nameKey)}
                    <span className={`status-badge ${statusInfo.className}`}>
                      {t(statusInfo.text)}
                    </span>
                  </h3>
                  <p className="tool-desc">{t(tool.descriptionKey)}</p>
                </div>
              </div>
              <div className="tool-footer">
                <span className="tool-action">
                  {t('tools.page.open')}
                  <ChevronRight size={14} strokeWidth={2} />
                </span>
              </div>
            </div>
          );
        })}

        {filteredTools.length === 0 && (
          <div className="empty-state">
            <span className="empty-icon">🔍</span>
            <h3>{t('tools.page.no-matching-tools')}</h3>
            <p>{t('tools.page.try-a-different-keyword')}</p>
          </div>
        )}
      </div>
    </div>
  );
}
