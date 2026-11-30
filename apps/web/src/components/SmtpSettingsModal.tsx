import { AlertCircle, CheckCircle2, Info, Loader2, Mail, Save, Send, X } from 'lucide-react';
import React, { useEffect, useState } from 'react';
import type { ApiClient } from '../api/client';
import type { SmtpSettingsView, UpdateSmtpSettingsCmd } from '../types/api';

export interface SmtpSettingsModalProps {
  api: ApiClient;
  onClose: () => void;
  onNotify: (variant: 'success' | 'error' | 'info', message: string) => void;
}

export function SmtpSettingsModal({ api, onClose, onNotify }: SmtpSettingsModalProps) {
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [testResultMsg, setTestResultMsg] = useState<string | null>(null);

  const [view, setView] = useState<SmtpSettingsView | null>(null);
  const [enabled, setEnabled] = useState(true);
  const [host, setHost] = useState('');
  const [port, setPort] = useState('465');
  const [username, setUsername] = useState('');
  const [password, setPassword] = useState('');
  const [from, setFrom] = useState('');
  const [toInput, setToInput] = useState('');
  const [useTls, setUseTls] = useState(true);
  const [useStarttls, setUseStarttls] = useState(false);
  const [allowInsecurePlain, setAllowInsecurePlain] = useState(false);
  const [testRecipient, setTestRecipient] = useState('');

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);

    void api
      .getSmtpSettings()
      .then((res) => {
        if (cancelled) {
          return;
        }
        setView(res);
        setEnabled(res.enabled);
        setHost(res.host);
        setPort(String(res.port || 465));
        setFrom(res.from);
        setToInput(res.to.join(', '));
        setUseTls(res.useTls);
        setUseStarttls(res.useStarttls);
        setAllowInsecurePlain(res.allowInsecurePlain);
        setLoading(false);
      })
      .catch((err) => {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : '加载 SMTP 设置失败');
          setLoading(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [api]);

  const handlePortChange = (nextPortRaw: string) => {
    setPort(nextPortRaw);
    const parsed = Number(nextPortRaw);
    if (parsed === 465) {
      setUseTls(true);
      setUseStarttls(false);
    } else if (parsed === 587) {
      setUseTls(false);
      setUseStarttls(true);
    }
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);
    setTestResultMsg(null);

    const trimmedHost = host.trim();
    const trimmedUsername = username.trim();
    const parsedPort = Number(port);
    const recipients = toInput
      .split(/[,，]/)
      .map((item) => item.trim())
      .filter(Boolean);

    if (!trimmedHost) {
      setError('SMTP 主机地址不能为空');
      return;
    }
    if (!Number.isInteger(parsedPort) || parsedPort < 1 || parsedPort > 65535) {
      setError('SMTP 端口必须在 1 到 65535 之间');
      return;
    }
    if (!trimmedUsername) {
      setError('保存时必须填写完整的 SMTP 用户名（不能仅使用脱敏提示）');
      return;
    }
    if (recipients.length === 0) {
      setError('请至少填写一个告警收件人邮箱');
      return;
    }

    const cmd: UpdateSmtpSettingsCmd = {
      enabled,
      host: trimmedHost,
      port: parsedPort,
      username: trimmedUsername,
      password: password.trim() ? password.trim() : null,
      from: from.trim() ? from.trim() : null,
      to: recipients,
      useStarttls,
      useTls,
      allowInsecurePlain,
    };

    setSaving(true);
    try {
      const updated = await api.updateSmtpSettings(cmd);
      setView(updated);
      setPassword('');
      onNotify('success', 'SMTP 告警设置已加密保存');
    } catch (err) {
      setError(err instanceof Error ? err.message : '保存 SMTP 设置失败');
    } finally {
      setSaving(false);
    }
  };

  const handleSendTest = async () => {
    setError(null);
    setTestResultMsg(null);
    setTesting(true);
    try {
      const res = await api.testSmtpSettings(
        testRecipient.trim() ? { to: testRecipient.trim() } : {},
      );
      const recipientsDesc =
        Array.isArray(res.recipients) && res.recipients.length > 0
          ? ` (${res.recipients.join(', ')})`
          : '';
      const msg = res.message || `测试邮件已发送${recipientsDesc}`;
      setTestResultMsg(msg);
      onNotify('success', msg);
    } catch (err) {
      const msg = err instanceof Error ? err.message : '测试发信失败';
      setError(msg);
      onNotify('error', msg);
    } finally {
      setTesting(false);
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="smtp-settings-title"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/80 p-4 backdrop-blur-sm"
    >
      <div className="max-h-[90vh] w-full max-w-xl overflow-y-auto rounded-2xl border border-slate-800 bg-slate-900 p-6 shadow-2xl">
        <div className="flex items-center justify-between border-b border-slate-800 pb-3">
          <div className="flex items-center gap-2">
            <Mail className="h-5 w-5 text-emerald-400" />
            <h2 id="smtp-settings-title" className="text-base font-semibold text-white">
              SMTP 邮件告警设置 (AES-256-GCM 加密存储)
            </h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="关闭 SMTP 设置"
            className="rounded-lg p-1 text-slate-400 hover:bg-slate-800 hover:text-white"
          >
            <X className="h-5 w-5" />
          </button>
        </div>

        {loading ? (
          <div className="flex h-40 items-center justify-center gap-2 text-sm text-slate-400">
            <Loader2 className="h-5 w-5 animate-spin text-emerald-400" />
            正在读取当前 SMTP 配置...
          </div>
        ) : (
          <form noValidate onSubmit={(e) => void handleSave(e)} className="mt-4 space-y-4">
            {error ? (
              <div
                role="alert"
                className="flex items-start gap-2 rounded-xl border border-rose-500/40 bg-rose-500/10 p-3 text-xs text-rose-200"
              >
                <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-400" />
                <span>{error}</span>
              </div>
            ) : null}

            {testResultMsg ? (
              <div
                role="status"
                className="flex items-start gap-2 rounded-xl border border-emerald-500/40 bg-emerald-500/10 p-3 text-xs text-emerald-200"
              >
                <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0 text-emerald-400" />
                <span>{testResultMsg}</span>
              </div>
            ) : null}

            <div className="flex items-start gap-2 rounded-xl border border-sky-500/30 bg-sky-500/10 p-3 text-xs text-sky-200">
              <Info className="mt-0.5 h-4 w-4 shrink-0 text-sky-400" />
              <div className="space-y-1">
                <p>
                  端口 <strong>465</strong> 默认启用隐式 SSL/TLS（推荐），端口{' '}
                  <strong>587</strong> 使用 STARTTLS。
                </p>
                <p>
                  <code>SMTP_FROM</code> 留空时自动回退为 <code>SMTP_USERNAME</code>
                  ，以兼容严格校验发件人与认证用户一致的邮箱服务商。
                </p>
              </div>
            </div>

            <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-slate-200">
              <input
                type="checkbox"
                checked={enabled}
                onChange={(e) => setEnabled(e.target.checked)}
                className="h-4 w-4 rounded border-slate-600 bg-slate-950 text-emerald-500"
              />
              启用 SMTP 补货 / 降价 / 故障邮件通知
            </label>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <label className="block space-y-1 text-xs sm:col-span-2">
                <span className="text-slate-300">SMTP 服务器主机 (host)</span>
                <input
                  type="text"
                  value={host}
                  onChange={(e) => setHost(e.target.value)}
                  placeholder="smtp.example.com"
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-xs text-white"
                />
              </label>

              <label className="block space-y-1 text-xs">
                <span className="text-slate-300">端口 (port)</span>
                <input
                  type="number"
                  min={1}
                  max={65535}
                  value={port}
                  onChange={(e) => handlePortChange(e.target.value)}
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-xs text-white"
                />
              </label>
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <label className="block space-y-1 text-xs">
                <span className="text-slate-300">
                  SMTP 用户名（保存时必填）
                  {view?.usernameHint ? (
                    <span className="ml-1.5 font-mono text-[11px] text-slate-400">
                      当前: {view.usernameHint}
                    </span>
                  ) : null}
                </span>
                <input
                  type="text"
                  value={username}
                  onChange={(e) => setUsername(e.target.value)}
                  placeholder="noreply@example.com"
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-xs text-white"
                />
              </label>

              <label className="block space-y-1 text-xs">
                <span className="text-slate-300">
                  SMTP 授权码/密码
                  {view?.hasPassword ? (
                    <span className="ml-1.5 text-[11px] text-emerald-400">
                      (已配置，留空则保留)
                    </span>
                  ) : null}
                </span>
                <input
                  type="password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  placeholder={view?.hasPassword ? '留空保留现有密码' : '输入授权码或密码'}
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-xs text-white"
                />
              </label>
            </div>

            <label className="block space-y-1 text-xs">
              <span className="text-slate-300">发件人地址 From（可选，留空自动使用用户名）</span>
              <input
                type="text"
                value={from}
                onChange={(e) => setFrom(e.target.value)}
                placeholder="留空默认回退为 SMTP 用户名"
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-xs text-white"
              />
            </label>

            <label className="block space-y-1 text-xs">
              <span className="text-slate-300">收件人列表（多个邮箱请用逗号分隔）</span>
              <input
                type="text"
                value={toInput}
                onChange={(e) => setToInput(e.target.value)}
                placeholder="admin@example.com, ops@example.com"
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-xs text-white"
              />
            </label>

            <div className="flex flex-wrap gap-4 text-xs text-slate-300">
              <label className="inline-flex cursor-pointer items-center gap-2">
                <input
                  type="checkbox"
                  checked={useTls}
                  onChange={(e) => setUseTls(e.target.checked)}
                  className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 text-emerald-500"
                />
                隐式 TLS (端口 465)
              </label>
              <label className="inline-flex cursor-pointer items-center gap-2">
                <input
                  type="checkbox"
                  checked={useStarttls}
                  onChange={(e) => setUseStarttls(e.target.checked)}
                  className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 text-emerald-500"
                />
                STARTTLS (端口 587)
              </label>
              <label className="inline-flex cursor-pointer items-center gap-2">
                <input
                  type="checkbox"
                  checked={allowInsecurePlain}
                  onChange={(e) => setAllowInsecurePlain(e.target.checked)}
                  className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 text-emerald-500"
                />
                允许明文连接（仅本地测试）
              </label>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3 border-t border-slate-800 pt-4">
              <div className="flex flex-1 items-center gap-2">
                <input
                  type="email"
                  value={testRecipient}
                  onChange={(e) => setTestRecipient(e.target.value)}
                  placeholder="测试收件人（留空用默认列表）"
                  aria-label="测试收件人邮箱"
                  className="min-w-0 flex-1 rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-xs text-white"
                />
                <button
                  type="button"
                  disabled={testing}
                  onClick={() => void handleSendTest()}
                  className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-800 px-3 py-1.5 text-xs font-medium text-slate-200 hover:bg-slate-700 disabled:opacity-50"
                >
                  <Send className="h-3.5 w-3.5" />
                  {testing ? '发送中...' : '发送测试邮件'}
                </button>
              </div>

              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={onClose}
                  className="rounded-lg border border-slate-700 bg-slate-800 px-3.5 py-2 text-xs font-medium text-slate-200 hover:bg-slate-700"
                >
                  关闭
                </button>
                <button
                  type="submit"
                  disabled={saving}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-emerald-600 px-4 py-2 text-xs font-semibold text-white hover:bg-emerald-500 disabled:opacity-50"
                >
                  <Save className="h-3.5 w-3.5" />
                  {saving ? '保存中...' : '保存配置'}
                </button>
              </div>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}
