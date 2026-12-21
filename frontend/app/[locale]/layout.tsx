import type { ReactNode } from 'react';
import type { Metadata } from 'next';
import { NextIntlClientProvider } from 'next-intl';
import { getMessages, getTranslations, setRequestLocale } from 'next-intl/server';
import { notFound } from 'next/navigation';
import { routing } from '@/i18n/routing';
import localFont from 'next/font/local';
import Navigation from './components/Navigation';
import Footer from './components/Footer';
import ChatWidget from './components/ChatWidget';
import ThemeScript from './components/ThemeScript';
import Script from 'next/script';
import '../globals.css';

const spaceGrotesk = localFont({
  src: '../../public/fonts/space-grotesk-latin.woff2',
  weight: '300 700',
  display: 'swap',
  variable: '--font-display-family',
});

const inter = localFont({
  src: '../../public/fonts/inter-latin.woff2',
  weight: '100 900',
  display: 'swap',
  variable: '--font-body-family',
});

const jetbrainsMono = localFont({
  src: '../../public/fonts/jetbrains-mono-latin.woff2',
  weight: '100 800',
  display: 'swap',
  variable: '--font-mono-family',
});

const APP_URL = process.env.NEXT_PUBLIC_APP_URL || 'https://ysraelmauricio.com';

type Props = {
  children: ReactNode;
  params: Promise<{ locale: string }>;
};

export function generateStaticParams() {
  return routing.locales.map((locale) => ({ locale }));
}

export async function generateMetadata({ params }: Props): Promise<Metadata> {
  const { locale } = await params;
  const t = await getTranslations({ locale, namespace: 'metadata' });

  return {
    title: {
      default: t('title'),
      template: `%s | ${t('brand')}`,
    },
    description: t('description'),
    alternates: {
      canonical: `${APP_URL}${locale === routing.defaultLocale ? '' : `/${locale}`}`,
      languages: {
        en: `${APP_URL}/`,
        es: `${APP_URL}/es`,
      },
    },
    openGraph: {
      title: t('title'),
      description: t('description'),
      locale: locale === 'es' ? 'es_BO' : 'en_US',
      siteName: 'Ysrael Mauricio',
      type: 'website',
    },
  };
}

export default async function LocaleLayout({ children, params }: Props) {
  const { locale } = await params;

  // Validate that the incoming `locale` parameter is valid
  if (!routing.locales.includes(locale as (typeof routing.locales)[number])) {
    notFound();
  }

  // Enable static rendering
  setRequestLocale(locale);

  const messages = await getMessages();

  const personJsonLd = {
    '@context': 'https://schema.org',
    '@type': 'Person',
    name: 'Ysrael Mauricio',
    url: `${APP_URL}${locale === routing.defaultLocale ? '' : `/${locale}`}`,
    jobTitle: 'Software Developer',
    knowsAbout: ['Software Development', 'Artificial Intelligence', 'Web Development', 'Mobile Development'],
    sameAs: [
      'https://github.com/YsraelMauricio',
    ],
  };

  return (
    <html
      lang={locale}
      className={`${spaceGrotesk.variable} ${inter.variable} ${jetbrainsMono.variable} h-full antialiased`}
      suppressHydrationWarning
    >
      <body className="min-h-full flex flex-col font-body">
        {/* Inline theme-sync script — runs before any paint to prevent FOUC */}
        <ThemeScript />

        {/* JSON-LD structured data for Person/Organization */}
        <Script
          id="schema-person"
          type="application/ld+json"
          dangerouslySetInnerHTML={{ __html: JSON.stringify(personJsonLd) }}
        />

        {/* Theme-aware mesh stays behind glass surfaces. */}
        <div className="theme-mesh fixed inset-0 -z-10 pointer-events-none" aria-hidden="true" />

        <NextIntlClientProvider messages={messages}>
          <Navigation />
          <main className="flex-1 flex flex-col">{children}</main>
          <Footer />
          <ChatWidget />
        </NextIntlClientProvider>
      </body>
    </html>
  );
}
