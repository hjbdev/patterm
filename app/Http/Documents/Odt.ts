// OpenDocument text (.odt): the package's `mimetype` must name a text
// document, and a password-protected one is refused before its scrambled
// parts are read. List styles and the outline style give list and heading
// numbers as LibreOffice shows them; tracked deletions live apart from the
// body, so the body is the accepted text. The Rust server's
// `uploads/documents/odt.rs` matches it.
import { Builder, MAX_PART_BYTES, MAX_SMALL_PART_BYTES, type Package, integer, notDocument, number, unsupported } from './Shared';
import { attr, decode, tokens } from './Xml';

const TEXT = 'application/vnd.oasis.opendocument.text';
const LEVELS = 11;

// The body text of a .odt package.
export async function odtText(pkg: Package): Promise<string> {
  const mimetype = ((await pkg.part('mimetype', 256).catch(() => { throw notDocument(); })) ?? '').trim();
  if (mimetype !== TEXT) {
    const prefix = 'application/vnd.oasis.opendocument.';
    if (!mimetype.startsWith(prefix)) throw notDocument();
    throw mimetype.slice(prefix.length).startsWith('text')
      ? unsupported("OpenDocument templates and master documents aren't supported. Save it as an OpenDocument text document (.odt).")
      : unsupported("OpenDocument spreadsheets and presentations aren't supported yet. Export it as a PDF.");
  }
  const manifest = (await pkg.part('META-INF/manifest.xml', MAX_SMALL_PART_BYTES)) ?? '';
  if (manifest.includes('encryption-data')) throw unsupported("Password-protected OpenDocument files aren't supported. Save it without a password.");
  const content = await pkg.part('content.xml', MAX_PART_BYTES);
  if (content === null) throw pkg.unreadable('its content part is missing');
  const styles = new Styles();
  const stylesXml = await pkg.part('styles.xml', MAX_PART_BYTES);
  if (stylesXml !== null) styles.parse(stylesXml);
  styles.parse(content);
  return new Body(styles).read(content);
}

// ---------------------------------------------------------------------------
// Styles

// How one level of a list or of the outline is labelled.
interface Level { bullet: string | null; format: string; prefix: string; suffix: string; display: number; start: number }

const FORMATS: Record<string, string> = { 1: 'decimal', a: 'lowerLetter', A: 'upperLetter', i: 'lowerRoman', I: 'upperRoman' };

class Styles {
  // List style → its levels, 1 to 10.
  readonly lists = new Map<string, Map<number, Level>>();
  readonly outline = new Map<number, Level>();
  // Paragraph style → the list style it puts its paragraphs in, and its parent.
  private readonly paragraphLists = new Map<string, string>();
  private readonly parents = new Map<string, string>();

  parse(xml: string): void {
    // The list style being read, null for the outline style, undefined for neither.
    let list: string | null | undefined;
    for (const event of tokens(xml)) {
      if (event.kind === 'end') {
        if (event.name === 'list-style' || event.name === 'outline-style') list = undefined;
        continue;
      }
      if (event.kind !== 'start') continue;
      const value = (key: string) => attr(event.attrs, key);
      const { name } = event;
      if (name === 'list-style' && !event.empty) list = value('name') ?? '';
      else if (name === 'outline-style' && !event.empty) list = null;
      else if (['list-level-style-number', 'list-level-style-bullet', 'list-level-style-image', 'outline-level-style'].includes(name)) {
        const level = integer(value('level'));
        if (list === undefined || level === null) continue;
        const style: Level = name.endsWith('number') || name.startsWith('outline')
          ? {
              bullet: null,
              format: FORMATS[value('num-format') ?? ''] ?? '',
              prefix: value('num-prefix') ?? '',
              suffix: value('num-suffix') ?? '',
              display: integer(value('display-levels')) ?? 1,
              start: integer(value('start-value')) ?? 1
            }
          : { bullet: value('bullet-char')?.trim() ? value('bullet-char')! : '•', format: '', prefix: '', suffix: '', display: 1, start: 1 };
        if (list === null) this.outline.set(level, style);
        else {
          if (!this.lists.has(list)) this.lists.set(list, new Map());
          this.lists.get(list)!.set(level, style);
        }
      } else if (name === 'style') {
        const style = value('name');
        if (style === null) continue;
        const listStyle = value('list-style-name');
        const parent = value('parent-style-name');
        if (listStyle !== null) this.paragraphLists.set(style, listStyle);
        if (parent !== null) this.parents.set(style, parent);
      }
    }
  }

  // The list style a paragraph style puts its paragraphs in.
  paragraphList(style: string): string | null {
    let next: string | undefined = style;
    for (let depth = 0; depth < 16 && next !== undefined; depth++) {
      const list = this.paragraphLists.get(next);
      if (list !== undefined) return list;
      next = this.parents.get(next);
    }
    return null;
  }
}

// A label from `counters` (1-based levels) at `level`.
function label(levels: Map<number, Level>, counters: Array<number | null>, level: number): string | null {
  const style = levels.get(level);
  if (!style) return null;
  if (style.bullet !== null) return style.bullet;
  if (!style.format) return null;
  const first = level + 1 - Math.min(Math.max(style.display, 1), level);
  const numbers: string[] = [];
  for (let at = first; at <= level; at++) {
    const atStyle = levels.get(at);
    numbers.push(number(counters[at] ?? atStyle?.start ?? 1, atStyle?.format || 'decimal'));
  }
  const text = `${style.prefix}${numbers.join('.')}${style.suffix}`.trim();
  return text || null;
}

function count(levels: Map<number, Level>, counters: Array<number | null>, level: number, start: number | null): void {
  const first = levels.get(level)?.start ?? 1;
  counters[level] = start ?? (counters[level] === null ? first : counters[level]! + 1);
  for (let deeper = level + 1; deeper < LEVELS; deeper++) counters[deeper] = null;
}

// ---------------------------------------------------------------------------
// The body

// Elements whose content isn't body text: comments, tracked deletions,
// footnotes and endnotes, drawing descriptions, forms, and the templates and
// declarations an index or field is built from.
const SKIPPED = new Set(['annotation', 'tracked-changes', 'note', 'desc', 'title', 'forms', 'sequence-decls', 'variable-decls', 'user-field-decls']);

// An open `text:list`. An item counts on its first paragraph, so an item
// holding only a deeper list doesn't.
interface List { style: string | null; counted: boolean; start: number | null; header: boolean }

class Body {
  private readonly out = new Builder();
  private readonly lists: List[] = [];
  private readonly counters = new Map<string, Array<number | null>>();
  private readonly outline: Array<number | null> = Array(LEVELS).fill(null);
  // Each open paragraph: its heading level and its label.
  private readonly paragraphs: Array<[number, string | null]> = [];
  private inBody = false;

  constructor(private readonly styles: Styles) {}

  read(xml: string): string {
    let skip = 0;
    for (const event of tokens(xml)) {
      if (event.kind === 'start') {
        const { name, empty } = event;
        if (skip > 0) { if (!empty) skip++; continue; }
        if (name === 'text' && !empty) { this.inBody = true; continue; }
        if (!this.inBody) continue;
        // A cell hidden by a merge still holds its column, but not its text.
        if (name === 'covered-table-cell') this.out.beginCell();
        if (SKIPPED.has(name) || name === 'covered-table-cell' || name.endsWith('-source')) { skip = empty ? 0 : 1; continue; }
        this.start(name, event.attrs, empty);
      } else if (event.kind === 'text' || event.kind === 'cdata') {
        if (skip === 0 && this.out.inParagraph()) this.text(event.kind === 'text' ? decode(event.text) : event.text);
      } else {
        if (skip > 0) { skip--; continue; }
        if (event.name === 'text') this.inBody = false;
        else if (event.name === 'p' || event.name === 'h') this.endParagraph();
        else if (event.name === 'list') this.lists.pop();
        else if (event.name === 'table') this.out.endTable();
      }
    }
    while (this.paragraphs.length) this.endParagraph();
    return this.out.finish();
  }

  private start(name: string, attrs: string, empty: boolean): void {
    const value = (key: string) => attr(attrs, key);
    switch (name) {
      case 'p': case 'h': {
        const heading = name === 'h' ? Math.min(Math.max(integer(value('outline-level')) ?? 1, 1), 10) : 0;
        this.paragraphs.push([heading, this.label(heading, value('style-name'), value('is-list-header') === 'true')]);
        this.out.beginParagraph();
        if (empty) this.endParagraph();
        break;
      }
      case 'list': {
        if (empty) break;
        const style = value('style-name') ?? this.lists.at(-1)?.style ?? null;
        const continues = value('continue-numbering') === 'true' || value('continue-list') !== null;
        if (!this.lists.length && !continues && style !== null) this.counters.delete(style);
        this.lists.push({ style, counted: true, start: null, header: false });
        break;
      }
      case 'list-item': case 'list-header': {
        const list = this.lists.at(-1);
        if (list) {
          list.counted = false;
          list.header = name === 'list-header';
          list.start = integer(value('start-value'));
        }
        break;
      }
      case 's': this.out.push(' '.repeat(Math.min(integer(value('c')) ?? 1, 1000))); break;
      case 'tab': this.out.push('\t'); break;
      case 'line-break': this.out.push('\n'); break;
      case 'table': if (!empty) this.out.beginTable(); break;
      case 'table-row': if (!empty) this.out.beginRow(); break;
      case 'table-cell': this.out.beginCell(); break;
    }
  }

  // The label a paragraph starting now gets: its list item's number the
  // first time, or its heading's outline number.
  private label(heading: number, style: string | null, listHeader: boolean): string | null {
    const level = Math.min(this.lists.length, 10);
    const list = this.lists.at(-1);
    if (list && !list.counted) {
      list.counted = true;
      if (list.header) return null;
      const name = list.style ?? (style !== null ? this.styles.paragraphList(style) : null);
      const levels = name !== null ? this.styles.lists.get(name) : undefined;
      if (name === null || !levels) return null;
      if (!this.counters.has(name)) this.counters.set(name, Array(LEVELS).fill(null));
      const counters = this.counters.get(name)!;
      count(levels, counters, level, list.start);
      return label(levels, counters, level);
    }
    if (heading > 0 && !this.lists.length && !listHeader) {
      count(this.styles.outline, this.outline, heading, null);
      return label(this.styles.outline, this.outline, heading);
    }
    return null;
  }

  // Body text, its whitespace collapsed as ODF lays it out: spaces that
  // matter are `text:s` elements.
  private text(text: string): void {
    const current = this.out.current();
    let space = current === '' || /[ \n\t]$/.test(current);
    let collapsed = '';
    for (const character of text) {
      if (character === ' ' || character === '\t' || character === '\r' || character === '\n') {
        if (!space) { collapsed += ' '; space = true; }
      } else {
        collapsed += character;
        space = false;
      }
    }
    this.out.push(collapsed);
  }

  private endParagraph(): void {
    const paragraph = this.paragraphs.pop();
    if (paragraph) this.out.endParagraph(paragraph[0], paragraph[1]);
  }
}
