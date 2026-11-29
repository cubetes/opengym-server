// One step engine for set-up, phone access, upgrade, uninstall and adopt. The terminal, the browser
// page and `status` (through last-flow.json) all show the same state.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub enum StepResult {
    Done(Option<String>),
    NeedsUser { message: String, action: String },
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum StepState {
    Waiting,
    Working { secs: u64 },
    Done(Option<String>),
    NeedsUser { message: String, action: String },
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepView {
    pub title: String,
    pub state: StepState,
    /// What the working step is doing right now, e.g. "120 MB downloaded".
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlowState {
    pub flow: String,
    pub steps: Vec<StepView>,
    pub finished: bool,
    pub next: Option<String>,
}

type Body = Box<dyn FnMut(&Ctx) -> StepResult + Send>;

pub struct Step {
    pub title: String,
    run: Body,
}

impl Step {
    pub fn new(title: impl Into<String>, f: impl FnMut(&Ctx) -> StepResult + Send + 'static) -> Step {
        Step { title: title.into(), run: Box::new(f) }
    }
}

struct Shared {
    state: FlowState,
    started: Option<Instant>,
    confirmed: Vec<bool>,
    file: PathBuf,
}

struct Runner {
    steps: Vec<Step>,
    next: Option<Box<dyn FnMut() -> String + Send>>,
}

pub struct Ctx {
    shared: Arc<Mutex<Shared>>,
    i: usize,
}

impl Ctx {
    pub fn detail(&self, text: impl Into<String>) {
        update(&self.shared, |s| s.state.steps[self.i].detail = Some(text.into()));
    }
    /// True once the user answered this step's question (`Flow::confirm`).
    pub fn confirmed(&self) -> bool {
        self.shared.lock().unwrap().confirmed[self.i]
    }
}

fn snapshot(s: &Shared) -> FlowState {
    let mut st = s.state.clone();
    if let (Some(t), Some(step)) = (s.started, st.steps.iter_mut().find(|x| matches!(x.state, StepState::Working { .. }))) {
        step.state = StepState::Working { secs: t.elapsed().as_secs() };
    }
    st
}

fn update(shared: &Mutex<Shared>, change: impl FnOnce(&mut Shared)) {
    let mut s = shared.lock().unwrap();
    change(&mut s);
    // Only for `status`; a flow never fails over it (the folder may not exist before set-up makes it).
    if let Ok(json) = serde_json::to_vec_pretty(&snapshot(&s)) {
        let tmp = s.file.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &s.file);
        }
    }
}

#[derive(Clone)]
pub struct Flow {
    shared: Arc<Mutex<Shared>>,
    // Held for a whole run: one run at a time, and a second confirm/retry waits, then finds nothing to do.
    runner: Arc<Mutex<Runner>>,
}

impl Flow {
    /// `root` is the app's data folder; every change is written to `root/last-flow.json`.
    pub fn new(name: &str, steps: Vec<Step>, root: &Path) -> Flow {
        let views = steps.iter().map(|s| StepView { title: s.title.clone(), state: StepState::Waiting, detail: None }).collect();
        let shared = Shared {
            state: FlowState { flow: name.into(), steps: views, finished: false, next: None },
            started: None,
            confirmed: vec![false; steps.len()],
            file: root.join("last-flow.json"),
        };
        Flow { shared: Arc::new(Mutex::new(shared)), runner: Arc::new(Mutex::new(Runner { steps, next: None })) }
    }

    /// The closing text, worked out once every step is done (it may name the new address).
    pub fn with_next(self, f: impl FnMut() -> String + Send + 'static) -> Flow {
        self.runner.lock().unwrap().next = Some(Box::new(f));
        self
    }

    pub fn run_from(&self, first: usize) {
        let mut r = self.runner.lock().unwrap();
        self.run(&mut r, first);
    }

    /// Answers the waiting question with yes and goes on from that step.
    pub fn confirm(&self) {
        let mut r = self.runner.lock().unwrap();
        let Some(k) = self.first(|s| matches!(s, StepState::NeedsUser { .. })) else { return };
        self.shared.lock().unwrap().confirmed[k] = true;
        self.run(&mut r, k);
    }

    /// Runs the failed step again and goes on from there; earlier steps are not rerun.
    pub fn retry(&self) {
        let mut r = self.runner.lock().unwrap();
        if let Some(k) = self.first(|s| matches!(s, StepState::Failed(_))) {
            self.run(&mut r, k);
        }
    }

    pub fn state(&self) -> FlowState {
        snapshot(&self.shared.lock().unwrap())
    }

    fn first(&self, f: impl Fn(&StepState) -> bool) -> Option<usize> {
        self.shared.lock().unwrap().state.steps.iter().position(|s| f(&s.state))
    }

    fn run(&self, r: &mut Runner, first: usize) {
        for k in first..r.steps.len() {
            update(&self.shared, |s| {
                s.state.steps[k] = StepView { title: s.state.steps[k].title.clone(), state: StepState::Working { secs: 0 }, detail: None };
                s.started = Some(Instant::now());
            });
            let ctx = Ctx { shared: self.shared.clone(), i: k };
            let body = &mut r.steps[k].run;
            // A bug in one step must not leave the flow "working" for ever.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(&ctx)))
                .unwrap_or_else(|_| StepResult::Failed("Something went wrong inside openGym Server. Try again; the log may say more.".into()));
            let (state, go_on) = match result {
                StepResult::Done(d) => (StepState::Done(d), true),
                StepResult::NeedsUser { message, action } => (StepState::NeedsUser { message, action }, false),
                StepResult::Failed(m) => (StepState::Failed(m), false),
            };
            let last = go_on && k + 1 == r.steps.len();
            let next = if last { r.next.as_mut().map(|f| f()) } else { None };
            // One update: a reader never sees every step done but the flow not finished.
            update(&self.shared, |s| {
                s.state.steps[k].state = state;
                s.state.steps[k].detail = None;
                s.started = None;
                if last && s.state.steps.iter().all(|v| matches!(v.state, StepState::Done(_))) {
                    s.state.finished = true;
                    s.state.next = next;
                }
            });
            if !go_on {
                return;
            }
        }
    }
}

fn took(secs: u64) -> String {
    if secs >= 60 { format!("{}m{}s", secs / 60, secs % 60) } else { format!("{secs}s") }
}

/// Runs the flow with numbered lines on stdout. 0 = finished; 1 = a step failed, or a question
/// needs an answer and `assume_yes` is off.
pub fn run_in_terminal(flow: &Flow, assume_yes: bool) -> i32 {
    let f = flow.clone();
    let mut job = std::thread::spawn(move || f.run_from(0));
    let n = flow.state().steps.len();
    let (mut k, mut header, mut t0) = (0, false, Instant::now());
    let (mut asked, mut last_detail, mut detail_at): (Option<usize>, Option<String>, Option<Instant>) = (None, None, None);
    loop {
        let ended = job.is_finished(); // read before the state, so the final state is seen
        let st = flow.state();
        while k < n {
            let step = &st.steps[k];
            if matches!(step.state, StepState::Waiting) {
                break;
            }
            if !header {
                println!("[{}/{n}] {}", k + 1, step.title);
                (header, t0, last_detail) = (true, Instant::now(), None);
            }
            match &step.state {
                StepState::Waiting => unreachable!(),
                StepState::Working { .. } => {
                    // The live line, at most every 5 s ("120 MB downloaded" changes every second).
                    if step.detail.is_some() && step.detail != last_detail && detail_at.is_none_or(|t| t.elapsed().as_secs() >= 5) {
                        println!("      {}", step.detail.as_deref().unwrap_or_default());
                        (last_detail, detail_at) = (step.detail.clone(), Some(Instant::now()));
                    }
                    break;
                }
                StepState::Done(d) => {
                    let d = d.as_deref().map(|d| format!(" · {d}")).unwrap_or_default();
                    println!("      done in {}{d}", took(t0.elapsed().as_secs()));
                    (k, header) = (k + 1, false);
                }
                StepState::NeedsUser { message, action } => {
                    if asked == Some(k) {
                        if !ended {
                            break; // the yes is still being handled
                        }
                        println!("      ✕ It still needs you after \"{action}\": {message}");
                        return 1;
                    }
                    println!("      ✋ {message}");
                    if !assume_yes {
                        println!("      Run the command again with --yes to answer \"{action}\".");
                        return 1;
                    }
                    println!("      → {action} (--yes)");
                    asked = Some(k);
                    let f = flow.clone();
                    job = std::thread::spawn(move || f.confirm());
                    break;
                }
                StepState::Failed(m) => {
                    println!("      ✕ {m}");
                    return 1;
                }
            }
        }
        if k == n && st.finished {
            if let Some(next) = st.next {
                println!("{next}");
            }
            return 0;
        }
        if ended && asked != Some(k) && k < n {
            return 1; // the run ended without a result for this step; never wait for ever
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    fn root(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ogs-steps-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn done(title: &str) -> Step {
        Step::new(title, |_| StepResult::Done(None))
    }

    fn kinds(f: &Flow) -> Vec<&'static str> {
        f.state()
            .steps
            .iter()
            .map(|s| match s.state {
                StepState::Waiting => "waiting",
                StepState::Working { .. } => "working",
                StepState::Done(_) => "done",
                StepState::NeedsUser { .. } => "needs_user",
                StepState::Failed(_) => "failed",
            })
            .collect()
    }

    #[test]
    fn runs_in_order() {
        let r = root("order");
        let order = Arc::new(Mutex::new(Vec::new()));
        let steps = (0..3)
            .map(|i| {
                let o = order.clone();
                Step::new(format!("step {i}"), move |_| {
                    o.lock().unwrap().push(i);
                    StepResult::Done(Some(format!("ok {i}")))
                })
            })
            .collect();
        let f = Flow::new("test", steps, &r).with_next(|| "Open openGym.".into());
        assert_eq!(kinds(&f), ["waiting"; 3]);
        f.run_from(0);
        assert_eq!(*order.lock().unwrap(), [0, 1, 2]);
        let s = f.state();
        assert!(s.finished);
        assert_eq!(s.next.as_deref(), Some("Open openGym."));
        assert_eq!(s.steps[1].state, StepState::Done(Some("ok 1".into())));
        assert_eq!(s.steps[2].title, "step 2");
    }

    #[test]
    fn stops_at_failure_then_retry_resumes_there() {
        let r = root("retry");
        let (first, second) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (a, b) = (first.clone(), second.clone());
        let steps = vec![
            Step::new("one", move |_| {
                a.fetch_add(1, Ordering::SeqCst);
                StepResult::Done(None)
            }),
            Step::new("two", move |_| {
                if b.fetch_add(1, Ordering::SeqCst) == 0 { StepResult::Failed("No internet".into()) } else { StepResult::Done(None) }
            }),
            done("three"),
        ];
        let f = Flow::new("test", steps, &r);
        f.run_from(0);
        assert_eq!(kinds(&f), ["done", "failed", "waiting"]);
        assert_eq!(f.state().steps[1].state, StepState::Failed("No internet".into()));
        assert!(!f.state().finished);
        assert_eq!(f.state().next, None);
        f.retry();
        assert_eq!(kinds(&f), ["done"; 3]);
        assert!(f.state().finished);
        assert_eq!((first.load(Ordering::SeqCst), second.load(Ordering::SeqCst)), (1, 2));
        f.retry(); // nothing failed: nothing runs again
        assert_eq!(first.load(Ordering::SeqCst) + second.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn needs_user_then_confirm() {
        let r = root("confirm");
        let steps = vec![
            Step::new("ask", |c| {
                if c.confirmed() { StepResult::Done(None) } else { StepResult::NeedsUser { message: "Passkeys stop working.".into(), action: "Continue anyway".into() } }
            }),
            done("after"),
        ];
        let f = Flow::new("test", steps, &r);
        f.run_from(0);
        assert_eq!(f.state().steps[0].state, StepState::NeedsUser { message: "Passkeys stop working.".into(), action: "Continue anyway".into() });
        assert_eq!(kinds(&f), ["needs_user", "waiting"]);
        f.retry(); // retry is for failures, not questions
        assert_eq!(kinds(&f), ["needs_user", "waiting"]);
        f.confirm();
        assert_eq!(kinds(&f), ["done", "done"]);
        assert!(f.state().finished);
    }

    #[test]
    fn detail_is_live() {
        let r = root("detail");
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let (seen_tx, seen_rx) = mpsc::channel::<()>();
        let steps = vec![Step::new("download", move |c| {
            c.detail("5 MB downloaded");
            seen_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            StepResult::Done(None)
        })];
        let f = Flow::new("test", steps, &r);
        let g = f.clone();
        let job = std::thread::spawn(move || g.run_from(0));
        seen_rx.recv().unwrap();
        let s = f.state();
        assert!(matches!(s.steps[0].state, StepState::Working { .. }));
        assert_eq!(s.steps[0].detail.as_deref(), Some("5 MB downloaded"));
        go_tx.send(()).unwrap();
        job.join().unwrap();
        assert_eq!(f.state().steps[0].detail, None);
        assert!(f.state().finished);
    }

    #[test]
    fn last_flow_written() {
        let r = root("file");
        let f = Flow::new("setup", vec![done("a"), done("b")], &r).with_next(|| "Next.".into());
        f.run_from(0);
        let text = std::fs::read_to_string(r.join("last-flow.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["flow"], "setup");
        assert_eq!(v["finished"], true);
        assert_eq!(v["next"], "Next.");
        assert_eq!(v["steps"][1]["title"], "b");
        assert_eq!(v["steps"][1]["state"]["kind"], "done");
        let back: FlowState = serde_json::from_str(&text).unwrap();
        assert_eq!(back, f.state());
        // An unfinished flow is on disk too, so `status` can say where it stopped.
        let g = Flow::new("phone", vec![done("a"), Step::new("b", |_| StepResult::Failed("x".into()))], &r);
        g.run_from(0);
        let back: FlowState = serde_json::from_str(&std::fs::read_to_string(r.join("last-flow.json")).unwrap()).unwrap();
        assert!(!back.finished);
        assert_eq!(back.steps[1].state, StepState::Failed("x".into()));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn a_panicking_step_fails() {
        let r = root("panic");
        let f = Flow::new("test", vec![Step::new("boom", |_| panic!("bug")), done("after")], &r);
        f.run_from(0);
        assert_eq!(kinds(&f), ["failed", "waiting"]);
    }

    #[test]
    fn terminal_exit_codes() {
        let r = root("terminal");
        assert_eq!(run_in_terminal(&Flow::new("t", vec![done("a"), done("b")], &r).with_next(|| "Bye.".into()), false), 0);
        let fail = Flow::new("t", vec![done("a"), Step::new("b", |_| StepResult::Failed("No.".into())), done("c")], &r);
        assert_eq!(run_in_terminal(&fail, false), 1);
        assert_eq!(kinds(&fail), ["done", "failed", "waiting"]);
        let ask = || Step::new("ask", |c| if c.confirmed() { StepResult::Done(None) } else { StepResult::NeedsUser { message: "Sure?".into(), action: "Yes".into() } });
        assert_eq!(run_in_terminal(&Flow::new("t", vec![ask(), done("b")], &r), false), 1);
        let yes = Flow::new("t", vec![ask(), done("b")], &r);
        assert_eq!(run_in_terminal(&yes, true), 0);
        assert!(yes.state().finished);
        // A step that keeps asking after a yes must not loop forever.
        let stubborn = Flow::new("t", vec![Step::new("ask", |_| StepResult::NeedsUser { message: "Sure?".into(), action: "Yes".into() })], &r);
        assert_eq!(run_in_terminal(&stubborn, true), 1);
    }
}
