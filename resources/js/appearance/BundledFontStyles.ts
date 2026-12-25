import { registerBundledFontLoader } from './FontLoading';

// Registers on-demand Vite CSS chunk loaders for the bundled font families so
// only the active UI and terminal fonts inject @font-face rules at runtime.
const BUNDLED_FONT_LOADERS: Record<string, () => Promise<unknown>> = {
  inter: () => import('../../../ui/assets/fonts/inter.css'),
  geist: () => import('../../../ui/assets/fonts/geist.css'),
  'fira sans': () => import('../../../ui/assets/fonts/fira-sans.css'),
  'ibm plex sans': () => import('../../../ui/assets/fonts/ibm-plex-sans.css'),
  'geist mono': () => import('../../../ui/assets/fonts/geist-mono.css'),
  'fira code': () => import('../../../ui/assets/fonts/fira-code.css'),
  iosevka: () => import('../../../ui/assets/fonts/iosevka.css'),
  'ibm plex mono': () => import('../../../ui/assets/fonts/ibm-plex-mono.css'),
  'source code pro': () => import('../../../ui/assets/fonts/source-code-pro.css'),
  'comic mono': () => import('../../../ui/assets/fonts/comic-mono.css'),
  'jetbrains mono': () => import('../../../ui/assets/fonts/jetbrains-mono.css')
};

registerBundledFontLoader((familyName) => BUNDLED_FONT_LOADERS[familyName]?.() ?? null);
