// Word documents (.docx) as text an agent can read. No harness takes Word
// files, but every one takes text, so the body's text is extracted, in the
// accepted state of tracked changes, with list and clause numbers, headings
// and tables kept. The package is checked first: it must declare a Word
// document's main part, and every part read is bounded, so an archive that
// isn't a Word document stays refused and a small file can't expand without
// limit. The Rust server does the same in `crates/patterm-server/src/uploads/docx.rs`.
import yauzl from 'yauzl';

const MAIN = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml';
const NUMBERING = 'application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml';
const STYLES = 'application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml';
const MAX_ENTRIES = 5000;
const MAX_TYPES_BYTES = 1024 * 1024;
const MAX_PART_BYTES = 32 * 1024 * 1024;
export const MAX_DOCX_TEXT_BYTES = 10 * 1024 * 1024;

export type DocxProblem = 'not-word' | 'other-word' | 'unreadable' | 'too-much-text';

export class DocxError extends Error {
  constructor(readonly problem: DocxProblem, message: string) {
    super(message);
  }
}

const notWord = () => new DocxError('not-word', 'not a Word document');
const unreadable = (why: string) => new DocxError('unreadable', `The Word document can't be read: ${why}`);

// A ZIP container, as Office Open XML files are.
export function isZip(buffer: Buffer): boolean {
  return buffer.length >= 4 && buffer[0] === 0x50 && buffer[1] === 0x4b && [0x03, 0x05, 0x07].includes(buffer[2]!);
}

// An OLE compound file: an older .doc, or any password-protected Office file.
export function isCompoundFile(buffer: Buffer): boolean {
  return buffer.length >= 8 && buffer.subarray(0, 8).equals(Buffer.from([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]));
}

// The body text of a .docx, or a DocxError saying why it can't be had.
export async function docxText(buffer: Buffer): Promise<string> {
  const zip = await openZip(buffer);
  try {
    const entries = await listEntries(zip);
    const types = entries.get('[Content_Types].xml');
    if (!types) throw notWord();
    const overrides = contentTypes(await readPart(zip, types, MAX_TYPES_BYTES).catch(() => { throw notWord(); }));
    const part = (wanted: string) => overrides.find(([, kind]) => kind === wanted)?.[0].replace(/^\/+/, '');
    const main = part(MAIN);
    if (!main) {
      // Another Word main part: a macro-enabled document or a template.
      const word = overrides.some(([, kind]) => kind.endsWith('.main+xml') && (kind.includes('wordprocessingml') || kind.includes('ms-word')));
      throw word
        ? new DocxError('other-word', "Macro-enabled Word documents and Word templates aren't supported. Save it as a Word document (.docx).")
        : notWord();
    }
    const documentEntry = entries.get(main);
    if (!documentEntry) throw unreadable('its document part is missing');
    const document = await readPart(zip, documentEntry, MAX_PART_BYTES);
    const optional = async (name: string | undefined) => {
      const entry = name ? entries.get(name) : undefined;
      return entry ? readPart(zip, entry, MAX_PART_BYTES) : null;
    };
    const stylesXml = await optional(part(STYLES));
    const numberingXml = await optional(part(NUMBERING));
    const text = new Body(stylesXml ? Styles.parse(stylesXml) : new Styles(), numberingXml ? Numbering.parse(numberingXml) : new Numbering()).read(document);
    if (Buffer.byteLength(text) > MAX_DOCX_TEXT_BYTES) throw new DocxError('too-much-text', 'The Word document has more than 10 MiB of text');
    return text;
  } finally {
    zip.close();
  }
}

function openZip(buffer: Buffer): Promise<yauzl.ZipFile> {
  return new Promise((resolve, reject) => {
    yauzl.fromBuffer(buffer, { lazyEntries: true, autoClose: false, validateEntrySizes: true }, (error, zip) => {
      if (error || !zip) reject(notWord());
      else resolve(zip);
    });
  });
}

function listEntries(zip: yauzl.ZipFile): Promise<Map<string, yauzl.Entry>> {
  if (zip.entryCount > MAX_ENTRIES) return Promise.reject(unreadable('it has too many parts'));
  return new Promise((resolve, reject) => {
    const entries = new Map<string, yauzl.Entry>();
    zip.on('entry', (entry: yauzl.Entry) => {
      entries.set(entry.fileName, entry);
      zip.readEntry();
    });
    zip.once('end', () => resolve(entries));
    zip.once('error', () => reject(notWord()));
    zip.readEntry();
  });
}

// One part's XML, at most `limit` bytes once inflated.
function readPart(zip: yauzl.ZipFile, entry: yauzl.Entry, limit: number): Promise<string> {
  if (entry.isEncrypted()) return Promise.reject(unreadable('a part is encrypted or packed in an unsupported way'));
  if (entry.uncompressedSize > limit) return Promise.reject(unreadable('a part is too large'));
  return new Promise((resolve, reject) => {
    zip.openReadStream(entry, (error, stream) => {
      if (error || !stream) {
        reject(unreadable('a part is encrypted or packed in an unsupported way'));
        return;
      }
      const chunks: Buffer[] = [];
      let total = 0;
      stream.on('data', (chunk: Buffer) => {
        total += chunk.length;
        if (total > limit) {
          stream.destroy();
          reject(unreadable('a part is too large'));
          return;
        }
        chunks.push(chunk);
      });
      stream.once('error', () => reject(unreadable('a part is damaged')));
      stream.once('end', () => {
        let bytes = Buffer.concat(chunks);
        if (bytes.subarray(0, 3).equals(Buffer.from([0xef, 0xbb, 0xbf]))) bytes = bytes.subarray(3);
        try {
          resolve(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
        } catch {
          reject(unreadable("a part isn't UTF-8 XML"));
        }
      });
    });
  });
}

function contentTypes(xml: string): Array<[string, string]> {
  const overrides: Array<[string, string]> = [];
  for (const event of tokens(xml)) {
    if (event.kind !== 'start' || event.name !== 'Override') continue;
    const name = attr(event.attrs, 'PartName');
    const kind = attr(event.attrs, 'ContentType');
    if (name !== null && kind !== null) overrides.push([name, kind]);
  }
  return overrides;
}

// ---------------------------------------------------------------------------
// Styles and numbering

interface Style { name: string; basedOn: string | null; numId: string | null; ilvl: number | null }

class Styles {
  constructor(private readonly styles = new Map<string, Style>()) {}

  static parse(xml: string): Styles {
    const styles = new Map<string, Style>();
    let current: [string, Style] | null = null;
    for (const event of tokens(xml)) {
      if (event.kind === 'start' && event.name === 'style') {
        const id = attr(event.attrs, 'styleId');
        if (id === null) continue;
        const style: Style = { name: '', basedOn: null, numId: null, ilvl: null };
        if (event.empty) styles.set(id, style);
        else current = [id, style];
      } else if (event.kind === 'start' && current) {
        const value = attr(event.attrs, 'val');
        const style = current[1];
        if (event.name === 'name') style.name = (value ?? '').toLowerCase();
        else if (event.name === 'basedOn') style.basedOn = value;
        else if (event.name === 'numId') style.numId = value;
        else if (event.name === 'ilvl') style.ilvl = integer(value);
      } else if (event.kind === 'end' && event.name === 'style' && current) {
        styles.set(current[0], current[1]);
        current = null;
      }
    }
    return new Styles(styles);
  }

  // Heading level: 1 for a title, N for "heading N".
  heading(id: string): number | null {
    const name = this.styles.get(id)?.name ?? id.toLowerCase();
    if (name === 'title') return 1;
    const match = /^heading\s*(\d+)$/.exec(name);
    const level = match ? Number(match[1]) : NaN;
    return level >= 1 && level <= 9 ? level : null;
  }

  // The list a paragraph style puts its paragraphs in, through `basedOn`.
  numbering(id: string): [string | null, number | null] {
    let numId: string | null = null;
    let ilvl: number | null = null;
    let next: string | null = id;
    for (let depth = 0; depth < 16 && next !== null; depth++) {
      const style = this.styles.get(next);
      if (!style) break;
      numId ??= style.numId;
      ilvl ??= style.ilvl;
      next = style.basedOn;
    }
    return [numId, ilvl];
  }
}

interface Level { start: number | null; format: string; text: string }

class Numbering {
  private readonly counters = new Map<string, Array<number | null>>();

  constructor(
    private readonly abstracts = new Map<string, Map<number, Level>>(),
    // numId → its abstract numbering and any per-level start overrides.
    private readonly nums = new Map<string, [string, Map<number, number>]>()
  ) {}

  static parse(xml: string): Numbering {
    const abstracts = new Map<string, Map<number, Level>>();
    const nums = new Map<string, [string, Map<number, number>]>();
    let abstractId: string | null = null;
    let level: [number, Level] | null = null;
    let num: [string, string, Map<number, number>] | null = null;
    let overrideLevel: number | null = null;
    for (const event of tokens(xml)) {
      if (event.kind === 'start') {
        const value = (key: string) => attr(event.attrs, key);
        switch (event.name) {
          case 'abstractNum': if (!event.empty) abstractId = value('abstractNumId'); break;
          case 'lvl': {
            const ilvl = integer(value('ilvl'));
            if (!event.empty && !num && ilvl !== null) level = [ilvl, { start: null, format: '', text: '' }];
            break;
          }
          case 'start': if (level) level[1].start = integer(value('val')); break;
          case 'numFmt': if (level) level[1].format = value('val') ?? ''; break;
          case 'lvlText': if (level) level[1].text = value('val') ?? ''; break;
          case 'num': { const id = value('numId'); if (!event.empty && id !== null) num = [id, '', new Map()]; break; }
          case 'abstractNumId': if (num) num[1] = value('val') ?? ''; break;
          case 'lvlOverride': overrideLevel = integer(value('ilvl')); break;
          case 'startOverride': {
            const start = integer(value('val'));
            if (num && overrideLevel !== null && start !== null) num[2].set(overrideLevel, start);
            break;
          }
        }
      } else if (event.kind === 'end') {
        if (event.name === 'lvl' && abstractId !== null && level) {
          if (!abstracts.has(abstractId)) abstracts.set(abstractId, new Map());
          abstracts.get(abstractId)!.set(level[0], level[1]);
          level = null;
        } else if (event.name === 'abstractNum') {
          abstractId = null;
        } else if (event.name === 'num' && num) {
          nums.set(num[0], [num[1], num[2]]);
          num = null;
        }
      }
    }
    return new Numbering(abstracts, nums);
  }

  // The next label in list `numId` at `ilvl`, such as `4.2.` or `(b)`.
  label(numId: string, ilvlRaw: number): string | null {
    const entry = this.nums.get(numId);
    if (!entry) return null;
    const [abstractId, starts] = entry;
    const levels = this.abstracts.get(abstractId);
    if (!levels) return null;
    const ilvl = Math.min(Math.max(ilvlRaw, 0), 8);
    const start = (at: number) => starts.get(at) ?? levels.get(at)?.start ?? 1;
    // Lists sharing an abstract numbering share counters unless they restart it.
    const key = starts.size === 0 ? `a${abstractId}` : `n${numId}`;
    if (!this.counters.has(key)) this.counters.set(key, Array(9).fill(null));
    const counters = this.counters.get(key)!;
    counters[ilvl] = counters[ilvl] === null ? start(ilvl) : counters[ilvl]! + 1;
    for (let deeper = ilvl + 1; deeper < 9; deeper++) counters[deeper] = null;
    const level = levels.get(ilvl);
    if (!level || level.format === 'none') return null;
    if (level.format === 'bullet') return '•';
    const label = level.text.replace(/%([1-9])/g, (_, digit: string) => {
      const at = Number(digit) - 1;
      return number(counters[at] ?? start(at), levels.get(at)?.format ?? 'decimal');
    }).trim();
    return label || null;
  }
}

function number(count: number, format: string): string {
  switch (format) {
    case 'decimalZero': return String(count).padStart(2, '0');
    case 'lowerLetter': return letters(count);
    case 'upperLetter': return letters(count).toUpperCase();
    case 'lowerRoman': return roman(count);
    case 'upperRoman': return roman(count).toUpperCase();
    default: return String(count);
  }
}

// As Word counts letters: a…z, then aa…zz.
function letters(count: number): string {
  if (count < 1) return String(count);
  const index = count - 1;
  return String.fromCharCode(97 + (index % 26)).repeat(Math.floor(index / 26) + 1);
}

function roman(count: number): string {
  if (count < 1 || count >= 4000) return String(count);
  let rest = count;
  let out = '';
  for (const [value, digits] of [[1000, 'm'], [900, 'cm'], [500, 'd'], [400, 'cd'], [100, 'c'], [90, 'xc'], [50, 'l'], [40, 'xl'], [10, 'x'], [9, 'ix'], [5, 'v'], [4, 'iv'], [1, 'i']] as const) {
    while (rest >= value) { out += digits; rest -= value; }
  }
  return out;
}

function integer(value: string | null): number | null {
  if (value === null || !/^-?\d+$/.test(value)) return null;
  return Number(value);
}

// ---------------------------------------------------------------------------
// The body

interface Paragraph { text: string; style: string | null; numId: string | null; ilvl: number | null }

// Elements whose content isn't part of the accepted text: tracked deletions,
// moved-from text, field codes, and the fallback copy of content that also
// appears in its preferred form.
const SKIPPED = new Set(['del', 'moveFrom', 'delText', 'instrText', 'Fallback']);
// Property elements: their `tab` is a tab stop, not a tab.
const PROPERTIES = new Set(['pPr', 'rPr', 'sectPr', 'tblPr', 'trPr', 'tcPr', 'tabs']);

class Body {
  private readonly lines: string[] = [];
  private readonly paragraphs: Paragraph[] = [];
  // Open tables, innermost last: rows of cells.
  private readonly tables: string[][][] = [];

  constructor(private readonly styles: Styles, private readonly numbering: Numbering) {}

  read(xml: string): string {
    let skip = 0;
    let properties = 0;
    let inText = false;
    for (const event of tokens(xml)) {
      if (event.kind === 'start') {
        const { name, empty } = event;
        if (skip > 0) { if (!empty) skip++; continue; }
        if (SKIPPED.has(name)) { skip = empty ? 0 : 1; continue; }
        if (PROPERTIES.has(name) && !empty) properties++;
        const value = () => attr(event.attrs, 'val');
        const paragraph = this.paragraphs.at(-1);
        switch (name) {
          case 'p':
            this.paragraphs.push({ text: '', style: null, numId: null, ilvl: null });
            if (empty) this.endParagraph();
            break;
          case 'pStyle': if (paragraph) paragraph.style = value(); break;
          case 'numId': if (paragraph) paragraph.numId = value(); break;
          case 'ilvl': if (paragraph) paragraph.ilvl = integer(value()); break;
          case 't': if (properties === 0) inText = !empty; break;
          case 'tab': case 'ptab': if (properties === 0) this.push('\t'); break;
          case 'br': case 'cr': if (properties === 0) this.push('\n'); break;
          case 'noBreakHyphen': if (properties === 0) this.push('-'); break;
          case 'tbl': if (!empty) this.tables.push([]); break;
          case 'tr': if (!empty) this.tables.at(-1)?.push([]); break;
          case 'tc': if (!empty) this.tables.at(-1)?.at(-1)?.push(''); break;
        }
      } else if (event.kind === 'text' || event.kind === 'cdata') {
        if (inText && skip === 0) this.push(event.kind === 'text' ? decode(event.text) : event.text);
      } else {
        if (skip > 0) { skip--; continue; }
        if (PROPERTIES.has(event.name)) properties = Math.max(0, properties - 1);
        if (event.name === 't') inText = false;
        else if (event.name === 'p') this.endParagraph();
        else if (event.name === 'tbl') this.endTable();
      }
    }
    while (this.paragraphs.length) this.endParagraph();
    while (this.tables.length) this.endTable();
    return tidy(this.lines);
  }

  private push(text: string): void {
    const paragraph = this.paragraphs.at(-1);
    if (paragraph) paragraph.text += text;
  }

  private currentCell(): { row: string[]; index: number } | null {
    const row = this.tables.at(-1)?.at(-1);
    return row && row.length ? { row, index: row.length - 1 } : null;
  }

  private endParagraph(): void {
    const paragraph = this.paragraphs.pop();
    if (!paragraph) return;
    const line = this.render(paragraph);
    const parent = this.paragraphs.at(-1);
    const cell = this.currentCell();
    if (parent) {
      // A text box's paragraph, inside a paragraph of the page.
      if (line) parent.text += (parent.text ? ' ' : '') + line;
    } else if (cell) {
      if (line) cell.row[cell.index] += (cell.row[cell.index] ? ' ' : '') + line;
    } else {
      this.lines.push(line);
    }
  }

  private render(paragraph: Paragraph): string {
    const [styleNum, styleIlvl] = paragraph.style ? this.styles.numbering(paragraph.style) : [null, null];
    const numId = paragraph.numId ?? styleNum;
    const label = numId && numId !== '0' ? this.numbering.label(numId, paragraph.ilvl ?? styleIlvl ?? 0) : null;
    const text = paragraph.text.trimEnd();
    if (!text.trim() && label === null) return '';
    const heading = paragraph.style ? this.styles.heading(paragraph.style) : null;
    return `${heading ? `${'#'.repeat(heading)} ` : ''}${label !== null ? `${label} ` : ''}${text}`;
  }

  private endTable(): void {
    const rows = this.tables.pop();
    if (!rows) return;
    const rendered = rows
      .filter((row) => row.length)
      .map((row) => `| ${row.map((cell) => cell.replaceAll('\n', ' ').replaceAll('|', '\\|')).join(' | ')} |`);
    const cell = this.currentCell();
    if (cell) {
      // A table inside a cell: its rows, one after another.
      cell.row[cell.index] += (cell.row[cell.index] ? ' ' : '') + rendered.join(' ');
    } else {
      this.lines.push('', ...rendered, '');
    }
  }
}

// One blank line at most between paragraphs, none at either end.
function tidy(lines: string[]): string {
  const out: string[] = [];
  let blank = false;
  for (const line of lines) {
    if (!line.trim()) { blank = out.length > 0; continue; }
    if (blank) { out.push(''); blank = false; }
    out.push(line);
  }
  return out.join('\n');
}

// ---------------------------------------------------------------------------
// XML: enough for the well-formed parts Word writes. Names lose their prefix,
// since Word's prefixes aren't fixed.

type XmlEvent =
  | { kind: 'start'; name: string; attrs: string; empty: boolean }
  | { kind: 'end'; name: string }
  | { kind: 'text'; text: string }
  | { kind: 'cdata'; text: string };

const local = (name: string) => name.slice(name.lastIndexOf(':') + 1);

function* tokens(source: string): Generator<XmlEvent> {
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
function attr(attrs: string, wanted: string): string | null {
  const pattern = /([^\s=]+)\s*=\s*("([^"]*)"|'([^']*)')/g;
  for (const match of attrs.matchAll(pattern)) {
    if (local(match[1]!) === wanted) return decode(match[3] ?? match[4] ?? '');
  }
  return null;
}

const ENTITIES: Record<string, string> = { lt: '<', gt: '>', amp: '&', quot: '"', apos: "'" };

function decode(text: string): string {
  if (!text.includes('&')) return text;
  return text.replace(/&(#x[0-9a-fA-F]+|#[0-9]+|[a-z]+);/g, (whole, entity: string) => {
    if (entity in ENTITIES) return ENTITIES[entity]!;
    const code = entity.startsWith('#x') ? parseInt(entity.slice(2), 16) : entity.startsWith('#') ? parseInt(entity.slice(1), 10) : NaN;
    if (!Number.isFinite(code) || code > 0x10ffff) return whole;
    try { return String.fromCodePoint(code); } catch { return whole; }
  });
}
