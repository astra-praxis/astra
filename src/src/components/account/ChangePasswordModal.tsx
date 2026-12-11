/**
 * 更换登录密码弹窗（当前账户）。
 * 旧密码 + 新密码；KEK 不变（仅重新包装），已加密数据无需重加密。
 * 账户菜单（侧栏底部）与设置-账户分区共用。
 */
import { useState, type FormEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useT } from '@/lib/i18n';
import Modal from '../ui/Modal';

export default function ChangePasswordModal({
  open,
  onClose,
  hasPassword,
  onChanged,
}: {
  open: boolean;
  onClose: () => void;
  /** 当前账户是否已设密码（未设时旧密码框提示初始密码） */
  hasPassword: boolean;
  onChanged: () => void;
}) {
  const t = useT();
  const [oldPassword, setOldPassword] = useState('');
  const [newPassword, setNewPassword] = useState('');
  const [confirm, setConfirm] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');

  const ready = oldPassword && newPassword && newPassword === confirm;

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!ready || busy) return;
    if (newPassword !== confirm) {
      setError(t('account.change-password.the-new-passwords-do-not-match'));
      return;
    }
    setBusy(true);
    setError('');
    try {
      await invoke('account_password_change', { oldPassword, newPassword });
      setOldPassword('');
      setNewPassword('');
      setConfirm('');
      onChanged();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={t('account.change-password.change-password')}
      closeOnOverlay={false}
      closeDisabled={busy}
      footer={
        <>
          <button type="button" className="btn-discard" onClick={onClose} disabled={busy}>
            {t('account.change-password.cancel')}
          </button>
          <button type="submit" form="change-password-form" className="btn-save" disabled={busy || !ready}>
            {busy ? t('account.change-password.saving') : t('account.change-password.change-password-2')}
          </button>
        </>
      }
    >
      <form id="change-password-form" className="acct-modal-form" onSubmit={submit}>
        <label className="acct-modal-form__field">
          <span>{t('account.change-password.current-password')}</span>
          <input
            type="password"
            value={oldPassword}
            onChange={(e) => setOldPassword(e.target.value)}
            placeholder={hasPassword ? t('account.change-password.enter-your-current-password') : t('account.change-password.if-you-have-no-password-enter-the-initia')}
            maxLength={128}
            autoFocus
            disabled={busy}
          />
        </label>
        <label className="acct-modal-form__field">
          <span>{t('account.change-password.new-password')}</span>
          <input
            type="password"
            value={newPassword}
            onChange={(e) => setNewPassword(e.target.value)}
            placeholder={t('account.change-password.6-128-characters')}
            maxLength={128}
            disabled={busy}
          />
        </label>
        <label className="acct-modal-form__field">
          <span>{t('account.change-password.confirm-new-password')}</span>
          <input
            type="password"
            value={confirm}
            onChange={(e) => setConfirm(e.target.value)}
            placeholder={t('account.change-password.re-enter-the-new-password')}
            maxLength={128}
            disabled={busy}
          />
        </label>
        {newPassword && confirm && newPassword !== confirm && (
          <p className="acct-modal-form__error">{t('account.change-password.the-new-passwords-do-not-match')}</p>
        )}
        {error && <p className="acct-modal-form__error">{error}</p>}
        <p className="acct-modal-form__hint">{t('account.change-password.verified-locally-only-not-synced-to-the')}</p>
      </form>
    </Modal>
  );
}
