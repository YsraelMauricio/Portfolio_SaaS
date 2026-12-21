import { expect, test } from '@playwright/test';
import { mockApi } from './support';

test('admin sign-in continues through 2FA setup before opening the dashboard', async ({ page }) => {
  const api = await mockApi(page, 'admin', false);

  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/login');
  await page.getByLabel('Email').fill('admin@example.test');
  await page.getByLabel('Password').fill('test-password');
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page).toHaveURL(/\/admin\/2fa\?mode=setup$/);
  await expect(page.getByRole('heading', { name: 'Set up two-factor authentication' })).toBeVisible();
  await page.getByRole('button', { name: 'Generate setup key' }).click();
  await expect(page.getByRole('img', { name: 'Authenticator setup QR code' })).toBeVisible();
  await page.getByLabel('Six-digit authentication code').fill('123456');
  await page.getByRole('button', { name: 'Verify and continue' }).click();
  await expect(page).toHaveURL(/\/admin$/);
  await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();
  expect(api.requests.some((request) => request.path === '/auth/login' && request.method === 'POST')).toBe(true);
  expect(api.requests.some((request) => request.path === '/auth/2fa/verify' && request.method === 'POST')).toBe(true);
});

test('admin profile links include hidden entries and save their visibility through the documented route', async ({ page }) => {
  const api = await mockApi(page, 'admin');

  await page.goto('/admin/profile-links');
  const visibility = page.getByRole('button', { name: 'Toggle visibility for linkedin' });
  await expect(visibility).toHaveAttribute('aria-pressed', 'false');
  await visibility.click();
  await page.getByRole('button', { name: 'Save Changes' }).click();

  await expect(page.getByText('Profile links updated successfully.')).toBeVisible();
  const update = api.requests.find((request) => request.path === '/admin/profile-links' && request.method === 'PATCH');
  expect(update).toBeDefined();
  expect(JSON.parse(update!.body).links).toContainEqual({ id: 2, url: 'https://linkedin.com/in/example', visible: true, sort_order: 2 });
});

test('admin blog comment moderation uses PATCH /moderate with an approved status', async ({ page }) => {
  const api = await mockApi(page, 'admin');

  await page.goto('/admin/blog');
  await page.getByRole('button', { name: 'Comments (1)' }).click();
  await expect(page.getByText('Looks great')).toBeVisible();
  await page.getByRole('button', { name: 'Approve' }).click();

  await expect(page.getByText('No pending comments.')).toBeVisible();
  const moderation = api.requests.find((request) => request.path === '/admin/blog/comments/42/moderate');
  expect(moderation?.method).toBe('PATCH');
  expect(JSON.parse(moderation!.body)).toEqual({ status: 'approved' });
});

test('admin modules remain reachable with API empty states', async ({ page }) => {
  test.setTimeout(120_000);
  await mockApi(page, 'admin');

  for (const [path, heading] of [
    ['/admin', 'Overview'],
    ['/admin/dashboard', 'Business Intelligence Dashboard'],
    ['/admin/projects', 'Projects'],
    ['/admin/contracts', 'Contracts'],
    ['/admin/payments', 'Payments'],
    ['/admin/settings', 'Settings'],
    ['/admin/cv', 'CV Management'],
    ['/admin/profile-links', 'Profile Links'],
    ['/admin/deleted-users', 'Deleted Users'],
    ['/admin/blog', 'Blog'],
    ['/admin/portfolio', 'Portfolio'],
    ['/admin/testimonials', 'Testimonials'],
  ]) {
    await page.goto(path);
    await expect(page.getByRole('heading', { name: heading, exact: true })).toBeVisible();
  }
});
