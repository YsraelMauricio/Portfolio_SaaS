import createMiddleware from 'next-intl/middleware';
import { routing } from './i18n/routing';

export default createMiddleware(routing);

export const config = {
  // Next 16 runs proxy again for the rewritten /en route. Let that internal
  // route reach the locale segment directly so the default-locale rewrite
  // doesn't bounce back to the unprefixed URL.
  matcher: '/((?!api|trpc|_next|_vercel|en(?:/|$)|.*\\..*).*)',
};
