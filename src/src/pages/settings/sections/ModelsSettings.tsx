/**
 * 模型与服务商（主从视图）
 *
 * 左栏：服务商列表 + 新增；右栏平铺：Label / Kind / Base URL / API Key + 测试连接，
 * 下方模型区：能力徽章（工具/视觉/思考，可点切换）、上下文窗口下拉、
 * 设主模型 / 设为记忆摘要 / 删除，支持手动输入与「从接口拉取」多选导入。
 *
 * 存储：结构 → ~/.astra/config.toml 的 [providers.*] / [model]；密钥 → secrets.json。
 * 端点表单需点「保存」；模型区的能力/上下文/增删是即时操作。
 * 纯字符串模型保持纯字符串（能力全部走后端字典推导），只有用户覆盖的项
 * 才写成内联表 —— 由后端的 detailed 标记决定。
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import {
  Brain,
  Check,
  Cloud,
  Eye,
  KeyRound,
  Loader2,
  Plug,
  Plus,
  Sparkles,
  Star,
  Trash2,
  TriangleAlert,
  Wrench,
} from 'lucide-react';
import { SettingGroup, SettingsPageShell, type SectionProps } from '@/components/settings';
import { formatContextWindow } from '@/lib/modelCaps';
import { useT } from '@/lib/i18n';
import './ModelsSettings.scss';

type ProviderKind = 'openai' | 'anthropic';

interface ModelView {
  id: string;
  context_window: number;
  max_output_tokens?: number | null;
  tools: boolean;
  vision: boolean;
  reasoning: boolean;
  detailed?: boolean;
}

interface ProviderInfo {
  id: string;
  name: string;
  base_url: string;
  api_key: string;
  api_key_ref?: string | null;
  active_model: string | null;
  models: ModelView[];
  kind: ProviderKind;
}

interface SettingsProjection {
  memory_summary_ref?: string | null;
}

/** 提交给后端的模型条目：只带需要覆盖的字段（全空 = 纯字符串） */
interface ModelInput {
  id: string;
  context_window?: number;
  max_output_tokens?: number | null;
  tools?: boolean;
  vision?: boolean;
  reasoning?: boolean;
}

const CONTEXT_OPTIONS = [64_000, 128_000, 200_000, 400_000, 1_000_000];

/** 已覆盖模型 → 全量显式；纯字符串模型 → 只保留 id（继续走推导） */
function toInput(model: ModelView): ModelInput {
  if (!model.detailed) return { id: model.id };
  return {
    id: model.id,
    context_window: model.context_window,
    max_output_tokens: model.max_output_tokens ?? null,
    tools: model.tools,
    vision: model.vision,
    reasoning: model.reasoning,
  };
}

export default function ModelsSettings({ title, desc, layout }: SectionProps) {
  const t = useT();

  const [providers, setProviders] = useState<ProviderInfo[]>([]);
  const [summaryRef, setSummaryRef] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');

  // 右栏端点表单
  const [isNew, setIsNew] = useState(false);
  const [label, setLabel] = useState('');
  const [kind, setKind] = useState<ProviderKind>('openai');
  const [baseUrl, setBaseUrl] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [manualKey, setManualKey] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testMessage, setTestMessage] = useState('');
  const [newModel, setNewModel] = useState('');
  const [confirmDelete, setConfirmDelete] = useState(false);

  // 从接口拉取
  const [remoteModels, setRemoteModels] = useState<string[] | null>(null);
  const [remoteSelected, setRemoteSelected] = useState<Set<string>>(new Set());
  const [fetching, setFetching] = useState(false);

  const selected = useMemo(
    () => providers.find((p) => p.id === selectedId) ?? null,
    [providers, selectedId],
  );

  const load = useCallback(async () => {
    try {
      const [list, settings] = await Promise.all([
        invoke<ProviderInfo[]>('list_providers'),
        invoke<SettingsProjection>('get_settings').catch(() => ({}) as SettingsProjection),
      ]);
      setProviders(list);
      setSummaryRef(settings.memory_summary_ref ?? null);
      setError('');
      return list;
    } catch (e) {
      setError(String(e));
      return [];
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load().then((list) => {
      if (list.length > 0) setSelectedId(list[0].id);
    });
  }, [load]);

  // 选中项变化 → 表单回填
  useEffect(() => {
    if (isNew) return;
    if (!selected) return;
    setLabel(selected.name);
    setKind(selected.kind);
    setBaseUrl(selected.base_url);
    setApiKey(selected.api_key);
    setManualKey(!(selected.api_key_ref ?? '').startsWith('env:'));
    setTestMessage('');
    setSaved(false);
    setConfirmDelete(false);
    setRemoteModels(null);
    setRemoteSelected(new Set());
  }, [selected, isNew]);

  function startNew() {
    setIsNew(true);
    setSelectedId(null);
    setLabel('');
    setKind('openai');
    setBaseUrl('');
    setApiKey('');
    setManualKey(true);
    setTestMessage('');
    setSaved(false);
    setError('');
    setRemoteModels(null);
  }

  function selectProvider(id: string) {
    setIsNew(false);
    setSelectedId(id);
    setError('');
  }

  const envRef =
    selected && (selected.api_key_ref ?? '').startsWith('env:')
      ? (selected.api_key_ref as string).slice(4)
      : null;

  async function testConnection() {
    setTesting(true);
    setTestMessage('');
    try {
      const models = await invoke<{ id: string }[]>('fetch_provider_models', {
        baseUrl: baseUrl.trim(),
        apiKey,
        kind,
      });
      setTestMessage(t('settings.models.test-ok', { n: models.length }));
    } catch (e) {
      setTestMessage(t('settings.models.test-failed', { error: String(e) }));
    } finally {
      setTesting(false);
    }
  }

  async function saveProvider() {
    if (saving) return;
    setSaving(true);
    setError('');
    try {
      const result = await invoke<ProviderInfo>('save_provider', {
        id: isNew ? null : selectedId,
        name: label,
        baseUrl,
        apiKey,
        activeModel: isNew ? null : (selected?.active_model ?? null),
        kind,
        models: isNew ? [] : (selected?.models ?? []).map(toInput),
      });
      await load();
      setIsNew(false);
      setSelectedId(result.id);
      setSaved(true);
      window.setTimeout(() => setSaved(false), 2000);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  async function deleteProvider() {
    if (!selectedId) return;
    if (!confirmDelete) {
      setConfirmDelete(true);
      return;
    }
    try {
      await invoke('delete_provider', { id: selectedId });
      const list = await load();
      setSelectedId(list[0]?.id ?? null);
      setConfirmDelete(false);
    } catch (e) {
      setError(String(e));
    }
  }

  /** 模型区即时操作：数组变更后立即落盘 */
  async function persistModels(models: ModelInput[]) {
    if (!selected) return;
    try {
      await invoke('save_provider', {
        id: selected.id,
        name: selected.name,
        baseUrl: selected.base_url,
        apiKey: selected.api_key,
        activeModel: selected.active_model,
        kind: selected.kind,
        models,
      });
      await load();
    } catch (e) {
      setError(String(e));
    }
  }

  /** 替换某条模型（保留其余原样） */
  async function patchModel(id: string, patch: Partial<ModelInput>) {
    if (!selected) return;
    const next = selected.models.map((m) =>
      m.id === id ? { ...toInput(m), ...patch, id } : toInput(m),
    );
    await persistModels(next);
  }

  async function addModel(id: string) {
    const trimmed = id.trim();
    if (!selected || !trimmed || selected.models.some((m) => m.id === trimmed)) return;
    setNewModel('');
    await persistModels([...selected.models.map(toInput), { id: trimmed }]);
  }

  async function removeModel(id: string) {
    if (!selected) return;
    if (selected.active_model === id) {
      setError(t('settings.models.cannot-remove-active'));
      return;
    }
    await persistModels(selected.models.filter((m) => m.id !== id).map(toInput));
  }

  async function makeDefault(id: string) {
    if (!selected) return;
    try {
      await invoke('set_active_model', { providerId: selected.id, modelId: id });
      await load();
    } catch (e) {
      setError(String(e));
    }
  }

  async function setSummary(id: string | null) {
    if (!selected) return;
    try {
      await invoke('set_summary_model', { providerId: id ? selected.id : null, modelId: id });
      await load();
    } catch (e) {
      setError(String(e));
    }
  }

  async function fetchRemoteModels() {
    if (!selected) return;
    setFetching(true);
    setError('');
    try {
      const list = await invoke<{ id: string }[]>('fetch_provider_models_by_id', {
        providerId: selected.id,
      });
      const known = new Set(selected.models.map((m) => m.id));
      const ids = list.map((m) => m.id).filter((id) => !known.has(id));
      setRemoteModels(ids);
      setRemoteSelected(new Set(ids.slice(0, 0)));
      if (ids.length === 0) setError(t('settings.models.remote-empty'));
    } catch (e) {
      setError(String(e));
    } finally {
      setFetching(false);
    }
  }

  async function importRemote() {
    if (!selected || remoteSelected.size === 0) return;
    const existing = selected.models.map(toInput);
    const additions: ModelInput[] = [...remoteSelected].map((id) => ({ id }));
    await persistModels([...existing, ...additions]);
    setRemoteModels(null);
    setRemoteSelected(new Set());
  }

  const summaryModel =
    summaryRef && selected && summaryRef.startsWith(`${selected.id}/`)
      ? summaryRef.slice(selected.id.length + 1)
      : null;

  return (
    <SettingsPageShell title={title} desc={desc} layout={layout}>
      <SettingGroup>
        {error && (
          <div className="models-settings__error">
            <TriangleAlert size={14} strokeWidth={2} />
            <span>{error}</span>
          </div>
        )}

        <div className="models-settings">
          {/* ===== 左栏：服务商列表 ===== */}
          <aside className="models-rail">
            <div className="models-rail__head">{t('settings.models.providers')}</div>
            {loading ? (
              <div className="models-rail__hint">
                <Loader2 size={13} className="spin" />
              </div>
            ) : (
              providers.map((p) => (
                <button
                  key={p.id}
                  type="button"
                  className={`models-rail__item${p.id === selectedId ? ' is-active' : ''}`}
                  onClick={() => selectProvider(p.id)}
                >
                  <span className="models-rail__icon">
                    {p.kind === 'anthropic' ? (
                      <Sparkles size={13} strokeWidth={1.9} />
                    ) : (
                      <Cloud size={13} strokeWidth={1.9} />
                    )}
                  </span>
                  <span className="models-rail__name">{p.name}</span>
                  {p.active_model && <Star size={11} strokeWidth={2} className="models-rail__star" />}
                </button>
              ))
            )}
            <button type="button" className="models-rail__add" onClick={startNew}>
              <Plus size={13} strokeWidth={2.2} />
              {t('settings.models.add-provider')}
            </button>
          </aside>

          {/* ===== 右栏：平铺表单 ===== */}
          <div className="models-main">
            {!selected && !isNew ? (
              <div className="models-main__empty">
                <Plug size={20} strokeWidth={1.6} />
                <p>{t('settings.models.empty-hint')}</p>
                <button type="button" className="models-btn is-primary" onClick={startNew}>
                  <Plus size={13} strokeWidth={2.2} />
                  {t('settings.models.add-provider')}
                </button>
              </div>
            ) : (
              <>
                <div className="models-form">
                  <label className="models-field">
                    <span>{t('settings.models.field.label')}</span>
                    <input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="OpenAI" />
                  </label>

                  <label className="models-field">
                    <span>{t('settings.models.field.kind')}</span>
                    <select value={kind} onChange={(e) => setKind(e.target.value as ProviderKind)}>
                      <option value="openai">openai-compatible</option>
                      <option value="anthropic">anthropic</option>
                    </select>
                  </label>

                  <label className="models-field models-field--wide">
                    <span>{t('settings.models.field.base-url')}</span>
                    <input
                      value={baseUrl}
                      onChange={(e) => setBaseUrl(e.target.value)}
                      placeholder="https://api.openai.com/v1"
                      spellCheck={false}
                    />
                  </label>

                  <div className="models-field models-field--wide">
                    <span>{t('settings.models.field.api-key')}</span>
                    {envRef && !manualKey ? (
                      <div className="models-env">
                        <span className="models-env__chip">
                          <KeyRound size={12} strokeWidth={2} />
                          env:{envRef}
                        </span>
                        <button
                          type="button"
                          className="models-btn is-ghost"
                          onClick={() => {
                            setManualKey(true);
                            setApiKey('');
                          }}
                        >
                          {t('settings.models.use-manual-key')}
                        </button>
                      </div>
                    ) : (
                      <input
                        type="password"
                        value={apiKey}
                        onChange={(e) => setApiKey(e.target.value)}
                        placeholder={selected ? t('settings.models.key-unchanged') : 'sk-...'}
                        spellCheck={false}
                        autoComplete="off"
                      />
                    )}
                  </div>

                  <div className="models-form__actions">
                    <button
                      type="button"
                      className="models-btn"
                      onClick={() => void testConnection()}
                      disabled={testing || !baseUrl.trim()}
                    >
                      {testing ? <Loader2 size={13} className="spin" /> : <Plug size={13} strokeWidth={2} />}
                      {t('settings.models.test')}
                    </button>
                    <button
                      type="button"
                      className="models-btn"
                      onClick={() => void saveProvider()}
                      disabled={saving || !label.trim() || !baseUrl.trim()}
                    >
                      {saving ? (
                        <Loader2 size={13} className="spin" />
                      ) : saved ? (
                        <Check size={13} strokeWidth={2.5} />
                      ) : null}
                      {saved ? t('settings.models.saved') : t('settings.models.save')}
                    </button>
                    {!isNew && (
                      <button
                        type="button"
                        className={`models-btn is-danger${confirmDelete ? ' is-confirming' : ''}`}
                        onClick={() => void deleteProvider()}
                        onBlur={() => setConfirmDelete(false)}
                      >
                        <Trash2 size={13} strokeWidth={2} />
                        {confirmDelete ? t('settings.models.delete-confirm') : t('settings.models.delete')}
                      </button>
                    )}
                  </div>
                  {testMessage && <div className="models-test-msg">{testMessage}</div>}
                </div>

                {/* ===== 模型区 ===== */}
                {selected && (
                  <div className="models-list">
                    <div className="models-list__head">
                      <span>{t('settings.models.models-title')}</span>
                      <span className="models-list__count">{selected.models.length}</span>
                      <span className="models-list__spacer" />
                      <button
                        type="button"
                        className="models-btn"
                        onClick={() => void fetchRemoteModels()}
                        disabled={fetching || !selected.base_url}
                      >
                        {fetching ? (
                          <Loader2 size={13} className="spin" />
                        ) : (
                          <Cloud size={13} strokeWidth={2} />
                        )}
                        {t('settings.models.fetch-remote')}
                      </button>
                    </div>

                    {selected.models.length === 0 && (
                      <div className="models-list__empty">{t('settings.models.no-models')}</div>
                    )}

                    {selected.models.map((model) => {
                      const isDefault = selected.active_model === model.id;
                      const isSummary = summaryModel === model.id;
                      return (
                        <div key={model.id} className="models-row">
                          <span className="models-row__id" title={model.id}>
                            {model.id}
                          </span>

                          {/* 能力徽章：点击切换（写回配置，纯字符串会自动升级为内联表） */}
                          <span className="models-caps">
                            <button
                              type="button"
                              className={`models-cap${model.tools ? ' is-on' : ''}`}
                              title={t('settings.models.cap-tools')}
                              aria-pressed={model.tools}
                              onClick={() => void patchModel(model.id, { tools: !model.tools })}
                            >
                              <Wrench size={11} strokeWidth={2} />
                            </button>
                            <button
                              type="button"
                              className={`models-cap${model.vision ? ' is-on' : ''}`}
                              title={t('settings.models.cap-vision')}
                              aria-pressed={model.vision}
                              onClick={() => void patchModel(model.id, { vision: !model.vision })}
                            >
                              <Eye size={11} strokeWidth={2} />
                            </button>
                            <button
                              type="button"
                              className={`models-cap${model.reasoning ? ' is-on' : ''}`}
                              title={t('settings.models.cap-reasoning')}
                              aria-pressed={model.reasoning}
                              onClick={() => void patchModel(model.id, { reasoning: !model.reasoning })}
                            >
                              <Brain size={11} strokeWidth={2} />
                            </button>
                          </span>

                          <select
                            className="models-context"
                            value={model.context_window}
                            title={t('settings.models.context-window')}
                            onChange={(e) =>
                              void patchModel(model.id, {
                                context_window: Number(e.target.value),
                              })
                            }
                          >
                            {!CONTEXT_OPTIONS.includes(model.context_window) && (
                              <option value={model.context_window}>
                                {formatContextWindow(model.context_window)}
                              </option>
                            )}
                            {CONTEXT_OPTIONS.map((n) => (
                              <option key={n} value={n}>
                                {formatContextWindow(n)}
                              </option>
                            ))}
                          </select>

                          {isDefault && (
                            <span className="models-badge is-default">{t('settings.models.default-badge')}</span>
                          )}
                          {isSummary && (
                            <span className="models-badge is-summary">{t('settings.models.summary-badge')}</span>
                          )}

                          <span className="models-row__actions">
                            {!isDefault && (
                              <button
                                type="button"
                                className="models-icon-btn"
                                title={t('settings.models.set-default')}
                                onClick={() => void makeDefault(model.id)}
                              >
                                <Star size={13} strokeWidth={1.9} />
                              </button>
                            )}
                            <button
                              type="button"
                              className={`models-icon-btn${isSummary ? ' is-on' : ''}`}
                              title={
                                isSummary
                                  ? t('settings.models.clear-summary')
                                  : t('settings.models.set-summary')
                              }
                              onClick={() => void setSummary(isSummary ? null : model.id)}
                            >
                              <Sparkles size={13} strokeWidth={1.9} />
                            </button>
                            <button
                              type="button"
                              className="models-icon-btn is-danger"
                              title={t('settings.models.remove-model')}
                              onClick={() => void removeModel(model.id)}
                            >
                              <Trash2 size={13} strokeWidth={1.9} />
                            </button>
                          </span>
                        </div>
                      );
                    })}

                    <div className="models-add">
                      <input
                        value={newModel}
                        onChange={(e) => setNewModel(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') {
                            e.preventDefault();
                            void addModel(newModel);
                          }
                        }}
                        placeholder={t('settings.models.add-model-placeholder')}
                        spellCheck={false}
                      />
                      <button
                        type="button"
                        className="models-btn"
                        onClick={() => void addModel(newModel)}
                        disabled={!newModel.trim()}
                      >
                        <Plus size={13} strokeWidth={2.2} />
                        {t('settings.models.add-model')}
                      </button>
                    </div>

                    {/* 从接口拉取的候选（未在清单里的） */}
                    {remoteModels && (
                      <div className="models-remote">
                        <div className="models-remote__head">
                          <span>{t('settings.models.remote-title', { n: remoteModels.length })}</span>
                          <button
                            type="button"
                            className="models-btn is-ghost"
                            onClick={() => setRemoteModels(null)}
                          >
                            {t('layout.workspace.cancel')}
                          </button>
                          <button
                            type="button"
                            className="models-btn"
                            disabled={remoteSelected.size === 0}
                            onClick={() => void importRemote()}
                          >
                            <Plus size={13} strokeWidth={2.2} />
                            {t('settings.models.remote-import', { n: remoteSelected.size })}
                          </button>
                        </div>
                        <div className="models-remote__list">
                          {remoteModels.map((id) => {
                            const checked = remoteSelected.has(id);
                            return (
                              <label key={id} className={`models-remote__item${checked ? ' is-on' : ''}`}>
                                <input
                                  type="checkbox"
                                  checked={checked}
                                  onChange={() => {
                                    setRemoteSelected((prev) => {
                                      const next = new Set(prev);
                                      if (next.has(id)) next.delete(id);
                                      else next.add(id);
                                      return next;
                                    });
                                  }}
                                />
                                <span>{id}</span>
                              </label>
                            );
                          })}
                        </div>
                      </div>
                    )}
                  </div>
                )}
              </>
            )}
          </div>
        </div>
      </SettingGroup>
    </SettingsPageShell>
  );
}
