import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pathContains } from '../Platform/PathIdentity';
import { MAX_FIGURE_VIDEO_BYTES, type FigureVideoStore } from '../Services/FigureVideoStore';
import { figureImagePaths, figureToken, figureVideoPaths, formatInputErrors, htmlRenderInput, type FigurePage } from '../Services/HtmlFigure';
import type { FigureTemplateService } from '../Services/FigureTemplateService';
import type { RenderedFigureStore } from '../Services/RenderedFigureStore';
import type { TranscriptImageStore } from '../Services/TranscriptImageStore';

export interface FigureCaller {
  cwd: string | null;
  project_path: string | null;
}

export type FigureVideos = Pick<FigureVideoStore, 'fromFile'>;

export type FigureTemplates = Pick<FigureTemplateService, 'check'>;

export type FigureStore = Pick<RenderedFigureStore, 'save'>;

// Checks an agent's page and stores the local images and videos it shows, along
// with a content-addressed copy of the validated page when a figure store is
// wired (so code-mode execute calls and truncated history rows still render).
// A template's data is checked against its schema instead, and the reply
// records the version it drew, which the renderer reads back.
export class RenderHtmlFigureAction {
  constructor(
    private readonly images: Pick<TranscriptImageStore, 'fromFile'> | undefined,
    private readonly videos?: FigureVideos | undefined,
    private readonly templates?: FigureTemplates | undefined,
    private readonly figures?: FigureStore | undefined
  ) {}

  async execute(raw: unknown, caller: FigureCaller): Promise<{ ok: true; ref: string; shown: string; sha256?: string; images?: Record<string, string>; videos?: Record<string, string>; template?: { name: string; version: number } }> {
    const parsed = htmlRenderInput.safeParse(raw);
    if (!parsed.success) throw rejected(formatInputErrors(parsed.error));
    // Pages appear only where the reply places this token. Agents otherwise
    // restate what they drew in prose.
    const ref = figureToken(parsed.data.id ?? `fig_${randomBytes(3).toString('hex')}`);
    const shown = `Not shown yet. Put ${ref} on its own line in your reply where it belongs and write around it; do not describe what the page already shows.`;
    const common = {
      ...(parsed.data.id !== undefined ? { id: parsed.data.id } : {}),
      title: parsed.data.title,
      ...(parsed.data.height !== undefined ? { height: parsed.data.height } : {})
    };
    if (parsed.data.template !== undefined) {
      if (!this.templates) throw rejected(['template: saved templates are unavailable here; send html instead']);
      const checked = this.templates.check(parsed.data.template, parsed.data.version, parsed.data.data);
      if (!checked.ok) throw rejected(checked.errors);
      const template = { name: checked.name, version: checked.version };
      const storedPage: FigurePage = { ...common, template: parsed.data.template, data: parsed.data.data };
      const sha256 = this.figures?.save({ page: storedPage, template });
      return { ok: true, ref, shown, template, ...(sha256 ? { sha256 } : {}) };
    }
    const page = parsed.data.html!;
    const { images, errors } = storeImages(this.images, page, caller);
    const stored = await storeVideos(this.videos, page, caller);
    errors.push(...stored.errors);
    if (errors.length) throw rejected(errors);
    const storedImages = Object.keys(images).length ? images : undefined;
    const storedVideos = Object.keys(stored.videos).length ? stored.videos : undefined;
    const storedPage: FigurePage = { ...common, html: page };
    const sha256 = this.figures?.save({
      page: storedPage,
      ...(storedImages ? { images: storedImages } : {}),
      ...(storedVideos ? { videos: storedVideos } : {})
    });
    return { ok: true, ref, shown, ...(storedImages ? { images: storedImages } : {}), ...(storedVideos ? { videos: storedVideos } : {}), ...(sha256 ? { sha256 } : {}) };
  }
}

export function storeImages(store: Pick<TranscriptImageStore, 'fromFile'> | undefined, page: string, caller: FigureCaller): { images: Record<string, string>; errors: string[] } {
  const images: Record<string, string> = {};
  const errors: string[] = [];
  for (const requested of figureImagePaths(page)) {
    if (!store) { errors.push(`"${requested}": local images are unavailable here`); continue; }
    const file = callerFile(requested, caller);
    if (!file) { errors.push(`"${requested}" must be an existing file inside your working directory or the project`); continue; }
    const stored = store.fromFile(file);
    if (!stored) { errors.push(`"${requested}" is not a PNG, JPEG, GIF or WebP image under 10 MB`); continue; }
    images[requested] = stored.sha256;
  }
  return { images, errors };
}

export async function storeVideos(store: FigureVideos | undefined, page: string, caller: FigureCaller): Promise<{ videos: Record<string, string>; errors: string[] }> {
  const videos: Record<string, string> = {};
  const errors: string[] = [];
  // The roots are resolved once, before any video is opened.
  const roots = realRoots(caller);
  for (const requested of figureVideoPaths(page)) {
    if (!store) { errors.push(`"${requested}": local videos are unavailable here`); continue; }
    const file = callerFile(requested, caller);
    if (!file) { errors.push(`"${requested}" must be an existing file inside your working directory or the project`); continue; }
    const stored = await store.fromFile(file, (real) => roots.some((root) => pathContains(root, real)));
    if (!stored) { errors.push(`"${requested}" is not an MP4 or WebM video under ${MAX_FIGURE_VIDEO_BYTES / 1024 / 1024} MB`); continue; }
    videos[requested] = stored.sha256;
  }
  return { videos, errors };
}

function callerFile(requested: string, caller: FigureCaller): string | null {
  const roots = callerRoots(caller);
  if (!roots.length) return null;
  try {
    const real = fs.realpathSync(path.resolve(caller.cwd ?? roots[0]!, requested));
    return insideCaller(real, caller) ? real : null;
  } catch {
    return null;
  }
}

function callerRoots(caller: FigureCaller): string[] {
  return [caller.cwd, caller.project_path].filter((root): root is string => Boolean(root));
}

// Opened videos are resolved natively (see FigureVideoStore), so their roots
// are too: on Windows the two resolvers disagree about short 8.3 names.
function realRoots(caller: FigureCaller): string[] {
  return callerRoots(caller).flatMap((root) => {
    try { return [fs.realpathSync.native(root)]; } catch { return []; }
  });
}

function insideCaller(real: string, caller: FigureCaller): boolean {
  return callerRoots(caller).some((root) => {
    try { return pathContains(fs.realpathSync(root), real); } catch { return false; }
  });
}

function rejected(errors: string[]): Error {
  return new Error(`html_render: nothing was rendered. Fix these and call again:\n${errors.map((error) => `- ${error}`).join('\n')}`);
}
