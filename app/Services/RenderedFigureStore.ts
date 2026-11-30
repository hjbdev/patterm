import { createHash } from 'node:crypto';
import type { DatabaseService } from './DatabaseService';
import { storedFigureData, type StoredFigureData } from './HtmlFigure';

export type StoredRenderedFigure = StoredFigureData;

const SHA256 = /^[0-9a-f]{64}$/;

// Content-addressed store for validated html_render payloads. Code-mode
// execute calls return only a small { id, sha256 } reference instead of
// echoing page HTML back into the model's context, and the UI loads the
// stored figure by hash.
export class RenderedFigureStore {
  constructor(private readonly database: DatabaseService, private readonly now = () => new Date()) {}

  save(figure: StoredRenderedFigure): string {
    const normalized: StoredRenderedFigure = {
      page: figure.page,
      ...(figure.template ? { template: figure.template } : {}),
      ...(figure.images && Object.keys(figure.images).length ? { images: figure.images } : {}),
      ...(figure.videos && Object.keys(figure.videos).length ? { videos: figure.videos } : {})
    };
    const payloadJson = JSON.stringify(normalized);
    const sha256 = createHash('sha256').update(payloadJson).digest('hex');
    this.database.connection
      .prepare('insert or ignore into rendered_figures(sha256, payload_json, created_at) values (?, ?, ?)')
      .run(sha256, payloadJson, this.now().toISOString());
    return sha256;
  }

  get(sha256: string): StoredRenderedFigure | null {
    if (typeof sha256 !== 'string' || !SHA256.test(sha256)) return null;
    const row = this.database.connection
      .prepare('select payload_json from rendered_figures where sha256 = ?')
      .get(sha256) as { payload_json: string } | undefined;
    if (!row) return null;
    try {
      return storedFigureData(JSON.parse(row.payload_json));
    } catch {
      return null;
    }
  }
}
