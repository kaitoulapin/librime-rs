#[path = "support/native_logs.rs"]
mod native_logs;

use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rime_api::{
    DeployResult, Deployer, Engine, InputState, PageDirection, Schema, Traits, errors::Error,
};

const DEFAULT_CONFIG: &str = r#"config_version: "1.0"
schema_list:
  - schema: frontend_test
menu:
  page_size: 3
fixture:
  enabled: true
  number: -42
  ratio: 0.625
  text: "文字☃"
  empty: ""
  empty_map: {}
  empty_list: []
  nested:
    alpha: true
    beta: false
  items: [one, two]
"#;

const SCHEMA: &str = r#"schema:
  schema_id: frontend_test
  name: Frontend Test
  version: "1.0"
switches:
  - name: ascii_mode
    reset: 0
    states: [Local, ASCII]
engine:
  processors: [ascii_composer, speller, selector, navigator, express_editor]
  segmentors: [ascii_segmentor, abc_segmentor, fallback_segmentor]
  translators: [table_translator]
speller:
  alphabet: abcdefghijklmnopqrstuvwxyz
  delimiter: " "
translator:
  dictionary: frontend_test
  enable_user_dict: false
"#;

const DICTIONARY: &str = "---
name: frontend_test
version: '1.0'
sort: original
...
\u{7532}\ta
\u{4e59}\ta
\u{4e19}\ta
\u{4e01}\ta
\u{620a}\ta
\u{5df1}\ta
\u{5e9a}\ta
\u{8f9b}\ta
";

struct TempRoot(PathBuf);

impl TempRoot {
    fn create() -> io::Result<Self> {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rime-api-frontend-{}-{timestamp}",
            std::process::id()
        ));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn deployed_fixture() -> Result<(TempRoot, Engine), Box<dyn std::error::Error>> {
    let root = TempRoot::create()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    fs::create_dir(&shared)?;
    fs::create_dir(&user)?;
    fs::write(shared.join("default.yaml"), DEFAULT_CONFIG)?;
    fs::write(shared.join("frontend_test.schema.yaml"), SCHEMA)?;
    fs::write(shared.join("frontend_test.dict.yaml"), DICTIONARY)?;

    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().expect("UTF-8 test path"))?
        .set_user_data_dir(user.to_str().expect("UTF-8 test path"))?
        .set_modules(&["default"])?;
    let mut engine = Engine::new(traits)?;
    assert_eq!(engine.full_deploy_and_wait(), DeployResult::Success);
    Ok((root, engine))
}

#[test]
fn user_dictionaries_lists_owned_names_from_the_user_directory()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    fs::create_dir(&shared)?;
    fs::create_dir(&user)?;
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().expect("UTF-8 test path"))?
        .set_user_data_dir(user.to_str().expect("UTF-8 test path"))?;
    let engine = Engine::new(traits)?;
    assert!(engine.user_dictionaries()?.is_empty());

    // Native enumeration recognizes the backend's filename suffix without
    // opening the database, so no deployment or LevelDB fixture is needed.
    fs::create_dir(user.join("alpha.userdb"))?;
    fs::create_dir(user.join("詞典.userdb"))?;
    fs::write(user.join("unrelated.yaml"), "")?;
    let mut names = engine.user_dictionaries()?;
    drop(engine);
    names.sort_unstable();
    assert_eq!(names, ["alpha", "詞典"]);
    Ok(())
}

#[test]
fn empty_module_list_rejects_operations_requiring_core_or_dict()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let path = root.0.to_str().expect("UTF-8 test path");
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(path)?
        .set_user_data_dir(path)?
        .set_modules(&[])?;
    let engine = Engine::new(traits)?;
    assert!(matches!(
        engine.user_dictionaries(),
        Err(Error::MissingDictionaryModule)
    ));
    assert!(matches!(engine.schemas(), Err(Error::MissingCoreModule)));
    assert!(matches!(
        engine.create_session(),
        Err(Error::MissingCoreModule)
    ));
    assert!(engine.version()?.is_some());
    Ok(())
}

#[test]
fn session_creation_tracks_core_across_deployment_and_restart()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    fs::create_dir(&shared)?;
    fs::create_dir(&user)?;
    fs::write(shared.join("extra.yaml"), "config_version: '1.0'\n")?;
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(user.to_str().unwrap())?
        .set_modules(&["dict"])?;
    let mut runtime = rime_api::EngineRuntime::prepare(traits, false)?;
    runtime.start();
    assert!(matches!(
        runtime.runtime_ref()?.create_session_id(),
        Err(Error::MissingCoreModule)
    ));
    assert!(runtime.deploy_config_file("extra.yaml", "config_version")?);
    runtime.runtime_ref()?.create_session_id()?;
    runtime.stop();
    runtime.start();
    assert!(matches!(
        runtime.runtime_ref()?.create_session_id(),
        Err(Error::MissingCoreModule)
    ));
    runtime.maintenance_and_wait(false)?;
    runtime.runtime_ref()?.create_session_id()?;
    Ok(())
}

#[test]
fn prepared_runtime_can_restart_and_capture_option_labels() -> Result<(), Box<dyn std::error::Error>>
{
    use rime_api::{EngineRuntime, MaintenanceOutcome};
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    fs::create_dir(&shared)?;
    fs::create_dir(&user)?;
    fs::write(shared.join("default.yaml"), DEFAULT_CONFIG)?;
    fs::write(shared.join("frontend_test.schema.yaml"), SCHEMA)?;
    fs::write(shared.join("frontend_test.dict.yaml"), DICTIONARY)?;
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(user.to_str().unwrap())?
        .set_modules(&["default"])?;
    let mut runtime = EngineRuntime::prepare(traits, true)?;
    assert!(!runtime.is_running());
    assert!(matches!(
        runtime.maintenance_and_wait(false),
        Err(Error::EngineNotRunning)
    ));
    assert!(matches!(
        Engine::new(Traits::new()),
        Err(Error::EngineAlreadyRunning)
    ));
    runtime.start();
    runtime.start(); // no duplicate initialization or notification handler
    assert!(runtime.is_running());
    assert_eq!(
        runtime.maintenance_and_wait(true)?,
        MaintenanceOutcome::Completed(Some(DeployResult::Success))
    );
    runtime.take_detailed_notifications();
    let access = runtime.runtime_ref()?;
    let id = access.create_session_id()?;
    assert!(access.find_session(id)?);
    access.select_schema_cstr(id, c"frontend_test")?;
    runtime.take_detailed_notifications();
    access.set_option_cstr(id, c"ascii_mode", true)?;
    assert!(access.option_cstr(id, c"ascii_mode")?);
    access.set_option_cstr(id, c"ascii_mode", false)?;
    assert!(!access.option_cstr(id, c"ascii_mode")?);
    let events = runtime.take_detailed_notifications();
    let ascii_events = events
        .events
        .iter()
        .filter(|detail| {
            detail.event.kind == "option" && detail.event.value.ends_with("ascii_mode")
        })
        .collect::<Vec<_>>();
    assert_eq!(ascii_events.len(), 2);
    assert!(
        ascii_events
            .iter()
            .all(|event| event.event.session_id == Some(id))
    );
    assert_eq!(ascii_events[0].event.value, "ascii_mode");
    assert_eq!(ascii_events[0].state_label.as_deref(), Some("ASCII"));
    assert_eq!(ascii_events[1].event.value, "!ascii_mode");
    assert_eq!(ascii_events[1].state_label.as_deref(), Some("Local"));
    assert!(runtime.take_notifications().events.is_empty());
    runtime.stop();
    runtime.stop();
    assert!(!runtime.is_running());
    assert!(matches!(
        runtime.runtime_ref(),
        Err(Error::EngineNotRunning)
    ));
    runtime.start();
    assert!(runtime.is_running());
    // Check before creating a new session, which may reuse a native address.
    let access = runtime.runtime_ref()?;
    assert!(!access.find_session(id)?);
    let next = access.create_session_id()?;
    assert_ne!(id, next);
    assert!(!access.find_session(id)?);
    assert!(!access.destroy_session(id)?);
    assert!(access.find_session(next)?);
    access.select_schema_cstr(next, c"frontend_test")?;
    assert_eq!(
        access.current_schema_id(next)?.as_deref(),
        Some("frontend_test")
    );
    assert_eq!(access.current_schema_id(id)?, None);
    assert_eq!(
        access.process_key(
            next,
            rime_api::KeyEvent {
                key_code: i32::from(b'a'),
                modifiers: 0
            }
        )?,
        rime_api::KeyStatus::Accept
    );
    let context = access.context(next)?.expect("composition");
    assert_eq!(context.composition_view().preedit.unwrap().as_c_str(), c"a");
    assert_eq!(
        context.menu_info().num_candidates,
        context.menu().num_candidates
    );
    let candidate = context.candidate_at(0).expect("first candidate");
    assert!(
        context
            .candidate_at(context.menu_info().num_candidates)
            .is_none()
    );
    let text = candidate.text.unwrap().as_c_str().to_owned();
    let status = access.status(next)?.unwrap();
    assert!(status.is_composing);
    assert_eq!(
        status.schema_id_view().unwrap().as_c_str(),
        c"frontend_test"
    );
    assert!(access.select_candidate_on_current_page(next, 0)?);
    let commit = access.take_commit(next)?.expect("commit");
    assert_eq!(commit.text_view().unwrap().as_c_str(), text.as_c_str());
    assert!(access.take_commit(next)?.is_none());
    assert!(access.destroy_session(next)?);
    assert_eq!(access.current_schema_id(next)?, None);
    assert!(!access.find_session(next)?);
    // Native snapshots own their allocations even after the session closes.
    assert_eq!(candidate.text.unwrap().as_c_str(), text.as_c_str());
    drop((commit, status, context));
    assert!(matches!(
        runtime.maintenance_and_wait(false)?,
        MaintenanceOutcome::NotStarted | MaintenanceOutcome::Completed(Some(DeployResult::Success))
    ));
    drop(runtime);
    let _next = Engine::new(Traits::new())?;
    Ok(())
}

#[test]
fn reads_deployed_configuration_and_session_properties() -> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let (_root, engine) = deployed_fixture()?;
    let config = engine.open_config("default")?.expect("deployed default");
    let installation = engine.open_user_config("installation")?.unwrap();
    assert!(!installation.string("installation_id")?.unwrap().is_empty());
    for bad_id in ["", ".", "..", "../default", r"..\default", "C:default"] {
        assert!(matches!(
            engine.open_user_config(bad_id),
            Err(Error::InvalidUserConfigId)
        ));
    }
    assert!(matches!(
        engine.open_user_config("bad\0id"),
        Err(Error::CStringNul(_))
    ));
    drop(installation);
    assert_eq!(config.integer("menu/page_size")?, Some(3));
    assert_eq!(config.boolean("fixture/enabled")?, Some(true));
    assert_eq!(config.integer("fixture/number")?, Some(-42));
    assert_eq!(config.double("fixture/ratio")?, Some(0.625));
    assert_eq!(config.double_cstr(c"fixture/ratio")?, Some(0.625));
    assert_eq!(config.double("fixture/text")?, None);
    assert_eq!(config.double("fixture/missing")?, None);
    assert!(matches!(
        config.double("bad\0key"),
        Err(Error::CStringNul(_))
    ));
    assert_eq!(config.string("fixture/text")?.as_deref(), Some("文字☃"));
    assert_eq!(config.string("fixture/empty")?.as_deref(), Some(""));
    assert_eq!(config.string("fixture/missing")?, None);
    assert_eq!(config.integer("fixture/text")?, None);
    assert_eq!(config.boolean("fixture/missing")?, None);
    assert!(config.is_map("fixture")?);
    assert!(config.is_map("fixture/empty_map")?);
    assert_eq!(config.map_entries("fixture/empty_map")?, Some(vec![]));
    assert_eq!(config.map_entries("fixture/number")?, None);
    let entries = config.map_entries("fixture/nested")?.unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|e| (e.key.as_deref(), e.path.as_str()))
            .collect::<Vec<_>>(),
        [
            (Some("alpha"), "fixture/nested/alpha"),
            (Some("beta"), "fixture/nested/beta")
        ]
    );
    assert!(config.is_list("fixture/items")?);
    assert!(config.is_list_cstr(c"fixture/empty_list")?);
    assert!(!config.is_list("fixture/empty_map")?);
    assert!(!config.is_list("fixture/missing")?);
    assert_eq!(config.list_size("fixture/items")?, Some(2));
    assert_eq!(config.list_size("fixture/empty_list")?, Some(0));
    assert_eq!(config.list_size("fixture/empty_map")?, None);
    assert_eq!(config.list_size("fixture/missing")?, None);
    assert!(matches!(
        config.list_size("bad\0key"),
        Err(Error::CStringNul(_))
    ));
    let entries = config.list_entries("fixture/items")?.unwrap();
    assert_eq!(
        entries.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        ["fixture/items/@0", "fixture/items/@1"]
    );
    assert_eq!(config.string(&entries[1].path)?.as_deref(), Some("two"));
    assert_eq!(config.list_entries("fixture/missing")?, None);
    assert!(matches!(
        config.string("bad\0path"),
        Err(Error::CStringNul(_))
    ));
    let mut buffer = [0u8; 2];
    assert!(config.string_into(c"fixture/items/@0", &mut buffer)?);
    assert_eq!(&buffer, b"on");
    assert!(matches!(
        config.string_into(c"fixture/text", &mut []),
        Err(Error::EmptyNativeBuffer)
    ));
    let schema = engine
        .open_schema("frontend_test")?
        .expect("deployed schema");
    assert_eq!(
        schema.string("schema/name")?.as_deref(),
        Some("Frontend Test")
    );
    drop(schema);
    drop(config);

    let first = engine.create_session()?;
    let second = engine.create_session()?;
    assert_eq!(first.property("client_app")?, None);
    let long_value = "會話屬性".repeat(200);
    first.set_property("client_app", &long_value)?;
    assert_eq!(
        first.property("client_app")?.as_deref(),
        Some(long_value.as_str())
    );
    assert_eq!(second.property("client_app")?, None);
    first.set_property("client_app", "")?;
    assert_eq!(first.property("client_app")?, None);
    assert!(matches!(
        first.set_property("bad\0name", "value"),
        Err(Error::CStringNul(_))
    ));
    assert!(matches!(
        first.set_property("client_app", "bad\0value"),
        Err(Error::CStringNul(_))
    ));
    assert!(matches!(
        first.property("bad\0name"),
        Err(Error::CStringNul(_))
    ));
    Ok(())
}

#[test]
fn deployed_frontend_controls_work_through_the_safe_api() -> Result<(), Box<dyn std::error::Error>>
{
    let _logs = native_logs::NativeLogCapture::start();
    let (_root, engine) = deployed_fixture()?;
    let schemas = engine.schemas()?;
    let session = engine.create_session()?;
    assert!(session.is_valid());
    session.select_schema(&schemas[0].id)?;
    let active_id = session.current_schema_id()?;
    assert_eq!(
        session.state_label("ascii_mode", true)?.as_deref(),
        Some("ASCII")
    );
    assert_eq!(session.state_label("missing", false)?, None);
    let second = engine.create_session()?;
    second.select_schema(&schemas[0].id)?;
    assert!(!session.option("ascii_mode")?);
    session.set_option("ascii_mode", true)?;
    assert!(session.option("ascii_mode")?);
    assert!(!second.option("ascii_mode")?);
    session.set_option("ascii_mode", false)?;
    assert!(matches!(
        session.set_option("bad\0name", true),
        Err(Error::CStringNul(_))
    ));
    assert!(matches!(
        session.option("bad\0name"),
        Err(Error::CStringNul(_))
    ));
    assert!(!session.option("not_set")?);

    assert!(!session.move_highlight_by_page(PageDirection::Next));
    session.simulate_key_sequence("a")?;
    assert_eq!(session.context().unwrap().menu().page_no, 0);
    assert!(session.highlight_candidate_on_current_page(1));
    assert_eq!(
        session
            .context()
            .unwrap()
            .menu()
            .highlighted_candidate_index,
        1
    );
    assert!(session.take_commit().is_none());
    assert!(!session.highlight_candidate_on_current_page(usize::MAX));

    assert!(session.move_highlight_by_page(PageDirection::Next));
    assert_eq!(session.context().unwrap().menu().page_no, 1);
    assert!(session.move_highlight_by_page(PageDirection::Previous));
    assert_eq!(session.context().unwrap().menu().page_no, 0);

    session.clear_composition();
    assert!(!session.status()?.is_composing);
    assert!(session.take_commit().is_none());
    session.simulate_key_sequence("a")?;
    assert!(session.select_candidate_on_current_page(0));
    assert!(!session.take_commit().unwrap().text().is_empty());

    second.close()?;
    session.close()?;
    drop(engine);
    assert_eq!(active_id, schemas[0].id);
    assert_eq!(
        schemas,
        [Schema {
            id: "frontend_test".into(),
            name: "Frontend Test".into()
        }]
    );
    Ok(())
}

#[test]
fn raw_input_and_byte_caret_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let (_root, engine) = deployed_fixture()?;
    let session = engine.create_session()?;
    session.select_schema("frontend_test")?;
    assert_eq!(
        session.input_state()?,
        InputState {
            text: String::new(),
            caret_byte_offset: 0
        }
    );

    let text = "a\u{00e9}b";
    session.set_input(text)?;
    let snapshot = session.input_state()?;
    assert_eq!(snapshot.text, text);
    assert_eq!(snapshot.caret_byte_offset, text.len());

    session.set_caret_byte_offset(3)?;
    assert_eq!(session.input_state()?.caret_byte_offset, 3);
    for offset in [2, text.len() + 1, usize::MAX] {
        assert!(matches!(
            session.set_caret_byte_offset(offset),
            Err(Error::InvalidCaretOffset { offset: rejected, len }) if rejected == offset && len == text.len()
        ));
    }
    assert_eq!(session.input_state()?.caret_byte_offset, 3);
    assert!(matches!(
        session.set_input("a\0b"),
        Err(Error::CStringNul(_))
    ));
    assert_eq!(session.input_state()?.text, text);

    session.set_caret_byte_offset(0)?;
    assert_eq!(session.input_state()?.caret_byte_offset, 0);
    session.set_input("ab")?;
    assert_eq!(session.input_state()?.caret_byte_offset, 2);

    session.close()?;
    drop(engine);
    assert_eq!(snapshot.text, text);
    assert_eq!(snapshot.caret_byte_offset, text.len());
    Ok(())
}

#[test]
fn candidate_ranges_are_independent_of_menu_and_session() -> Result<(), Box<dyn std::error::Error>>
{
    let _logs = native_logs::NativeLogCapture::start();
    let (_root, engine) = deployed_fixture()?;
    let session = engine.create_session()?;
    session.select_schema("frontend_test")?;
    assert!(session.candidates(0, 3)?.is_empty());

    session.simulate_key_sequence("a")?;
    let all = session.candidates(0, 20)?;
    assert_eq!(all.len(), 8);
    let tail = session.candidates(6, 3)?;
    assert_eq!(tail, all[6..8]);
    assert!(session.candidates(8, 1)?.is_empty());
    assert!(session.candidates(usize::MAX, 0)?.is_empty());
    assert!(matches!(
        session.candidates(i32::MAX as usize, 2),
        Err(Error::InvalidCandidateRange { .. })
    ));
    assert_eq!(session.context().unwrap().menu().page_no, 0);
    assert!(session.take_commit().is_none());

    session.clear_composition();
    assert!(session.candidates(0, 3)?.is_empty());
    session.close()?;
    drop(engine);
    assert_eq!(tail, all[6..8]);
    assert!(!tail[0].text.is_empty());
    Ok(())
}

#[test]
fn global_highlight_only_moves_to_an_existing_candidate() -> Result<(), Box<dyn std::error::Error>>
{
    let _logs = native_logs::NativeLogCapture::start();
    let (_root, engine) = deployed_fixture()?;
    let session = engine.create_session()?;
    session.select_schema("frontend_test")?;
    assert!(!session.highlight_candidate(0)?);
    session.simulate_key_sequence("a")?;
    assert!(session.highlight_candidate(4)?);
    assert!(!session.highlight_candidate(4)?);
    assert!(!session.highlight_candidate(8)?);
    assert!(!session.highlight_candidate(usize::MAX)?);
    let info = session.context().unwrap().menu_info();
    assert_eq!((info.page_no, info.highlighted), (1, 1));
    assert!(session.take_commit().is_none());
    Ok(())
}

#[test]
fn candidate_can_be_selected_from_outside_the_visible_page()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let (_root, engine) = deployed_fixture()?;
    let session = engine.create_session()?;
    session.select_schema("frontend_test")?;
    session.simulate_key_sequence("a")?;

    let context = session.context().expect("active composition");
    assert_eq!(context.menu().page_no, 0);
    assert_eq!(context.menu().candidates.len(), 3);
    drop(context);

    let index = 6;
    let candidates = session.candidates(index, 1)?;
    assert_eq!(candidates.len(), 1);
    assert!(!session.select_candidate(8));
    assert!(session.take_commit().is_none());

    assert!(session.select_candidate(index));
    assert_eq!(
        session.take_commit().expect("committed selection").text(),
        candidates[0].text
    );
    Ok(())
}

#[test]
fn headless_deployer_owns_the_runtime_and_lists_user_dictionaries()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let dir = root.0.to_str().expect("UTF-8 test path");
    let mut traits = Traits::new();
    traits.set_shared_data_dir(dir)?.set_user_data_dir(dir)?;
    let mut deployer = Deployer::new(traits)?;
    assert!(matches!(
        Engine::new(Traits::new()),
        Err(Error::EngineAlreadyRunning)
    ));
    assert!(deployer.user_dictionaries()?.is_empty());
    fs::create_dir(root.0.join("example.userdb"))?;
    assert!(deployer.update_installation());
    assert_eq!(deployer.user_dictionaries()?, ["example"]);
    drop(deployer);
    let mut traits = Traits::new();
    traits.set_shared_data_dir(dir)?.set_user_data_dir(dir)?;
    let engine = Engine::new(traits)?;
    assert_eq!(engine.user_dictionaries()?, ["example"]);
    Ok(())
}

#[test]
fn backup_cannot_use_a_previous_installations_sync_directory()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let first = root.0.join("first");
    let second = root.0.join("second");
    let open = |user: &std::path::Path| {
        let mut traits = Traits::new();
        traits
            .set_shared_data_dir(root.0.to_str().unwrap())?
            .set_user_data_dir(user.to_str().unwrap())?;
        Deployer::new(traits)
    };
    let input = root.0.join("seed.tsv");
    fs::write(&input, "local\ta\t2\n")?;
    let mut deployer = open(&second)?;
    assert!(deployer.update_installation());
    assert_eq!(deployer.import_user_dictionary("seed", &input)?, 1);
    drop(deployer);

    let mut deployer = open(&first)?;
    assert!(deployer.update_installation());
    let wrong_dir = deployer.user_sync_directory()?;
    drop(deployer);

    let mut deployer = open(&second)?;
    assert!(matches!(
        deployer.user_sync_directory(),
        Err(Error::InstallationNotLoaded)
    ));
    assert!(matches!(
        deployer.backup_user_dictionary("seed"),
        Err(Error::InstallationNotLoaded)
    ));
    assert!(!wrong_dir.exists());
    assert!(deployer.update_installation());
    let snapshot = deployer.backup_user_dictionary("seed")?;
    assert!(snapshot.starts_with(&second));
    assert!(fs::read_to_string(snapshot)?.contains("local"));
    Ok(())
}

#[test]
fn headless_deployer_backs_up_a_seeded_dictionary() -> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let user = root.0.join("user");
    let shared = root.0.join("shared");
    let sync = root.0.join("sync");
    fs::create_dir(&user)?;
    fs::create_dir(&shared)?;
    fs::write(
        user.join("installation.yaml"),
        format!(
            "installation_id: test-backup\nsync_dir: '{}'\n",
            sync.display()
        ),
    )?;
    let seed = root.0.join("seed.txt");
    fs::write(&seed, "甲\ta\t3\n乙\tb\t2\n")?;

    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(user.to_str().unwrap())?;
    let mut deployer = Deployer::new(traits)?;
    assert!(deployer.update_installation());

    assert_eq!(deployer.import_user_dictionary("seed", &seed)?, 2);
    let exported = root.0.join("exported.tsv");
    assert_eq!(deployer.export_user_dictionary("seed", &exported)?, 2);

    let snapshot = deployer.backup_user_dictionary("seed")?;
    assert_eq!(snapshot, sync.join("test-backup/seed.userdb.txt"));
    let text = fs::read_to_string(&snapshot)?;
    assert!(text.contains("甲") && text.contains("乙"));
    let restored = root.0.join("restored");
    fs::create_dir(&restored)?;
    drop(deployer);
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(restored.to_str().unwrap())?;
    let mut deployer = Deployer::new(traits)?;
    assert!(deployer.update_installation());
    deployer.restore_user_dictionary(snapshot)?;
    let output = root.0.join("restored.tsv");
    assert_eq!(deployer.export_user_dictionary("seed", &output)?, 2);
    // A restored database has its own installation ID and merge tick.
    let restored_text = fs::read_to_string(output)?;
    let original_text = fs::read_to_string(exported)?;
    assert!(
        restored_text
            .lines()
            .filter(|line| !line.starts_with('#'))
            .eq(original_text.lines().filter(|line| !line.starts_with('#')))
    );
    assert!(matches!(
        deployer.restore_user_dictionary(root.0.join("missing.userdb.txt")),
        Err(Error::UserDictionaryRestoreFailed(_))
    ));
    assert!(matches!(
        deployer.export_user_dictionary("missing", root.0.join("missing.tsv")),
        Err(Error::UserDictionaryExportFailed { .. })
    ));
    assert!(matches!(
        deployer.import_user_dictionary("seed", ""),
        Err(Error::InvalidUserDictionaryPath(_))
    ));
    assert!(matches!(
        deployer.backup_user_dictionary("missing"),
        Err(Error::UserDictionaryBackupFailed(_))
    ));
    assert!(matches!(
        deployer.backup_user_dictionary("../seed"),
        Err(Error::InvalidUserDictionaryId(_))
    ));
    Ok(())
}

#[test]
fn headless_deployer_builds_one_schema_then_all_shared_schemas()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    fs::create_dir(&shared)?;
    fs::create_dir(&user)?;
    let first = shared.join("frontend_test.schema.yaml");
    fs::write(shared.join("default.yaml"), DEFAULT_CONFIG)?;
    fs::write(&first, SCHEMA)?;
    fs::write(shared.join("frontend_test.dict.yaml"), DICTIONARY)?;
    fs::write(
        shared.join("extra.schema.yaml"),
        "schema:\n  schema_id: extra\n  name: Extra\n  version: '1.0'\n",
    )?;
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(user.to_str().unwrap())?;
    let mut deployer = Deployer::new(traits)?;
    assert!(matches!(
        deployer.deploy_schema("bad\0.schema.yaml"),
        Err(Error::CStringNul(_))
    ));
    let missing = shared.join("missing.schema.yaml");
    assert!(!deployer.deploy_schema(missing.to_str().unwrap())?);
    assert!(deployer.deploy_schema(first.to_str().unwrap())?);
    assert!(user.join("build/frontend_test.schema.yaml").is_file());
    assert!(!user.join("build/extra.schema.yaml").exists());
    assert!(deployer.prebuild_all_schemas()?);
    assert!(user.join("build/extra.schema.yaml").is_file());
    Ok(())
}

#[test]
fn headless_deployer_builds_workspace_and_deploys_frontend_config()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    fs::create_dir(&shared)?;
    fs::create_dir(&user)?;
    fs::write(
        shared.join("default.yaml"),
        format!("{DEFAULT_CONFIG}switcher:\n  hotkeys: [Control+grave, F4]\n"),
    )?;
    fs::write(shared.join("frontend_test.schema.yaml"), SCHEMA)?;
    fs::write(shared.join("frontend_test.dict.yaml"), DICTIONARY)?;
    fs::write(
        shared.join("weasel.yaml"),
        "config_version: '1.0'\nstyle:\n  font_point: 12\n",
    )?;
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(user.to_str().unwrap())?;
    let mut deployer = Deployer::new(traits)?;
    assert!(deployer.deploy_workspace()?);
    assert!(deployer.user_id()?.is_some_and(|id| !id.is_empty()));
    assert!(deployer.user_sync_directory()?.starts_with(&user));
    assert!(deployer.deploy_config_file("weasel.yaml", "config_version")?);
    let config = user.join("build/weasel.yaml");
    assert!(fs::read_to_string(&config)?.contains("font_point: 12"));
    assert!(user.join("build/frontend_test.schema.yaml").is_file());

    let details = deployer.switcher_details()?;
    assert_eq!(details.enabled, ["frontend_test"]);
    assert_eq!(details.hotkeys.as_deref(), Some("Control+grave, F4"));
    assert_eq!(details.available.len(), 1);
    assert_eq!(details.available[0].schema.id, "frontend_test");
    assert_eq!(details.available[0].author, None);
    assert_eq!(details.available[0].description, None);
    fs::write(
        shared.join("metadata.schema.yaml"),
        "schema:\n  schema_id: metadata\n  name: Metadata\n  author: [First, Second]\n  description: 'Introduction'\n",
    )?;
    let details = deployer.switcher_details()?;
    let metadata = details
        .available
        .iter()
        .find(|item| item.schema.id == "metadata")
        .unwrap();
    assert_eq!(metadata.author.as_deref(), Some("First\nSecond"));
    assert_eq!(metadata.description.as_deref(), Some("Introduction"));
    let sources = deployer.schema_sources()?;
    let selection = deployer.switcher_schemas()?;
    assert_eq!(selection.enabled, ["frontend_test"]);
    assert_eq!(sources.len(), selection.available.len());
    for invalid in [
        vec![],
        vec![String::from("missing")],
        vec![String::from("metadata"), String::from("metadata")],
    ] {
        assert!(matches!(
            deployer.save_switcher_schemas(&invalid),
            Err(Error::InvalidSchemaSelection(_))
        ));
    }
    assert!(!user.join("default.custom.yaml").exists());
    deployer.save_switcher_schemas(&selection.enabled)?;
    assert!(fs::read_to_string(user.join("default.custom.yaml"))?.contains("frontend_test"));

    // A second command opens a fresh runtime and sees a newer source.
    drop(deployer);
    let source = sources
        .iter()
        .find(|s| s.schema.id == "frontend_test")
        .unwrap();
    assert_eq!(source.version.as_deref(), Some("1.0"));
    assert_eq!(
        source.file_path,
        Some(shared.join("frontend_test.schema.yaml"))
    );
    let extra = sources.iter().find(|s| s.schema.id == "metadata").unwrap();
    assert_eq!(extra.version, None);
    assert_eq!(extra.file_path, Some(shared.join("metadata.schema.yaml")));
    fs::write(
        shared.join("weasel.yaml"),
        "config_version: '1.1'\nstyle:\n  font_point: 18\n",
    )?;
    let file = fs::File::options()
        .write(true)
        .open(shared.join("weasel.yaml"))?;
    file.set_times(
        fs::FileTimes::new().set_modified(SystemTime::now() + std::time::Duration::from_secs(2)),
    )?;
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(user.to_str().unwrap())?;
    let mut deployer = Deployer::new(traits)?;
    assert!(deployer.deploy_workspace()?);
    assert!(deployer.deploy_config_file("weasel.yaml", "config_version")?);
    assert!(fs::read_to_string(config)?.contains("font_point: 18"));
    assert!(matches!(
        deployer.deploy_config_file("bad\0.yaml", "config_version"),
        Err(Error::CStringNul(_))
    ));
    Ok(())
}

#[test]
fn headless_deployer_waits_until_user_data_snapshot_exists()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    fs::create_dir(&shared)?;
    fs::create_dir(&user)?;
    fs::write(
        user.join("installation.yaml"),
        "installation_id: api-sync-test\nbackup_config_files: false\n",
    )?;
    let input = root.0.join("input.tsv");
    fs::write(&input, "local\ta\t2\n")?;
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(user.to_str().unwrap())?;
    let mut deployer = Deployer::new(traits)?;
    assert_eq!(deployer.user_id()?, None);
    assert_eq!(deployer.sync_dir()?, None);
    let dirs = deployer.data_dirs()?;
    assert_eq!(dirs.shared, shared);
    assert_eq!(dirs.user, user);
    assert_eq!(dirs.staging, user.join("build"));
    assert_eq!(dirs.prebuilt, shared.join("build"));
    assert!(deployer.update_installation());
    assert_eq!(deployer.sync_dir()?, Some(user.join("sync")));
    assert_eq!(deployer.user_id()?.as_deref(), Some("api-sync-test"));
    assert_eq!(deployer.import_user_dictionary("seed", &input)?, 1);
    let snapshot = user.join("sync/api-sync-test/seed.userdb.txt");
    assert_eq!(
        deployer.user_sync_directory()?,
        user.join("sync/api-sync-test")
    );
    assert!(!snapshot.exists());
    assert!(deployer.sync_user_data()?);
    assert!(
        fs::read_to_string(snapshot)?
            .lines()
            .any(|line| line.contains("local"))
    );
    Ok(())
}

#[test]
fn typed_customizations_are_visible_after_deployment() -> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    fs::create_dir(&shared)?;
    fs::create_dir(&user)?;
    fs::write(shared.join("frontend.yaml"), DEFAULT_CONFIG)?;
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(user.to_str().unwrap())?;
    let mut deployer = Deployer::new(traits)?;
    assert!(deployer.deploy_config_file("frontend.yaml", "config_version")?);
    {
        let mut settings = deployer.user_settings("frontend", "test")?;
        assert!(!settings.is_modified()?);
        assert_eq!(settings.map_keys("fixture/nested")?, ["alpha", "beta"]);
        assert!(settings.map_keys("fixture/missing")?.is_empty());
        assert_eq!(settings.boolean("fixture/missing")?, None);
        assert_eq!(settings.integer("fixture/text")?, None);
        assert_eq!(settings.double("fixture/text")?, None);
        assert!(matches!(
            settings.set_boolean("bad\0key", true),
            Err(Error::CStringNul(_))
        ));
        assert!(matches!(
            settings.set_integer("bad\0key", 1),
            Err(Error::CStringNul(_))
        ));
        assert!(matches!(
            settings.set_double("bad\0key", 0.5),
            Err(Error::CStringNul(_))
        ));
        assert!(!settings.is_modified()?);
        settings.set_boolean("fixture/enabled", false)?;
        assert!(settings.is_modified()?);
        settings.set_integer("fixture/number", -7)?;
        settings.set_double("fixture/ratio", 0.25)?;
        assert_eq!(settings.boolean("fixture/enabled")?, Some(true));
        settings.save()?;
        assert!(!settings.is_modified()?);
        assert_eq!(settings.integer("fixture/number")?, Some(-42));
        assert_eq!(settings.double("fixture/ratio")?, Some(0.625));
    }
    assert!(deployer.deploy_config_file("frontend.yaml", "config_version")?);
    let settings = deployer.user_settings("frontend", "test")?;
    assert!(!settings.is_modified()?);
    assert_eq!(settings.boolean("fixture/enabled")?, Some(false));
    assert_eq!(settings.integer("fixture/number")?, Some(-7));
    assert_eq!(settings.double("fixture/ratio")?, Some(0.25));
    Ok(())
}

#[test]
fn customization_keys_and_removal_preserve_inherited_values()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    fs::create_dir(&shared)?;
    fs::create_dir(&user)?;
    fs::write(
        shared.join("frontend.yaml"),
        "config_version: '1.0'\nstyle:\n  font_point: 12\n  layout: vertical\n",
    )?;
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(user.to_str().unwrap())?;
    let mut deployer = Deployer::new(traits)?;
    assert!(deployer.deploy_config_file("frontend.yaml", "config_version")?);
    {
        let mut settings = deployer.user_settings("frontend", "test")?;
        assert!(settings.customization_keys()?.is_empty());
        settings.set_string("style/font_point", "20")?;
        settings.set_string("style/layout", "horizontal")?;
        assert!(settings.customization_keys()?.is_empty());
        settings.save()?;
        assert_eq!(
            settings.customization_keys()?,
            ["style/font_point", "style/layout"]
        );
    }
    assert!(deployer.deploy_config_file("frontend.yaml", "config_version")?);
    {
        let mut settings = deployer.user_settings("frontend", "test")?;
        assert_eq!(settings.string("style/font_point")?.as_deref(), Some("20"));
        settings.remove_customization("style/font_point")?;
        assert_eq!(
            settings.customization_keys()?,
            ["style/font_point", "style/layout"]
        );
        settings.save()?;
        assert_eq!(settings.customization_keys()?, ["style/layout"]);
    }
    assert!(deployer.deploy_config_file("frontend.yaml", "config_version")?);
    let settings = deployer.user_settings("frontend", "test")?;
    assert_eq!(settings.string("style/font_point")?.as_deref(), Some("12"));
    assert_eq!(
        settings.string("style/layout")?.as_deref(),
        Some("horizontal")
    );
    Ok(())
}

#[test]
fn engine_reports_its_profile_and_deploys_a_configuration() -> Result<(), Box<dyn std::error::Error>>
{
    let _logs = native_logs::NativeLogCapture::start();
    let (root, mut engine) = deployed_fixture()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    assert_eq!(
        engine.configured_data_dirs(),
        Some((shared.as_path(), user.as_path()))
    );
    let version = engine.version()?.expect("librime version");
    let dirs = engine.data_dirs()?;
    assert_eq!(dirs.shared, shared);
    assert_eq!(dirs.user, user);
    fs::write(
        shared.join("extra.yaml"),
        "config_version: '1.0'\nratio: 0.5\n",
    )?;
    assert!(matches!(
        engine.deploy_config_file("bad\0.yaml", "config_version"),
        Err(Error::CStringNul(_))
    ));
    assert!(engine.deploy_config_file("extra.yaml", "config_version")?);
    assert_eq!(
        engine.open_config("extra")?.unwrap().double("ratio")?,
        Some(0.5)
    );
    drop(engine);
    assert!(!version.is_empty());
    Ok(())
}

#[test]
fn running_runtime_compiles_frontend_only_without_sessions()
-> Result<(), Box<dyn std::error::Error>> {
    let _logs = native_logs::NativeLogCapture::start();
    let root = TempRoot::create()?;
    let shared = root.0.join("shared");
    let user = root.0.join("user");
    fs::create_dir(&shared)?;
    fs::create_dir(&user)?;
    fs::write(shared.join("default.yaml"), DEFAULT_CONFIG)?;
    fs::write(shared.join("frontend_test.schema.yaml"), SCHEMA)?;
    fs::write(shared.join("frontend_test.dict.yaml"), DICTIONARY)?;
    fs::write(
        shared.join("extra.yaml"),
        "config_version: '1.0'\nfixture: true\n",
    )?;
    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared.to_str().unwrap())?
        .set_user_data_dir(user.to_str().unwrap())?
        .set_prebuilt_data_dir(shared.join("custom-prebuilt").to_str().unwrap())?
        .set_staging_dir(user.join("custom-staging").to_str().unwrap())?;
    let mut runtime = rime_api::EngineRuntime::prepare(traits, false)?;
    let dirs = runtime.data_dirs()?;
    assert_eq!(dirs.prebuilt, shared.join("custom-prebuilt"));
    assert_eq!(dirs.staging, user.join("custom-staging"));
    assert_eq!(
        runtime.configured_data_dirs(),
        Some((shared.as_path(), user.as_path()))
    );
    assert!(matches!(
        runtime.deploy_config_file("extra.yaml", "config_version"),
        Err(Error::EngineNotRunning)
    ));
    runtime.start();
    runtime.maintenance_and_wait(false)?;
    let session = runtime.runtime_ref()?.create_session_id()?;
    assert!(matches!(
        runtime.deploy_config_file("extra.yaml", "config_version"),
        Err(Error::ActiveSessions)
    ));
    runtime.runtime_ref()?.destroy_session(session)?;
    assert!(matches!(
        runtime.deploy_config_file("extra\0.yaml", "config_version"),
        Err(Error::CStringNul(_))
    ));
    assert!(runtime.deploy_config_file("extra.yaml", "config_version")?);
    assert!(user.join("custom-staging/extra.yaml").is_file());
    let config = runtime.runtime_ref()?.open_config("extra")?.unwrap();
    assert_eq!(config.boolean("fixture")?, Some(true));
    Ok(())
}
