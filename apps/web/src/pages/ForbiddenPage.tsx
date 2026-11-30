import { LogOut, ShieldAlert } from 'lucide-react';
import { useAuth } from '../auth/AuthProvider';

export interface ForbiddenPageProps {
  onLogout?: () => void;
}

export function ForbiddenPage({ onLogout }: ForbiddenPageProps) {
  const { forbiddenDetails, user, logout } = useAuth();
  const displayEmail = forbiddenDetails?.email ?? user?.email;
  const displaySub = forbiddenDetails?.oidcSub ?? user?.oidcSub;

  const handleLogout = () => {
    logout();
    onLogout?.();
  };

  return (
    <div className="flex min-h-screen items-center justify-center bg-slate-950 px-4 py-12 text-slate-100">
      <div className="w-full max-w-lg space-y-6 rounded-2xl border border-rose-500/30 bg-slate-900/90 p-8 shadow-2xl">
        <div className="flex items-start gap-4">
          <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-xl bg-rose-500/15 text-rose-400 ring-1 ring-rose-500/30">
            <ShieldAlert className="h-6 w-6" />
          </div>
          <div className="space-y-1">
            <span className="inline-block rounded bg-rose-500/20 px-2 py-0.5 font-mono text-[11px] font-semibold text-rose-300">
              HTTP 403 · FORBIDDEN
            </span>
            <h1 className="text-xl font-semibold text-white">无权限访问（仅限系统管理员）</h1>
            <p className="text-sm text-slate-300">
              {forbiddenDetails?.message || '当前账号未命中管理员权限策略，无法访问监控控制台。'}
            </p>
          </div>
        </div>

        <div className="space-y-2 rounded-xl border border-slate-800 bg-slate-950/70 p-4 text-xs text-slate-300">
          {displayEmail ? (
            <div>
              当前账号邮箱: <span className="font-mono text-white">{displayEmail}</span>
            </div>
          ) : null}
          {displaySub ? (
            <div>
              OIDC Subject: <span className="font-mono text-slate-200">{displaySub}</span>
            </div>
          ) : null}
          {forbiddenDetails?.requestId ? (
            <div>
              Request ID:{' '}
              <span className="font-mono text-slate-200">{forbiddenDetails.requestId}</span>
            </div>
          ) : null}
          <p className="pt-1 text-slate-400">
            请联系管理员将您的账号加入 <code>ADMIN_OIDC_GROUPS</code> / <code>ADMIN_EMAILS</code>{' '}
            白名单，或退出当前账号后切换管理员身份重新登录。
          </p>
        </div>

        <button
          type="button"
          onClick={handleLogout}
          className="inline-flex w-full items-center justify-center gap-2 rounded-xl bg-slate-800 px-4 py-2.5 text-sm font-semibold text-white transition hover:bg-slate-700"
        >
          <LogOut className="h-4 w-4" />
          退出登录并切换账号
        </button>
      </div>
    </div>
  );
}
