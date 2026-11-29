// A fake 4-step flow on the progress page, to look at it by hand: cargo run --example page_demo
use opengym_server::page::serve_page;
use opengym_server::steps::{Flow, Step, StepResult};
use std::time::Duration;

fn main() {
    let root = std::env::temp_dir().join(format!("ogs-page-demo-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(".env"), "ORIGIN=http://localhost:8081\n").unwrap();
    let mut tries = 0;
    let steps = vec![
        Step::new("Creating your settings", |_| StepResult::Done(Some("Ports 3001 and 8081".into()))),
        Step::new("Starting the server", |_| StepResult::Done(None)),
        Step::new("Checking for accounts", |c| {
            if c.confirmed() {
                StepResult::Done(None)
            } else {
                StepResult::NeedsUser { message: "Passkeys made so far stop working; you will need to sign up again.".into(), action: "Continue anyway".into() }
            }
        }),
        Step::new("Downloading the exercise pictures from openGym", move |c| {
            for mb in (0..=120).step_by(20) {
                c.detail(format!("{mb} MB downloaded"));
                std::thread::sleep(Duration::from_secs(1));
            }
            tries += 1;
            if tries == 1 { StepResult::Failed("The download from GitHub failed. Check the internet connection and try again.".into()) } else { StepResult::Done(None) }
        }),
    ];
    let flow = Flow::new("Set-up", steps, &root).with_next(|| "Open openGym. Turn on phone access before you sign up.".into());
    flow.run_from(0);
    println!("{}", serve_page(flow, Some(root.join(".env"))).unwrap());
    println!("Ctrl-C to stop.");
    std::thread::sleep(Duration::from_secs(600));
}
