'use client';

import { useState } from 'react';
import { useTranslations } from 'next-intl';
import { useRouter } from '@/i18n/navigation';
import { fetchApiWithAuth } from '@/app/lib/api';
import { QRCodeSVG } from 'qrcode.react';

type TwoFactorMode = 'setup' | 'verify';

export default function TwoFactorForm({ initialMode }: { initialMode: TwoFactorMode }) {
  const t = useTranslations('Admin');
  const router = useRouter();
  const [mode, setMode] = useState(initialMode);
  const [secret, setSecret] = useState<string | null>(null);
  const [qrCodeUrl, setQrCodeUrl] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function generateSetup() {
    setError(null);
    setLoading(true);
    try {
      const response = await fetchApiWithAuth<{ secret: string; qr_code_url: string }>('/auth/2fa/enable', { method: 'POST' });
      setSecret(response.data.secret);
      setQrCodeUrl(response.data.qr_code_url);
    } catch (requestError) {
      setError(requestError instanceof Error ? requestError.message : t('twoFactorSetupFailed'));
    } finally {
      setLoading(false);
    }
  }

  async function copySecret() {
    if (!secret) return;
    try {
      await navigator.clipboard.writeText(secret);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      setError(t('twoFactorCopyFailed'));
    }
  }

  async function verifyCode(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setError(null);
    setSaving(true);
    try {
      await fetchApiWithAuth('/auth/2fa/verify', {
        method: 'POST',
        body: JSON.stringify({ code: code.trim() }),
      });
      router.replace('/admin');
    } catch (requestError) {
      setError(requestError instanceof Error ? requestError.message : t('twoFactorInvalidCode'));
    } finally {
      setSaving(false);
    }
  }

  return (
    <section className="min-h-[70dvh] flex items-center justify-center">
      <div className="glass-card--light w-full max-w-xl p-6 sm:p-8">
        <p className="text-xs uppercase tracking-[0.12em] text-accent font-mono">{t('twoFactorRequired')}</p>
        <h1 className="mt-3 text-2xl font-bold font-display text-text">
          {mode === 'setup' ? t('twoFactorSetupTitle') : t('twoFactorVerifyTitle')}
        </h1>
        <p className="mt-3 text-sm text-text-muted">
          {mode === 'setup' ? t('twoFactorSetupInstructions') : t('twoFactorVerifyInstructions')}
        </p>

        {mode === 'setup' && secret && (
          <div className="mt-6 rounded-xl border border-[var(--glass-border)] p-4">
            {qrCodeUrl && (
              <div className="mb-4">
                <p className="mb-3 text-sm text-text-muted">{t('twoFactorQrInstructions')}</p>
                <div className="mx-auto w-fit rounded-xl bg-white p-3">
                  <QRCodeSVG value={qrCodeUrl} size={192} marginSize={4} title={t('twoFactorQrAlt')} />
                </div>
              </div>
            )}
            <p className="text-xs uppercase tracking-wide text-text-muted">{t('twoFactorSecret')}</p>
            <code className="mt-2 block break-all font-mono text-lg text-text">{secret}</code>
            <button type="button" onClick={copySecret} className="mt-3 rounded-lg border border-[var(--glass-border)] px-3 py-2 text-sm text-text">
              {copied ? t('twoFactorCopied') : t('twoFactorCopySecret')}
            </button>
          </div>
        )}

        {error && <p className="mt-5 text-sm text-red-700 dark:text-red-400" role="alert">{error}</p>}
        {loading ? (
          <p className="mt-6 text-sm text-text-muted" role="status">{t('loadingTwoFactor')}</p>
        ) : mode === 'setup' && !secret ? (
          <button
            type="button"
            onClick={generateSetup}
            className="mt-6 w-full rounded-xl bg-primary px-5 py-3 font-semibold text-on-primary"
          >
            {t('generateTwoFactorSecret')}
          </button>
        ) : (
          <form onSubmit={verifyCode} className="mt-6 space-y-4">
            <div>
              <label htmlFor="totp-code" className="block text-sm font-medium text-text-muted mb-1">{t('twoFactorCode')}</label>
              <input
                id="totp-code"
                type="text"
                inputMode="numeric"
                autoComplete="one-time-code"
                pattern="[0-9]{6}"
                maxLength={6}
                required
                value={code}
                onChange={(event) => setCode(event.target.value.replace(/\D/g, '').slice(0, 6))}
                className="w-full rounded-xl border border-[var(--glass-border)] bg-bg/50 px-4 py-3 font-mono tracking-[0.35em] text-text focus-visible:outline-accent"
              />
            </div>
            <button type="submit" disabled={saving || code.length !== 6} className="w-full rounded-xl bg-primary px-5 py-3 font-semibold text-on-primary disabled:cursor-not-allowed disabled:opacity-50">
              {saving ? t('verifyingTwoFactor') : t('verifyTwoFactor')}
            </button>
            {mode === 'setup' && secret && (
              <button type="button" onClick={() => setMode('verify')} className="w-full rounded-xl border border-[var(--glass-border)] px-5 py-3 text-sm text-text-muted">
                {t('alreadyConfiguredTwoFactor')}
              </button>
            )}
          </form>
        )}
      </div>
    </section>
  );
}
