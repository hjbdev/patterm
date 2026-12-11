// XML, enough for the well-formed parts word processors write: elements,
// attributes, text, CDATA and character references; comments, processing
// instructions and doctypes are passed over, and no entity is expanded.
// Names lose their prefix, since prefixes aren't fixed by the formats.

export type XmlEvent =
  | { kind: 'start'; name: string; attrs: string; empty: boolean }
  | { kind: 'end'; name: string }
  | { kind: 'text'; text: string }
  | { kind: 'cdata'; text: string };

const local = (name: string) => name.slice(name.lastIndexOf(':') + 1);

export function* tokens(source: string): Generator<XmlEvent> {
  let position = 0;
  while (position < source.length) {
    if (source[position] !== '<') {
      const end = source.indexOf('<', position);
      const stop = end === -1 ? source.length : end;
      yield { kind: 'text', text: source.slice(position, stop) };
      position = stop;
      continue;
    }
    if (source.startsWith('<!--', position)) {
      const end = source.indexOf('-->', position + 4);
      position = end === -1 ? source.length : end + 3;
      continue;
    }
    if (source.startsWith('<![CDATA[', position)) {
      const end = source.indexOf(']]>', position + 9);
      const stop = end === -1 ? source.length : end;
      yield { kind: 'cdata', text: source.slice(position + 9, stop) };
      position = Math.min(source.length, stop + 3);
      continue;
    }
    if (source.startsWith('<?', position) || source.startsWith('<!', position)) {
      const end = source.indexOf('>', position);
      position = end === -1 ? source.length : end + 1;
      continue;
    }
    // The tag ends at the first `>` outside quotes.
    let quote: string | null = null;
    let end = -1;
    for (let index = position + 1; index < source.length; index++) {
      const character = source[index]!;
      if (quote === null && (character === '"' || character === "'")) quote = character;
      else if (quote !== null && character === quote) quote = null;
      else if (quote === null && character === '>') { end = index; break; }
    }
    if (end === -1) return;
    let inner = source.slice(position + 1, end);
    position = end + 1;
    if (inner.startsWith('/')) {
      yield { kind: 'end', name: local(inner.slice(1).trim()) };
      continue;
    }
    const empty = inner.endsWith('/');
    if (empty) inner = inner.slice(0, -1);
    const split = inner.search(/\s/);
    const name = split === -1 ? inner : inner.slice(0, split);
    yield { kind: 'start', name: local(name), attrs: split === -1 ? '' : inner.slice(split), empty };
  }
}

// An attribute's decoded value, by local name.
export function attr(attrs: string, wanted: string): string | null {
  const pattern = /([^\s=]+)\s*=\s*("([^"]*)"|'([^']*)')/g;
  for (const match of attrs.matchAll(pattern)) {
    if (local(match[1]!) === wanted) return decode(match[3] ?? match[4] ?? '');
  }
  return null;
}

const ENTITIES: Record<string, string> = { lt: '<', gt: '>', amp: '&', quot: '"', apos: "'" };

export function decode(text: string): string {
  if (!text.includes('&')) return text;
  return text.replace(/&(#x[0-9a-fA-F]+|#[0-9]+|[a-z]+);/g, (whole, entity: string) => {
    if (entity in ENTITIES) return ENTITIES[entity]!;
    const code = entity.startsWith('#x') ? parseInt(entity.slice(2), 16) : entity.startsWith('#') ? parseInt(entity.slice(1), 10) : NaN;
    if (!Number.isFinite(code) || code > 0x10ffff) return whole;
    try { return String.fromCodePoint(code); } catch { return whole; }
  });
}
