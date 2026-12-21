'use client';

import { useEffect, useState } from 'react';
import { useTranslations } from 'next-intl';
import { useRouter, usePathname, Link } from '@/i18n/navigation';
import { ApiError, clearAuthToken, fetchApiWithAuth } from '@/app/lib/api';
import type { User } from '@/app/types/dashboard';

const NAV_ITEMS = [
  { href: '/admin', label: 'overview', icon: '📊' },
  { href: '/admin/dashboard', label: 'biDashboard', icon: '📈' },
  { href: '/admin/projects', label: 'projects', icon: '📁' },
  { href: '/admin/contracts', label: 'contracts', icon: '📝' },
  { href: '/admin/payments', label: 'payments', icon: '💳' },
  { href: '/admin/blog', label: 'blog', icon: '📝' },
  { href: '/admin/portfolio', label: 'portfolio', icon: '🎨' },
  { href: '/admin/testimonials', label: 'testimonials', icon: '💬' },
  { href: '/admin/settings', label: 'settings', icon: '⚙️' },
  { href: '/admin/cv', label: 'cv', icon: '📄' },
  { href: '/admin/profile-links', label: 'profileLinks', icon: '🔗' },
  { href: '/admin/deleted-users', label: 'deletedUsers', icon: '🗑️' },
];

export default function AdminLayout({ children }: { children: React.ReactNode }) {
  const router = useRouter();
  const pathname = usePathname();
  const t = useTranslations('Admin');
  const [user, setUser] = useState<User | null>(null);
  const [loading, setLoading] = useState(true);
  const [guardError, setGuardError] = useState<string | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(false);

  useEffect(() => {
    let cancelled = false;
    async function protectAdmin() {
      setLoading(true);
      setGuardError(null);
      try {
        const response = await fetchApiWithAuth<User>('/auth/user');
        const currentUser = response.data;
        if (!currentUser.roles?.includes('admin')) {
          router.replace('/dashboard');
          return;
        }
        if (cancelled) return;
        setUser(currentUser);

        if (!currentUser.two_factor_enabled) {
          if (pathname !== '/admin/2fa') router.replace('/admin/2fa?mode=setup');
          return;
        }

        try {
          await fetchApiWithAuth('/admin/dashboard/metrics');
          if (!cancelled && pathname === '/admin/2fa') router.replace('/admin');
        } catch (error) {
          if (error instanceof ApiError && error.status === 403) {
            if (pathname !== '/admin/2fa') router.replace('/admin/2fa?mode=verify');
            return;
          }
          throw error;
        }
      } catch (error) {
        if (error instanceof ApiError && (error.status === 401 || error.status === 419)) {
          clearAuthToken();
          router.replace('/login');
          return;
        }
        if (!cancelled) setGuardError(error instanceof Error ? error.message : t('adminAccessCheckFailed'));
      } finally {
        if (!cancelled) setLoading(false);
      }
    }

    void protectAdmin();
    return () => { cancelled = true; };
  }, [pathname, router, t]);

  const handleLogout = () => {
    fetchApiWithAuth('/auth/logout', { method: 'POST' }).catch(() => {});
    clearAuthToken();
    router.replace('/');
  };

  if (loading || !user) {
    return (
      <div className="min-h-dvh flex items-center justify-center bg-bg" role="status" aria-label={t('loadingAdmin')}>
        <div className="w-10 h-10 border-4 border-accent/30 border-t-accent rounded-full motion-safe:animate-spin" />
      </div>
    );
  }

  return (
    <div className="min-h-dvh flex bg-bg">
      {sidebarOpen && (
        <button
          type="button"
          className="fixed inset-0 bg-black/50 z-20 lg:hidden"
          onClick={() => setSidebarOpen(false)}
          aria-label={t('closeAdminNavigation')}
        />
      )}

      <aside
        id="admin-navigation"
        aria-label={t('adminNavigation')}
        className={`fixed lg:static inset-y-0 left-0 z-30 w-64 glass-card--light rounded-none border-r border-[var(--glass-border)] flex flex-col shrink-0 transform motion-safe:transition-transform lg:transform-none ${sidebarOpen ? 'translate-x-0' : '-translate-x-full lg:translate-x-0'}`}
      >
        <div className="p-6 border-b border-[var(--glass-border)]">
          <Link href="/admin" className="text-xl font-bold text-primary">{t('title')}</Link>
        </div>

        <nav className="flex-1 p-4 space-y-1 overflow-y-auto">
          {NAV_ITEMS.map((item) => {
            const isActive = pathname === item.href || (item.href !== '/admin' && pathname.startsWith(item.href));
            return (
              <Link
                key={item.href}
                href={item.href}
                aria-current={isActive ? 'page' : undefined}
                onClick={() => setSidebarOpen(false)}
                className={`flex items-center gap-3 px-4 py-2.5 rounded-lg text-sm font-medium transition-colors ${isActive ? 'bg-primary/10 text-primary' : 'text-text-muted hover:bg-[var(--surface-rgb)]/10'}`}
              >
                <span className="text-base" aria-hidden="true">{item.icon}</span>
                {t(item.label)}
              </Link>
            );
          })}
        </nav>

        <div className="p-4 border-t border-[var(--glass-border)]">
          <div className="mb-3 px-4 py-2 text-sm text-text-muted truncate">{user.email}</div>
          <button type="button" onClick={handleLogout} className="w-full px-4 py-2 text-sm text-red-600 dark:text-red-400 hover:bg-red-50 dark:hover:bg-red-900/20 rounded-lg transition-colors text-left">
            {t('signOut')}
          </button>
        </div>
      </aside>

      <main className="flex-1 overflow-auto min-h-dvh">
        <div className="sticky top-0 z-10 lg:hidden glass-card--light rounded-none border-b border-[var(--glass-border)] px-4 py-3 flex items-center gap-3">
          <button
            type="button"
            onClick={() => setSidebarOpen(true)}
            aria-controls="admin-navigation"
            aria-expanded={sidebarOpen}
            className="p-2 rounded-lg hover:bg-[var(--surface-rgb)]/10"
            aria-label={t('openAdminNavigation')}
          >
            <svg className="w-5 h-5" fill="none" viewBox="0 0 24 24" stroke="currentColor" aria-hidden="true"><path strokeLinecap="round" strokeLinejoin="round" strokeWidth={2} d="M4 6h16M4 12h16M4 18h16" /></svg>
          </button>
          <span className="text-sm font-semibold text-text">{t('title')}</span>
        </div>

        <div className="max-w-6xl mx-auto p-8">
          {guardError ? (
            <div className="glass-card--light p-6" role="alert">
              <p className="text-text">{guardError}</p>
              <button type="button" onClick={() => window.location.reload()} className="mt-4 px-4 py-2 rounded-lg bg-primary text-on-primary">{t('retry')}</button>
            </div>
          ) : children}
        </div>
      </main>
    </div>
  );
}
