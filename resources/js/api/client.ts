// The typed client API. Request and response types come from Rust
// (crates/patterm-protocol) through ./generated, which `mbx test -p
// patterm-protocol` rewrites.
import type { ApiError } from './generated/error';
import type { AppearanceSettings, WorkspaceLayout } from './generated/settings';

export class ApiRequestError extends Error {
  constructor(message: string, readonly status: number) {
    super(message);
    this.name = 'ApiRequestError';
  }
}

// A failed request's message: the Rust server sends `message`, the
// TypeScript server `error`.
export function errorMessage(payload: unknown, status: number): string {
  const body = payload as Partial<ApiError> & { error?: string } | null;
  return body?.message ?? body?.error ?? `Request failed (${status})`;
}

export async function apiRequest<T>(method: 'GET' | 'PUT' | 'POST', path: string, body?: unknown): Promise<T> {
  const response = await fetch(path, {
    method,
    cache: 'no-store',
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? null : JSON.stringify(body),
    signal: AbortSignal.timeout(60_000)
  });
  const payload: unknown = await response.json().catch(() => null);
  if (!response.ok) throw new ApiRequestError(errorMessage(payload, response.status), response.status);
  return payload as T;
}

export const settingsApi = {
  appearance: () => apiRequest<AppearanceSettings>('GET', '/api/settings/appearance'),
  updateAppearance: (value: AppearanceSettings) => apiRequest<AppearanceSettings>('PUT', '/api/settings/appearance', value),
  // Each browser keeps its own layout and sidebar; the server's are fallbacks.
  layout: () => apiRequest<WorkspaceLayout>('GET', '/api/settings/layout')
};
