import type { ResolvedIntegratedAttachment } from './IntegratedInput';

// No harness takes video inline, so a video goes to its agent as its path,
// with a note saying what it is. The Rust host's harness adapters say the same.

export function isVideoAttachment(attachment: Pick<ResolvedIntegratedAttachment, 'mime'>): boolean {
  return attachment.mime.startsWith('video/');
}

// Shown under a video in the user's row, so the owner knows the agent got the
// file's path rather than the video itself.
export const VIDEO_DETAIL = 'Video · sent to the agent as a file path';

// `linked` when the file also went as a link the harness may read itself.
export function videoNote(attachment: ResolvedIntegratedAttachment, linked = false): string {
  const size = attachment.size < 1024 * 1024 ? `${Math.ceil(attachment.size / 1024)} KiB` : `${(attachment.size / (1024 * 1024)).toFixed(1)} MiB`;
  const how = linked
    ? "If you can't watch it directly, open that file with your own tools"
    : "Patterm can't pass video to you directly, so open that file with your own tools";
  return `[Attached video "${attachment.name}" (${attachment.mime}, ${size}) is saved at ${attachment.path}. ${how}, such as ffprobe for its details or ffmpeg to extract frames to look at.]`;
}

// The prompt text with a note for each video, after a blank line.
export function withVideoNotes(text: string, attachments: ResolvedIntegratedAttachment[]): string {
  return [text.trim(), ...attachments.filter(isVideoAttachment).map((attachment) => videoNote(attachment))].filter(Boolean).join('\n\n');
}
