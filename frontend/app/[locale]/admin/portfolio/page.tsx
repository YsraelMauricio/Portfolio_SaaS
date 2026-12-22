'use client';

import { useEffect, useState } from 'react';
import { useTranslations } from 'next-intl';
import { fetchApiWithAuth } from '@/app/lib/api';

type PortfolioTranslation = { locale: 'en' | 'es'; title: string; description: string; key_result: string | null };
type AdminPortfolioProject = {
  id: number;
  slug: string;
  sort_order: number;
  technologies: string[];
  is_this_platform: boolean;
  demo_url: string | null;
  repo_url: string | null;
  deleted_at?: string | null;
  translations: PortfolioTranslation[];
};

export default function AdminPortfolioPage() {
  const t = useTranslations('Admin');

  const [projects, setProjects] = useState<AdminPortfolioProject[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [showForm, setShowForm] = useState(false);
  const [editingProject, setEditingProject] = useState<AdminPortfolioProject | null>(null);
  const [saving, setSaving] = useState(false);
  const [activeTab, setActiveTab] = useState<'en' | 'es'>('en');

  const [formData, setFormData] = useState({
    en: { title: '', description: '', key_result: '', slug: '' },
    es: { title: '', description: '', key_result: '', slug: '' },
    technologies: '',
    demo_url: '',
    repo_url: '',
    sort_order: 0,
    is_this_platform: false,
    featured_image: null as File | null,
  });

  const loadProjects = async () => {
    setLoading(true);
    try {
      const res = await fetchApiWithAuth<AdminPortfolioProject[]>('/admin/portfolio');
      setProjects(res.data);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to load projects');
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    let cancelled = false;
    (async () => {
      setLoading(true);
      try {
        const res = await fetchApiWithAuth<AdminPortfolioProject[]>('/admin/portfolio');
        if (!cancelled) setProjects(res.data);
      } catch (e) {
        if (!cancelled) setError(e instanceof Error ? e.message : 'Failed to load projects');
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => { cancelled = true; };
  }, []);

  const handleEdit = (project: AdminPortfolioProject) => {
    const en = project.translations.find((translation) => translation.locale === 'en');
    const es = project.translations.find((translation) => translation.locale === 'es');
    setEditingProject(project);
    setFormData({
      en: { title: en?.title ?? '', description: en?.description ?? '', key_result: en?.key_result ?? '', slug: project.slug },
      es: { title: es?.title ?? '', description: es?.description ?? '', key_result: es?.key_result ?? '', slug: project.slug },
      technologies: (project.technologies || []).join(', '),
      demo_url: project.demo_url || '',
      repo_url: project.repo_url || '',
      sort_order: project.sort_order,
      is_this_platform: project.is_this_platform,
      featured_image: null,
    });
    setActiveTab('en');
    setShowForm(true);
  };

  const handleCreateNew = () => {
    setEditingProject(null);
    setFormData({
      en: { title: '', description: '', key_result: '', slug: '' },
      es: { title: '', description: '', key_result: '', slug: '' },
      technologies: '',
      demo_url: '',
      repo_url: '',
      sort_order: 0,
      is_this_platform: false,
      featured_image: null,
    });
    setActiveTab('en');
    setShowForm(true);
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (['en', 'es'].some((locale) => {
      const translation = formData[locale as 'en' | 'es'];
      return !translation.title.trim() || !translation.description.trim();
    })) {
      setError(t('portfolioTranslationsRequired'));
      return;
    }
    setSaving(true);
    setError(null);

    try {
      const technologies = formData.technologies.split(',').map((t) => t.trim()).filter(Boolean);
      const payload = {
        slug: formData.en.slug.trim(),
        translations: (['en', 'es'] as const).map((locale) => ({
          locale,
          title: formData[locale].title.trim(),
          description: formData[locale].description.trim(),
          key_result: formData[locale].key_result.trim() || null,
        })),
        technologies,
        demo_url: formData.demo_url || null,
        repo_url: formData.repo_url || null,
        sort_order: formData.sort_order,
        is_this_platform: formData.is_this_platform,
      };

      const endpoint = editingProject ? `/admin/portfolio/${editingProject.id}` : '/admin/portfolio';
      const method = editingProject ? 'PATCH' : 'POST';
      if (formData.featured_image) {
        const formPayload = new FormData();
        formPayload.append('slug', payload.slug);
        payload.technologies.forEach((technology) => formPayload.append('technologies[]', technology));
        formPayload.append('demo_url', payload.demo_url ?? '');
        formPayload.append('repo_url', payload.repo_url ?? '');
        formPayload.append('sort_order', String(payload.sort_order));
        formPayload.append('is_this_platform', payload.is_this_platform ? '1' : '0');
        payload.translations.forEach((translation, index) => {
          Object.entries(translation).forEach(([key, value]) => {
            if (value !== null) formPayload.append(`translations[${index}][${key}]`, value);
          });
        });
        formPayload.append('featured_image', formData.featured_image);
        await fetchApiWithAuth(endpoint, { method, body: formPayload });
      } else {
        await fetchApiWithAuth(endpoint, { method, body: JSON.stringify(payload) });
      }
      setShowForm(false);
      await loadProjects();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to save project');
    } finally {
      setSaving(false);
    }
  };

  const deleteProject = async (project: AdminPortfolioProject) => {
    if (!window.confirm(t('deletePortfolioConfirm'))) return;
    try {
      await fetchApiWithAuth(`/admin/portfolio/${project.id}`, { method: 'DELETE' });
      await loadProjects();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to delete project');
    }
  };

  return (
    <div>
      <div className="flex items-center justify-between">
        <h1 className="text-3xl font-bold text-text font-display">{t('portfolio')}</h1>
        <button
          type="button"
          onClick={handleCreateNew}
          className="px-4 py-2 text-sm font-medium bg-primary text-on-primary rounded-lg hover:bg-primary/90 motion-safe:transition-colors"
        >
          New Project
        </button>
      </div>

      {error && (
        <div className="mt-4 glass-card--light border border-red-200 dark:border-red-800 px-4 py-3 text-sm text-red-700 dark:text-red-400">
          {error}
        </div>
      )}

      {/* Form modal */}
      {showForm && (
        <div className="fixed inset-0 bg-black/50 z-50 flex items-start justify-center p-4 overflow-y-auto">
          <div className="glass-card--light max-w-3xl w-full mt-8 p-6 shadow-xl">
            <div className="flex items-center justify-between mb-6">
              <h2 className="text-xl font-semibold text-text font-display">
                {editingProject ? 'Edit Project' : 'Create Project'}
              </h2>
              <button type="button" onClick={() => setShowForm(false)} className="text-text-muted hover:text-text" aria-label="Close form">
                <svg className="w-6 h-6" fill="none" viewBox="0 0 24 24" stroke="currentColor" aria-hidden="true">
                  <path strokeLinecap="round" strokeLinejoin="round" strokeWidth={2} d="M6 18L18 6M6 6l12 12" />
                </svg>
              </button>
            </div>

            {/* Language tabs */}
            <div className="flex gap-2 mb-4">
              <button
                type="button"
                onClick={() => setActiveTab('en')}
                className={`px-4 py-2 text-sm font-medium rounded-lg motion-safe:transition-colors ${activeTab === 'en' ? 'bg-primary text-on-primary' : 'bg-text-muted/10 text-text-muted'}`}
              >
                English
              </button>
              <button
                type="button"
                onClick={() => setActiveTab('es')}
                className={`px-4 py-2 text-sm font-medium rounded-lg motion-safe:transition-colors ${activeTab === 'es' ? 'bg-primary text-on-primary' : 'bg-text-muted/10 text-text-muted'}`}
              >
                Español
              </button>
            </div>

            <form onSubmit={handleSave} className="space-y-4">
              <div>
                <label className="block text-sm font-medium text-text-muted mb-1">
                  Title ({activeTab === 'en' ? 'English' : 'Spanish'})
                </label>
                <input
                  type="text"
                  required
                  value={formData[activeTab].title}
                  onChange={(e) => setFormData((prev) => ({ ...prev, [activeTab]: { ...prev[activeTab], title: e.target.value } }))}
                  className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text placeholder-text-muted focus:ring-2 focus:ring-primary focus:border-transparent"
                />
              </div>
              <div>
                <label className="block text-sm font-medium text-text-muted mb-1">
                  Slug
                </label>
                <input
                  type="text"
                  required
                  value={formData.en.slug}
                  onChange={(e) => setFormData((prev) => ({ ...prev, en: { ...prev.en, slug: e.target.value }, es: { ...prev.es, slug: e.target.value } }))}
                  className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text placeholder-text-muted focus:ring-2 focus:ring-primary focus:border-transparent font-mono"
                />
              </div>
              <div>
                <label className="block text-sm font-medium text-text-muted mb-1">
                  Description ({activeTab === 'en' ? 'English' : 'Spanish'})
                </label>
                <textarea
                  required
                  rows={4}
                  value={formData[activeTab].description}
                  onChange={(e) => setFormData((prev) => ({ ...prev, [activeTab]: { ...prev[activeTab], description: e.target.value } }))}
                  className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text placeholder-text-muted focus:ring-2 focus:ring-primary focus:border-transparent"
                />
              </div>
              <div>
                <label className="block text-sm font-medium text-text-muted mb-1">
                  Key Results (HTML, {activeTab === 'en' ? 'English' : 'Spanish'})
                </label>
                <textarea
                  rows={6}
                  value={formData[activeTab].key_result}
                  onChange={(e) => setFormData((prev) => ({ ...prev, [activeTab]: { ...prev[activeTab], key_result: e.target.value } }))}
                  className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text placeholder-text-muted focus:ring-2 focus:ring-primary focus:border-transparent font-mono"
                  placeholder="Optional: HTML content describing key results"
                />
              </div>
              <div className="grid grid-cols-2 gap-4">
                <div>
                  <label className="block text-sm font-medium text-text-muted mb-1">
                    Technologies (comma-separated)
                  </label>
                  <input
                    type="text"
                    value={formData.technologies}
                    onChange={(e) => setFormData((prev) => ({ ...prev, technologies: e.target.value }))}
                    className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text placeholder-text-muted focus:ring-2 focus:ring-primary focus:border-transparent"
                    placeholder="React, Node.js, PostgreSQL"
                  />
                </div>
                <div>
                  <label className="block text-sm font-medium text-text-muted mb-1">
                    Sort Order
                  </label>
                  <input
                    type="number"
                    value={formData.sort_order}
                    onChange={(e) => setFormData((prev) => ({ ...prev, sort_order: Number(e.target.value) }))}
                    className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text placeholder-text-muted focus:ring-2 focus:ring-primary focus:border-transparent"
                  />
                </div>
              </div>
              <div className="grid grid-cols-2 gap-4">
                <div>
                  <label className="block text-sm font-medium text-text-muted mb-1">
                    Live Demo URL
                  </label>
                  <input
                    type="url"
                    value={formData.demo_url}
                    onChange={(e) => setFormData((prev) => ({ ...prev, demo_url: e.target.value }))}
                    className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text placeholder-text-muted focus:ring-2 focus:ring-primary focus:border-transparent"
                    placeholder="https://..."
                  />
                </div>
                <div>
                  <label className="block text-sm font-medium text-text-muted mb-1">
                    Source Code URL
                  </label>
                  <input
                    type="url"
                    value={formData.repo_url}
                    onChange={(e) => setFormData((prev) => ({ ...prev, repo_url: e.target.value }))}
                    className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text placeholder-text-muted focus:ring-2 focus:ring-primary focus:border-transparent"
                    placeholder="https://github.com/..."
                  />
                </div>
              </div>
              <div className="flex items-center gap-4">
                <label className="flex items-center gap-2 text-sm text-text-muted">
                  <input
                    type="checkbox"
                    checked={formData.is_this_platform}
                    onChange={(e) => setFormData((prev) => ({ ...prev, is_this_platform: e.target.checked }))}
                    className="rounded border-[var(--glass-border)] text-primary focus:ring-primary"
                  />
                  This is the platform itself
                </label>
                <div className="flex-1">
                  <label className="block text-sm font-medium text-text-muted mb-1">
                    Featured Image
                  </label>
                  <input
                    type="file"
                    accept="image/*"
                    onChange={(e) => setFormData((prev) => ({ ...prev, featured_image: e.target.files?.[0] || null }))}
                    className="w-full text-sm text-text-muted file:mr-4 file:py-2 file:px-4 file:rounded-lg file:border-0 file:text-sm file:font-medium file:bg-primary/10 file:text-primary hover:file:bg-primary/20"
                  />
                </div>
              </div>
              <div className="flex gap-3 justify-end pt-4">
                <button
                  type="button"
                  onClick={() => setShowForm(false)}
                  className="px-4 py-2 text-sm font-medium rounded-lg border border-[var(--glass-border)] text-text-muted hover:bg-bg/50 motion-safe:transition-colors"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={saving}
                  className="px-6 py-2 text-sm font-medium bg-primary text-on-primary rounded-lg hover:bg-primary/90 disabled:opacity-50 motion-safe:transition-colors"
                >
                  {saving ? 'Saving...' : 'Save Project'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}

      {/* Projects list */}
      {loading ? (
        <div className="mt-6 space-y-3">
          {[1, 2, 3].map((i) => (
            <div key={i} className="h-20 glass-card--light animate-pulse" />
          ))}
        </div>
      ) : (
        <div className="mt-6 glass-card--light overflow-hidden">
          {projects.length === 0 ? (
            <div className="p-8 text-center text-sm text-text-muted">
              No portfolio projects yet.
            </div>
          ) : (
            <table className="w-full">
              <thead>
                <tr className="border-b border-[var(--glass-border)] bg-text-muted/10">
                  <th className="text-left p-4 text-xs font-medium text-text-muted uppercase tracking-wide">Title</th>
                  <th className="text-left p-4 text-xs font-medium text-text-muted uppercase tracking-wide">Technologies</th>
                  <th className="text-center p-4 text-xs font-medium text-text-muted uppercase tracking-wide">Order</th>
                  <th className="text-center p-4 text-xs font-medium text-text-muted uppercase tracking-wide">Platform</th>
                  <th className="text-right p-4 text-xs font-medium text-text-muted uppercase tracking-wide">Actions</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--glass-border)]">
                {[...projects]
                  .sort((a, b) => a.sort_order - b.sort_order)
                  .map((project) => (
                    <tr key={project.id} className="hover:bg-text-muted/5 motion-safe:transition-colors">
                      <td className="p-4 text-sm font-medium text-text">
                        {project.translations.find((translation) => translation.locale === 'en')?.title ?? project.translations[0]?.title ?? project.slug}
                      </td>
                      <td className="p-4">
                        <div className="flex flex-wrap gap-1">
                          {project.technologies?.slice(0, 3).map((tech) => (
                            <span key={tech} className="inline-flex items-center px-2 py-0.5 rounded-full text-xs font-medium bg-text-muted/20 text-text-muted">
                              {tech}
                            </span>
                          ))}
                          {(project.technologies?.length || 0) > 3 && (
                            <span className="text-xs text-text-muted">+{project.technologies!.length - 3}</span>
                          )}
                        </div>
                      </td>
                      <td className="p-4 text-center text-sm text-text-muted">{project.sort_order}</td>
                      <td className="p-4 text-center">
                        {project.is_this_platform && (
                          <span className="inline-flex items-center px-2 py-0.5 rounded-full text-xs font-medium bg-primary/10 text-primary">
                            ✓
                          </span>
                        )}
                      </td>
                      <td className="p-4 text-right">
                        {project.deleted_at && <span className="mr-2 text-xs text-text-muted">{t('deleted')}</span>}
                        <button
                          type="button"
                          onClick={() => handleEdit(project)}
                          className="px-3 py-1.5 text-xs font-medium text-primary bg-primary/10 rounded-lg hover:bg-primary/20 motion-safe:transition-colors"
                        >
                          Edit
                        </button>
                        {!project.deleted_at && <button type="button" onClick={() => deleteProject(project)} className="ml-2 px-3 py-1.5 text-xs font-medium text-red-600 bg-red-500/10 rounded-lg">{t('delete')}</button>}
                      </td>
                    </tr>
                  ))}
              </tbody>
            </table>
          )}
        </div>
      )}
    </div>
  );
}
