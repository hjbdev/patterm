// Word, OpenDocument and Rich Text documents as text an agent can read. No
// harness takes these files, but every one takes text, so the body's text is
// extracted: in the accepted state of tracked changes, with headings, list and
// clause numbers, and tables kept. Each format in `./Documents` only walks its
// own structure; `./Documents/Shared` holds what they share. An archive that
// isn't a supported document stays refused, and a small file can't expand
// without limit. The Rust server's `uploads/documents.rs` matches it.
import { docxText } from './Documents/Docx';
import { odtText } from './Documents/Odt';
import { rtfText } from './Documents/Rtf';
import { DocumentError, type Format, MAX_TEXT_BYTES, Package, formatNoun } from './Documents/Shared';

export { DocumentError, type Format, formatExtension, formatNoun } from './Documents/Shared';

// A ZIP container, as Office Open XML and OpenDocument files are.
export function isZip(buffer: Buffer): boolean {
  return buffer.length >= 4 && buffer[0] === 0x50 && buffer[1] === 0x4b && [0x03, 0x05, 0x07].includes(buffer[2]!);
}

// An OLE compound file: an older .doc, or a password-protected Office file.
export function isCompoundFile(buffer: Buffer): boolean {
  return buffer.length >= 8 && buffer.subarray(0, 8).equals(Buffer.from([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]));
}

// Rich Text, which is ASCII and would otherwise pass as plain text.
export function isRtf(buffer: Buffer): boolean {
  return buffer.subarray(0, 5).toString('latin1') === '{\\rtf';
}

// A document's format and its body text, or a DocumentError saying why not.
export async function extractDocument(buffer: Buffer): Promise<{ format: Format; text: string }> {
  let format: Format;
  let text: string;
  if (isRtf(buffer)) {
    format = 'rtf';
    text = rtfText(buffer);
  } else {
    const pkg = await Package.open(buffer);
    try {
      if (pkg.has('mimetype')) {
        pkg.format = format = 'odt';
        text = await odtText(pkg);
      } else {
        format = 'docx';
        text = await docxText(pkg);
      }
    } finally {
      pkg.close();
    }
  }
  if (Buffer.byteLength(text) > MAX_TEXT_BYTES) throw new DocumentError('too-much-text', `The ${formatNoun(format)} has more than 10 MiB of text`);
  return { format, text };
}
