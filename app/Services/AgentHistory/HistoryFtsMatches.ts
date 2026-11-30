import type { SqliteConnection } from '../../Database/SqliteConnection';

export interface HistoryMatch {
  rowid: number;
  score: number;
  kind: string;
  owner_id: string;
  conversation_id: string | null;
  project_id: string | null;
  title: string;
}

export interface HistoryMatchOptions {
  // bm25 column weights.
  weights?: readonly number[];
  // A query selecting the conversation IDs to match in, with its parameters.
  conversations?: { sql: string; params: Record<string, unknown> };
}

// Full-text matches, best first. Ranking reads only the index and the narrow
// rowid-to-conversation table, and each match's row is read when the caller
// reaches it, so callers filter and stop once they have enough. Filtering
// every match's row before ranking took seconds for a common word on a
// large history.
export function* rankedHistoryMatches(connection: SqliteConnection, query: string, options: HistoryMatchOptions = {}): Generator<HistoryMatch> {
  const score = options.weights?.length ? `bm25(conversation_history_fts, ${options.weights.join(', ')})` : 'bm25(conversation_history_fts)';
  const scope = options.conversations;
  const ranked = connection.prepare(`
    select conversation_history_fts.rowid as rowid, ${score} as score from conversation_history_fts
    ${scope ? 'join conversation_history_rows on conversation_history_rows.fts_rowid = conversation_history_fts.rowid' : ''}
    where conversation_history_fts match @query
      ${scope ? `and conversation_history_rows.conversation_id in (${scope.sql})` : ''}
    order by score asc
  `);
  // node:sqlite binds numbers as reals, and FTS5 can return the wrong row for
  // a real rowid, hence the casts here and below.
  const row = connection.prepare(`
    select kind, owner_id, conversation_id, project_id, coalesce(title, '') as title
    from conversation_history_fts where rowid = cast(? as integer)
  `);
  for (const candidate of ranked.iterate({ ...scope?.params, query }) as IterableIterator<{ rowid: number; score: number }>) {
    const found = row.get(candidate.rowid) as Omit<HistoryMatch, 'rowid' | 'score'> | undefined;
    if (found) yield { ...found, rowid: candidate.rowid, score: candidate.score };
  }
}

export function historyMatchSnippet(connection: SqliteConnection, query: string, rowid: number): string {
  const row = connection.prepare(`
    select snippet(conversation_history_fts, 5, '[', ']', '...', 24) as preview from conversation_history_fts
    where conversation_history_fts match @query and rowid = cast(@rowid as integer)
  `).get({ query, rowid }) as { preview: string | null } | undefined;
  return row?.preview ?? '';
}
