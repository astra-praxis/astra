import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import Modal from '@/components/ui/Modal';
import { useT } from '@/lib/i18n';
import type { ModelConfig, PathCheckResult } from './types';
import './ModelFormModal.scss';

interface ModelFormModalProps {
  /** null = 添加模式；传入模型 = 编辑模式 */
  model?: ModelConfig | null;
  onClose: () => void;
  /** 保存成功后由页面刷新列表 */
  onSaved: () => void;
}

export default function ModelFormModal({ model = null, onClose, onSaved }: ModelFormModalProps) {
  const t = useT();
  // 仅捕获初值：弹窗每次打开都全新挂载
  const isEdit = model !== null;
  const initial = model ?? {
    name: '',
    server_path: '',
    model_path: '',
    port: 8080,
    ngl: 999,
  };

  const [name, setName] = useState(initial.name);
  const [serverPath, setServerPath] = useState(initial.server_path);
  const [modelPath, setModelPath] = useState(initial.model_path);
  const [port, setPort] = useState(String(initial.port));
  const [ngl, setNgl] = useState(String(initial.ngl));
  const [formError, setFormError] = useState('');
  const [formSaving, setFormSaving] = useState(false);
  const [pathChecking, setPathChecking] = useState(false);
  const [pathResult, setPathResult] = useState<PathCheckResult | null>(null);

  async function save() {
    setFormError('');
    if (!name.trim()) {
      setFormError(t('models.form.enter-a-model-name'));
      return;
    }
    if (!modelPath.trim()) {
      setFormError(t('models.form.enter-the-model-file-path'));
      return;
    }
    const portNum = Number(port);
    if (!port || portNum < 1 || portNum > 65535) {
      setFormError(t('models.form.port-must-be-1-65535'));
      return;
    }
    const nglNum = Number(ngl);
    if (ngl.trim() === '' || nglNum < 0 || !Number.isInteger(nglNum)) {
      setFormError(t('models.form.ngl-must-be-a-non-negative-integer'));
      return;
    }

    setFormSaving(true);
    try {
      const config: ModelConfig = {
        // 编辑保持原 ID；添加按名称+端口生成
        id: model
          ? model.id
          : `model-${name.trim().toLowerCase().replace(/\s+/g, '-').trim()}-${portNum}`,
        name: name.trim(),
        model_path: modelPath.trim(),
        server_path: serverPath.trim() || 'llama', // 空则默认使用 'llama'
        port: portNum,
        ngl: nglNum,
      };
      await invoke('save_model_config', { model: config });
      onClose();
      onSaved();
    } catch (e) {
      setFormError(t('models.form.save-failed-error', { error: String(e) }));
    } finally {
      setFormSaving(false);
    }
  }

  async function checkPaths() {
    setPathChecking(true);
    setPathResult(null);
    try {
      const [modelValid, modelError, serverValid, serverError] = await invoke<
        [boolean, string, boolean, string]
      >('check_model_paths', { modelPath, serverPath });
      setPathResult({ modelValid, modelError, serverValid, serverError });
    } catch (e) {
      setPathResult({
        modelValid: false,
        modelError: t('models.form.check-failed-error', { error: String(e) }),
        serverValid: false,
        serverError: '',
      });
    } finally {
      setPathChecking(false);
    }
  }

  return (
    <Modal
      open
      title={isEdit ? t('models.form.edit-model') : t('models.form.add-model')}
      onClose={onClose}
      closeOnOverlay={false}
      footer={
        <button className="btn-save" onClick={save} disabled={formSaving}>
          {formSaving ? t('models.form.saving') : t('models.form.save')}
        </button>
      }
    >
      {formError && <div className="form-error">{formError}</div>}
      <div className="form-group">
        <label>{t('models.form.model-name')}</label>
        <input
          type="text"
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder={t('models.form.e-g-qwen2-5-7b')}
        />
      </div>
      <div className="form-group">
        <label>
          {t('models.form.llama-path')} <span className="optional-tag">{t('models.form.optional')}</span>
        </label>
        <input
          type="text"
          value={serverPath}
          onChange={(e) => setServerPath(e.target.value)}
          placeholder={t('models.form.leave-blank-to-use-llama-from-path')}
        />
        <p className="input-hint">
          {t('models.form.if-the-environment-variable-is-set-leave')} <code>llama</code> {t('models.form.command')}
        </p>
      </div>
      <div className="form-group">
        <label>{t('models.form.model-file-path-gguf')}</label>
        <input
          type="text"
          value={modelPath}
          onChange={(e) => setModelPath(e.target.value)}
          placeholder="/path/to/model.gguf"
        />
      </div>
      <div className="form-row">
        <div className="form-group">
          <label>{t('models.form.port')}</label>
          <input
            type="number"
            value={port}
            onChange={(e) => setPort(e.target.value)}
            min={1}
            max={65535}
          />
        </div>
        <div className="form-group">
          <label>{t('models.form.ngl-gpu-layers')}</label>
          <input type="number" value={ngl} onChange={(e) => setNgl(e.target.value)} min={0} />
        </div>
      </div>

      {/* 路径校验区域 */}
      <div className="path-check-section">
        <button className="btn-check" onClick={checkPaths} disabled={pathChecking}>
          {pathChecking ? (
            <>
              <span className="btn-spinner" />
              {t('models.form.checking')}
            </>
          ) : (
            <>{t('models.form.check-paths')}</>
          )}
        </button>
        {pathResult && (
          <div className="path-result">
            <div
              className={`path-result-item ${
                pathResult.modelValid ? 'path-ok' : 'path-fail'
              }`}
            >
              {pathResult.modelValid ? '✅' : '❌'}{' '}
              {t('models.form.model-file-status', {
                status: pathResult.modelValid ? t('models.form.valid') : pathResult.modelError,
              })}
            </div>
            <div
              className={`path-result-item ${
                pathResult.serverValid ? 'path-ok' : 'path-fail'
              }`}
            >
              {pathResult.serverValid ? '✅' : '❌'}{' '}
              {t('models.form.llama-path-status', {
                status: pathResult.serverValid ? t('models.form.valid') : pathResult.serverError,
              })}
            </div>
          </div>
        )}
      </div>
    </Modal>
  );
}
