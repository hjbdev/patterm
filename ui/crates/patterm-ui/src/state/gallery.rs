//! Project history images. Only one page owns decoded thumbnails. A new
//! project, filter or page gets a new identity before any request leaves.
use super::{AppState, ConnState, Tab, context::ProjectPageKind, url_encode_component, uuid};
use crate::net::NetCommand;
use rune::Image;
use serde::Deserialize;
use serde_json::Value;

pub const PAGE: usize = 12;

#[derive(Default)]
pub struct Gallery {
    project: String,
    generation: String,
    pub filter: usize,
    pub offset: usize,
    pub total: usize,
    pub items: Vec<Item>,
    pub loading: bool,
    pub error: Option<String>,
    pub selected: Option<usize>,
    next: usize,
    pending: usize,
}

#[derive(Deserialize)]
struct Listing {
    items: Vec<Item>,
    total: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub sha256: String,
    pub name: Option<String>,
    pub conversation_id: String,
    pub conversation_title: Option<String>,
    #[serde(skip)]
    pub image: Option<Image>,
    #[serde(skip)]
    pub unavailable: bool,
}

impl Item {
    pub fn label(&self) -> &str {
        self.name
            .as_deref()
            .or(self.conversation_title.as_deref())
            .unwrap_or("Image")
    }
}

pub(super) fn media_path(project: &str, hash: &str) -> Option<String> {
    if !super::images::valid_image_hash(hash)
        || hash.split_once(':').map(|(host, _)| host)
            != project.split_once(':').map(|(host, _)| host)
    {
        return None;
    }
    Some(format!(
        "/api/projects/{}/media/{}",
        url_encode_component(project),
        url_encode_component(hash)
    ))
}

impl AppState {
    pub(super) fn sync_gallery(&mut self) {
        if self.tab != Tab::ProjectPages
            || self.context.page != ProjectPageKind::Media
            || self.conn != ConnState::Live
            || self.selected_project_id.is_none()
        {
            self.gallery = Gallery::default();
        } else if Some(&self.gallery.project) != self.selected_project_id.as_ref() {
            self.load_gallery(0, 0);
        }
    }

    pub fn load_gallery(&mut self, filter: usize, offset: usize) {
        let (Some(project), Some(net)) = (&self.selected_project_id, &self.net) else {
            return;
        };
        if self.conn != ConnState::Live {
            return;
        }
        let kind = match filter {
            1 => "&kind=pasted",
            2 => "&kind=viewed",
            _ => "",
        };
        self.gallery = Gallery {
            project: project.clone(),
            generation: uuid::new_v4(),
            filter,
            offset,
            loading: true,
            ..Default::default()
        };
        net.send(NetCommand::HttpGet {
            id: format!("gallery:{}:list", self.gallery.generation),
            path: format!(
                "/api/projects/{}/media?limit={PAGE}&offset={offset}{kind}",
                url_encode_component(project)
            ),
        });
    }

    pub(super) fn gallery_reply(
        &mut self,
        key: &str,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some((generation, part)) = key.split_once(':') else {
            return;
        };
        if generation != self.gallery.generation
            || self.selected_project_id.as_ref() != Some(&self.gallery.project)
            || self.tab != Tab::ProjectPages
            || self.context.page != ProjectPageKind::Media
        {
            return;
        }
        if part == "list" {
            self.gallery.loading = false;
            let Some(list) = result.and_then(|v| serde_json::from_value::<Listing>(v).ok()) else {
                self.gallery.error =
                    Some(error.unwrap_or_else(|| "Could not load project images.".into()));
                return;
            };
            self.gallery.total = list.total;
            self.gallery.items = list.items.into_iter().take(PAGE).collect();
        } else {
            let Ok(index) = part.parse::<usize>() else {
                return;
            };
            let image = result.and_then(|v| {
                let mime = v.get("mime")?.as_str()?;
                let data = v.get("data")?.as_str()?;
                if !matches!(mime, "image/png" | "image/jpeg" | "image/webp")
                    || data.len() > 16 * 1024 * 1024
                {
                    return None;
                }
                self.decode_data_url(&format!("data:{mime};base64,{data}"), 480.)
            });
            let Some(item) = self.gallery.items.get_mut(index) else {
                return;
            };
            item.unavailable = image.is_none();
            item.image = image;
            self.gallery.pending = self.gallery.pending.saturating_sub(1);
        }
        let Some(net) = &self.net else { return };
        let g = &mut self.gallery;
        while g.pending < 2 && g.next < g.items.len() {
            let i = g.next;
            g.next += 1;
            let item = &mut g.items[i];
            let Some(path) = media_path(&g.project, &item.sha256) else {
                item.unavailable = true;
                continue;
            };
            g.pending += 1;
            net.send(NetCommand::HttpGet {
                id: format!("gallery:{}:{i}", g.generation),
                path,
            });
        }
    }
}
