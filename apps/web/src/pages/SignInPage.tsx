import { Activity, AlertCircle, LogIn, ShieldCheck } from 'lucide-react';
import React, { useState } from 'react';
import { normalizeBaseUrl } from '../api/client';
import { useAuth } from '../auth/AuthProvider';
import { AuthMode } from '../types/enums';

export function SignInPage() {
  const { authConfig, error, login, serverBaseUrl, updateServerBaseUrl, isLoading } = useAuth();
  const [urlInput, setUrlInput] = useState(serverBaseUrl);
  const [localError, setLocalError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const isDevBypass = authConfig?.authMode === AuthMode.DEV_BYPASS;

  const handleApplyUrl = (e: React.FormEvent) => {
    e.preventDefault();
    setLocalError(null);
    try {
      updateServerBaseUrl(normalizeBaseUrl(urlInput));
    } catch {
      setLocalError('服务端地址无效，必须使用 http:// 或 https://');
    }
  };

  const handleLogin = async () => {
    setLocalError(null);
    setSubmitting(true);
    try {
      await login();
    } catch (err) {
      setLocalError(err instanceof Error ? err.message : '登录失败');
    } finally {
      setSubmitting(false);
    }
  };

  const displayError = localError ?? error;

  return (
    <div className="flex min-h-screen items-center justify-center bg-slate-950 px-4 py-12 text-slate-100">
      <div className="w-full max-w-md space-y-6 rounded-2xl border border-slate-800 bg-slate-900/80 p-8 shadow-2xl">
        <div className="flex items-center gap-3">
          <div className="flex h-11 w-11 items-center justify-center rounded-xl bg-emerald-500/15 text-emerald-400 ring-1 ring-emerald-500/30">
            <Activity className="h-6 w-6" />
          </div>
          <div>
            <h1 className="text-lg font-semibold text-white">VPS Stock Monitor</h1>
            <p className="text-xs text-slate-400">私有库存与价格实时监控控制台（仅限管理员）</p>
          </div>
        </div>

        {displayError ? (
          <div
            role="alert"
            className="flex items-start gap-2 rounded-xl border border-rose-500/40 bg-rose-500/10 p-3 text-xs text-rose-200"
          >
            <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-400" />
            <span>{displayError}</span>
          </div>
        ) : null}

        <div className="space-y-2 rounded-xl border border-slate-800 bg-slate-950/60 p-3.5 text-xs text-slate-400">
          <div>
            认证模式:{' '}
            <strong className="font-mono text-slate-200">
              {authConfig?.authMode ?? '检测中...'}
            </strong>
          </div>
          {authConfig?.issuerUrl ? (
            <div className="truncate">
              OIDC Issuer: <span className="font-mono text-slate-300">{authConfig.issuerUrl}</span>
            </div>
          ) : null}
        </div>

        <button
          type="button"
          disabled={submitting || isLoading}
          onClick={() => void handleLogin()}
          className="inline-flex w-full items-center justify-center gap-2 rounded-xl bg-emerald-600 px-4 py-3 text-sm font-semibold text-white transition hover:bg-emerald-500 disabled:opacity-50"
        >
          {isDevBypass ? <ShieldCheck className="h-4 w-4" /> : <LogIn className="h-4 w-4" />}
          {isDevBypass ? '使用本地回环 Dev Bypass 登录' : '使用 Authentik OIDC 登录'}
        </button>

        <form onSubmit={handleApplyUrl} className="space-y-2 border-t border-slate-800 pt-4">
          <label className="block space-y-1 text-xs">
            <span className="text-slate-400">API 服务地址（留空使用同源代理）</span>
            <div className="flex gap-2">
              <input
                type="text"
                value={urlInput}
                onChange={(e) => setUrlInput(e.target.value)}
                placeholder="http://127.0.0.1:8080"
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 font-mono text-xs text-white placeholder-slate-500"
              />
              <button
                type="submit"
                className="shrink-0 rounded-lg border border-slate-700 bg-slate-800 px-3 py-1.5 text-xs text-slate-200 hover:bg-slate-700"
              >
                应用
              </button>
            </div>
          </label>
        </form>
      </div>
    </div>
  );
}
