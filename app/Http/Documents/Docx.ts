// Word documents (.docx): the package must declare a Word document's main
// part. Paragraph styles give headings and, through `basedOn`, list
// numbering; numbering definitions give clause numbers as Word shows them.
// The Rust server's `uploads/documents/docx.rs` matches it.
import { Builder, MAX_PART_BYTES, MAX_SMALL_PART_BYTES, type Package, integer, notDocument, number, unsupported } from './Shared';
import { attr, decode, tokens } from './Xml';

const MAIN = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml';
const NUMBERING = 'application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml';
const STYLES = 'application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml';

// The body text of a .docx package.
export async function docxText(pkg: Package): Promise<string> {
  const types = await pkg.part('[Content_Types].xml', MAX_SMALL_PART_BYTES).catch(() => { throw notDocument(); });
  if (types === null) throw notDocument();
  const overrides = contentTypes(types);
  const part = (wanted: string) => overrides.find(([, kind]) => kind === wanted)?.[0].replace(/^\/+/, '');
  const main = part(MAIN);
  if (!main) throw otherOffice(overrides);
  const document = await pkg.part(main, MAX_PART_BYTES);
  if (document === null) throw pkg.unreadable('its document part is missing');
  const optional = async (name: string | undefined) => name ? pkg.part(name, MAX_PART_BYTES) : null;
  const stylesXml = await optional(part(STYLES));
  const numberingXml = await optional(part(NUMBERING));
  return new Body(stylesXml ? Styles.parse(stylesXml) : new Styles(), numberingXml ? Numbering.parse(numberingXml) : new Numbering()).read(document);
}

// Why an Office package without a Word document's main part is refused.
function otherOffice(overrides: Array<[string, string]>): Error {
  const main = (words: string[]) => overrides.some(([, kind]) => kind.endsWith('.main+xml') && words.some((word) => kind.includes(word)));
  if (main(['wordprocessingml', 'ms-word'])) return unsupported("Macro-enabled Word documents and Word templates aren't supported. Save it as a Word document (.docx).");
  if (main(['spreadsheetml', 'presentationml', 'ms-excel', 'ms-powerpoint'])) return unsupported("Excel workbooks and PowerPoint presentations aren't supported yet. Export it as a PDF.");
  return notDocument();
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

// ---------------------------------------------------------------------------
// The body

// What a paragraph's properties say about it.
interface Paragraph { style: string | null; numId: string | null; ilvl: number | null }

// Elements whose content isn't part of the accepted text: tracked deletions,
// moved-from text, field codes, paragraph properties from before a tracked
// change, and the fallback copy of content that also appears in its preferred
// form.
const SKIPPED = new Set(['del', 'moveFrom', 'delText', 'instrText', 'pPrChange', 'Fallback']);
// Property elements: their `tab` is a tab stop, not a tab.
const PROPERTIES = new Set(['pPr', 'rPr', 'sectPr', 'tblPr', 'trPr', 'tcPr', 'tabs']);

class Body {
  private readonly out = new Builder();
  // The open paragraphs' properties, beside the builder's text.
  private readonly paragraphs: Paragraph[] = [];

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
            this.paragraphs.push({ style: null, numId: null, ilvl: null });
            this.out.beginParagraph();
            if (empty) this.endParagraph();
            break;
          case 'pStyle': if (paragraph) paragraph.style = value(); break;
          case 'numId': if (paragraph) paragraph.numId = value(); break;
          case 'ilvl': if (paragraph) paragraph.ilvl = integer(value()); break;
          case 't': if (properties === 0) inText = !empty; break;
          case 'tab': case 'ptab': if (properties === 0) this.out.push('\t'); break;
          case 'br': case 'cr': if (properties === 0) this.out.push('\n'); break;
          case 'noBreakHyphen': if (properties === 0) this.out.push('-'); break;
          case 'tbl': if (!empty) this.out.beginTable(); break;
          case 'tr': if (!empty) this.out.beginRow(); break;
          case 'tc': if (!empty) this.out.beginCell(); break;
        }
      } else if (event.kind === 'text' || event.kind === 'cdata') {
        if (inText && skip === 0) this.out.push(event.kind === 'text' ? decode(event.text) : event.text);
      } else {
        if (skip > 0) { skip--; continue; }
        if (PROPERTIES.has(event.name)) properties = Math.max(0, properties - 1);
        if (event.name === 't') inText = false;
        else if (event.name === 'p') this.endParagraph();
        else if (event.name === 'tbl') this.out.endTable();
      }
    }
    while (this.paragraphs.length) this.endParagraph();
    return this.out.finish();
  }

  private endParagraph(): void {
    const paragraph = this.paragraphs.pop();
    if (!paragraph) return;
    const [styleNum, styleIlvl] = paragraph.style ? this.styles.numbering(paragraph.style) : [null, null];
    const numId = paragraph.numId ?? styleNum;
    const label = numId && numId !== '0' ? this.numbering.label(numId, paragraph.ilvl ?? styleIlvl ?? 0) : null;
    const heading = paragraph.style ? this.styles.heading(paragraph.style) : null;
    this.out.endParagraph(heading ?? 0, label);
  }
}
