/**
 * 设置 · 设备与中继：持久设备 key 管理（创建 / 撤销 / 删除）与公网中继配置。
 * 从手机遥控页（RemotePage）整体迁入：桥的生命周期与配对二维码留在遥控页，
 * 长期绑定的密钥与中继属于「配置」，归设置中心。
 * 样式复用 RemotePage.scss（类名沿用 remote-page__ 前缀，避免样式双份漂移）。
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import {
  Check, Copy, Globe, KeyRound, Plus, RefreshCw, Square, Trash2, Play,
} from 'lucide-react';
import { invoke } from '@tauri-apps/api/core';
import { useMobileBridgeStore, type BridgeKeyView, type CreatedKey } from '@/stores/mobile';
import type { AgentSessionMeta } from '@/pages/agent/AgentHistoryPanel';
import { useT } from '@/lib/i18n';
import '../../../components/mobile/RemotePanel.scss';

const EXPIRY_OPTIONS = [
  { days: null, label: 'settings.remote.expiry-never' },
  { days: 7, label: 'settings.remote.expiry-7d' },
  { days: 30, label: 'settings.remote.expiry-30d' },
] as const;

function formatTime(ms: number | null): string {
  if (!ms) return '—';
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export default function RemoteSettings() {
  const t = useT();
  const info = useMobileBridgeStore((s) => s.info);
  const keys = useMobileBridgeStore((s) => s.keys);
  const keysLoading = useMobileBridgeStore((s) => s.keysLoading);
  const refreshKeys = useMobileBridgeStore((s) => s.refreshKeys);
  const createKey = useMobileBridgeStore((s) => s.createKey);
  const revokeKey = useMobileBridgeStore((s) => s.revokeKey);
  const deleteKey = useMobileBridgeStore((s) => s.deleteKey);
  const relayStarting = useMobileBridgeStore((s) => s.relayStarting);
  const relayStopping = useMobileBridgeStore((s) => s.relayStopping);
  const relayError = useMobileBridgeStore((s) => s.relayError);
  const relayStart = useMobileBridgeStore((s) => s.relayStart);
  const relayStop = useMobileBridgeStore((s) => s.relayStop);
  const refreshInfo = useMobileBridgeStore((s) => s.refreshInfo);
  const relayConfig = useMobileBridgeStore((s) => s.relayConfig);
  const relayConfigLoaded = useMobileBridgeStore((s) => s.relayConfigLoaded);
  const relayConfigLoad = useMobileBridgeStore((s) => s.relayConfigLoad);

  // 持久 key 表单
  const [keyName, setKeyName] = useState('');
  const [scopeSessionId, setScopeSessionId] = useState('');
  const [expiresDays, setExpiresDays] = useState<number | null>(null);
  const [creating, setCreating] = useState(false);
  const [formError, setFormError] = useState('');
  const [created, setCreated] = useState<CreatedKey | null>(null);
  const [createdCopied, setCreatedCopied] = useState(false);
  // 公网中继表单
  const [relayHost, setRelayHost] = useState('');
  const [relayPort, setRelayPort] = useState('21000');
  const [relayToken, setRelayToken] = useState('');
  const [relayTls, setRelayTls] = useState(false);
  // 会话列表（scope 单会话下拉）
  const [sessions, setSessions] = useState<AgentSessionMeta[]>([]);
  const [revokingId, setRevokingId] = useState('');
  const [deletingId, setDeletingId] = useState('');

  useEffect(() => {
    void refreshKeys();
    void relayConfigLoad();
    // 应用启动时后端会自动重连中继（relay_auto_resume），但 store.info 是空的；
    // 不同步的话这里会一直显示「开启中继」，点了只会报错
    void refreshInfo();
  }, [refreshKeys, relayConfigLoad, refreshInfo]);

  // 切回窗口/账户切换后中继可能已自动恢复：再对一次真实状态
  useEffect(() => {
    const onFocus = () => void refreshInfo();
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, [refreshInfo]);

  // 已入库的中继配置回填表单（仅当表单还是初始空值时，避免覆盖正在输入的内容）
  useEffect(() => {
    if (!relayConfigLoaded || !relayConfig) return;
    setRelayHost((h) => h || relayConfig.host);
    setRelayPort((p) => (p === '21000' ? String(relayConfig.control_port) : p));
    setRelayToken((t) => t || relayConfig.token);
    setRelayTls(relayConfig.tls);
  }, [relayConfigLoaded, relayConfig]);

  // scope 下拉数据：非归档会话按更新时间倒序（后端已是倒序，前端再保险）
  useEffect(() => {
    invoke<AgentSessionMeta[]>('list_agent_sessions')
      .then((list) => setSessions([...list].filter((s) => !s.archived).sort((a, b) => b.updated_at - a.updated_at)))
      .catch(() => {});
  }, []);

  const copyCreatedUrl = useCallback(async () => {
    if (!created) return;
    try {
      await navigator.clipboard.writeText(created.url);
      setCreatedCopied(true);
      window.setTimeout(() => setCreatedCopied(false), 1500);
    } catch {
      // 忽略
    }
  }, [created]);

  const submitCreate = useCallback(async () => {
    setFormError('');
    if (!keyName.trim()) {
      setFormError(t('settings.remote.please-enter-a-device-name-e-g-my-iphone'));
      return;
    }
    setCreating(true);
    try {
      const c = await createKey({
        name: keyName,
        scopeSessionId: scopeSessionId || null,
        expiresDays,
      });
      setCreated(c);
      setKeyName('');
      setScopeSessionId('');
      setExpiresDays(null);
    } catch (e) {
      setFormError(e instanceof Error ? e.message : String(e));
    } finally {
      setCreating(false);
    }
  }, [keyName, scopeSessionId, expiresDays, createKey, t]);

  const submitRevoke = useCallback(async (k: BridgeKeyView) => {
    if (!window.confirm(t('settings.remote.revoke-name-this-device-s-binding-is-inv', { name: k.name }))) return;
    setRevokingId(k.id);
    try {
      await revokeKey(k.id);
    } catch (e) {
      setFormError(e instanceof Error ? e.message : String(e));
    } finally {
      setRevokingId('');
    }
  }, [revokeKey, t]);

  const submitDelete = useCallback(async (k: BridgeKeyView) => {
    if (!window.confirm(t('settings.remote.delete-revoked-name-this-only-removes-th', { name: k.name }))) return;
    setDeletingId(k.id);
    try {
      await deleteKey(k.id);
    } catch (e) {
      setFormError(e instanceof Error ? e.message : String(e));
    } finally {
      setDeletingId('');
    }
  }, [deleteKey, t]);

  const activeKeys = useMemo(() => keys.filter((k) => !k.revoked_at), [keys]);
  const revokedKeys = useMemo(() => keys.filter((k) => k.revoked_at), [keys]);

  const submitRelayStart = useCallback(() => {
    const port = Number(relayPort) || 21000;
    void relayStart({ host: relayHost, controlPort: port, token: relayToken, tls: relayTls });
  }, [relayHost, relayPort, relayToken, relayTls, relayStart]);

  return (
    <div className="remote-settings">
      {/* ===== 公网中继 ===== */}
      <section className="remote-page__card remote-page__relay">
        <div className="remote-page__keys-head">
          <h3>
            <Globe size={15} /> {t('settings.remote.public-relay')}
            {info?.relay && <span className="remote-page__relay-badge">{t('settings.remote.on')}</span>}
          </h3>
          {info?.relay && (
            <button
              type="button"
              className="remote-page__danger"
              disabled={relayStopping}
              onClick={() => void relayStop()}
            >
              <Square size={12} strokeWidth={3} />
              {relayStopping ? t('settings.remote.stopping') : t('settings.remote.stop-relay')}
            </button>
          )}
        </div>
        <p className="remote-page__hint remote-page__keys-intro">
          {t('settings.remote.when-a-direct-lan-connection-is-unavaila')}
        </p>
        {info?.relay ? (
          <p className="remote-page__hint">
            {t('settings.remote.relay-endpoint')}{info.relay.tls ? 'https' : 'http'}://{info.relay.host}:{info.relay.data_port}
            {t('settings.remote.the-data-port-is-fixed-per-token-and-unc')}
          </p>
        ) : (
          <div className="remote-page__key-form remote-page__relay-form">
            <input
              type="text"
              className="remote-page__key-input remote-page__relay-host"
              placeholder={t('settings.remote.server-address-e-g-relay-example-com')}
              value={relayHost}
              onChange={(e) => setRelayHost(e.target.value)}
            />
            <input
              type="number"
              className="remote-page__key-input remote-page__relay-port"
              placeholder={t('settings.remote.control-port')}
              value={relayPort}
              min={1}
              max={65535}
              onChange={(e) => setRelayPort(e.target.value)}
            />
            <input
              type="password"
              className="remote-page__key-input remote-page__relay-token"
              placeholder={t('settings.remote.access-token-32-chars-openssl-rand-hex-2')}
              value={relayToken}
              autoComplete="off"
              onChange={(e) => setRelayToken(e.target.value)}
            />
            <label className="remote-page__relay-tls">
              <input
                type="checkbox"
                checked={relayTls}
                onChange={(e) => setRelayTls(e.target.checked)}
              />
              {t('settings.remote.tls-server-already-has-tls-termination-e')}
            </label>
            <button
              type="button"
              className="remote-page__primary remote-page__key-add"
              disabled={relayStarting || !relayHost.trim() || !relayToken.trim()}
              onClick={submitRelayStart}
            >
              <Play size={14} />
              {relayStarting ? t('settings.remote.connecting') : t('settings.remote.start-relay')}
            </button>
          </div>
        )}
        {relayError && !info?.relay && (
          <div className="remote-page__form-error" role="alert">{relayError}</div>
        )}
      </section>

      {/* ===== 持久设备 key ===== */}
      <section className="remote-page__card remote-page__keys">
        <div className="remote-page__keys-head">
          <h3><KeyRound size={15} /> {t('settings.remote.device-keys')}</h3>
          <button
            type="button"
            className="remote-page__icon-btn"
            onClick={() => void refreshKeys()}
            title={t('settings.remote.refresh-list')}
          >
            <RefreshCw size={14} />
          </button>
        </div>
        <p className="remote-page__hint remote-page__keys-intro">
          {t('settings.remote.like-an-api-key-the-secret-appears-only')}
        </p>

        <div className="remote-page__key-form">
          <input
            type="text"
            className="remote-page__key-input"
            placeholder={t('settings.remote.device-name-e-g-my-iphone')}
            value={keyName}
            maxLength={30}
            onChange={(e) => setKeyName(e.target.value)}
          />
          <select
            className="remote-page__key-select"
            value={scopeSessionId}
            onChange={(e) => setScopeSessionId(e.target.value)}
            title={t('settings.remote.authorization-scope')}
          >
            <option value="">{t('settings.remote.all-sessions')}</option>
            {sessions.map((s) => (
              <option key={s.id} value={s.id}>
                {t('settings.remote.only-title', { title: s.title || t('settings.remote.untitled-session') })}
              </option>
            ))}
          </select>
          <select
            className="remote-page__key-select remote-page__key-select--expiry"
            value={expiresDays === null ? 'never' : String(expiresDays)}
            onChange={(e) => setExpiresDays(e.target.value === 'never' ? null : Number(e.target.value))}
            title={t('settings.remote.expiry')}
          >
            {EXPIRY_OPTIONS.map((o) => (
              <option key={o.label} value={o.days === null ? 'never' : String(o.days)}>
                {t(o.label)}
              </option>
            ))}
          </select>
          <button
            type="button"
            className="remote-page__primary remote-page__key-add"
            disabled={creating}
            onClick={() => void submitCreate()}
          >
            <Plus size={14} />
            {creating ? t('settings.remote.creating') : t('settings.remote.create')}
          </button>
        </div>
        {formError && <div className="remote-page__form-error" role="alert">{formError}</div>}

        {created && (
          <div className="remote-page__key-created">
            <div className="remote-page__key-created-body">
              <strong>{t('settings.remote.binding-qr-code-for-name-shown-only-once', { name: created.name })}</strong>
              <span className="remote-page__hint">
                {created.scope.kind === 'session'
                  ? t('settings.remote.authorizes-a-single-session')
                  : t('settings.remote.authorizes-all-sessions')}
                {' '}{t('settings.remote.the-secret-is-not-stored-and-cannot-be-r')}
              </span>
              <div className="remote-page__url">
                <code className="remote-page__url-text">{created.url}</code>
                <button type="button" className="remote-page__icon-btn" onClick={() => void copyCreatedUrl()} title={t('settings.remote.copy-url')}>
                  {createdCopied ? <Check size={14} /> : <Copy size={14} />}
                </button>
              </div>
            </div>
            <div
              className="remote-page__qr-box remote-page__qr-box--sm"
              dangerouslySetInnerHTML={{ __html: created.qr_svg }}
              aria-label={t('settings.remote.device-key-binding-qr-code')}
            />
            <button type="button" className="remote-page__icon-btn remote-page__key-created-close" onClick={() => setCreated(null)} title={t('settings.remote.close')}>
              <Check size={16} />
            </button>
          </div>
        )}

        <div className="remote-page__key-list">
          {activeKeys.length === 0 && !keysLoading && (
            <p className="remote-page__hint">{t('settings.remote.no-device-keys-yet-temporary-qr-scans-on')}</p>
          )}
          {activeKeys.map((k) => (
            <div key={k.id} className="remote-page__key-row">
              <div className="remote-page__key-info">
                <span className="remote-page__key-name">{k.name}</span>
                <span className="remote-page__key-meta">
                  {k.scope_tag === 'one'
                    ? t('settings.remote.single-session-title', { title: sessions.find((s) => s.id === k.scope.session_id)?.title || (k.scope.session_id || '').slice(0, 8) })
                    : t('settings.remote.all-sessions')}
                  {' · '}
                  {k.expires_at ? t('settings.remote.expires-time', { time: formatTime(k.expires_at) }) : t('settings.remote.permanent')}
                  {k.last_used_at ? t('settings.remote.last-used-time', { time: formatTime(k.last_used_at) }) : t('settings.remote.never-used')}
                </span>
              </div>
              <button
                type="button"
                className="remote-page__danger remote-page__key-revoke"
                disabled={revokingId === k.id}
                onClick={() => void submitRevoke(k)}
              >
                <Trash2 size={12} />
                {revokingId === k.id ? t('settings.remote.revoking') : t('settings.remote.revoke')}
              </button>
            </div>
          ))}
          {revokedKeys.map((k) => (
            <div key={k.id} className="remote-page__key-row remote-page__key-row--revoked">
              <div className="remote-page__key-info">
                <span className="remote-page__key-name">{k.name}</span>
                <span className="remote-page__key-meta">{t('settings.remote.revoked-time', { time: formatTime(k.revoked_at) })}</span>
              </div>
              <button
                type="button"
                className="remote-page__danger remote-page__key-revoke"
                disabled={deletingId === k.id}
                onClick={() => void submitDelete(k)}
              >
                <Trash2 size={12} />
                {deletingId === k.id ? t('settings.remote.deleting') : t('settings.remote.delete')}
              </button>
            </div>
          ))}
        </div>
      </section>
    </div>
  );
}
