import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Link, useNavigate } from 'react-router';
import { ChevronLeft, Pencil, Plus, RefreshCw, Trash2, Wifi } from 'lucide-react';
import { useChatToolbarStore } from '@/stores/chatToolbar';
import { formatTimestampSec } from '@/lib/format';
import { useT } from '@/lib/i18n';
import Modal from '@/components/ui/Modal';
import './ProvidersPage.scss';

// ===== 类型 =====
type ProviderKind = 'openai' | 'anthropic';

interface ProviderConfig {
  id: string;
  name: string;
  base_url: string;
  api_key: string;
  active_model: string | null;
  kind: ProviderKind;
  created_at: number;
  updated_at: number;
}

const KIND_LABEL: Record<ProviderKind, string> = {
  openai: 'providers.page.kind-openai',
  anthropic: 'providers.page.kind-anthropic',
};

export default function ProvidersPage() {
  const t = useT();
  const navigate = useNavigate();
  const syncToolbarProviders = useChatToolbarStore((s) => s.loadProviders);

  // ===== 状态 =====
  const [providers, setProviders] = useState<ProviderConfig[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [showAddModal, setShowAddModal] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<ProviderConfig | null>(null);

  // ===== 新表单 =====
  const [newName, setNewName] = useState('');
  const [newBaseUrl, setNewBaseUrl] = useState('');
  const [newApiKey, setNewApiKey] = useState('');
  const [newKind, setNewKind] = useState<ProviderKind>('openai');
  const [formError, setFormError] = useState('');
  const [formSaving, setFormSaving] = useState(false);
  const [testing, setTesting] = useState<ProviderConfig | null>(null);

  // ===== 编辑表单 =====
  const [showEditModal, setShowEditModal] = useState(false);
  const [editTarget, setEditTarget] = useState<ProviderConfig | null>(null);
  const [editName, setEditName] = useState('');
  const [editBaseUrl, setEditBaseUrl] = useState('');
  const [editApiKey, setEditApiKey] = useState('');
  const [editKind, setEditKind] = useState<ProviderKind>('openai');
  const [editError, setEditError] = useState('');
  const [editSaving, setEditSaving] = useState(false);

  // ===== 加载 =====
  useEffect(() => {
    void loadProviders();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  async function loadProviders() {
    setLoading(true);
    setError('');
    try {
      setProviders(await invoke<ProviderConfig[]>('list_providers'));
    } catch (e) {
      setError(t('providers.page.failed-to-load-error', { error: String(e) }));
    } finally {
      setLoading(false);
    }
  }

  // ===== 添加 =====
  function openAddModal() {
    setNewName('');
    setNewBaseUrl('');
    setNewApiKey('');
    setNewKind('openai');
    setFormError('');
    setFormSaving(false);
    setShowAddModal(true);
  }

  async function saveNewProvider() {
    setFormError('');
    if (!newName.trim()) {
      setFormError(t('providers.page.enter-a-name'));
      return;
    }
    if (!newBaseUrl.trim()) {
      setFormError(t('providers.page.enter-an-api-url'));
      return;
    }

    setFormSaving(true);
    try {
      await invoke('save_provider', {
        name: newName.trim(),
        baseUrl: newBaseUrl.trim(),
        apiKey: newApiKey.trim(),
        activeModel: null,
        kind: newKind,
      });
      setShowAddModal(false);
      await loadProviders();
      void syncToolbarProviders(); // 同步全局 toolbar
    } catch (e) {
      setFormError(t('providers.page.save-failed-error', { error: String(e) }));
    } finally {
      setFormSaving(false);
    }
  }

  // ===== 编辑 =====
  function openEditModal(provider: ProviderConfig) {
    setEditTarget(provider);
    setEditName(provider.name);
    setEditBaseUrl(provider.base_url);
    setEditApiKey(provider.api_key);
    setEditKind(provider.kind);
    setEditError('');
    setEditSaving(false);
    setShowEditModal(true);
  }

  async function saveEditProvider() {
    setEditError('');
    if (!editTarget) return;
    if (!editName.trim()) {
      setEditError(t('providers.page.enter-a-name'));
      return;
    }
    if (!editBaseUrl.trim()) {
      setEditError(t('providers.page.enter-an-api-url'));
      return;
    }

    setEditSaving(true);
    try {
      await invoke('save_provider', {
        id: editTarget.id,
        name: editName.trim(),
        baseUrl: editBaseUrl.trim(),
        apiKey: editApiKey.trim(),
        activeModel: editTarget.active_model,
        kind: editKind,
      });
      setShowEditModal(false);
      setEditTarget(null);
      await loadProviders();
      void syncToolbarProviders(); // 同步全局 toolbar
    } catch (e) {
      setEditError(t('providers.page.save-failed-error', { error: String(e) }));
    } finally {
      setEditSaving(false);
    }
  }

  // ===== 删除 =====
  async function doDelete() {
    const target = deleteTarget;
    if (!target) return;
    try {
      await invoke('delete_provider', { id: target.id });
      setProviders((prev) => prev.filter((p) => p.id !== target.id));
      void syncToolbarProviders(); // 同步全局 toolbar
      setDeleteTarget(null);
    } catch (e) {
      setError(t('providers.page.delete-failed-error', { error: String(e) }));
      setDeleteTarget(null);
    }
  }

  // ===== 快速测试连接 =====
  async function testConnection(provider: ProviderConfig) {
    setTesting(provider);
    try {
      const models = await invoke<unknown[]>('fetch_provider_models', {
        baseUrl: provider.base_url,
        apiKey: provider.api_key,
        kind: provider.kind,
      });
      if (models.length > 0) {
        alert(t('providers.page.connected-found-count-available-models', { count: models.length }));
      } else {
        alert(t('providers.page.connected-but-no-models-found'));
      }
    } catch (e) {
      alert(t('providers.page.connection-failed-error', { error: String(e) }));
    } finally {
      setTesting(null);
    }
  }

  function maskKey(key: string): string {
    if (!key) return t('providers.page.not-set');
    if (key.length <= 8) return '••••';
    return key.slice(0, 4) + '••••••••' + key.slice(-4);
  }

  return (
    <div className="providers-page">
      <div className="providers-page__header">
        <div className="providers-page__header-left">
          <Link to="/settings" className="providers-page__back" title={t('providers.page.back-to-settings')}>
            <ChevronLeft size={14} strokeWidth={2.5} />
            {t('providers.page.back-to-settings')}
          </Link>
          <h1 className="providers-page__title">{t('providers.page.ai-providers')}</h1>
          <p className="providers-page__subtitle">{t('providers.page.configure-openai-compatible-anthropic-pr')}</p>
        </div>
        <div className="providers-page__actions">
          <button
            className="providers-page__refresh"
            onClick={() => void loadProviders()}
            disabled={loading}
          >
            <RefreshCw size={16} strokeWidth={2.5} />
            {t('providers.page.refresh')}
          </button>
          <button className="btn-add" onClick={openAddModal}>
            <Plus size={16} strokeWidth={2.5} />
            {t('providers.page.add-provider')}
          </button>
        </div>
      </div>

      {error && (
        <div className="providers-page__error">
          <span>⚠️</span>
          <span>{error}</span>
          <button className="providers-page__error-dismiss" onClick={() => setError('')}>
            ✕
          </button>
        </div>
      )}

      {loading && (
        <div className="providers-page__loading">
          <div className="spinner" />
          <span>{t('providers.page.loading')}</span>
        </div>
      )}

      {!loading && providers.length === 0 && !error && (
        <div className="providers-page__empty">
          <span className="providers-page__empty-icon">🔌</span>
          <h3>{t('providers.page.no-providers-added-yet')}</h3>
          <p>{t('providers.page.click-add-provider-above-to-add-your-fir')}</p>
        </div>
      )}

      {!loading && providers.length > 0 && (
        <>
          <div className="providers-page__count">
            {t('providers.page.count-providers', { count: providers.length })}
          </div>
          <div className="providers-page__grid">
            {providers.map((provider) => {
              const isTesting = testing?.id === provider.id;
              return (
                <div key={provider.id} className="providers-page__card">
                  <div className="providers-page__card-header">
                    <span className="providers-page__icon">🔌</span>
                    <div className="providers-page__info">
                      <h3 className="providers-page__name">{provider.name}</h3>
                      <div className="providers-page__meta">
                        <span className="providers-page__meta-tag">{provider.base_url}</span>
                        <span className="providers-page__meta-tag providers-page__meta-tag--kind">
                          {t(KIND_LABEL[provider.kind] ?? 'providers.page.kind-openai')}
                        </span>
                      </div>
                    </div>
                  </div>

                  <div className="providers-page__details">
                    <div className="providers-page__detail-row">
                      <span className="providers-page__detail-label">{t('providers.page.current-model')}</span>
                      <span
                        className="providers-page__detail-value"
                        title={provider.active_model ?? ''}
                      >
                        {provider.active_model ?? t('providers.page.not-selected')}
                      </span>
                    </div>
                    <div className="providers-page__detail-row">
                      <span className="providers-page__detail-label">API Key</span>
                      <span className="providers-page__detail-value providers-page__detail-value--mono">
                        {maskKey(provider.api_key)}
                      </span>
                    </div>
                    <div className="providers-page__detail-row">
                      <span className="providers-page__detail-label">{t('providers.page.created')}</span>
                      <span className="providers-page__detail-value">
                        {formatTimestampSec(provider.created_at)}
                      </span>
                    </div>
                  </div>

                  <div className="providers-page__footer">
                    <div className="providers-page__footer-left">
                      <button
                        className="providers-page__btn-delete"
                        onClick={() => setDeleteTarget(provider)}
                        title={t('providers.page.delete')}
                      >
                        <Trash2 size={14} strokeWidth={2.5} />
                      </button>
                      {isTesting && (
                        <span className="providers-page__action-loading">
                          <span className="mini-spinner" />
                          {t('providers.page.testing')}
                        </span>
                      )}
                    </div>
                    <div className="providers-page__footer-actions">
                      <button
                        className="providers-page__btn-test"
                        onClick={() => testConnection(provider)}
                        disabled={isTesting}
                        title={t('providers.page.test-connection')}
                      >
                        <Wifi size={14} strokeWidth={2.5} />
                        {t('providers.page.test')}
                      </button>
                      <button
                        className="providers-page__btn-edit"
                        onClick={() => openEditModal(provider)}
                        title={t('providers.page.edit')}
                      >
                        <Pencil size={14} strokeWidth={2.5} />
                        {t('providers.page.edit')}
                      </button>
                      <button
                        className="providers-page__btn-detail"
                        onClick={() => navigate(`/providers/${provider.id}`)}
                      >
                        {t('providers.page.details')}
                      </button>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        </>
      )}

      {/* 添加弹窗 */}
      {showAddModal && (
        <Modal
          open
          title={t('providers.page.add-provider-2')}
          onClose={() => setShowAddModal(false)}
          closeOnOverlay={false}
          footer={
            <button className="btn-save" onClick={saveNewProvider} disabled={formSaving}>
              {formSaving ? t('providers.page.saving') : t('providers.page.save')}
            </button>
          }
        >
          {formError && <div className="form-error">{formError}</div>}
          <div className="form-group">
            <label>{t('providers.page.provider-type')}</label>
            <div className="kind-seg">
              <button
                type="button"
                className={`kind-seg__btn ${newKind === 'openai' ? 'kind-seg__btn--active' : ''}`}
                onClick={() => setNewKind('openai')}
              >
                {t('providers.page.openai-compatible')}
              </button>
              <button
                type="button"
                className={`kind-seg__btn ${newKind === 'anthropic' ? 'kind-seg__btn--active' : ''}`}
                onClick={() => setNewKind('anthropic')}
              >
                Anthropic
              </button>
            </div>
            <p className="input-hint">
              {newKind === 'anthropic'
                ? t('providers.page.anthropic-native-messages-api-authentica')
                : t('providers.page.for-openai-compatible-gateways-and-local')}
            </p>
          </div>
          <div className="form-group">
            <label>{t('providers.page.name')}</label>
            <input
              type="text"
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
              placeholder={t('providers.page.e-g-local-ollama')}
            />
          </div>
          <div className="form-group">
            <label>{t('providers.page.api-url')}</label>
            <input
              type="text"
              value={newBaseUrl}
              onChange={(e) => setNewBaseUrl(e.target.value)}
              placeholder={newKind === 'anthropic' ? 'https://api.anthropic.com' : 'https://api.openai.com/v1'}
            />
{newKind === 'anthropic' ? (
            <p className="input-hint">
              {t('providers.page.same-as-claude-code-s')} <code>ANTHROPIC_BASE_URL</code> {t('providers.page.v1-optional')}
            </p>
            ) : (
            <p className="input-hint">
              {t('providers.page.openai-compatible-api-base-url-usually-e')}
            </p>
            )}
          </div>
          <div className="form-group">
            <label>
              API Key <span className="optional-tag">{t('providers.page.optional')}</span>
            </label>
            <input
              type="password"
              value={newApiKey}
              onChange={(e) => setNewApiKey(e.target.value)}
              placeholder="sk-..."
            />
            <p className="input-hint">{t('providers.page.some-local-services-need-no-key-leave-bl')}</p>
          </div>
        </Modal>
      )}

      {/* 编辑服务商弹窗 */}
      {showEditModal && (
        <Modal
          open
          title={t('providers.page.edit-provider')}
          onClose={() => setShowEditModal(false)}
          closeOnOverlay={false}
          footer={
            <button className="btn-save" onClick={saveEditProvider} disabled={editSaving}>
              {editSaving ? t('providers.page.saving') : t('providers.page.save')}
            </button>
          }
        >
          {editError && <div className="form-error">{editError}</div>}
          <div className="form-group">
            <label>{t('providers.page.provider-type')}</label>
            <div className="kind-seg">
              <button
                type="button"
                className={`kind-seg__btn ${editKind === 'openai' ? 'kind-seg__btn--active' : ''}`}
                onClick={() => setEditKind('openai')}
              >
                {t('providers.page.openai-compatible')}
              </button>
              <button
                type="button"
                className={`kind-seg__btn ${editKind === 'anthropic' ? 'kind-seg__btn--active' : ''}`}
                onClick={() => setEditKind('anthropic')}
              >
                Anthropic
              </button>
            </div>
            <p className="input-hint">
              {editKind === 'anthropic'
                ? t('providers.page.anthropic-native-messages-api-authentica')
                : t('providers.page.for-openai-compatible-gateways-and-local')}
            </p>
          </div>
          <div className="form-group">
            <label>{t('providers.page.name')}</label>
            <input
              type="text"
              value={editName}
              onChange={(e) => setEditName(e.target.value)}
              placeholder={t('providers.page.e-g-local-ollama')}
            />
          </div>
          <div className="form-group">
            <label>{t('providers.page.api-url')}</label>
            <input
              type="text"
              value={editBaseUrl}
              onChange={(e) => setEditBaseUrl(e.target.value)}
              placeholder={editKind === 'anthropic' ? 'https://api.anthropic.com' : 'https://api.openai.com/v1'}
            />
{editKind === 'anthropic' ? (
            <p className="input-hint">
              {t('providers.page.same-as-claude-code-s')} <code>ANTHROPIC_BASE_URL</code> {t('providers.page.v1-optional')}
            </p>
            ) : (
            <p className="input-hint">
              {t('providers.page.openai-compatible-api-base-url-usually-e')}
            </p>
            )}
          </div>
          <div className="form-group">
            <label>
              API Key <span className="optional-tag">{t('providers.page.optional')}</span>
            </label>
            <input
              type="password"
              value={editApiKey}
              onChange={(e) => setEditApiKey(e.target.value)}
              placeholder="sk-..."
            />
            <p className="input-hint">{t('providers.page.some-local-services-need-no-key-leave-bl')}</p>
          </div>
        </Modal>
      )}

      {/* 删除确认弹窗 */}
      {deleteTarget && (
        <Modal
          open
          title={t('providers.page.delete-2')}
          onClose={() => setDeleteTarget(null)}
          variant="confirm"
          footer={
            <button className="btn-danger" onClick={doDelete}>
              {t('providers.page.delete-2')}
            </button>
          }
        >
          <div className="confirm-text">
            {t('providers.page.delete-provider-name', { name: deleteTarget.name })}
          </div>
        </Modal>
      )}
    </div>
  );
}
