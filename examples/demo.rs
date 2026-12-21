use std::env;
use std::error::Error;
use std::io::{self, BufRead};

use rime_api::{DeployResult, Engine, Traits};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [shared, user, schema] = args.as_slice() else {
        return Err("usage: demo <shared-data-dir> <user-data-dir> <schema-id>".into());
    };
    std::fs::create_dir_all(user)?;
    let mut traits = Traits::new();
    traits.set_shared_data_dir(shared)?;
    traits.set_user_data_dir(user)?;
    traits.set_log_dir(user)?;
    traits.set_app_name("rime.rust-demo")?;

    let mut engine = Engine::new(traits)?;
    let deployed = engine.full_deploy_and_wait();
    print_notifications(&engine);
    if deployed != DeployResult::Success {
        return Err("deployment failed".into());
    }

    let session = engine.create_session()?;
    session.select_schema(schema)?;
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line == "exit" {
            break;
        }
        if line == ":select" {
            session.select_candidate_on_current_page(0);
        } else if line == ":commit" {
            session.commit_composition();
        } else {
            session.simulate_key_sequence(&line)?;
        }
        print_notifications(&engine);
        if let Some(context) = session.context() {
            println!("{:?}", context.menu().candidates);
        }
        if let Some(commit) = session.take_commit() {
            println!("Commit: {}", commit.text());
        }
    }
    session.close()?;
    Ok(())
}

fn print_notifications(engine: &Engine) {
    let notifications = engine.take_notifications();
    if notifications.dropped != 0 {
        eprintln!("{} earlier notifications dropped", notifications.dropped);
    }
    for event in notifications.events {
        eprintln!("{:?} {}: {}", event.session_id, event.kind, event.value);
    }
}
