use std::env;
use std::error::Error;
use std::io::{self, BufRead};

use rime_api::{DeployResult, Engine, PageDirection, Session, Traits};

type DemoResult<T> = Result<T, Box<dyn Error>>;

const HELP: &str = "\
Enter a key sequence, or use one of these commands:
  print schema list             List schemas and show the active one
  select schema ID              Switch the active schema
  set option NAME | !NAME        Enable or disable an option
  print candidate list          List all candidates for the current menu
  select candidate N            Select candidate N on the current page
  :select [N]                   Same as above; defaults to 1
  :candidates START COUNT       Read a range across pages
  :choose N                     Select by full-list index
  :page next | prev             Move the highlight by one page
  :commit                       Commit the current composition
  :help                         Show this help
  exit                          Quit
Candidate numbers start at 1.";

fn main() -> DemoResult<()> {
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
    println!("Type :help for commands, or enter a key sequence.");
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim() == "exit" {
            break;
        }
        match execute(&line, &engine, &session) {
            Ok(true) => print_state(&session),
            Ok(false) => {}
            Err(error) => eprintln!("Error: {error}"),
        }
        print_notifications(&engine);
    }
    session.close()?;
    Ok(())
}

// Report state only for commands that change the session. Read-only commands
// must not consume a pending commit just to print their own result.
fn execute(line: &str, engine: &Engine, session: &Session<'_>) -> DemoResult<bool> {
    let words: Vec<_> = line.split_whitespace().collect();
    match words.as_slice() {
        [] => return Ok(false),
        [":help"] => {
            println!("{HELP}");
            return Ok(false);
        }
        ["print", "schema", "list"] => {
            for schema in engine.schemas()? {
                println!("{} [{}]", schema.name, schema.id);
            }
            println!("Current schema: [{}]", session.status()?.schema_id());
            return Ok(false);
        }
        ["select", "schema", id] => session.select_schema(id)?,
        ["set", "option", option] => {
            let (name, enabled) = option
                .strip_prefix('!')
                .map_or((*option, true), |name| (name, false));
            if name.is_empty() {
                return Err("option name cannot be empty".into());
            }
            session.set_option(name, enabled)?;
            println!(
                "{name}: {}",
                if session.option(name)? { "on" } else { "off" }
            );
        }
        ["print", "candidate", "list"] => {
            // Use bounded snapshots rather than holding one copy of the entire menu.
            const BATCH: usize = 64;
            let mut start = 0;
            loop {
                let count = print_candidates(session, start, BATCH)?;
                if start == 0 && count == 0 {
                    println!("No candidates.");
                }
                if count < BATCH {
                    break;
                }
                start += count;
            }
            return Ok(false);
        }
        [":candidates", start, count] => {
            let count = count
                .parse::<usize>()
                .map_err(|_| "invalid candidate count")?;
            if count == 0 {
                return Err("candidate count must be positive".into());
            }
            if print_candidates(session, candidate_index(start)?, count)? == 0 {
                println!("No candidates in that range.");
            }
            return Ok(false);
        }
        [":select"] => select_on_page(session, 0)?,
        [":select", number] | ["select", "candidate", number] => {
            select_on_page(session, candidate_index(number)?)?;
        }
        [":choose", number] => {
            if !session.select_candidate(candidate_index(number)?) {
                return Err(format!("cannot select candidate {number} from the full list").into());
            }
        }
        [":page", direction] => {
            let direction = match *direction {
                "next" => PageDirection::Next,
                "prev" => PageDirection::Previous,
                _ => return Err("usage: :page next | prev".into()),
            };
            if !session.move_highlight_by_page(direction) {
                println!("Highlight did not move.");
            }
        }
        [":commit"] => {
            if !session.commit_composition() {
                println!("Nothing to commit.");
            }
        }
        [command, ..] if command.starts_with(':') => {
            return Err("unknown command or invalid arguments; try :help".into());
        }
        ["print", "schema" | "candidate", ..]
        | ["select", "schema" | "candidate", ..]
        | ["set", "option", ..] => return Err("invalid arguments; try :help".into()),
        _ => session.simulate_key_sequence(line)?,
    }
    Ok(true)
}

fn candidate_index(number: &str) -> DemoResult<usize> {
    number
        .parse::<usize>()
        .ok()
        .and_then(|value| value.checked_sub(1))
        .ok_or_else(|| "expected a positive candidate number".into())
}

fn select_on_page(session: &Session<'_>, index: usize) -> DemoResult<()> {
    if !session.select_candidate_on_current_page(index) {
        return Err(format!("cannot select candidate {} on this page", index + 1).into());
    }
    Ok(())
}

fn print_candidates(session: &Session<'_>, start: usize, limit: usize) -> DemoResult<usize> {
    let candidates = session.candidates(start, limit)?;
    for (offset, candidate) in candidates.iter().enumerate() {
        print_candidate(
            start + offset + 1,
            &candidate.text,
            candidate.comment.as_deref(),
            false,
        );
    }
    Ok(candidates.len())
}

fn print_candidate(number: usize, text: &str, comment: Option<&str>, highlighted: bool) {
    let marker = if highlighted { ">" } else { " " };
    print!("{marker} {number}. {text}");
    if let Some(comment) = comment.filter(|text| !text.is_empty()) {
        print!(" ({comment})");
    }
    println!();
}

fn print_state(session: &Session<'_>) {
    if let Some(commit) = session.take_commit() {
        println!("Commit: {}", commit.text());
    }
    if let Ok(status) = session.status() {
        let mode = if status.is_ascii_mode {
            "ASCII"
        } else {
            "native"
        };
        println!("{} [{}] ({mode})", status.schema_name(), status.schema_id());
    }
    if let Some(context) = session.context() {
        let composition = context.composition();
        if let Some(preedit) = composition.preedit.filter(|text| !text.is_empty()) {
            println!(
                "Preedit: {preedit} (caret byte {}, selection bytes {}..{})",
                composition.cursor_pos, composition.sel_start, composition.sel_end
            );
        }
        let menu = context.menu();
        if !menu.candidates.is_empty() {
            let last = if menu.is_last_page { ", last" } else { "" };
            println!("Page {} (size {}{last})", menu.page_no + 1, menu.page_size);
            for (index, candidate) in menu.candidates.iter().enumerate() {
                print_candidate(
                    index + 1,
                    &candidate.text,
                    candidate.comment.as_deref(),
                    index == menu.highlighted_candidate_index,
                );
            }
        }
    }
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
