//! The Get started checklist. The server decides each step from what is already true, so steps
//! tick by themselves; this decides when to ask it, and which step is open.

use std::time::Duration;

use patterm_protocol::harnesses::HarnessSignIn;
use patterm_protocol::onboarding::{OnboardingHarness, OnboardingStatus};
use rune::Tx;
use serde_json::{Value, json};

use super::shell::Feedback;
use super::{AppState, ConnState, ProjectKind};
use crate::net::NetCommand;

const PATH: &str = "/api/settings/onboarding";
const COLLAPSED_KEY: &str = "patterm.get-started.collapsed";
const POLL_S: f64 = 5.0;
const FINISHED_S: f64 = 2.5;
const POINT_S: f64 = 2.8;

/// Where the checklist shows, which decides how it points at the button that starts an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GetStartedPlacement {
    /// Above the sidebar's footer.
    Docked,
    /// At the top of a phone's thread list.
    Phone,
    /// On the phone's Projects page, which starts no agents itself.
    Projects,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Install,
    SignIn,
    Project,
    Start,
}

impl Step {
    pub const ALL: [Self; 4] = [Self::Install, Self::SignIn, Self::Project, Self::Start];

    pub fn label(self) -> &'static str {
        match self {
            Self::Install => "Install an agent",
            Self::SignIn => "Sign in to it",
            Self::Project => "Add a project folder",
            Self::Start => "Start your first agent",
        }
    }

    pub fn done(self, status: &OnboardingStatus) -> bool {
        let steps = &status.steps;
        match self {
            Self::Install => steps.install,
            Self::SignIn => steps.sign_in,
            Self::Project => steps.project,
            Self::Start => steps.start,
        }
    }
}

/// Something shown for a few seconds; its end is set by the first poll that sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Brief {
    #[default]
    Off,
    Starting,
    Until(f64),
}

impl Brief {
    /// Returns whether it just ended.
    fn poll(&mut self, seconds: f64, now: f64, tx: &mut Tx) -> bool {
        let until = match *self {
            Self::Off => return false,
            Self::Starting => now + seconds,
            Self::Until(until) => until,
        };
        if now >= until {
            *self = Self::Off;
            return true;
        }
        *self = Self::Until(until);
        tx.wake_after(Duration::from_secs_f64(until - now));
        false
    }
}

#[derive(Default)]
pub struct OnboardingUi {
    pub status: Option<OnboardingStatus>,
    pub collapsed: bool,
    pub open_step: Option<Step>,
    /// The open step was chosen by hand, so it stays until it gets done.
    chosen: bool,
    /// "Check again" was pressed and hasn't answered.
    pub checking: bool,
    finished: Brief,
    pointing: Brief,
    /// Replies to requests sent under an older number are ignored.
    seq: u64,
    asked: bool,
    in_flight: bool,
    again: bool,
    next_poll: Option<f64>,
    /// How many projects and agents there were at the last check.
    counts: Option<(usize, usize)>,
}

impl OnboardingUi {
    /// Every step has just been done: said briefly before the checklist goes.
    pub fn finished(&self) -> bool {
        self.finished != Brief::Off
    }

    /// The button that starts an agent is being pointed at.
    pub fn pointing(&self) -> bool {
        self.pointing != Brief::Off
    }

    pub fn dismissed(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.dismissed)
    }

    fn shown(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.show)
    }

    fn apply(&mut self, next: OnboardingStatus) {
        let previous = self.status.as_ref();
        if self.shown() && !next.show && next.completed {
            self.finished = Brief::Starting;
        }
        // The first step still to do is open, unless one was chosen; when that gets done, the
        // next one opens.
        let just_done = self
            .open_step
            .is_some_and(|step| step.done(&next) && previous.is_some_and(|was| !step.done(was)));
        if !self.chosen || just_done {
            self.chosen = false;
            self.open_step = Step::ALL.into_iter().find(|step| !step.done(&next));
        }
        self.status = Some(next);
    }
}

/// One installed agent's sign-in, as text around the command to run.
pub struct SignInLine {
    pub before: String,
    pub command: Option<String>,
    pub after: &'static str,
}

fn sign_in_line(harness: &OnboardingHarness) -> SignInLine {
    let name = &harness.name;
    let plain = |before| SignInLine {
        before,
        command: None,
        after: "",
    };
    let command = harness.sign_in_command.clone();
    match harness.sign_in {
        Some(HarnessSignIn::SignedIn) | None => plain(format!("{name} is signed in.")),
        Some(HarnessSignIn::Unknown) => {
            plain(format!("Couldn’t check whether {name} is signed in."))
        }
        Some(HarnessSignIn::SignedOut) => {
            let (state, run, after) = if harness.sign_in_optional {
                ("has no saved sign-in.", "If it needs one, run", " in a terminal.")
            } else {
                ("isn’t signed in.", "Run", " in a terminal and sign in.")
            };
            if command.is_none() {
                return plain(format!("{name} {state}"));
            }
            SignInLine {
                before: format!("{name} {state} {run} "),
                command,
                after,
            }
        }
    }
}

/// One line per installed agent, signed-in ones first.
pub fn sign_in_lines(status: &OnboardingStatus) -> Vec<SignInLine> {
    let mut installed: Vec<_> = status.harnesses.iter().filter(|h| h.installed).collect();
    installed.sort_by_key(|h| h.sign_in != Some(HarnessSignIn::SignedIn));
    installed.into_iter().map(sign_in_line).collect()
}

impl AppState {
    pub(super) fn reset_onboarding(&mut self) {
        self.onboarding = OnboardingUi {
            collapsed: self.stored_choice(COLLAPSED_KEY).as_deref() == Some("1"),
            seq: self.onboarding.seq + 1,
            ..OnboardingUi::default()
        };
    }

    /// A check sent over the old connection may never answer, so the next poll asks again.
    pub(super) fn onboarding_on_connected(&mut self) {
        let ui = &mut self.onboarding;
        ui.seq += 1;
        ui.asked = false;
        ui.in_flight = false;
        ui.again = false;
        ui.checking = false;
    }

    /// The first project folder added to this host. Personal is built in, so it doesn't count.
    pub fn onboarding_project(&self) -> Option<&str> {
        self.projects
            .iter()
            .find(|p| p.kind == ProjectKind::Workspace && p.host.is_none())
            .map(|p| p.name.as_str())
    }

    /// `refresh` looks for agents again first. One request runs at a time.
    fn load_onboarding(&mut self, refresh: bool) {
        let Some(net) = &self.net else { return };
        let ui = &mut self.onboarding;
        if ui.in_flight {
            ui.again |= refresh;
            return;
        }
        ui.in_flight = true;
        ui.asked = true;
        net.send(NetCommand::HttpGet {
            id: format!("onboarding:{}:status", ui.seq),
            path: format!("{PATH}?refresh={refresh}"),
        });
    }

    fn set_onboarding_dismissed(&self, dismissed: bool, reply: &str) {
        let Some(net) = &self.net else { return };
        net.send(NetCommand::HttpPut {
            id: format!("onboarding:{}:{reply}", self.onboarding.seq),
            path: PATH.into(),
            body: Some(json!({ "dismissed": dismissed })),
        });
    }

    pub(super) fn onboarding_on_net_reply(&mut self, id: &str, ok: bool, result: Option<Value>) {
        let Some((seq, reply)) =
            id.strip_prefix("onboarding:").and_then(|rest| rest.split_once(':'))
        else {
            return;
        };
        if seq.parse() != Ok(self.onboarding.seq) {
            return;
        }
        match reply {
            "status" => {
                let ui = &mut self.onboarding;
                ui.in_flight = false;
                ui.checking = false;
                // A failure keeps what was shown; the next check tries again.
                if let Some(next) =
                    result.filter(|_| ok).and_then(|v| serde_json::from_value(v).ok())
                {
                    ui.apply(next);
                }
                if std::mem::take(&mut ui.again) {
                    self.load_onboarding(true);
                }
            }
            "restore" => {
                if !ok {
                    self.shell.feedback =
                        Some((Feedback::ActionFailed("Could not reopen Get started".into()), None));
                }
                self.load_onboarding(true);
            }
            _ => {
                let feedback = match reply {
                    _ if !ok => Feedback::ActionFailed("Could not hide Get started".into()),
                    "hide:docked" => {
                        Feedback::GetStartedHidden("Get started hidden. Reopen it from the dock.")
                    }
                    _ => Feedback::GetStartedHidden("Get started hidden. Reopen it from Library."),
                };
                self.shell.feedback = Some((feedback, None));
                self.load_onboarding(false);
            }
        }
    }

    pub(super) fn onboarding_poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let ui = &mut self.onboarding;
        let changed = ui.finished.poll(FINISHED_S, now, tx) | ui.pointing.poll(POINT_S, now, tx);
        if self.net.is_none() || self.conn != ConnState::Live {
            return changed;
        }
        let counts = (self.projects.len(), self.sessions.len());
        let recount = ui.counts.replace(counts).is_some_and(|before| before != counts);
        if !ui.asked {
            self.load_onboarding(true);
        } else if !ui.shown() {
            ui.next_poll = None;
        } else if recount {
            // A new project or agent ticks its step without waiting for the next check.
            self.load_onboarding(false);
        }
        let ui = &mut self.onboarding;
        if ui.shown() && !ui.collapsed && tx.window_visible() {
            let at = *ui.next_poll.get_or_insert(now + POLL_S);
            if now >= at {
                ui.next_poll = Some(now + POLL_S);
                self.load_onboarding(true);
                tx.wake_after(Duration::from_secs_f64(POLL_S));
            } else {
                tx.wake_after(Duration::from_secs_f64(at - now));
            }
        }
        changed
    }

    pub(crate) fn onboarding_on_focus(&mut self, focused: bool) {
        if focused && self.conn == ConnState::Live && self.onboarding.shown() {
            self.load_onboarding(true);
        }
    }

    /// Hidden or restored in another window.
    pub(super) fn onboarding_on_data_changed(&mut self, payload: &Value) {
        let settings = payload["topics"]
            .as_array()
            .is_some_and(|topics| topics.iter().any(|t| t == "settings"));
        if settings && self.conn == ConnState::Live && self.onboarding.asked {
            self.load_onboarding(false);
        }
    }

    pub fn toggle_get_started(&mut self) {
        self.set_get_started_collapsed(!self.onboarding.collapsed);
    }

    fn set_get_started_collapsed(&mut self, collapsed: bool) {
        self.onboarding.collapsed = collapsed;
        self.store_choice(COLLAPSED_KEY, if collapsed { "1" } else { "0" });
    }

    pub fn toggle_get_started_step(&mut self, step: Step) {
        let ui = &mut self.onboarding;
        ui.chosen = true;
        ui.open_step = (ui.open_step != Some(step)).then_some(step);
    }

    pub fn check_sign_in_again(&mut self) {
        if self.net.is_some() {
            self.onboarding.checking = true;
            self.load_onboarding(true);
        }
    }

    pub fn hide_get_started(&mut self, placement: GetStartedPlacement) {
        let ui = &mut self.onboarding;
        if let Some(status) = &mut ui.status {
            status.show = false;
        }
        // A check already on its way would bring it back.
        ui.seq += 1;
        ui.in_flight = false;
        ui.again = false;
        ui.checking = false;
        self.set_onboarding_dismissed(
            true,
            match placement {
                GetStartedPlacement::Docked => "hide:docked",
                GetStartedPlacement::Phone | GetStartedPlacement::Projects => "hide:phone",
            },
        );
    }

    pub fn restore_get_started(&mut self) {
        self.set_get_started_collapsed(false);
        self.set_onboarding_dismissed(false, "restore");
    }

    /// Pulses the button that starts an agent.
    pub fn point_at_launch(&mut self) {
        self.onboarding.pointing = Brief::Starting;
    }

    /// A checklist part-way through, for scenes.
    pub fn demo_get_started(&mut self) {
        use patterm_protocol::harnesses::HarnessId;
        use patterm_protocol::onboarding::OnboardingSteps;

        let harness = |id: HarnessId, version: Option<&str>| OnboardingHarness {
            harness: id,
            name: id.label().into(),
            installed: version.is_some(),
            version: version.map(Into::into),
            sign_in: version.map(|_| HarnessSignIn::SignedOut),
            sign_in_optional: id == HarnessId::OpenCode,
            sign_in_command: version.map(|_| format!("{} login", id.as_str())),
            install_url: Some("https://example.com/install".into()),
        };
        self.onboarding.apply(OnboardingStatus {
            show: true,
            dismissed: false,
            completed: false,
            steps: OnboardingSteps {
                install: true,
                sign_in: false,
                project: false,
                start: false,
            },
            harnesses: vec![
                harness(HarnessId::Claude, Some("2.1.4")),
                harness(HarnessId::Codex, None),
                harness(HarnessId::OpenCode, Some("1.0.9")),
                harness(HarnessId::Agy, None),
            ],
        });
    }
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;
    use crate::state::shell::MobileSection;
    use crate::state::{MobileScreen, Tab};

    const PHONE: (f32, f32) = (390.0, 844.0);

    fn status(done: usize) -> Value {
        let step = |n: usize| done >= n;
        json!({
            "show": done < 4, "dismissed": false, "completed": done == 4,
            "steps": {
                "install": step(1), "signIn": step(2), "project": step(3), "start": step(4)
            },
            "harnesses": [
                {
                    "harness": "claude", "name": "Claude Code", "installed": done > 0,
                    "version": "2.1.4", "signIn": "signed_out", "signInOptional": false,
                    "signInCommand": "claude login", "installUrl": "https://example.com"
                },
                {
                    "harness": "opencode", "name": "OpenCode", "installed": true,
                    "version": null, "signIn": "signed_in", "signInOptional": true,
                    "signInCommand": null, "installUrl": null
                },
            ]
        })
    }

    fn reply(app: &mut AppState, kind: &str, ok: bool, value: Option<Value>) {
        let id = format!("onboarding:{}:{kind}", app.onboarding.seq);
        app.onboarding_on_net_reply(&id, ok, value);
    }

    fn rt(state: AppState, size: (f32, f32)) -> Runtime<AppState> {
        let mut rt = Runtime::new(state, crate::views::view, size, Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn find(rt: &Runtime<AppState>, key: &str) -> Option<[f32; 4]> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .map(|e| e.target)
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let [x, y, w, h] = find(rt, key).unwrap_or_else(|| panic!("{key} not shown"));
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        settle(rt);
    }

    fn home(status: Value) -> AppState {
        let mut app = AppState::demo();
        app.tab = Tab::Conversation;
        app.mobile_screen = MobileScreen::Home;
        app.shell.mobile_section = MobileSection::Threads;
        reply(&mut app, "status", true, Some(status));
        app
    }

    #[test]
    fn the_next_step_opens_when_one_is_done_but_a_chosen_one_stays() {
        let mut app = home(status(0));
        assert_eq!(app.onboarding.open_step, Some(Step::Install));
        reply(&mut app, "status", true, Some(status(1)));
        assert_eq!(app.onboarding.open_step, Some(Step::SignIn));
        app.toggle_get_started_step(Step::Start);
        reply(&mut app, "status", true, Some(status(2)));
        assert_eq!(app.onboarding.open_step, Some(Step::Start));
        // A failed check changes nothing.
        reply(&mut app, "status", false, None);
        assert_eq!(app.onboarding.open_step, Some(Step::Start));
        reply(&mut app, "status", true, Some(status(4)));
        assert!(app.onboarding.finished());
        let mut rt = rt(app, (1280.0, 800.0));
        assert!(find(&rt, "get-started-done").is_some() && find(&rt, "get-started").is_none());
        rt.update(|s, tx| {
            s.onboarding_poll(10.0, tx);
            assert!(!s.onboarding_poll(12.4, tx));
            assert!(s.onboarding_poll(12.5, tx));
        });
        settle(&mut rt);
        assert!(find(&rt, "get-started-done").is_none());
    }

    #[test]
    fn signed_in_agents_come_first_and_others_say_how() {
        let status = serde_json::from_value(status(1)).unwrap();
        let lines: Vec<String> = sign_in_lines(&status)
            .iter()
            .map(|l| format!("{}{}{}", l.before, l.command.as_deref().unwrap_or(""), l.after))
            .collect();
        assert_eq!(
            lines,
            [
                "OpenCode is signed in.",
                "Claude Code isn’t signed in. Run claude login in a terminal and sign in."
            ]
        );
    }

    #[test]
    fn it_can_be_hidden_undone_and_reopened_at_both_sizes() {
        for size in [(1280.0, 800.0), PHONE] {
            let phone = size == PHONE;
            let mut rt = rt(home(status(1)), size);
            let [x, y, w, h] = find(&rt, "get-started").expect("shown");
            assert!(x >= 0.0 && y >= 0.0 && x + w <= size.0 && y + h <= size.1);
            let asked = rt.state.onboarding.seq;
            click(&mut rt, "get-started-hide");
            assert!(find(&rt, "get-started").is_none());
            // A check sent before it was hidden doesn't bring it back.
            rt.update(|s, _| {
                let id = format!("onboarding:{asked}:status");
                s.onboarding_on_net_reply(&id, true, Some(status(1)));
                reply(s, if phone { "hide:phone" } else { "hide:docked" }, true, None);
            });
            settle(&mut rt);
            assert!(find(&rt, "get-started").is_none());
            click(&mut rt, "feedback-undo");
            assert!(rt.state.shell.feedback.is_none());

            let mut hidden = status(1);
            hidden["show"] = json!(false);
            hidden["dismissed"] = json!(true);
            rt.update(|s, _| reply(s, "status", true, Some(hidden)));
            if phone {
                rt.update(|s, _| s.open_mobile_section(MobileSection::Context));
            }
            settle(&mut rt);
            rt.state.onboarding.collapsed = true;
            click(
                &mut rt,
                if phone {
                    "ctx-get-started"
                } else {
                    "rail-get-started"
                },
            );
            assert!(!rt.state.onboarding.collapsed);
            rt.update(|s, _| reply(s, "status", true, Some(status(1))));
            settle(&mut rt);
            assert!(find(&rt, "get-started").is_some());
        }
    }

    #[test]
    fn a_check_lost_with_the_connection_is_asked_again() {
        let mut app = home(status(1));
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.check_sign_in_again();
        assert!(app.onboarding.in_flight && app.onboarding.checking);
        app.onboarding_on_connected();
        assert!(!app.onboarding.checking && app.onboarding.shown(), "still on screen");
        app.onboarding_poll(1.0, &mut Tx::default());
        assert!(app.onboarding.in_flight);
    }

    #[test]
    fn a_failed_hide_says_so() {
        let mut app = home(status(1));
        app.hide_get_started(GetStartedPlacement::Docked);
        reply(&mut app, "hide:docked", false, None);
        assert!(matches!(
            &app.shell.feedback,
            Some((Feedback::ActionFailed(said), _)) if said == "Could not hide Get started"
        ));
    }
}
