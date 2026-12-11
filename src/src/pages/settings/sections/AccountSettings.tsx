/**
 * 设置中心「账户」分区：本地多账户（praxis 式登录，热切换架构）。
 *
 * - 显示当前启动模式（账户 / legacy）与当前账户
 * - 已有账户列表：「启动」→ 验证密码热切换；30 天内验证过密码的账户
 *   （trusted）免密直接进入
 * - 「创建账户」/「更换登录密码」均为弹窗，不在页面平铺表单
 *
 * legacy 模式用户经此进入多账户体系（账户门在 legacy 模式渲染登录选择器，
 * 这里是补充入口）。
 */
import { useEffect, useState, type FormEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Plus, ShieldCheck, UserRoundCog } from 'lucide-react';
import SettingsSection from '../components/SettingsSection';
import SettingsRow from '../components/SettingsRow';
import Modal from '@/components/ui/Modal';
import ChangePasswordModal from '@/components/account/ChangePasswordModal';
import { formatAccountName } from '@/lib/format';
import { useT } from '@/lib/i18n';
import './AccountSettings.scss';

interface Account {
  account_id: string;
  display_name: string;
  created_at: number;
  status: string;
  has_auth?: boolean;
  /** 30 天信任凭据有效：启动时免密直接进入 */
  trusted?: boolean;
}

interface AccountStatus {
  mode: 'account' | 'legacy';
  account_id: string | null;
  display_name: string | null;
  accounts: Account[];
  password_protected: boolean;
  locked: boolean;
}

type Dialog = null | 'create' | 'password' | { kind: 'launch'; account: Account };

export default function AccountSettings() {
  const [status, setStatus] = useState<AccountStatus | null>(null);
  const [dialog, setDialog] = useState<Dialog>(null);
  const [error, setError] = useState('');
  const t = useT();

  const refresh = () =>
    invoke<AccountStatus>('account_status').then(setStatus).catch(() => {});

  useEffect(() => {
    invoke<AccountStatus>('account_status')
      .then(setStatus)
      .catch((e) => setError(String(e)));
  }, []);

  async function launch(accountId: string, password?: string) {
    setError('');
    try {
      // 热切换：进程内换绑目标账户，成功后整页 reload 以新账户身份重建。
      // 无 password = 走 30 天信任凭据免密通道（trusted 账户）
      if (password === undefined) {
        await invoke('account_switch', { accountId });
      } else {
        await invoke('account_switch', { accountId, password });
      }
      window.location.reload();
    } catch (e) {
      setError(String(e));
      throw e; // 让弹窗保持打开并显示错误
    }
  }

  return (
    <SettingsSection iconId="account" title={t('settings.account.account')} desc={t('settings.account.local-multi-account-data-is-isolated-per')}>
      {status && (
        <SettingsRow
          title={t('settings.account.current-mode')}
          desc={
            status.mode === 'account'
              ? t('settings.account.started-with-a-bound-account-sessions-me')
              : t('settings.account.legacy-single-user-mode-keeps-the-old-da')
          }
        >
          <span className={`acct-mode acct-mode--${status.mode}`}>
            {status.mode === 'account' ? formatAccountName(status.display_name) : 'legacy'}
          </span>
        </SettingsRow>
      )}

      <SettingsRow
        title={t('settings.account.existing-accounts')}
        desc={
          status && status.accounts.length > 0
            ? t('settings.account.accounts-used-within-30-days-can-enter-w')
            : t('settings.account.no-accounts-yet-create-one-to-use-an-ind')
        }
      >
        <button
          type="button"
          className="btn-save acct-action"
          onClick={() => setDialog('create')}
          disabled={!!status && status.accounts.length >= 16}
        >
          <Plus size={14} strokeWidth={2} />
          {t('settings.account.create-account')}
        </button>
      </SettingsRow>

      {status && status.accounts.length > 0 && (
        <SettingsRow stacked title={t('settings.account.account-list')}>
          <ul className="acct-list">
            {status.accounts.map((a) => (
              <li key={a.account_id} className="acct-list__item">
                <span className="acct-list__avatar">{formatAccountName(a.display_name).slice(0, 1)}</span>
                <span className="acct-list__name">
                  {formatAccountName(a.display_name)}
                  {status.account_id === a.account_id && (
                    <span className="acct-list__badge">
                      <ShieldCheck size={12} strokeWidth={2} /> {t('settings.account.current')}
                    </span>
                  )}
                </span>
                {status.account_id !== a.account_id && (
                  <button
                    type="button"
                    className="acct-list__launch"
                    onClick={() => {
                      // 受信账户免密直接启动；失败（凭据失效等）回退弹窗输密码
                      if (a.trusted) {
                        launch(a.account_id).catch(() => {
                          setDialog({ kind: 'launch', account: a });
                        });
                      } else {
                        setDialog({ kind: 'launch', account: a });
                      }
                    }}
                  >
                    <UserRoundCog size={13} strokeWidth={2} />
                    {t('settings.account.start')}
                  </button>
                )}
              </li>
            ))}
          </ul>
        </SettingsRow>
      )}

      <SettingsRow
        title={t('settings.account.login-password')}
        desc={
          status?.password_protected
            ? t('settings.account.protects-this-account-s-data-verified-lo')
            : t('settings.account.this-account-has-no-login-password-yet-s')
        }
      >
        <button
          type="button"
          className="btn-discard acct-action"
          onClick={() => setDialog('password')}
          disabled={!status || !!status.locked}
        >
          {t('settings.account.change-password')}
        </button>
      </SettingsRow>

      {error && <p className="acct-error">{error}</p>}

      {/* 创建账户弹窗 */}
      <CreateAccountModal
        open={dialog === 'create'}
        isFirst={!!status && status.accounts.length === 0}
        onClose={() => setDialog(null)}
        onCreated={refresh}
        onLaunch={launch}
      />

      {/* 启动账户弹窗（验证密码 / 老账户设初始密码） */}
      {dialog && typeof dialog === 'object' && dialog.kind === 'launch' && (
        <LaunchAccountModal
          account={dialog.account}
          onClose={() => setDialog(null)}
          onLaunch={launch}
        />
      )}

      {/* 更换登录密码弹窗（与侧栏账户菜单共用） */}
      {status && dialog === 'password' && (
        <ChangePasswordModal
          open
          onClose={() => setDialog(null)}
          hasPassword={status.password_protected}
          onChanged={refresh}
        />
      )}
    </SettingsSection>
  );
}

/** 创建账户弹窗：名称 + 登录密码；创建成功后询问是否立即启动 */
function CreateAccountModal({
  open,
  isFirst,
  onClose,
  onCreated,
  onLaunch,
}: {
  open: boolean;
  isFirst: boolean;
  onClose: () => void;
  onCreated: () => void;
  onLaunch: (accountId: string, password: string) => Promise<void>;
}) {
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [confirm, setConfirm] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const t = useT();

  const ready = name.trim() && password && password === confirm;

  function reset() {
    setName('');
    setPassword('');
    setConfirm('');
    setError('');
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!ready || busy) return;
    if (password !== confirm) {
      setError(t('settings.account.the-two-passwords-do-not-match'));
      return;
    }
    setBusy(true);
    setError('');
    try {
      const account = await invoke<{ account_id: string }>('account_create', {
        displayName: name.trim(),
        password,
      });
      onCreated();
      reset();
      onClose();
      // 创建成功即热切换进入新账户（首个账户自动迁移 legacy 数据）
      await onLaunch(account.account_id, password);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      open={open}
      onClose={() => {
        reset();
        onClose();
      }}
      title={t('settings.account.create-account')}
      closeOnOverlay={false}
      closeDisabled={busy}
      footer={
        <>
          <button
            type="button"
            className="btn-discard"
            onClick={() => {
              reset();
              onClose();
            }}
            disabled={busy}
          >
            {t('settings.account.cancel')}
          </button>
          <button
            type="submit"
            form="create-account-form"
            className="btn-save"
            disabled={busy || !ready}
          >
            {busy ? t('settings.account.creating') : t('settings.account.create-and-enter')}
          </button>
        </>
      }
    >
      <form id="create-account-form" className="acct-modal-form" onSubmit={submit}>
        <label className="acct-modal-form__field">
          <span>{t('settings.account.account-name')}</span>
          <input
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={t('settings.account.1-32-characters')}
            maxLength={32}
            autoFocus
            disabled={busy}
          />
        </label>
        <label className="acct-modal-form__field">
          <span>{t('settings.account.login-password')}</span>
          <input
            type="password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder={t('settings.account.6-128-characters')}
            maxLength={128}
            disabled={busy}
          />
        </label>
        <label className="acct-modal-form__field">
          <span>{t('settings.account.confirm-password')}</span>
          <input
            type="password"
            value={confirm}
            onChange={(e) => setConfirm(e.target.value)}
            placeholder={t('settings.account.enter-the-password-again')}
            maxLength={128}
            disabled={busy}
          />
        </label>
        {password && confirm && password !== confirm && (
          <p className="acct-modal-form__error">{t('settings.account.the-two-passwords-do-not-match')}</p>
        )}
        {error && <p className="acct-modal-form__error">{error}</p>}
        <p className="acct-modal-form__hint">
          {isFirst
            ? t('settings.account.the-first-account-automatically-migrates')
            : t('settings.account.a-new-account-starts-empty-its-own-sessi')}
        </p>
      </form>
    </Modal>
  );
}

/** 启动账户弹窗：验证密码；老账户（无凭据）首次启动设置初始密码（单密码框） */
function LaunchAccountModal({
  account,
  onClose,
  onLaunch,
}: {
  account: Account;
  onClose: () => void;
  onLaunch: (accountId: string, password?: string) => Promise<void>;
}) {
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const t = useT();
  const needInit = account.has_auth !== true;

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!password || busy) return;
    setBusy(true);
    setError('');
    try {
      await onLaunch(account.account_id, password);
      // 成功时整页 reload，走不到这里
    } catch {
      // onLaunch 已 setError 并抛出，这里恢复可编辑
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      open
      onClose={onClose}
      title={t('settings.account.start-name', { name: formatAccountName(account.display_name) })}
      closeOnOverlay={false}
      closeDisabled={busy}
      footer={
        <>
          <button type="button" className="btn-discard" onClick={onClose} disabled={busy}>
            {t('settings.account.cancel')}
          </button>
          <button
            type="submit"
            form="launch-account-form"
            className="btn-save"
            disabled={busy || !password}
          >
            {busy ? t('settings.account.starting') : t('settings.account.start')}
          </button>
        </>
      }
    >
      <form id="launch-account-form" className="acct-modal-form" onSubmit={submit}>
        <label className="acct-modal-form__field">
          <span>{t('settings.account.login-password')}</span>
          <input
            type="password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder={t('settings.account.enter-this-account-s-login-password')}
            maxLength={128}
            autoFocus
            disabled={busy}
          />
        </label>
        {needInit && (
          <p className="acct-modal-form__hint">{t('settings.account.this-account-has-no-login-password-yet-t')}</p>
        )}
        {error && <p className="acct-modal-form__error">{error}</p>}
      </form>
    </Modal>
  );
}
