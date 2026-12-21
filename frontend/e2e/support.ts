import type { Page, Route } from '@playwright/test';

export type TestRole = 'admin' | 'client';

export async function mockApi(page: Page, initialRole: TestRole = 'admin', adminHasTwoFactor = true) {
  let role = initialRole;
  let twoFactorEnabled = initialRole === 'client' || adminHasTwoFactor;
  let commentsStatus: 'pending' | 'approved' | 'rejected' = 'pending';
  const requests: Array<{ path: string; method: string; body: string }> = [];

  await page.route('**/sanctum/csrf-cookie', async (route) => {
    await route.fulfill({ status: 204, headers: { 'set-cookie': 'XSRF-TOKEN=e2e-test-token; Path=/; SameSite=Lax' } });
  });

  await page.route('**/api/v1/**', async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname.replace(/^\/api\/v1/, '');
    const method = request.method();
    const body = request.postData() ?? '';
    requests.push({ path, method, body });

    let data: unknown = [];
    if (path === '/auth/user') {
      data = {
        id: 7,
        name: role === 'admin' ? 'Test Admin' : 'Test Client',
        email: role === 'admin' ? 'admin@example.test' : 'client@example.test',
        roles: role === 'admin' ? ['admin'] : ['client'],
        two_factor_enabled: twoFactorEnabled,
      };
    } else if (path === '/auth/login' && method === 'POST') {
      const submittedRole = body.includes('client@example.test') ? 'client' : 'admin';
      role = submittedRole;
      twoFactorEnabled = submittedRole === 'client';
      data = {
        user: {
          id: 7,
          name: submittedRole === 'admin' ? 'Test Admin' : 'Test Client',
          email: submittedRole === 'admin' ? 'admin@example.test' : 'client@example.test',
          roles: submittedRole === 'admin' ? ['admin'] : ['client'],
          two_factor_enabled: twoFactorEnabled,
        },
      };
    } else if (path === '/auth/2fa/enable' && method === 'POST') {
      data = {
        secret: 'JBSWY3DPEHPK3PXP',
        qr_code_url: 'otpauth://totp/Portfolio%20SaaS:admin%40example.test?secret=JBSWY3DPEHPK3PXP&issuer=Portfolio%20SaaS',
      };
    } else if (path === '/auth/2fa/verify' && method === 'POST') {
      twoFactorEnabled = true;
      data = { message: 'Two-factor authentication enabled.' };
    } else if (path === '/admin/dashboard/metrics') {
      data = {
        projects_by_status: {},
        total_revenue: 0,
        pending_contracts: 0,
        new_leads_this_month: 0,
      };
    } else if (path === '/admin/dashboard/recalibration') {
      data = [];
    } else if (path === '/admin/blog/comments') {
      data = commentsStatus === 'pending'
        ? [{ id: 42, blog_post_id: 3, status: 'pending', content: 'Looks great', created_at: '2026-01-10T12:00:00Z', user: { name: 'Reader' } }]
        : [];
    } else if (path === '/admin/profile-links') {
      data = [
        { id: 1, key: 'github', url: 'https://github.com/example', visible: true, sort_order: 1 },
        { id: 2, key: 'linkedin', url: 'https://linkedin.com/in/example', visible: false, sort_order: 2 },
      ];
    } else if (path === '/admin/settings' || path === '/settings/public') {
      data = {};
    } else if (path === '/cv') {
      data = null;
    }

    if (path === '/admin/blog/comments/42/moderate' && method === 'PATCH') {
      commentsStatus = JSON.parse(body).status;
    }

    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ data, meta: { total: Array.isArray(data) ? data.length : undefined } }),
    });
  });

  return {
    requests,
    setRole(nextRole: TestRole) {
      role = nextRole;
      twoFactorEnabled = nextRole === 'client';
    },
  };
}
