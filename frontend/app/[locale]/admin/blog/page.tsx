'use client';

import { useCallback, useEffect, useState } from 'react';
import { useTranslations } from 'next-intl';
import { fetchApiWithAuth } from '@/app/lib/api';

type BlogTranslation = { locale: 'en' | 'es'; title: string; summary: string; content: string };
type AdminBlogPost = {
  id: number;
  slug: string;
  pillar: string | null;
  status: 'draft' | 'published';
  published_at: string | null;
  translations: BlogTranslation[];
  deleted_at?: string | null;
};
type AdminBlogComment = {
  id: number;
  blog_post_id: number;
  status: 'pending' | 'approved' | 'rejected';
  content: string;
  created_at: string;
  user?: { name: string } | null;
};
const PILLAR_OPTIONS = ['', 'case_study', 'educational', 'applied_ai', 'tutorial'];

const PILLAR_LABEL: Record<string, string> = {
  case_study: 'Case study',
  educational: 'Educational',
  applied_ai: 'Applied AI',
  tutorial: 'Tutorial',
};

const STATUS_BADGE: Record<string, string> = {
  published: 'bg-green-100 text-green-700 dark:bg-green-900/30 dark:text-green-400',
  draft: 'bg-yellow-100 text-yellow-700 dark:bg-yellow-900/30 dark:text-yellow-400',
};

export default function AdminBlogPage() {
  const t = useTranslations('Admin');

  const [posts, setPosts] = useState<AdminBlogPost[]>([]);
  const [comments, setComments] = useState<AdminBlogComment[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [showForm, setShowForm] = useState(false);
  const [editingPost, setEditingPost] = useState<AdminBlogPost | null>(null);
  const [saving, setSaving] = useState(false);
  const [activeTab, setActiveTab] = useState<'en' | 'es'>('en');
  const [commentTab, setCommentTab] = useState(false);

  // Form state
  const [formData, setFormData] = useState({
    en: { title: '', summary: '', content: '', slug: '' },
    es: { title: '', summary: '', content: '', slug: '' },
    pillar: '',
    status: 'draft' as 'draft' | 'published',
    featured_image: null as File | null,
  });

  const loadData = useCallback(async (showLoading = true) => {
    if (showLoading) {
      setLoading(true);
      setError(null);
    }
    try {
      const [postsResponse, commentsResponse] = await Promise.all([
        fetchApiWithAuth<AdminBlogPost[]>('/admin/blog/posts?per_page=100'),
        fetchApiWithAuth<AdminBlogComment[]>('/admin/blog/comments?status=pending&per_page=100'),
      ]);
      setPosts(postsResponse.data);
      setComments(commentsResponse.data);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to load posts');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void Promise.resolve().then(() => loadData(false));
  }, [loadData]);

  const handleEdit = (post: AdminBlogPost) => {
    const en = post.translations.find((item) => item.locale === 'en');
    const es = post.translations.find((item) => item.locale === 'es');
    setEditingPost(post);
    setFormData({
      en: { title: en?.title ?? '', summary: en?.summary ?? '', content: en?.content ?? '', slug: post.slug },
      es: { title: es?.title ?? '', summary: es?.summary ?? '', content: es?.content ?? '', slug: post.slug },
      pillar: post.pillar || '',
      status: post.status,
      featured_image: null,
    });
    setActiveTab('en');
    setShowForm(true);
  };

  const handleCreateNew = () => {
    setEditingPost(null);
    setFormData({
      en: { title: '', summary: '', content: '', slug: '' },
      es: { title: '', summary: '', content: '', slug: '' },
      pillar: '',
      status: 'draft',
      featured_image: null,
    });
    setActiveTab('en');
    setShowForm(true);
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (['en', 'es'].some((locale) => {
      const translation = formData[locale as 'en' | 'es'];
      return !translation.title.trim() || !translation.summary.trim() || !translation.content.trim();
    })) {
      setError(t('blogTranslationsRequired'));
      return;
    }
    if (!formData.pillar) {
      setError(t('blogPillarRequired'));
      return;
    }
    setSaving(true);
    setError(null);

    try {
      const payload = {
        slug: formData.en.slug.trim(),
        pillar: formData.pillar,
        status: formData.status,
        translations: (['en', 'es'] as const).map((locale) => ({
          locale,
          title: formData[locale].title.trim(),
          summary: formData[locale].summary.trim(),
          content: formData[locale].content.trim(),
        })),
      };

      const endpoint = editingPost ? `/admin/blog/posts/${editingPost.id}` : '/admin/blog/posts';
      const method = editingPost ? 'PATCH' : 'POST';
      if (formData.featured_image) {
        const formPayload = new FormData();
        formPayload.append('slug', payload.slug);
        formPayload.append('pillar', payload.pillar);
        formPayload.append('status', payload.status);
        payload.translations.forEach((translation, index) => {
          Object.entries(translation).forEach(([key, value]) => formPayload.append(`translations[${index}][${key}]`, value));
        });
        formPayload.append('featured_image', formData.featured_image);
        await fetchApiWithAuth(endpoint, { method, body: formPayload });
      } else {
        await fetchApiWithAuth(endpoint, { method, body: JSON.stringify(payload) });
      }
      setShowForm(false);
      await loadData();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to save post');
    } finally {
      setSaving(false);
    }
  };

  const moderateComment = async (commentId: number, status: 'approved' | 'rejected') => {
    try {
      await fetchApiWithAuth(`/admin/blog/comments/${commentId}/moderate`, {
        method: 'PATCH',
        body: JSON.stringify({ status }),
      });
      await loadData();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to moderate comment');
    }
  };

  const deletePost = async (post: AdminBlogPost) => {
    if (!window.confirm(t('deleteBlogPostConfirm'))) return;
    try {
      await fetchApiWithAuth(`/admin/blog/posts/${post.id}`, { method: 'DELETE' });
      await loadData();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to delete post');
    }
  };

  const pendingComments = comments.filter((comment) => comment.status === 'pending');

  return (
    <div>
      <div className="flex items-center justify-between">
        <h1 className="text-3xl font-bold text-text font-display">{t('blog')}</h1>
        <div className="flex gap-3">
          <button
            type="button"
            onClick={() => setCommentTab(!commentTab)}
            aria-expanded={commentTab}
            className="px-4 py-2 text-sm font-medium rounded-lg border border-[var(--glass-border)] text-text-muted hover:bg-bg/50 motion-safe:transition-colors"
          >
            {t('commentsCount', { count: pendingComments.length })}
          </button>
          <button
            type="button"
            onClick={handleCreateNew}
            className="px-4 py-2 text-sm font-medium bg-primary text-on-primary rounded-lg hover:bg-primary/90 motion-safe:transition-colors"
          >
            New Post
          </button>
        </div>
      </div>

      {error && (
        <div className="mt-4 glass-card--light border border-red-200 dark:border-red-800 px-4 py-3 text-sm text-red-700 dark:text-red-400">
          {error}
        </div>
      )}

      {/* Comment moderation */}
      {commentTab && (
        <div className="mt-6 glass-card--light p-6">
          <h2 className="text-lg font-semibold text-text font-display mb-4">
            Comments ({pendingComments.length} pending)
          </h2>
          {pendingComments.length === 0 ? (
            <p className="text-sm text-text-muted">{t('noPendingComments')}</p>
          ) : (
            <div className="space-y-4">
              {pendingComments.map((comment) => (
                <div key={comment.id} className="flex items-start justify-between border-b border-[var(--glass-border)] pb-4">
                  <div>
                    <p className="text-sm font-medium text-text">{comment.user?.name ?? t('anonymous')}</p>
                    <p className="text-sm text-text-muted mt-1">{comment.content}</p>
                    <p className="text-xs text-text-muted mt-1">{new Date(comment.created_at).toLocaleDateString()}</p>
                  </div>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      onClick={() => moderateComment(comment.id, 'approved')}
                      className="px-3 py-1 text-xs font-medium bg-secondary text-white rounded-lg hover:bg-secondary/90 motion-safe:transition-colors"
                    >
                      Approve
                    </button>
                    <button
                      type="button"
                      onClick={() => moderateComment(comment.id, 'rejected')}
                      className="px-3 py-1 text-xs font-medium bg-red-600 text-white rounded-lg hover:bg-red-700 motion-safe:transition-colors"
                    >
                      Reject
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {/* Blog post form */}
      {showForm && (
        <div className="fixed inset-0 bg-black/50 z-50 flex items-start justify-center p-4 overflow-y-auto">
          <div className="glass-card--light max-w-3xl w-full mt-8 p-6 shadow-xl">
            <div className="flex items-center justify-between mb-6">
              <h2 className="text-xl font-semibold text-text font-display">
                {editingPost ? 'Edit Post' : 'Create Post'}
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
                className={`px-4 py-2 text-sm font-medium rounded-lg motion-safe:transition-colors ${
                  activeTab === 'en' ? 'bg-primary text-on-primary' : 'bg-text-muted/10 text-text-muted'
                }`}
              >
                English
              </button>
              <button
                type="button"
                onClick={() => setActiveTab('es')}
                className={`px-4 py-2 text-sm font-medium rounded-lg motion-safe:transition-colors ${
                  activeTab === 'es' ? 'bg-primary text-on-primary' : 'bg-text-muted/10 text-text-muted'
                }`}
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
                  Summary ({activeTab === 'en' ? 'English' : 'Spanish'})
                </label>
                <textarea
                  required
                  rows={3}
                  value={formData[activeTab].summary}
                  onChange={(e) => setFormData((prev) => ({ ...prev, [activeTab]: { ...prev[activeTab], summary: e.target.value } }))}
                  className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text placeholder-text-muted focus:ring-2 focus:ring-primary focus:border-transparent"
                />
              </div>
              <div>
                <label className="block text-sm font-medium text-text-muted mb-1">
                  Content (HTML, {activeTab === 'en' ? 'English' : 'Spanish'})
                </label>
                <textarea
                  required
                  rows={10}
                  value={formData[activeTab].content}
                  onChange={(e) => setFormData((prev) => ({ ...prev, [activeTab]: { ...prev[activeTab], content: e.target.value } }))}
                  className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text placeholder-text-muted focus:ring-2 focus:ring-primary focus:border-transparent font-mono"
                />
              </div>
              <div className="grid grid-cols-2 gap-4">
                <div>
                  <label className="block text-sm font-medium text-text-muted mb-1">
                    Pillar
                  </label>
                  <select
                    value={formData.pillar}
                    onChange={(e) => setFormData((prev) => ({ ...prev, pillar: e.target.value }))}
                    className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text focus:ring-2 focus:ring-primary focus:border-transparent"
                  >
                    <option value="">No Pillar</option>
                    {PILLAR_OPTIONS.filter(Boolean).map((p) => (
                    <option key={p} value={p}>{PILLAR_LABEL[p]}</option>
                    ))}
                  </select>
                </div>
                <div>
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
              <label htmlFor="blog-status" className="block text-sm font-medium text-text-muted mb-1">{t('blogStatus')}</label>
              <select
                id="blog-status"
                value={formData.status}
                onChange={(e) => setFormData((current) => ({ ...current, status: e.target.value as 'draft' | 'published' }))}
                className="w-full px-3 py-2 rounded-lg border border-[var(--glass-border)] glass-card--light text-sm text-text"
              >
                <option value="draft">{t('draft')}</option>
                <option value="published">{t('published')}</option>
              </select>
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
                  {saving ? 'Saving...' : 'Save Post'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}

      {/* Posts list */}
      {loading ? (
        <div className="mt-6 space-y-3">
          {[1, 2, 3].map((i) => (
            <div key={i} className="h-20 glass-card--light animate-pulse" />
          ))}
        </div>
      ) : (
        <div className="mt-6 glass-card--light overflow-hidden">
          {posts.length === 0 ? (
            <div className="p-8 text-center text-sm text-text-muted">
              No blog posts yet.
            </div>
          ) : (
            <table className="w-full">
              <thead>
                <tr className="border-b border-[var(--glass-border)] bg-text-muted/10">
                  <th className="text-left p-4 text-xs font-medium text-text-muted uppercase tracking-wide">Title</th>
                  <th className="text-left p-4 text-xs font-medium text-text-muted uppercase tracking-wide">Pillar</th>
                  <th className="text-left p-4 text-xs font-medium text-text-muted uppercase tracking-wide">Status</th>
                  <th className="text-left p-4 text-xs font-medium text-text-muted uppercase tracking-wide">Date</th>
                  <th className="text-right p-4 text-xs font-medium text-text-muted uppercase tracking-wide">Actions</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--glass-border)]">
                {posts.map((post) => (
                  <tr key={post.id} className="hover:bg-text-muted/5 motion-safe:transition-colors">
                    <td className="p-4 text-sm font-medium text-text">
                      {post.translations.find((translation) => translation.locale === 'en')?.title ?? post.translations[0]?.title ?? post.slug}
                    </td>
                    <td className="p-4">
                      {post.pillar && (
                        <span className="inline-flex items-center px-2.5 py-0.5 rounded-full text-xs font-medium bg-primary/10 text-primary">
                          {PILLAR_LABEL[post.pillar] ?? post.pillar}
                        </span>
                      )}
                    </td>
                    <td className="p-4">
                      <span className={`inline-flex items-center px-2.5 py-0.5 rounded-full text-xs font-medium ${post.status === 'published' ? STATUS_BADGE.published : STATUS_BADGE.draft}`}>
                        {post.status === 'published' ? t('published') : t('draft')}
                      </span>
                    </td>
                    <td className="p-4 text-sm text-text-muted">
                      {post.published_at ? new Date(post.published_at).toLocaleDateString() : '—'}
                    </td>
                    <td className="p-4 text-right">
                      <button
                        type="button"
                        onClick={() => handleEdit(post)}
                        className="px-3 py-1.5 text-xs font-medium text-primary bg-primary/10 rounded-lg hover:bg-primary/20 motion-safe:transition-colors"
                      >
                        Edit
                      </button>
                      {!post.deleted_at && <button type="button" onClick={() => deletePost(post)} className="ml-2 px-3 py-1.5 text-xs font-medium text-red-600 bg-red-500/10 rounded-lg">{t('delete')}</button>}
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
