//! Diffs workbench snapshots, as JSON, into the keyed patches clients apply
//! (`resources/js/lib/workbenchPatch.ts`).

use std::collections::{BTreeMap, HashMap, HashSet};

use patterm_protocol::workbench::{
    KeyedPatch, Placed, ProjectPatch, ProjectsPatch, WorkbenchChanges,
};
use serde_json::Value;

/// The lists inside each project, by their wire names.
const PROJECT_LISTS: [&str; 4] = ["projectSessions", "processes", "worktrees", "timers"];

/// What turns `previous` into `next`, or none when they show the same.
pub fn diff(previous: &Value, next: &Value) -> Option<WorkbenchChanges> {
    let mut changes = WorkbenchChanges {
        projects: diff_projects(list(previous, "projects"), list(next, "projects")),
        harnesses: diff_keyed(list(previous, "harnesses"), list(next, "harnesses"), id),
        ..WorkbenchChanges::default()
    };
    if previous["sidebarState"] != next["sidebarState"] {
        changes.sidebar_state = Some(next["sidebarState"].clone());
    }
    if previous["terminalAvailable"] != next["terminalAvailable"] {
        changes.terminal_available = next["terminalAvailable"].as_bool();
    }
    let changed = changes.projects.is_some()
        || changes.harnesses.is_some()
        || changes.sidebar_state.is_some()
        || changes.terminal_available.is_some();
    changed.then_some(changes)
}

fn diff_projects(previous: &[Value], next: &[Value]) -> Option<ProjectsPatch> {
    let project_id = |project: &Value| id(&project["project"]);
    if !unique(previous, project_id) || !unique(next, project_id) {
        // Projects can't be patched by a key that repeats; resend them all.
        return (previous != next).then(|| ProjectsPatch {
            remove: previous.iter().map(project_id).collect(),
            add: placed(next, project_id),
            ..ProjectsPatch::default()
        });
    }
    let before: HashMap<String, &Value> = previous
        .iter()
        .map(|project| (project_id(project), project))
        .collect();
    let next_ids: Vec<String> = next.iter().map(project_id).collect();
    let kept: HashSet<&String> = next_ids.iter().collect();
    let mut patch = ProjectsPatch {
        remove: previous
            .iter()
            .map(project_id)
            .filter(|key| !kept.contains(key))
            .collect(),
        ..ProjectsPatch::default()
    };
    for (index, project) in next.iter().enumerate() {
        match before.get(&next_ids[index]) {
            None => patch.add.push(Placed {
                item: project.clone(),
                after: index.checked_sub(1).map(|before| next_ids[before].clone()),
            }),
            Some(old) => patch.change.extend(diff_project(old, project)),
        }
    }
    if reordered(previous, &next_ids, project_id) {
        patch.order = Some(next_ids);
    }
    let changed = !patch.remove.is_empty()
        || !patch.add.is_empty()
        || !patch.change.is_empty()
        || patch.order.is_some();
    changed.then_some(patch)
}

fn diff_project(previous: &Value, next: &Value) -> Option<ProjectPatch> {
    let lists: BTreeMap<String, KeyedPatch> = PROJECT_LISTS
        .into_iter()
        .filter_map(|name| {
            Some((
                name.to_owned(),
                diff_keyed(list(previous, name), list(next, name), id)?,
            ))
        })
        .collect();
    let project = (previous["project"] != next["project"]).then(|| next["project"].clone());
    (project.is_some() || !lists.is_empty()).then(|| ProjectPatch {
        id: id(&next["project"]),
        project,
        lists,
    })
}

/// Compares two lists keyed by `key`.
pub fn diff_keyed(
    previous: &[Value],
    next: &[Value],
    key: fn(&Value) -> String,
) -> Option<KeyedPatch> {
    if !unique(previous, key) || !unique(next, key) {
        return (previous != next).then(|| KeyedPatch {
            replace: Some(next.to_vec()),
            ..KeyedPatch::default()
        });
    }
    let before: HashMap<String, &Value> = previous.iter().map(|item| (key(item), item)).collect();
    let next_keys: Vec<String> = next.iter().map(key).collect();
    let kept: HashSet<&String> = next_keys.iter().collect();
    let mut patch = KeyedPatch {
        remove: previous
            .iter()
            .map(key)
            .filter(|item| !kept.contains(item))
            .collect(),
        ..KeyedPatch::default()
    };
    for (index, item) in next.iter().enumerate() {
        if before
            .get(&next_keys[index])
            .is_some_and(|old| *old == item)
        {
            continue;
        }
        patch.upsert.push(Placed {
            item: item.clone(),
            after: index.checked_sub(1).map(|before| next_keys[before].clone()),
        });
    }
    if reordered(previous, &next_keys, key) {
        patch.order = Some(next_keys);
    }
    (patch != KeyedPatch::default()).then_some(patch)
}

/// Whether items in both lists changed their relative order.
fn reordered(previous: &[Value], next_keys: &[String], key: impl Fn(&Value) -> String) -> bool {
    let next_set: HashSet<&String> = next_keys.iter().collect();
    let previous_keys: Vec<String> = previous
        .iter()
        .map(key)
        .filter(|item| next_set.contains(item))
        .collect();
    let previous_set: HashSet<&String> = previous_keys.iter().collect();
    !previous_keys
        .iter()
        .eq(next_keys.iter().filter(|item| previous_set.contains(item)))
}

fn placed(items: &[Value], key: impl Fn(&Value) -> String) -> Vec<Placed> {
    let mut after = None;
    items
        .iter()
        .map(|item| Placed {
            item: item.clone(),
            after: after.replace(key(item)),
        })
        .collect()
}

fn unique(items: &[Value], key: impl Fn(&Value) -> String) -> bool {
    let mut seen = HashSet::new();
    items.iter().all(|item| seen.insert(key(item)))
}

fn list<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value[name].as_array().map_or(&[], Vec::as_slice)
}

fn id(item: &Value) -> String {
    item["id"].as_str().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn snapshot(processes: Value) -> Value {
        json!({
            "projects": [{ "project": { "id": "p" }, "projectSessions": [], "processes": processes, "worktrees": [], "timers": [] }],
            "harnesses": [],
            "sidebarState": {},
            "terminalAvailable": true,
        })
    }

    /// The patch the TypeScript client applies, as it reads it.
    #[test]
    fn a_changed_and_a_new_process_patch_one_project() {
        let previous = snapshot(json!([{ "id": "a", "status": "running" }, { "id": "b" }]));
        let next =
            snapshot(json!([{ "id": "a", "status": "exited" }, { "id": "b" }, { "id": "c" }]));
        let changes = diff(&previous, &next).expect("changed");
        assert_eq!(
            serde_json::to_value(changes).expect("serialises"),
            json!({ "projects": { "change": [{ "id": "p", "processes": { "upsert": [
                { "item": { "id": "a", "status": "exited" }, "after": null },
                { "item": { "id": "c" }, "after": "b" },
            ] } }] } })
        );
        assert!(diff(&next, &next).is_none());
    }

    #[test]
    fn a_move_sends_the_order_and_a_removal_the_key() {
        let previous = snapshot(json!([{ "id": "a" }, { "id": "b" }, { "id": "c" }]));
        let next = snapshot(json!([{ "id": "c" }, { "id": "a" }]));
        let changes = diff(&previous, &next).expect("changed");
        let changes = serde_json::to_value(changes).expect("serialises");
        assert_eq!(
            changes["projects"]["change"][0]["processes"],
            json!({ "remove": ["b"], "order": ["c", "a"] })
        );
    }
}
