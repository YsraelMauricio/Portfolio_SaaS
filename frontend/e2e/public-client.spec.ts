import { expect, test } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import { mockApi } from './support';

test('public portfolio renders in English and Spanish and passes an accessibility scan', async ({ page }) => {
  await mockApi(page, 'client');

  await page.goto('/portfolio');
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await expect(page.getByText('No portfolio projects yet.')).toBeVisible();
  const results = await new AxeBuilder({ page }).withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).analyze();
  expect(results.violations.map((violation) => `${violation.id}: ${violation.help} (${violation.nodes.map((node) => node.target.join(', ')).join('; ')})`)).toEqual([]);

  await page.getByRole('button', { name: 'Switch to light mode' }).click();
  const lightResults = await new AxeBuilder({ page }).withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).analyze();
  expect(lightResults.violations.map((violation) => `${violation.id}: ${violation.help} (${violation.nodes.map((node) => node.target.join(', ')).join('; ')})`)).toEqual([]);

  await page.getByRole('button', { name: 'ES Language' }).click();
  await expect(page).toHaveURL(/\/es\/portfolio$/);
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await expect(page.getByText('Aún no hay proyectos en el portafolio.')).toBeVisible();
});

test('client dashboard loads projects and saved quote states', async ({ page }) => {
  await mockApi(page, 'client');

  await page.goto('/dashboard');
  await expect(page.getByRole('heading', { name: 'Dashboard' })).toBeVisible();
  await expect(page.getByText('Active Projects')).toBeVisible();
  await expect(page.getByRole('link', { name: /Saved Quotes/ })).toBeVisible();
});

test('public quote wizard loads its first step and category API', async ({ page }) => {
  const api = await mockApi(page, 'client');
  await page.goto('/cotizar');
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await expect.poll(() => api.requests.some((request) => request.path === '/quotes/categories')).toBe(true);
});
