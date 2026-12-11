/**
 * 默认编辑器：预设网格 + 自定义命令 + 测试启动（测试是独立操作，不是保存）
 */
import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { CheckCircle2, Play, Terminal, XCircle } from 'lucide-react';
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';
import EditorIcon from '../components/EditorIcon';
import { useSettingsStore } from '../hooks/useSettings';
import { useT } from '@/lib/i18n';

type TestResult = 'idle' | 'success' | 'error';

export default function DevelopmentSettings() {
  const t = useT();
  const draft = useSettingsStore((s) => s.draft);
  const editors = useSettingsStore((s) => s.editors);
  const update = useSettingsStore((s) => s.update);

  const [testResult, setTestResult] = useState<TestResult>('idle');
  const [testMessage, setTestMessage] = useState('');

  if (!draft) return null;

  const currentEditorName = draft.useCustomEditor
    ? draft.editorCommand.trim() || t('settings.editor.not-set')
    : editors.find((e) => e.command === draft.editorCommand)?.name || draft.editorName || t('settings.editor.not-set');

  function selectPreset(name: string, command: string) {
    update({ editorName: name, editorCommand: command, useCustomEditor: false });
    setTestResult('idle');
  }

  function enableCustom() {
    // 不清空已有命令，避免用户切换回来后需要重填
    update({ useCustomEditor: true });
    setTestResult('idle');
  }

  async function testEditor() {
    setTestResult('idle');
    setTestMessage('');
    const command = draft?.editorCommand.trim();
    if (!command) return;
    try {
      // 打开用户主目录测试（~ 由 Rust 侧 expand_tilde 展开为主目录）
      await invoke('open_in_editor', { path: '~', editorCommand: command });
      setTestResult('success');
      setTestMessage(t('settings.editor.command-launched-successfully', { command }));
      setTimeout(() => setTestResult('idle'), 3000);
    } catch (e) {
      setTestResult('error');
      setTestMessage(`${e}`);
    }
  }

  return (
    <SettingsSection
      iconId="editor"
      title={t('settings.editor.default-editor')}
      desc={t('settings.editor.opens-the-project-directory-with-this-ed')}
    >
      <div className="current-selection">
        <span className="selection-label">{t('settings.editor.current-selection')}</span>
        <span className="selection-value">{currentEditorName}</span>
      </div>

      <div className="editor-grid">
        {editors.map((editor) => (
          <button
            key={editor.command}
            className={`editor-option${
              !draft.useCustomEditor && draft.editorCommand === editor.command ? ' selected' : ''
            }`}
            onClick={() => selectPreset(editor.name, editor.command)}
          >
            <span className="editor-icon">
              <EditorIcon editor={editor} />
            </span>
            <span className="editor-name">{editor.name}</span>
            <span className="editor-command">({editor.command})</span>
            {!draft.useCustomEditor && draft.editorCommand === editor.command && (
              <span className="check-mark">✓</span>
            )}
          </button>
        ))}

        <button
          className={`editor-option custom-option${draft.useCustomEditor ? ' selected' : ''}`}
          onClick={enableCustom}
        >
          <span className="editor-icon">
            <Terminal size={22} strokeWidth={1.8} />
          </span>
          <span className="editor-name">{t('settings.editor.custom')}</span>
          <span className="editor-command">{t('settings.editor.enter-command')}</span>
          {draft.useCustomEditor && <span className="check-mark">✓</span>}
        </button>
      </div>

      {draft.useCustomEditor && (
        <div className="custom-input-group">
          <label htmlFor="custom-command">{t('settings.editor.command-line-tool-name-or-path')}</label>
          <input
            id="custom-command"
            type="text"
            placeholder={t('settings.editor.e-g-code-zed-usr-local-bin-code')}
            value={draft.editorCommand}
            onChange={(e) => update({ editorCommand: e.target.value })}
          />
          <p className="input-hint">{t('settings.editor.enter-the-editor-s-terminal-launch-comma')}</p>
        </div>
      )}

      <SettingsRow
        title={t('settings.editor.test-launch')}
        desc={t('settings.editor.open-your-home-directory-with-the-curren')}
        stacked
      >
        <div className="test-bar">
          <button
            className="btn-test"
            onClick={() => void testEditor()}
            disabled={!draft.editorCommand.trim()}
          >
            <Play size={16} strokeWidth={2} />
            {t('settings.editor.test-launch-editor')}
          </button>
          {testResult !== 'idle' && (
            <span
              className={`test-hint${testResult === 'success' ? ' test-success' : ''}${
                testResult === 'error' ? ' test-error' : ''
              }`}
            >
            {testResult === 'success' ? (
              <CheckCircle2 size={14} strokeWidth={2} />
            ) : (
              <XCircle size={14} strokeWidth={2} />
            )}
            {testMessage}
            </span>
          )}
        </div>
      </SettingsRow>
    </SettingsSection>
  );
}
