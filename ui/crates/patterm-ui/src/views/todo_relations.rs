//! Who a todo is assigned to and what it waits on, chosen in its dialog, and the Todos page's
//! filter by assignee.

use patterm_protocol::context::{Todo, TodoStatus};
use rune::{Color, El, col, icon, row, text};
use rune_kit::{ComboboxOption, Kit, Placement};

use crate::components;
use crate::ds::{self, icons, r, sz, ty};
use crate::state::AppState;
use crate::state::context::todo_status_label;
use crate::state::record_actions::USER;
use crate::views::project_pages::{assignee_name, todo_status_icon};

const FILTER_MAX_W: f32 = 192.0;

/// The user, then the project's agents, with their host in muted text.
fn people(s: &AppState) -> Vec<ComboboxOption> {
    let agents = s.todo_assignees().into_iter().map(|agent| {
        ComboboxOption::new(&agent.id, &agent.title).detail(agent.host.clone().unwrap_or_default())
    });
    std::iter::once(ComboboxOption::new(USER, "You")).chain(agents).collect()
}

/// `TodoAssigneeFilter.vue`: Everyone, You, or one agent.
pub(super) fn assignee_filter(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let current = s.context.todo_assignee.as_deref();
    let mut options = vec![ComboboxOption::new("", "Everyone")];
    options.extend(people(s));
    options.extend(
        s.closed_todo_assignees()
            .into_iter()
            .map(|(id, title)| ComboboxOption::new(id, title).detail("Closed")),
    );
    let label = current.map_or_else(|| "Everyone".into(), |id| assignee_name(s, id));
    let state = &s.context.todo_assignee_combo;
    row().max_w(FILTER_MAX_W).child(components::searchable_select(
        "todo-assignee-filter",
        state,
        &options,
        |st: &mut AppState| &mut st.context.todo_assignee_combo,
        Some(current.unwrap_or_default()),
        "Filter by assignee",
        "Search assignees",
        256.0,
        Placement::BottomEnd,
        Some(components::inline_trigger(
            label,
            state.is_open(),
            "Filter by assignee",
        )),
        None,
        |st: &mut AppState, id, _| st.filter_todos_by_assignee(Some(id)),
        k,
        layer,
        mobile.then(|| s.sheet_bottom_inset()),
    ))
}

/// The dialog's Assignees: each with its Remove button, and a picker for another.
pub(super) fn assignees(
    s: &AppState,
    todo: &Todo,
    k: &Kit,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let chips = todo.assignments.iter().map(|assignee| {
        let name = assignee_name(s, assignee);
        let (id, assignee) = (todo.id.clone(), assignee.clone());
        row()
            .key(format!("todo-assignee-{assignee}"))
            .min_w(0.0)
            .gap(2.0)
            .pl(8.0)
            .center_y()
            .child(text(name.clone()).font(ty::ui_row()).color(c.primary).min_w(0.0).truncate())
            .child(remove_button(
                format!("todo-unassign-{assignee}"),
                format!("Remove assignment: {name}"),
                mobile,
                move |st| st.set_todo_assigned(&id, &assignee, false),
            ))
    });
    let options: Vec<_> = people(s)
        .into_iter()
        .map(|option| {
            let taken = todo.assignments.contains(&option.id);
            option.disabled(taken)
        })
        .collect();
    let id = todo.id.clone();
    let add = components::searchable_select(
        "todo-assign",
        &s.context.todo_assign_combo,
        &options,
        |st: &mut AppState| &mut st.context.todo_assign_combo,
        None,
        "Add an assignee",
        "Assign to…",
        288.0,
        Placement::BottomStart,
        Some(add_trigger(
            "Add an assignee",
            if todo.assignments.is_empty() {
                "Unassigned"
            } else {
                "Add"
            },
            !todo.assignments.is_empty(),
        )),
        None,
        move |st: &mut AppState, assignee, _| st.set_todo_assigned(&id, assignee, true),
        k,
        layer,
        mobile.then(|| s.sheet_bottom_inset()),
    );
    row().gap(2.0).flex_wrap().center_y().children(chips).child(add)
}

/// The dialog's Waiting on: each todo in the way, which opens it, and a picker for another.
pub(super) fn blockers(
    s: &AppState,
    todo: &Todo,
    k: &Kit,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let rows = todo.blockers.iter().map(|blocker| {
        let (glyph, tint) = todo_status_icon(blocker.status);
        let (id, open, remove) = (todo.id.clone(), blocker.id.clone(), blocker.id.clone());
        let done = blocker.status == TodoStatus::Completed;
        // One outside the loaded list has no row to open from.
        let listed = s.todo_blocker_choices().iter().any(|t| t.id == blocker.id);
        let name = row()
            .key(format!("todo-blocker-{open}"))
            .min_w(0.0)
            .shrink()
            .h(sz::BTN_XS)
            .px(8.0)
            .gap(6.0)
            .radius(r::MD)
            .center_y()
            .child(icon(glyph, 16.0).color(tint))
            .child(
                text(blocker.title.clone())
                    .font(ty::ui_row())
                    .color(if done { c.text_muted } else { c.primary })
                    .min_w(0.0)
                    .truncate(),
            );
        row()
            .w_full()
            .min_w(0.0)
            .gap(2.0)
            .center_y()
            .child(if listed {
                name.role("button")
                    .label(format!("Open {}", blocker.title))
                    .focusable(true)
                    .fill(Color::TRANSPARENT)
                    .hover_fill(c.muted.alpha(0.40))
                    .on_press(move |st: &mut AppState| st.select_todo(&open))
            } else {
                name
            })
            .child(remove_button(
                format!("todo-unblock-{remove}"),
                format!("Remove dependency: {}", blocker.title),
                mobile,
                move |st| st.set_todo_blocker(&id, &remove, false),
            ))
    });
    let options: Vec<_> = s
        .todo_blocker_choices()
        .iter()
        .filter(|t| t.id != todo.id)
        .map(|t| {
            ComboboxOption::new(&t.id, &t.title)
                .detail(todo_status_label(t.status))
                .disabled(todo.blockers.iter().any(|b| b.id == t.id))
        })
        .collect();
    let id = todo.id.clone();
    let add = components::searchable_select(
        "todo-block",
        &s.context.todo_blocker_combo,
        &options,
        |st: &mut AppState| &mut st.context.todo_blocker_combo,
        None,
        "Add a dependency",
        "Wait for…",
        320.0,
        Placement::BottomStart,
        Some(add_trigger(
            "Add a dependency",
            if todo.blockers.is_empty() {
                "Nothing"
            } else {
                "Add"
            },
            !todo.blockers.is_empty(),
        )),
        None,
        move |st: &mut AppState, blocker, _| st.set_todo_blocker(&id, blocker, true),
        k,
        layer,
        mobile.then(|| s.sheet_bottom_inset()),
    );
    col().gap(2.0).children(rows).child(row().child(add))
}

fn add_trigger(label: &str, shown: &str, plus: bool) -> El {
    let c = ds::c();
    row()
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .h(sz::BTN_XS)
        .px(8.0)
        .gap(4.0)
        .radius(r::MD)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.40))
        .children(plus.then(|| icon(&icons::PLUS, 14.0).color(c.text_muted)))
        .child(text(shown.to_owned()).font(ty::ui_row()).color(c.text_muted).single_line())
}

fn remove_button(
    key: String,
    label: String,
    mobile: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let size = if mobile { sz::BTN_SM } else { 20.0 };
    components::icon_button(key, &icons::CLOSE, label, size, on_press)
}
