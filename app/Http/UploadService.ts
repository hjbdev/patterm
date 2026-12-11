import fs from 'node:fs/promises';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { pathContains } from '../Platform/PathIdentity';
import { DocumentError, type Format, extractDocument, formatExtension, formatNoun, isCompoundFile, isRtf, isZip } from './Documents';

export const MAX_UPLOAD_BYTES = 10 * 1024 * 1024;
// MP4, QuickTime and WebM videos, such as a short screen recording, may be
// this large. They go to agents as their path, never inline.
export const MAX_VIDEO_BYTES = 100 * 1024 * 1024;
const TOO_LARGE = 'must be at most 10 MiB, or 100 MiB for an MP4, QuickTime or WebM video';
const UNRECOGNISED = 'Attachment content is not text, a supported image, a PDF, a document (.docx, .odt or .rtf) or an MP4, QuickTime or WebM video';
const MAX_STORED_BYTES = 1024 * 1024 * 1024;
// Enough of the start of a file to recognise a video container.
const VIDEO_HEADER_BYTES = 64;
const RETENTION_MS = 7 * 24 * 60 * 60 * 1000;

const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const IMAGE_MIME = /^image\/(png|jpeg|gif|webp)$/;
const VIDEO_MIME = /^video\/(mp4|quicktime|webm)$/;
const MP4_BRANDS = new Set(['isom', 'iso2', 'iso3', 'iso4', 'iso5', 'iso6', 'mp41', 'mp42', 'avc1', 'M4V ', 'M4VH', 'M4VP', 'dash', 'mmp4', 'MSNV']);
const WEBM_DOCTYPE = Buffer.from([0x42, 0x82, 0x84, 0x77, 0x65, 0x62, 0x6d]);
const TEXT_MIME = /^text\/|^application\/(json|ld\+json|toml|x-toml|yaml|x-yaml|xml)$/;

export interface StoredUpload {
  path: string;
  name: string;
  mime: string;
  size: number;
  // Base64 content for inline transports, so they send the exact bytes that
  // were validated instead of re-reading a path that may have changed.
  data?: string | undefined;
}

export function isSupportedAttachmentMime(mime: string): boolean {
  return IMAGE_MIME.test(mime) || TEXT_MIME.test(mime) || VIDEO_MIME.test(mime) || mime === 'application/pdf';
}

// The video container a file's header says: an ISO media file whose major
// brand is MP4's or QuickTime's, or a Matroska file whose document type is
// WebM. Other ISO media, such as HEIC images and M4A audio, and other
// Matroska files are not videos here.
export function sniffVideo(buffer: Buffer): string | null {
  if (buffer.length >= 12 && buffer.subarray(4, 8).toString('latin1') === 'ftyp') {
    const brand = buffer.subarray(8, 12).toString('latin1');
    if (brand === 'qt  ') return 'video/quicktime';
    return MP4_BRANDS.has(brand) ? 'video/mp4' : null;
  }
  const header = buffer.subarray(0, VIDEO_HEADER_BYTES);
  // The EBML header's DocType element: ID 0x4282, a one-byte size of 4, then "webm".
  if (header.length >= 4 && header[0] === 0x1a && header[1] === 0x45 && header[2] === 0xdf && header[3] === 0xa3 && header.includes(WEBM_DOCTYPE)) return 'video/webm';
  return null;
}

const VIDEO_EXTENSION: Record<string, string> = { 'video/mp4': 'mp4', 'video/quicktime': 'mov', 'video/webm': 'webm' };

// Full bounded content decides the type. A NUL byte anywhere or invalid UTF-8
// rejects text, so provider-side binary drops cannot happen silently. A `.png`
// that actually holds SVG, HTML, or a ZIP must not become an image attachment.
export function sniffMime(buffer: Buffer): string | null {
  if (buffer.length >= 8 && buffer.subarray(0, 8).equals(PNG_SIGNATURE)) return 'image/png';
  if (buffer.length >= 3 && buffer[0] === 0xff && buffer[1] === 0xd8 && buffer[2] === 0xff) return 'image/jpeg';
  const header = buffer.length >= 6 ? buffer.subarray(0, 6).toString('ascii') : '';
  if (header === 'GIF87a' || header === 'GIF89a') return 'image/gif';
  if (buffer.length >= 12 && buffer.subarray(0, 4).toString('ascii') === 'RIFF' && buffer.subarray(8, 12).toString('ascii') === 'WEBP') return 'image/webp';
  if (buffer.length >= 5 && buffer.subarray(0, 5).toString('ascii') === '%PDF-') return 'application/pdf';
  const video = sniffVideo(buffer);
  if (video) return video;
  // Archive and executable containers stay rejected regardless of extension.
  if (buffer.length >= 4 && buffer[0] === 0x50 && buffer[1] === 0x4b && [0x03, 0x05, 0x07].includes(buffer[2]!)) return null;
  if (buffer.length >= 4 && buffer[0] === 0x7f && buffer.subarray(1, 4).toString('ascii') === 'ELF') return null;
  if (looksLikeUtf8Text(buffer)) return 'text/plain';
  return null;
}

export class UploadService {
  private queue: Promise<unknown> = Promise.resolve();

  constructor(private readonly directory: string) {}

  save(name: string, body: Buffer): Promise<string> {
    const result = this.queue.then(() => this.store(name, body));
    this.queue = result.catch(() => {});
    return result;
  }

  // Describe a previously stored upload for provider delivery. The store is
  // shared by the same owner across Patterm sessions; containment and content
  // validation happen here rather than trusting renderer-supplied paths or MIME.
  async describe(candidate: string, suppliedName?: string): Promise<StoredUpload> {
    if (typeof candidate !== 'string' || !candidate || candidate.includes('\0')) throw new Error('Invalid attachment');
    const root = await fs.realpath(this.directory).catch(() => null);
    if (!root) throw new Error('Attachment storage is unavailable');
    const real = await fs.realpath(candidate).catch(() => null);
    if (!real || !pathContains(root, real)) throw new Error('Attachment is not a managed upload');
    const stat = await fs.stat(real);
    if (!stat.isFile()) throw new Error('Attachment is not a file');
    if (stat.size > MAX_VIDEO_BYTES) throw new Error(`Attachments ${TOO_LARGE}`);
    const name = suppliedName?.replace(/[\u0000-\u001f\u007f]/g, '').trim().slice(0, 255) || path.basename(real);
    // A video goes by its path, so only its header is read.
    const video = sniffVideo(await readHeader(real));
    if (video) return { path: real, name, mime: video, size: stat.size };
    if (stat.size > MAX_UPLOAD_BYTES) throw new Error(`Attachments ${TOO_LARGE}`);
    const buffer = await fs.readFile(real);
    if (isZip(buffer) || isRtf(buffer)) {
      // A document goes to its agent as text; any other archive is refused, as before.
      const extracted = await extractDocument(buffer).catch((error: unknown) => {
        // Rich Text that can't be read, such as Japanese, goes as its source text, as before.
        if (isRtf(buffer)) return null;
        if (error instanceof DocumentError && error.problem !== 'not-document') throw new Error(error.message);
        throw new Error(UNRECOGNISED);
      });
      if (extracted) return this.documentText(real, name, extracted.format, extracted.text);
    }
    if (isCompoundFile(buffer) && /\.docx?$/i.test(name)) {
      throw new Error("Password-protected Word documents and older .doc files aren't supported. Save it as a Word document (.docx) without a password.");
    }
    const mime = sniffMime(buffer);
    if (!mime) throw new Error(UNRECOGNISED);
    if (!isSupportedAttachmentMime(mime)) throw new Error('Attachment content is not a supported type');
    return { path: real, name, mime, size: stat.size, data: buffer.toString('base64') };
  }

  // A document's text for its agent: written beside the original
  // (`<upload>.txt`, rewritten on every send) and sent as a text file under
  // the document's own name, so every harness reads it the way it reads text.
  // The original stays in the store, and the text says where.
  private async documentText(original: string, name: string, format: Format, text: string): Promise<StoredUpload> {
    const body = `Patterm extracted this text from the ${formatNoun(format)} "${name}" so you can read it. The original ${formatExtension(format)} is at ${original}.\n`
      + "It has the document's body with headings, list and clause numbers and tables, with tracked changes accepted. "
      + 'Images, comments, headers, footers and footnotes are left out.\n\n---\n\n'
      + `${text || '(The document has no text.)'}\n`;
    const derived = `${original}.txt`;
    const temporary = path.join(path.dirname(original), `.${randomUUID()}.tmp`);
    const bytes = Buffer.from(body);
    try {
      await fs.writeFile(temporary, bytes, { flag: 'wx', mode: 0o600 });
      // Renaming replaces whatever was there, never following a link.
      await fs.rename(temporary, derived);
    } catch {
      await fs.unlink(temporary).catch(() => {});
      throw new Error('Attachment storage is unavailable');
    }
    return { path: derived, name, mime: 'text/plain', size: bytes.length, data: bytes.toString('base64') };
  }

  private async store(name: string, body: Buffer): Promise<string> {
    const video = sniffVideo(body);
    if (body.length > (video ? MAX_VIDEO_BYTES : MAX_UPLOAD_BYTES)) throw new Error(`Files ${TOO_LARGE}`);
    await fs.mkdir(this.directory, { recursive: true, mode: 0o700 });
    let total = 0;
    let count = 0;
    for (const entry of await fs.readdir(this.directory, { withFileTypes: true })) {
      if (!entry.isFile()) continue;
      const filename = path.join(this.directory, entry.name);
      const stat = await fs.stat(filename);
      if (Date.now() - stat.mtimeMs > RETENTION_MS) await fs.unlink(filename);
      else { total += stat.size; count++; }
    }
    if (total + body.length > MAX_STORED_BYTES || count >= 1000) {
      throw new Error('Upload storage is full. Remove unused files from the server uploads directory.');
    }
    let safeName = path.basename(name).replace(/[^a-zA-Z0-9._-]/g, '_').slice(0, 100) || 'attachment';
    // An agent finds a video by its path, so the path says what it is even
    // when the name doesn't.
    const extension = video ? VIDEO_EXTENSION[video]! : null;
    if (extension && !safeName.toLowerCase().endsWith(`.${extension}`)) safeName += `.${extension}`;
    const filename = path.join(this.directory, `${randomUUID()}-${safeName}`);
    await fs.writeFile(filename, body, { flag: 'wx', mode: 0o600 });
    return filename;
  }
}

async function readHeader(filename: string): Promise<Buffer> {
  const handle = await fs.open(filename, 'r');
  try {
    const header = Buffer.alloc(VIDEO_HEADER_BYTES);
    const { bytesRead } = await handle.read(header, 0, VIDEO_HEADER_BYTES, 0);
    return header.subarray(0, bytesRead);
  } finally {
    await handle.close();
  }
}

function looksLikeUtf8Text(buffer: Buffer): boolean {
  // Trust the whole bounded buffer: NUL or invalid UTF-8 anywhere means binary.
  if (buffer.includes(0)) return false;
  try {
    new TextDecoder('utf-8', { fatal: true }).decode(buffer);
    return true;
  } catch {
    return false;
  }
}
