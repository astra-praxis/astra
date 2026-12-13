/**
 * 通用与外观：版式 A（标准表单流，680px）
 *
 * 两个 Group：「外观与语言」（主题 / 语言 / Agent 主题）与
 * 「开发与工作区」（默认编辑器 / 工作空间目录）。
 * 全部即时生效：主题走 theme store，其余 350ms 去抖落 ui-state.json。
 */
import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Check, CheckCircle2, Folder, FolderPlus, Play, X, XCircle } from 'lucide-react';
import {
  SettingGroup,
  SettingRow,
  SettingsPageShell,
  type SectionProps,
} from '@/components/settings';
import AgentThemeGrid from '../components/AgentThemeGrid';
import { useThemeStore } from '@/lib/theme';
import { useSettingsStore } from '../hooks/useSettings';
import { useWorkspaceSettings } from '../hooks/useWorkspaceSettings';
import { useT } from '@/lib/i18n';

const THEME_OPTIONS: { value: 'light' | 'dark' | 'system'; label: string }[] = [
  { value: 'light', label: 'settings.general.theme-light' },
  { value: 'dark', label: 'settings.general.theme-dark' },
  { value: 'system', label: 'settings.general.theme-system' },
];

type TestResult = 'idle' | 'success' | 'error';

export default function GeneralBundle({ title, desc, layout }: SectionProps) {
  const t = useT();
  const currentTheme = useThemeStore((s) => s.mode);
  const setThemeMode = useThemeStore((s) => s.setMode);
  const draft = useSettingsStore((s) => s.draft);
  const editors = useSettingsStore((s) => s.editors);
  const update = useSettingsStore((s) => s.update);
  const { workspaces, activeWorkspace, addWorkspace, removeWorkspace, setActiveWorkspace } =
    useWorkspaceSettings();

  const [testResult, setTestResult] = useState<TestResult>('idle');
  const [testMessage, setTestMessage] = useState('');

  if (!draft) return null;

  const isCustom = draft.useCustomEditor;
  const editorSelectValue = isCustom ? '__custom__' : draft.editorCommand;

  function selectPreset(value: string) {
    setTestResult('idle');
    if (value === '__custom__') {
      update({ useCustomEditor: true });
      return;
    }
    const preset = editors.find((e) => e.command === value);
    update({
      useCustomEditor: false,
      editorCommand: value,
      editorName: preset?.name ?? value,
    });
  }

  async function testEditor() {
    const command = draft?.editorCommand.trim();
    if (!command) return;
    setTestResult('idle');
    try {
      // 打开用户主目录测试（~ 由 Rust 侧 expand_tilde 展开）
      await invoke('open_in_editor', { path: '~', editorCommand: command });
      setTestResult('success');
      setTestMessage(t('settings.editor.command-launched-successfully', { command }));
      window.setTimeout(() => setTestResult('idle'), 3000);
    } catch (e) {
      setTestResult('error');
      setTestMessage(String(e));
    }
  }

  return (
    <SettingsPageShell title={title} desc={desc} layout={layout}>
      {/* ===== 外观与语言 ===== */}
      <SettingGroup title={t('settings.general.general')}>
        <SettingRow stacked title={t('settings.general.appearance-theme')}>
          <div className="theme-grid" role="radiogroup" aria-label={t('settings.general.appearance-theme')}>
            {THEME_OPTIONS.map((opt) => (
              <button
                key={opt.value}
                role="radio"
                aria-checked={currentTheme === opt.value}
                className={`theme-option${currentTheme === opt.value ? ' selected' : ''}`}
                onClick={() => setThemeMode(opt.value)}
              >
                <span className={`theme-preview theme-preview--${opt.value}`}>
                  <span className="theme-preview-bar">
                    <i /><i /><i />
                  </span>
                  <span className="theme-preview-body">
                    <span className="theme-preview-hero" />
                    <span className="theme-preview-line" />
                    <span className="theme-preview-line short" />
                  </span>
                </span>
                <span className="theme-meta">
                  <span className="theme-name">{t(opt.label)}</span>
                  {currentTheme === opt.value && <Check size={15} strokeWidth={2.5} className="theme-check" />}
                </span>
              </button>
            ))}
          </div>
        </SettingRow>

        <SettingRow
          title={t('settings.general.language')}
          width="select"
        >
          <select
            value={draft.language}
            onChange={(e) => update({ language: e.target.value as 'auto' | 'zh' | 'en' })}
          >
            <option value="auto">{t('settings.general.auto-follow-system')}</option>
            <option value="zh">{t('settings.general.chinese')}</option>
            <option value="en">English</option>
          </select>
        </SettingRow>

        <SettingRow stacked title={t('settings.general.agent-chat-theme')}>
          <AgentThemeGrid />
        </SettingRow>
      </SettingGroup>

      {/* ===== 开发与工作区 ===== */}
      <SettingGroup title={t('settings.editor.default-editor')}>
        <SettingRow
          title={t('settings.editor.default-editor')}
          width="select"
        >
          <select value={editorSelectValue} onChange={(e) => selectPreset(e.target.value)}>
            {editors.map((editor) => (
              <option key={editor.command} value={editor.command}>
                {editor.name} ({editor.command})
              </option>
            ))}
            <option value="__custom__">{t('settings.editor.custom')}</option>
          </select>
        </SettingRow>

        {isCustom && (
          <SettingRow title={t('settings.editor.command-line-tool-name-or-path')} width="input">
            <input
              type="text"
              placeholder={t('settings.editor.e-g-code-zed-usr-local-bin-code')}
              value={draft.editorCommand}
              onChange={(e) => update({ editorCommand: e.target.value })}
            />
          </SettingRow>
        )}

        <SettingRow title={t('settings.editor.test-launch')} width="button">
          <button
            className="ss-btn"
            onClick={() => void testEditor()}
            disabled={!draft.editorCommand.trim()}
          >
            <Play size={13} strokeWidth={2} />
            {t('settings.editor.test-launch-editor')}
          </button>
          {testResult !== 'idle' && (
            <span className={`test-hint${testResult === 'success' ? ' test-success' : ''}${testResult === 'error' ? ' test-error' : ''}`}>
              {testResult === 'success' ? <CheckCircle2 size={14} strokeWidth={2} /> : <XCircle size={14} strokeWidth={2} />}
              {testMessage}
            </span>
          )}
        </SettingRow>
      </SettingGroup>

      <SettingGroup title={t('settings.workspace.workspaces')}>
        {workspaces.length === 0 && (
          <div className="ss-empty">{t('settings.workspace.no-workspaces-added-yet')}</div>
        )}
        {workspaces.map((ws) => {
          const active = ws.path === activeWorkspace;
          return (
            <div key={ws.path} className="ss-list__row">
              <span className="ss-list__icon">
                <Folder size={15} strokeWidth={1.9} />
              </span>
              <span className="ss-list__text">
                <span className="ss-list__title">
                  {ws.name}
                  {active && <span className="ws-badge-active">{t('settings.workspace.current')}</span>}
                </span>
                <span className="ss-list__desc">{ws.path}</span>
              </span>
              {!active && (
                <button className="ss-btn is-ghost" onClick={() => void setActiveWorkspace(ws.path)}>
                  {t('settings.workspace.switch')}
                </button>
              )}
              <button
                className="ss-btn is-ghost"
                onClick={() => void removeWorkspace(ws.path)}
                title={t('settings.workspace.remove')}
                aria-label={t('settings.workspace.remove')}
              >
                <X size={14} strokeWidth={2.2} />
              </button>
            </div>
          );
        })}
        <div className="ss-list__row">
          <button className="ss-btn" onClick={() => void addWorkspace()}>
            <FolderPlus size={13} strokeWidth={1.9} />
            {t('settings.workspace.add-workspace')}
          </button>
        </div>
      </SettingGroup>
    </SettingsPageShell>
  );
}
