'use client';

import { useLayoutEffect, useState } from 'react';

/**
 * ThemeToggle — light/dark mode switch.
 *
 * Reads the current theme from data-theme on <html>,
 * toggles between light and dark, persists to localStorage,
 * and respects prefers-reduced-motion.
 */
export default function ThemeToggle() {
  // Keep the initial server and client markup identical. ThemeScript applies a
  // saved preference before paint; this layout effect re-applies it after React
  // hydration and updates the controls without a visible dark-theme flash.
  const [theme, setTheme] = useState<'dark' | 'light'>('dark');
  const [reducedMotion, setReducedMotion] = useState(false);

  useLayoutEffect(() => {
    const saved = localStorage.getItem('theme');
    const initial = saved === 'light' || saved === 'dark' ? saved : 'dark';
    document.documentElement.setAttribute('data-theme', initial);
    setTheme(initial);

    const mq = window.matchMedia('(prefers-reduced-motion: reduce)');
    setReducedMotion(mq.matches);
    const handler = (e: MediaQueryListEvent) => setReducedMotion(e.matches);
    mq.addEventListener('change', handler);
    return () => mq.removeEventListener('change', handler);
  }, []);

  const toggle = () => {
    const next = theme === 'dark' ? 'light' : 'dark';
    setTheme(next);
    document.documentElement.setAttribute('data-theme', next);
    localStorage.setItem('theme', next);
  };

  return (
    <button
      onClick={toggle}
      aria-label={
        theme === 'dark' ? 'Switch to light mode' : 'Switch to dark mode'
      }
      className={`p-2 rounded-full glass-card--light hover:scale-105 ${
        reducedMotion ? '' : 'transition-transform motion-safe:transition-transform'
      }`}
    >
      {theme === 'dark' ? (
        /* Sun icon — switch to light mode */
        <svg
          xmlns="http://www.w3.org/2000/svg"
          width="20"
          height="20"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          aria-hidden="true"
        >
          <circle cx="12" cy="12" r="5" />
          <path d="M12 1v2M12 21v2M4.22 4.22l1.42 1.42M18.36 18.36l1.42 1.42M1 12h2M21 12h2M4.22 19.78l1.42-1.42M18.36 5.64l1.42-1.42" />
        </svg>
      ) : (
        /* Moon icon — switch to dark mode */
        <svg
          xmlns="http://www.w3.org/2000/svg"
          width="20"
          height="20"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          aria-hidden="true"
        >
          <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
        </svg>
      )}
    </button>
  );
}
