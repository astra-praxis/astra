/**
 * 本地账户门（praxis 式登录：选用户 → 输密码 → 进应用）。
 *
 * 应用启动时先查询账户状态，四种渲染分支：
 * 1. locked（绑定账户启动但尚未解锁）：输入该账户密码解锁
 * 2. legacy 且已有账户：头像选择器——点选用户 → 输密码 → 热切换登录
 *    （老账户无凭据：首次登录只输一次，该密码即设为登录密码）
 * 3. legacy 且无账户：首次使用——创建账户（名称 + 登录密码）后自动登录
 * 4. account 且未锁定：放行主应用
 *
 * 「记住 30 天」：验证过一次密码的账户在 30 天信任凭据有效期内为 trusted，
 * 选择器点选后免密直接进入（后端用设备密钥解包 KEK）；失效则回退密码表单。
 *
 * 登录 = 热切换：后端验证密码 → 进程内换绑账户（重置 AgentState、
 * 重绑数据目录与 KEK）→ 前端整页 reload 重新拉取状态。
 * 前端不传递身份，账户归属由后端 ACTIVE 状态决定（见 src-tauri/src/app/accounts.rs）。
 */
import { useEffect, useState, type FormEvent, type ReactNode } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ArrowLeft, LogIn } from 'lucide-react';
import { formatAccountName } from '../../lib/format';
import { useT } from '@/lib/i18n';
import './AccountGate.scss';

interface Account {
  account_id: string;
  display_name: string;
  created_at: number;
  status: string;
  has_auth?: boolean;
  /** 30 天信任凭据有效：点选后免密直接进入 */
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

export default function AccountGate({ children }: { children: ReactNode }) {
  const t = useT();
  const [status, setStatus] = useState<AccountStatus | null>(null);
  // 登录选择器里点选的用户（null = 显示头像网格）
  const [selected, setSelected] = useState<Account | null>(null);
  // 正在免密进入的账户（trusted 快速通道，失败时回退密码表单）
  const [autoEntering, setAutoEntering] = useState<Account | null>(null);

  useEffect(() => {
    invoke<AccountStatus>('account_status')
      .then(setStatus)
      .catch((e) => {
        // 状态查询失败不阻断应用（向后兼容：命令不存在等异常场景）
        console.error('account_status failed', e);
        setStatus({
          mode: 'legacy',
          account_id: null,
          display_name: null,
          accounts: [],
          password_protected: false,
          locked: false,
        });
      });
  }, []);

  // 未加载完成前不渲染任何内容，避免主应用闪现
  if (!status) return <div className="account-gate account-gate--loading" />;

  // 已绑定账户且未锁定：直接放行
  if (status.mode === 'account' && !status.locked) {
    return <>{children}</>;
  }

  // 绑定账户启动但处于锁定态：输入该账户密码解锁
  if (status.mode === 'account' && status.locked) {
    return (
      <GateShell
        subtitle={t('account.gate.name-is-encrypted-enter-your-password-to', { name: formatAccountName(status.display_name) })}
      >
        <UnlockForm />
      </GateShell>
    );
  }

  // legacy 模式 + 已有账户：praxis 式头像选择器
  if (status.accounts.length > 0) {
    return selected ? (
      <GateShell subtitle={t('account.gate.sign-in-as-name', { name: formatAccountName(selected.display_name) })}>
        <div className="account-gate__picked">
          <UserAvatar name={selected.display_name} size={64} />
          <LoginForm
            account={selected}
            onBack={() => {
              setSelected(null);
            }}
          />
        </div>
      </GateShell>
    ) : (
      <GateShell subtitle={t('account.gate.choose-an-account')}>
        {autoEntering ? (
          <div className="account-gate__picked">
            <UserAvatar name={autoEntering.display_name} size={64} />
            <p className="account-gate__entering">{t('account.gate.signing-in')}</p>
          </div>
        ) : (
          <div className="account-gate__picker" role="listbox" aria-label={t('account.gate.choose-an-account')}>
            {status.accounts.map((a) => (
              <button
                key={a.account_id}
                type="button"
                className="account-gate__user"
                role="option"
                aria-selected={false}
                onClick={() => {
                  // 受信账户（30 天内验证过密码）：免密直接进入；
                  // 失败（凭据被删/解包失败等）回退到密码表单
                  if (a.trusted) {
                    setAutoEntering(a);
                    invoke('account_switch', { accountId: a.account_id })
                      .then(() => window.location.reload())
                      .catch(() => {
                        setAutoEntering(null);
                        setSelected(a);
                      });
                  } else {
                    setSelected(a);
                  }
                }}
              >
                <UserAvatar name={a.display_name} size={64} />
                <span className="account-gate__user-name">{formatAccountName(a.display_name)}</span>
              </button>
            ))}
          </div>
        )}
      </GateShell>
    );
  }

  // legacy 模式 + 无账户：首次使用，创建第一个账户（承接 legacy 数据）
  return (
    <GateShell subtitle={t('account.gate.create-a-local-account-to-own-your-sessi')}>
      <FirstAccountForm />
    </GateShell>
  );
}

/**
 * 登录页外壳：左侧星轨插图 + 右侧表单区。
 * 卡片一次入场动画；插图轨道慢速进动、星点闪烁，respect prefers-reduced-motion。
 */
function GateShell({ subtitle, children }: { subtitle: string; children: ReactNode }) {
  return (
    <div className="account-gate">
      <div className="account-gate__glow" aria-hidden />
      <div className="account-gate__card">
        <aside className="account-gate__hero">
          <OrbitIllustration />
        </aside>
        <div className="account-gate__panel">
          <img className="account-gate__logo" src="/logo.png" alt="Astra" />
          <h1 className="account-gate__title">Astra</h1>
          <p className="account-gate__subtitle">{subtitle}</p>
          {children}
        </div>
      </div>
    </div>
  );
}

/**
 * 星轨插图：三环轨道陀螺（各环带一颗星，整组慢速进动）+ 中心品牌核 + 闪烁星点。
 * 颜色经 SCSS 类注入主题变量，亮暗两态自动适配。
 */
function OrbitIllustration() {
  return (
    <svg className="account-gate__art" viewBox="0 0 320 320" aria-hidden>
      <defs>
        <radialGradient id="gate-core" cx="35%" cy="32%" r="80%">
          <stop offset="0%" stopColor="#c7d2fe" />
          <stop offset="55%" stopColor="#6366f1" />
          <stop offset="100%" stopColor="#7c3aed" />
        </radialGradient>
        <radialGradient id="gate-halo" cx="50%" cy="50%" r="50%">
          <stop offset="0%" stopColor="#6366f1" stopOpacity="0.28" />
          <stop offset="100%" stopColor="#6366f1" stopOpacity="0" />
        </radialGradient>
      </defs>

      <circle cx="160" cy="160" r="132" fill="url(#gate-halo)" />

      {/* 环 A：扁椭圆 + 星，整组进动 */}
      <g className="account-gate__spin account-gate__spin--a">
        <ellipse className="account-gate__orbit" cx="160" cy="160" rx="128" ry="52" />
        <circle className="account-gate__node" cx="288" cy="160" r="5" />
      </g>

      {/* 静止圆轨道 + 星（匀速公转，视觉上只有星在走） */}
      <g className="account-gate__spin account-gate__spin--c">
        <circle className="account-gate__orbit account-gate__orbit--dim" cx="160" cy="160" r="96" />
        <circle className="account-gate__node account-gate__node--alt" cx="64" cy="160" r="4" />
      </g>

      {/* 环 B：竖椭圆 + 星，反向进动 */}
      <g className="account-gate__spin account-gate__spin--b">
        <ellipse className="account-gate__orbit" cx="160" cy="160" rx="52" ry="128" />
        <circle className="account-gate__node account-gate__node--alt" cx="160" cy="32" r="3.5" />
      </g>

      {/* 闪烁星点（错峰） */}
      <circle className="account-gate__twinkle" cx="56" cy="72" r="2" />
      <circle className="account-gate__twinkle" cx="264" cy="84" r="1.6" />
      <circle className="account-gate__twinkle" cx="82" cy="248" r="1.8" />
      <circle className="account-gate__twinkle" cx="246" cy="242" r="1.4" />

      {/* 中心核：品牌渐变球 + 高光 */}
      <circle cx="160" cy="160" r="26" fill="url(#gate-core)" />
      <circle cx="151" cy="151" r="7" fill="#ffffff" opacity="0.45" />
    </svg>
  );
}

/** 圆形用户头像：品牌渐变底 + 首字（首字母大写） */
function UserAvatar({ name, size }: { name: string; size: number }) {
  return (
    <span
      className="account-gate__avatar"
      style={{ width: size, height: size, fontSize: Math.round(size * 0.36) }}
      aria-hidden
    >
      {formatAccountName(name).slice(0, 1)}
    </span>
  );
}

/** 绑定账户的解锁表单（locked 态，单密码框） */
function UnlockForm() {
  const t = useT();
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!password) return;
    setBusy(true);
    setError('');
    try {
      await invoke('account_unlock', { password });
      // 解锁后后端已补做记忆初始化，刷新前端以正常加载数据
      window.location.reload();
    } catch (err) {
      setError(String(err));
      setBusy(false);
    }
  }

  return (
    <form className="account-gate__form" onSubmit={submit}>
      <input
        className="account-gate__input"
        type="password"
        value={password}
        onChange={(e) => setPassword(e.target.value)}
        placeholder={t('account.gate.login-password')}
        autoFocus
        disabled={busy}
      />
      <button type="submit" className="account-gate__go" disabled={busy || !password}>
        {busy ? t('account.gate.unlocking') : t('account.gate.unlock')}
      </button>
      {error && <p className="account-gate__error">{error}</p>}
    </form>
  );
}

/**
 * 点选用户后的密码表单（单密码框）。
 * 老账户无凭据时后端会把首次输入的密码设为登录密码——这是后端行为，
 * UI 统一按「登录」表达，不让用户感知初始化过程。
 * 成功时后端进程内换绑账户，前端整页 reload。
 */
function LoginForm({ account, onBack }: { account: Account; onBack: () => void }) {
  const t = useT();
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!password || busy) return;
    setBusy(true);
    setError('');
    try {
      await invoke('account_switch', { accountId: account.account_id, password });
      // 热切换成功：进程内已换绑账户，整页 reload 以新账户身份重建前端
      window.location.reload();
    } catch (err) {
      setError(String(err));
      setBusy(false);
    }
  }

  return (
    <form className="account-gate__form" onSubmit={submit}>
      <input
        className="account-gate__input"
        type="password"
        value={password}
        onChange={(e) => setPassword(e.target.value)}
        placeholder={t('account.gate.login-password')}
        autoFocus
        disabled={busy}
      />
      <button type="submit" className="account-gate__go" disabled={busy || !password}>
        <LogIn size={15} strokeWidth={2} />
        {busy ? t('account.gate.signing-in-2') : t('account.gate.sign-in')}
      </button>
      <button type="button" className="account-gate__back" onClick={onBack} disabled={busy}>
        <ArrowLeft size={13} strokeWidth={2} /> {t('account.gate.back')}
      </button>
      {error && <p className="account-gate__error">{error}</p>}
    </form>
  );
}

/** 首个账户创建（legacy 无账户态）：创建后自动登录 */
function FirstAccountForm() {
  const t = useT();
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [confirm, setConfirm] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');

  async function submit(e: FormEvent) {
    e.preventDefault();
    const trimmed = name.trim();
    if (!trimmed || !password || busy) return;
    if (password !== confirm) {
      setError(t('account.gate.the-two-passwords-do-not-match'));
      return;
    }
    setBusy(true);
    setError('');
    try {
      // 首个账户：后端自动把 legacy 会话/记忆/配置迁移进来
      const account = await invoke<{ account_id: string }>('account_create', {
        displayName: trimmed,
        password,
      });
      await invoke('account_switch', { accountId: account.account_id, password });
      // 热切换成功：进程内已换绑账户，整页 reload 以新账户身份重建前端
      window.location.reload();
    } catch (err) {
      setError(String(err));
      setBusy(false);
    }
  }

  const ready = name.trim() && password && confirm;

  return (
    <form className="account-gate__form account-gate__form--create" onSubmit={submit}>
      <input
        className="account-gate__input"
        value={name}
        onChange={(e) => setName(e.target.value)}
        placeholder={t('account.gate.account-name')}
        maxLength={32}
        autoFocus
        disabled={busy}
      />
      <input
        className="account-gate__input"
        type="password"
        value={password}
        onChange={(e) => setPassword(e.target.value)}
        placeholder={t('account.gate.password-6-128-characters')}
        maxLength={128}
        disabled={busy}
      />
      <input
        className="account-gate__input"
        type="password"
        value={confirm}
        onChange={(e) => setConfirm(e.target.value)}
        placeholder={t('account.gate.confirm-password')}
        maxLength={128}
        disabled={busy}
      />
      <button type="submit" className="account-gate__go" disabled={busy || !ready}>
        {busy ? t('account.gate.creating') : t('account.gate.create-account')}
      </button>
      {error && <p className="account-gate__error">{error}</p>}
    </form>
  );
}
