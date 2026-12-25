//! Each bot's face, emoji or picture as a PNG in this browser's cache, which `public/sw.js`
//! shows on the bot's push notifications: a service worker can't draw them itself.

use base64::Engine as _;
use patterm_protocol::bots::{Bot, BotAvatarKind};
use serde_json::json;
use wasm_bindgen::prelude::wasm_bindgen;

/// Face detail at the size `pattermSyncBotFaces` draws, in pixels.
const SIZE: f32 = 192.0;

#[wasm_bindgen(inline_js = r#"
const SIZE = 192;
let last = '';
let work = Promise.resolve();

export function pattermSyncBotFaces(json) {
  // Without HTTPS there is no cache, and no push either.
  if (!('caches' in window) || json === last) return;
  last = json;
  work = work.then(() => sync(JSON.parse(json)))
    .catch((error) => console.warn('Bot notification pictures were not updated', error));
}

async function sync(bots) {
  const cache = await caches.open('patterm-bot-faces');
  const kept = new Set();
  for (const bot of bots) {
    const path = `/bot-faces/${encodeURIComponent(bot.id)}`;
    try {
      await cache.put(path, new Response(await draw(bot), { headers: { 'content-type': 'image/png' } }));
      kept.add(new URL(path, location.origin).href);
    } catch (error) {
      console.warn(`The notification picture for ${bot.id} was not drawn`, error);
    }
  }
  // Removed bots, and any that couldn't be drawn, go back to Patterm's icon.
  for (const request of await cache.keys()) if (!kept.has(request.url)) await cache.delete(request);
}

async function draw({ emoji, image, cover }) {
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = SIZE;
  const context = canvas.getContext('2d');
  // Android crops icons to a circle; the dark disc keeps faces readable on any shade.
  context.fillStyle = '#27272a';
  context.beginPath();
  context.arc(SIZE / 2, SIZE / 2, SIZE / 2, 0, Math.PI * 2);
  context.fill();
  if (emoji) {
    context.font = `${SIZE * 0.6}px 'Apple Color Emoji', 'Segoe UI Emoji', 'Noto Color Emoji', sans-serif`;
    context.textAlign = 'center';
    context.textBaseline = 'middle';
    context.fillText(emoji, SIZE / 2, SIZE * 0.54);
  } else {
    const picture = new Image();
    picture.src = image;
    await picture.decode();
    // A picture covers the icon; a face sits inside the disc.
    const { naturalWidth: w, naturalHeight: h } = picture;
    const scale = cover ? Math.max(SIZE / w, SIZE / h) : (SIZE * 0.8) / Math.max(w, h);
    context.drawImage(picture, (SIZE - w * scale) / 2, (SIZE - h * scale) / 2, w * scale, h * scale);
  }
  const png = await new Promise((resolve) => canvas.toBlob(resolve, 'image/png'));
  if (!png) throw new Error('The canvas could not be read');
  return png;
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name = pattermSyncBotFaces)]
    fn sync_faces(json: &str);
}

/// Draws this host's bots again if any changed. Bots with Patterm's mark keep its icon.
pub fn sync(bots: &[Bot]) {
    let faces: Vec<_> = bots
        .iter()
        .filter_map(|bot| {
            let avatar = &bot.avatar;
            let art = match (avatar.kind, &avatar.emoji, &avatar.picture) {
                (BotAvatarKind::Mark, ..) => return None,
                (BotAvatarKind::Emoji, Some(emoji), _) => json!({ "id": bot.id, "emoji": emoji }),
                (BotAvatarKind::Picture, _, Some(picture)) => {
                    json!({ "id": bot.id, "image": picture, "cover": true })
                }
                _ => {
                    let svg = crate::ds::face_svg(&avatar.look, SIZE);
                    let svg = base64::engine::general_purpose::STANDARD.encode(svg);
                    json!({ "id": bot.id, "image": format!("data:image/svg+xml;base64,{svg}") })
                }
            };
            Some(art)
        })
        .collect();
    sync_faces(&json!(faces).to_string());
}
