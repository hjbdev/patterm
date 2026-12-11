// What every document format shares: its errors, reading a ZIP package's
// parts within bounds, and laying text out as lines. The Rust server's
// `crates/patterm-server/src/uploads/documents.rs` matches it.
import yauzl from 'yauzl';

const MAX_ENTRIES = 5000;
export const MAX_SMALL_PART_BYTES = 1024 * 1024;
export const MAX_PART_BYTES = 32 * 1024 * 1024;
// As much text as any other text attachment.
export const MAX_TEXT_BYTES = 10 * 1024 * 1024;

export type Format = 'docx' | 'odt' | 'rtf';

const NOUNS: Record<Format, string> = { docx: 'Word document', odt: 'OpenDocument text document', rtf: 'Rich Text document' };

// What the owner calls it, as in "the Word document".
export const formatNoun = (format: Format) => NOUNS[format];
export const formatExtension = (format: Format) => `.${format}`;

// not-document: an archive that isn't a document, refused like any archive.
export type DocumentProblem = 'not-document' | 'unsupported' | 'unreadable' | 'too-much-text';

export class DocumentError extends Error {
  constructor(readonly problem: DocumentProblem, message: string) {
    super(message);
  }
}

export const notDocument = () => new DocumentError('not-document', 'not a document');
export const unsupported = (message: string) => new DocumentError('unsupported', message);
export const unreadable = (format: Format, why: string) => new DocumentError('unreadable', `The ${formatNoun(format)} can't be read: ${why}`);

// A ZIP package whose parts are read whole, each within a limit.
export class Package {
  format: Format = 'docx';

  private constructor(private readonly zip: yauzl.ZipFile, private readonly entries: Map<string, yauzl.Entry>) {}

  static async open(buffer: Buffer): Promise<Package> {
    const zip = await new Promise<yauzl.ZipFile>((resolve, reject) => {
      yauzl.fromBuffer(buffer, { lazyEntries: true, autoClose: false, validateEntrySizes: true }, (error, zip) => {
        if (error || !zip) reject(notDocument());
        else resolve(zip);
      });
    });
    if (zip.entryCount > MAX_ENTRIES) {
      zip.close();
      throw unreadable('docx', 'it has too many parts');
    }
    const entries = await new Promise<Map<string, yauzl.Entry>>((resolve, reject) => {
      const entries = new Map<string, yauzl.Entry>();
      zip.on('entry', (entry: yauzl.Entry) => {
        entries.set(entry.fileName, entry);
        zip.readEntry();
      });
      zip.once('end', () => resolve(entries));
      zip.once('error', () => reject(notDocument()));
      zip.readEntry();
    }).catch((error: unknown) => {
      zip.close();
      throw error;
    });
    return new Package(zip, entries);
  }

  has(name: string): boolean {
    return this.entries.has(name);
  }

  close(): void {
    this.zip.close();
  }

  unreadable(why: string): DocumentError {
    return unreadable(this.format, why);
  }

  // One part's text, at most `limit` bytes once inflated; null if absent.
  part(name: string, limit: number): Promise<string | null> {
    const entry = this.entries.get(name);
    if (!entry) return Promise.resolve(null);
    if (entry.isEncrypted()) return Promise.reject(this.unreadable('a part is encrypted or packed in an unsupported way'));
    if (entry.uncompressedSize > limit) return Promise.reject(this.unreadable('a part is too large'));
    return new Promise((resolve, reject) => {
      this.zip.openReadStream(entry, (error, stream) => {
        if (error || !stream) {
          reject(this.unreadable('a part is encrypted or packed in an unsupported way'));
          return;
        }
        const chunks: Buffer[] = [];
        let total = 0;
        stream.on('data', (chunk: Buffer) => {
          total += chunk.length;
          if (total > limit) {
            stream.destroy();
            reject(this.unreadable('a part is too large'));
            return;
          }
          chunks.push(chunk);
        });
        stream.once('error', () => reject(this.unreadable('a part is damaged')));
        stream.once('end', () => {
          let bytes = Buffer.concat(chunks);
          if (bytes.subarray(0, 3).equals(Buffer.from([0xef, 0xbb, 0xbf]))) bytes = bytes.subarray(3);
          try {
            resolve(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
          } catch {
            reject(this.unreadable("a part isn't UTF-8 XML"));
          }
        });
      });
    });
  }
}

// Lays a document out as lines: `#` headings, labelled paragraphs, and tables
// as `| a | b |` rows. Paragraphs can nest, as a text box's do in a page's
// paragraph, and sit in table cells; both join their container.
export class Builder {
  private readonly lines: string[] = [];
  private readonly paragraphs: string[] = [];
  // Open tables, innermost last: rows of cells.
  private readonly tables: string[][][] = [];

  beginParagraph(): void { this.paragraphs.push(''); }
  inParagraph(): boolean { return this.paragraphs.length > 0; }
  inTable(): boolean { return this.tables.length > 0; }
  // The open paragraph's text so far.
  current(): string { return this.paragraphs.at(-1) ?? ''; }

  push(text: string): void {
    if (this.paragraphs.length) this.paragraphs[this.paragraphs.length - 1] += text;
  }

  // Closes the innermost paragraph as a heading of `heading` level (0 for
  // none) with an optional list label.
  endParagraph(heading: number, label: string | null): void {
    const raw = this.paragraphs.pop();
    if (raw === undefined) return;
    const text = raw.trimEnd();
    const line = !text.trim() && label === null
      ? ''
      : `${heading > 0 ? `${'#'.repeat(Math.min(heading, 9))} ` : ''}${label !== null ? `${label} ` : ''}${text}`;
    this.place(line);
  }

  // Puts a finished line in its paragraph, its cell or the page.
  private place(line: string): void {
    if (this.paragraphs.length) {
      const index = this.paragraphs.length - 1;
      if (line) this.paragraphs[index] += separator(this.paragraphs[index]!) + line;
      return;
    }
    const row = this.tables.at(-1)?.at(-1);
    if (row && row.length) {
      const index = row.length - 1;
      if (line) row[index] += separator(row[index]!) + line;
      return;
    }
    this.lines.push(line);
  }

  beginTable(): void { this.tables.push([]); }
  beginRow(): void { this.tables.at(-1)?.push([]); }
  beginCell(): void { this.tables.at(-1)?.at(-1)?.push(''); }

  endTable(): void {
    const rows = this.tables.pop();
    if (!rows) return;
    const rendered = rows
      .filter((row) => row.length)
      .map((row) => `| ${row.map((cell) => cell.replaceAll('\n', ' ').replaceAll('|', '\\|')).join(' | ')} |`);
    // A table inside a cell: its rows, one after another.
    if (this.inTable() || this.inParagraph()) this.place(rendered.join(' '));
    else this.lines.push('', ...rendered, '');
  }

  // The text, with one blank line at most between paragraphs.
  finish(): string {
    while (this.inParagraph()) this.endParagraph(0, null);
    while (this.inTable()) this.endTable();
    const out: string[] = [];
    let blank = false;
    for (const line of this.lines) {
      if (!line.trim()) { blank = out.length > 0; continue; }
      if (blank) { out.push(''); blank = false; }
      out.push(line);
    }
    return out.join('\n');
  }
}

// A space before joined text, unless there's one already.
const separator = (container: string) => (container && !/\s$/.test(container) ? ' ' : '');

// A list counter as text, by Word's format names.
export function number(count: number, format: string): string {
  switch (format) {
    case 'decimalZero': return String(count).padStart(2, '0');
    case 'lowerLetter': return letters(count);
    case 'upperLetter': return letters(count).toUpperCase();
    case 'lowerRoman': return roman(count);
    case 'upperRoman': return roman(count).toUpperCase();
    default: return String(count);
  }
}

// As word processors count letters: a…z, then aa…zz.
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

export function integer(value: string | null): number | null {
  if (value === null || !/^-?\d+$/.test(value)) return null;
  return Number(value);
}
