/**
 * 应用布局：标题栏 + 全局侧栏（搜索 / 会话历史）+ Agent 常驻底页。
 *
 * 信息架构（单页 + 弹框）：
 * - Agent 页是唯一常驻页面，任何时刻都挂在内容区底部。
 * - 其余功能（Agent 服务 / 手机遥控 / MCP / 技能 / 工作空间 / 设置 / 模型等）
 *   不再占用左侧菜单，改为「全部功能」弹框入口，打开后以浮层弹框叠加在
 *   Agent 之上（路由仍是真实路径，深链可用；关闭即回到 /agent）。
 */
import { useEffect, useState } from 'react';
import { Outlet, useLocation, useNavigate } from 'react-router';
import { invoke } from '@tauri-apps/api/core';
import {
  Activity,
  ArrowLeft,
  Blocks,
  Cpu,
  FolderOpen,
  FolderTree,
  GraduationCap,
  LayoutGrid,
  PanelLeftClose,
  PanelLeftOpen,
  Plug,
  Plus,
  Search,
  Server,
  Settings,
  Smartphone,
  Wrench,
  X,
} from 'lucide-react';
import { useFavoriteStore } from '@/stores/favorite';
import { useChatToolbarStore } from '@/stores/chatToolbar';
import { useWorkspaceStore } from '@/stores/workspace';
import { useAgentStore } from '@/stores/agent';
import { useProjectExplorerStore } from '@/stores/projectExplorer';
import { ensureMobileBridge } from '@/stores/mobile';
import { useT } from '@/lib/i18n';
import AccountMenu from '@/components/account/AccountMenu';
import Modal from '@/components/ui/Modal';
import AgentPage from '@/pages/agent/AgentPage';
import SettingsSidebar from '@/pages/settings/components/SettingsSidebar';
import SidebarPanel from './SidebarPanel';
import SearchPalette from './SearchPalette';
import './layout.scss';

interface HubItem {
  label: string;
  desc: string;
  path: string;
  icon: typeof Server;
}

const HUB_ITEMS: HubItem[] = [
  { label: 'layout.hub.serve', desc: 'layout.hub.serve.desc', path: '/serve', icon: Server },
  { label: 'layout.hub.remote', desc: 'layout.hub.remote.desc', path: '/remote', icon: Smartphone },
  { label: 'layout.hub.extensions', desc: 'layout.hub.extensions.desc', path: '/market/mcp', icon: Blocks },
  { label: 'layout.hub.skills', desc: 'layout.hub.skills.desc', path: '/market/skills', icon: GraduationCap },
  { label: 'layout.hub.workspaces', desc: 'layout.hub.workspaces.desc', path: '/workspace', icon: FolderOpen },
  { label: 'layout.hub.settings', desc: 'layout.hub.settings.desc', path: '/settings/general', icon: Settings },
  { label: 'layout.hub.models', desc: 'layout.hub.models.desc', path: '/models', icon: Cpu },
  { label: 'layout.hub.providers', desc: 'layout.hub.providers.desc', path: '/providers', icon: Plug },
  { label: 'layout.hub.tools', desc: 'layout.hub.tools.desc', path: '/tools', icon: Wrench },
];

/** 这些路由从设置侧栏跳转过来，保留设置左栏，只替换右侧内容 */
const SETTINGS_PANEL_PATHS = [
  '/serve',
  '/remote',
  '/market/mcp',
  '/market/skills',
  '/workspace',
  '/models',
  '/providers',
  '/tools',
];

export default function AppLayout() {
  const navigate = useNavigate();
  const location = useLocation();
  const t = useT();

  const favorite = useFavoriteStore((s) => s.favorite);
  const loadFavorite = useFavoriteStore((s) => s.load);

  const loadInitialToolbar = useChatToolbarStore((s) => s.loadInitial);
  const loadFromSettings = useWorkspaceStore((s) => s.loadFromSettings);

  const projectPath = useAgentStore((s) => s.projectPath);
  const toggleExplorer = useProjectExplorerStore((s) => s.toggle);
  const explorerOpen = useProjectExplorerStore((s) => s.open);

  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [hubOpen, setHubOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  // 侧栏收起/展开（持久化）；收起后只留图标列
  const [sidebarCollapsed, setSidebarCollapsed] = useState(
    () => localStorage.getItem('astra.sidebar.collapsed') === '1',
  );
  const toggleSidebarCollapsed = () => {
    setSidebarCollapsed((c) => {
      localStorage.setItem('astra.sidebar.collapsed', c ? '0' : '1');
      return !c;
    });
  };

  // 初始化：收藏开发模式 + 工具栏数据 + 工作空间 + 手机遥控桥监听
  useEffect(() => {
    loadFavorite();
    loadInitialToolbar();
    loadFromSettings();
    void ensureMobileBridge();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ===== 全局快捷键 =====
  useEffect(() => {
    function handleGlobalKeydown(e: KeyboardEvent) {
      const cmd = e.metaKey || e.ctrlKey;
      // Cmd+K → 打开搜索弹窗
      if (cmd && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setSearchOpen(true);
      }
      // Cmd+, → 打开设置弹框
      if (cmd && e.key === ',') {
        e.preventDefault();
        navigate('/settings/general');
      }
      // Cmd+W → 最小化到托盘（隐藏窗口）
      if (cmd && e.key === 'w' && !e.shiftKey) {
        e.preventDefault();
        invoke('minimize_to_tray');
      }
    }
    window.addEventListener('keydown', handleGlobalKeydown);
    return () => window.removeEventListener('keydown', handleGlobalKeydown);
  }, [navigate]);

  // ===== 窗口拖拽（点击交互元素时不触发） =====
  function onTitlebarMouseDown(e: React.MouseEvent) {
    if (e.button !== 0) return;
    const target = e.target as Element;
    if (target.closest('button, select, input, textarea, a, [data-nodrag]')) return;
    invoke('drag_window');
  }

  function newChat() {
    useAgentStore.getState().newTab();
    navigate('/agent');
  }

  // Agent 页：模型切换收进输入框、顶部功能移入标题栏（页面通过 portal 渲染到挂载点）
  const isDevMode = location.pathname.startsWith('/dev-mode');
  const isAgent = location.pathname === '/' || location.pathname.startsWith('/agent');
  const pageTitlebarId = isAgent ? 'agent' : null;
  const isSettingsPanel =
    !isAgent &&
    !isDevMode &&
    SETTINGS_PANEL_PATHS.some(
      (p) => location.pathname === p || location.pathname.startsWith(`${p}/`),
    );

  // macOS 用 Overlay 标题栏（原生栏透明融入、红绿灯叠在自定义标题栏上，
  // 自定义栏必须保留：拖拽区 + 红绿灯留白）；Windows/Linux 下 titleBarStyle
  // 不生效、原生标题栏照常显示，自定义栏只会在其上方多出一条重复 header
  // → 隐藏自定义栏，拖拽与窗口控制全部交给原生栏
  const isMac = navigator.userAgent.includes('Macintosh');

  return (
    <div className="app-layout">
      {/* 顶部标题栏（可拖拽）：左 chat 工具 ｜ 中 标题 ｜ 右 状态+快捷入口 */}
      {isMac && (
        <header className="title-bar" onMouseDown={onTitlebarMouseDown}>
          <div
            className="titlebar-left agent-titlebar-left"
            id={pageTitlebarId ? `${pageTitlebarId}-titlebar-left` : undefined}
          >
            <button
              type="button"
              className="titlebar-sidebar-toggle"
              onClick={toggleSidebarCollapsed}
              title={sidebarCollapsed ? t('layout.app.expand-sidebar') : t('layout.app.collapse-sidebar')}
              aria-label={sidebarCollapsed ? t('layout.app.expand-sidebar') : t('layout.app.collapse-sidebar')}
              aria-expanded={!sidebarCollapsed}
            >
              {sidebarCollapsed ? (
                <PanelLeftOpen size={15} strokeWidth={1.8} />
              ) : (
                <PanelLeftClose size={15} strokeWidth={1.8} />
              )}
            </button>
            <SearchButton onClick={() => setSearchOpen(true)} />
          </div>

          <div className="titlebar-right">
            {pageTitlebarId && <div className="agent-titlebar-right" id={`${pageTitlebarId}-titlebar-right`} />}
            {projectPath && (
              <button
                className={`titlebar-project${explorerOpen ? ' is-active' : ''}`}
                onClick={() => {
                  if (!explorerOpen) navigate('/agent');
                  toggleExplorer(projectPath);
                }}
                title={explorerOpen ? t('layout.app.collapse-project-files') : t('layout.app.expand-project-files')}
                aria-label={explorerOpen ? t('layout.app.collapse-project-files') : t('layout.app.expand-project-files')}
                aria-pressed={explorerOpen}
              >
                <FolderTree size={14} strokeWidth={1.9} />
              </button>
            )}
            {favorite && (
              <button
                className="titlebar-dev-entry"
                onClick={() => navigate(`/dev-mode/${encodeURIComponent(favorite.path)}?quick=1`)}
                title={t('layout.app.dev-mode-name', { name: favorite.name })}
              >
                <Activity size={14} strokeWidth={1.8} />
                <span className="dev-entry-name">{favorite.name}</span>
              </button>
            )}
          </div>
        </header>
      )}

      <div className="app-body">
        {/* 移动端遮罩 */}
        {sidebarOpen && <div className="mobile-overlay" onClick={() => setSidebarOpen(false)} />}

        {/* 汉堡按钮（移动端） */}
        <button className="hamburger" onClick={() => setSidebarOpen(!sidebarOpen)} aria-label={t('layout.app.toggle-menu')}>
          {sidebarOpen ? <X size={22} strokeWidth={2.5} /> : <MenuIcon />}
        </button>

        {/* 全局侧栏：新建对话 + 全部功能 + 搜索 + 会话历史 + 账户 */}
        <aside className={`sidebar${sidebarOpen ? ' open' : ''}${sidebarCollapsed ? ' is-collapsed' : ''}`}>
          <div className="sidebar-head">
            <button className="sidebar-new" onClick={newChat} title={t('layout.app.new-chat')}>
              <Plus size={16} strokeWidth={2.2} />
              <span className="sidebar-new-label">{t('layout.app.new-chat')}</span>
            </button>
            <button
              className="sidebar-hub"
              onClick={() => setHubOpen(true)}
              title={t('layout.app.all-features')}
              aria-label={t('layout.app.all-features')}
            >
              <LayoutGrid size={16} strokeWidth={1.9} />
            </button>
            {!isMac && (
              <button
                className="sidebar-toggle"
                onClick={toggleSidebarCollapsed}
                title={sidebarCollapsed ? t('layout.app.expand-sidebar') : t('layout.app.collapse-sidebar')}
                aria-label={sidebarCollapsed ? t('layout.app.expand-sidebar') : t('layout.app.collapse-sidebar')}
                aria-expanded={!sidebarCollapsed}
              >
                {sidebarCollapsed ? (
                  <PanelLeftOpen size={16} strokeWidth={1.8} />
                ) : (
                  <PanelLeftClose size={16} strokeWidth={1.8} />
                )}
              </button>
            )}
          </div>

          <SidebarPanel onSearch={() => setSearchOpen(true)} showSearchButton={!isMac} />

          <div className="sidebar-footer">
            <div className="sidebar-footer__account">
              <AccountMenu collapsed={sidebarCollapsed} />
            </div>
            <button
              className="sidebar-settings"
              onClick={() => navigate('/settings/general')}
              title={t('layout.app.settings')}
              aria-label={t('layout.app.settings')}
            >
              <Settings size={16} strokeWidth={1.9} />
            </button>
          </div>
        </aside>

        {/* 主内容区：Agent 常驻；其他路由以弹框叠加 */}
        <main className="content">
          {isDevMode ? (
            <Outlet />
          ) : (
            <>
              <AgentPage />
              {!isAgent && (
                <div className="page-modal-overlay" onClick={() => navigate('/agent')}>
                  <div
                    className="page-modal"
                    role="dialog"
                    aria-modal="true"
                    onClick={(e) => e.stopPropagation()}
                  >
                    <div className="page-modal-head">
                      <button
                        type="button"
                        className="page-modal-back"
                        onClick={() => navigate('/agent')}
                      >
                        <ArrowLeft size={15} strokeWidth={2} />
                        {t('layout.app.back')}
                      </button>
                    </div>
                    <div className="page-modal-body">
                      {isSettingsPanel ? (
                        <div className="settings-page">
                          <aside className="settings-sidebar">
                            <div className="sidebar-brand">
                              <h1>{t('layout.app.settings')}</h1>
                              <p>{t('layout.app.configure-how-astra-works-its-model-beha')}</p>
                            </div>
                            <SettingsSidebar active="" />
                          </aside>
                          <div className="settings-main">
                            <div className="settings-panel-content">
                              <Outlet />
                            </div>
                          </div>
                        </div>
                      ) : (
                        <Outlet />
                      )}
                    </div>
                  </div>
                </div>
              )}
            </>
          )}
        </main>
      </div>

      {/* 全部功能：单页 + 弹框的信息架构入口 */}
      <Modal open={hubOpen} onClose={() => setHubOpen(false)} title={t('layout.app.all-features')} variant="wide">
        <div className="hub-grid">
          {HUB_ITEMS.map((item) => {
            const Icon = item.icon;
            return (
              <button
                key={item.path}
                type="button"
                className="hub-item"
                onClick={() => {
                  setHubOpen(false);
                  navigate(item.path);
                }}
              >
                <span className="hub-item__icon">
                  <Icon size={18} strokeWidth={1.8} />
                </span>
                <span className="hub-item__text">
                  <span className="hub-item__label">{t(item.label)}</span>
                  <span className="hub-item__desc">{t(item.desc)}</span>
                </span>
              </button>
            );
          })}
        </div>
      </Modal>

      <SearchPalette open={searchOpen} onClose={() => setSearchOpen(false)} />
    </div>
  );
}

/** 顶栏搜索入口：图标 + 文案 + ⌘K（默认收起为图标） */
function SearchButton({ onClick }: { onClick: () => void }) {
  const t = useT();
  return (
    <button type="button" className="titlebar-search" onClick={onClick} title={t('layout.app.search-k')}>
      <Search size={14} strokeWidth={2} />
      <span className="titlebar-search__label">{t('layout.app.search')}</span>
      <kbd className="titlebar-search__kbd">⌘K</kbd>
    </button>
  );
}

function MenuIcon() {
  return (
    <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round">
      <line x1="3" y1="6" x2="21" y2="6" />
      <line x1="3" y1="12" x2="21" y2="12" />
      <line x1="3" y1="18" x2="21" y2="18" />
    </svg>
  );
}
