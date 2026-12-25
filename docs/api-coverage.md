# librime API coverage

This crate calls **102 of 125 non-deprecated native functions (81.6%)** in
librime `1.19.0-xbuild.2`. Of the 23 unused functions, [three overlap](#intentional-overlap)
with existing Rust APIs and [one is a native stub](#native-stub).

| Native table | Used | Unused | Coverage |
| --- | ---: | ---: | ---: |
| [RimeApi](https://github.com/kaitoulapin/librime/blob/1.19.0-xbuild.2/src/rime_api.h) | 74 / 93 | 19 | 79.6% |
| [RimeLeversApi](https://github.com/kaitoulapin/librime/blob/1.19.0-xbuild.2/src/rime_levers_api.h) | 28 / 32 | 4 | 87.5% |

**Used** includes calls made internally and by `Drop`. A single Rust method
can use several native functions. For example, `Session::candidates` opens,
advances and releases a native iterator. [Counting rules](#counting-rules)
explain the scope.

## Find a Rust API

| Area | Used | Where to start |
| --- | ---: | --- |
| Engine and maintenance | 8 / 8 | [Engine, EngineRuntime](../src/engine.rs) |
| Deployment and sync | 6 / 6 | [Deployer](../src/deployer.rs) |
| Sessions, input and snapshots | 27 / 29 | [Session](../src/session.rs), [RuntimeRef](../src/runtime.rs), [Context and Status](../src/snapshot.rs) |
| Candidates | 8 / 13 | [Range reads and highlighting](../src/candidates.rs), [selection and paging](../src/session.rs) |
| Configuration | 16 / 26 | [Config](../src/config.rs) |
| Modules, paths and logging | 9 / 11 | [DataDirectories](../src/directories.rs), [Traits](../src/engine.rs), [Deployer](../src/deployer.rs) |
| Customization | 11 / 12 | [UserSettings](../src/settings.rs) |
| Scheme switcher | 10 / 13 | [SwitcherDetails and SchemaSource](../src/settings.rs) |
| User dictionaries | 7 / 7 | [Enumeration](../src/levers.rs), [backup and transfer](../src/deployer.rs) |

<details>
<summary>Core API · 74 functions used</summary>

| Native functions | Rust entry point or internal use |
| --- | --- |
| `setup`, `initialize`, `finalize` | `Engine::new`, `EngineRuntime::prepare`, `start`, `stop` and automatic teardown |
| `set_notification_handler` | The runtime queues events for `take_notifications` and `take_detailed_notifications`. |
| `start_maintenance`, `join_maintenance_thread` | `EngineRuntime::maintenance_and_wait` |
| `is_maintenance_mode` | `RuntimeRef::find_session` checks before retiring an expired ID. |
| `get_version` | `Engine::version` |
| `deployer_initialize`, `prebuild`, `deploy` | `Deployer::new`, `prebuild_all_schemas`, `deploy_workspace` |
| `deploy_schema`, `deploy_config_file`, `sync_user_data` | Same names on `Deployer`. `Engine` and `EngineRuntime` also expose `deploy_config_file`. |
| `create_session`, `find_session`, `destroy_session` | `Engine::create_session`, `Session::is_valid`, `close` and automatic cleanup |
| `cleanup_stale_sessions` | `RuntimeRef::cleanup_stale_sessions` |
| `process_key`, `simulate_key_sequence`, `commit_composition`, `clear_composition` | Same names on `Session` |
| `get_commit`, `free_commit`, `get_context`, `free_context`, `get_status`, `free_status` | `Session::take_commit`, `context` and `status` return snapshots that free themselves. |
| `set_option`, `get_option`, `set_property`, `get_property` | `Session::set_option`, `option`, `set_property`, `property` |
| `get_schema_list`, `free_schema_list` | `Engine::schemas` |
| `get_current_schema`, `select_schema` | `Session::current_schema_id`, `select_schema` and `RuntimeRef::current_schema_id`, `select_schema_cstr` |
| `get_input`, `get_caret_pos`, `set_input`, `set_caret_pos` | `Session::input_state`, `set_input`, `set_caret_byte_offset` |
| `get_state_label` | `Session::state_label` and optional notification labels require scalar entries in the switch's `states` list. [Native lookup](https://github.com/kaitoulapin/librime/blob/1.19.0-xbuild.2/src/rime/switches.cc#L159-L160) can dereference null for other entries. |
| `candidate_list_from_index`, `candidate_list_next`, `candidate_list_end` | `Session::candidates` |
| `highlight_candidate` | `Session::highlight_candidate` checks that the full-list index exists before moving. |
| `select_candidate`, `select_candidate_on_current_page`, `highlight_candidate_on_current_page` | Same names on `Session` |
| `change_page` | `Session::move_highlight_by_page` |
| `schema_open`, `config_open`, `config_close` | `Engine::open_schema`, `open_config` and automatic cleanup of `Config` |
| `user_config_open` | `Engine::open_user_config` and `RuntimeRef::open_user_config` read user files such as `installation.yaml`. |
| `config_get_bool`, `config_get_int`, `config_get_double`, `config_get_cstring` | `boolean`, `integer`, `double`, `string` on `Config` and `UserSettings` |
| `config_get_string` | `Config::string_into` |
| `config_begin_map`, `config_begin_list`, `config_next`, `config_end` | `Config::map_entries`, `list_entries`, `is_map`, `is_list` |
| `config_list_size` | `Config::list_size` distinguishes empty lists from missing paths. |
| `config_init`, `config_load_string` | `UserSettings::customization_keys` parses the persisted patch internally. |
| `find_module` | Module validation and internal levers lookup |
| `run_task` | `Deployer::update_installation` runs the installation update only. |
| `get_shared_data_dir_s`, `get_user_data_dir_s`, `get_prebuilt_data_dir_s`, `get_staging_dir_s` | `data_dirs` on `Engine`, `EngineRuntime` and `Deployer` includes native defaults. |
| `get_sync_dir_s`, `get_user_id` | `Deployer::sync_dir` and `user_id` report the sync root and installation ID after installation update or workspace deployment. |
| `get_user_data_sync_dir` | `Deployer::user_sync_directory` and dictionary backup require a successful installation update or workspace deployment on the current deployer. |

</details>

<details>
<summary>Levers API · 28 functions used</summary>

| Native functions | Rust entry point or internal use |
| --- | --- |
| `custom_settings_init`, `load_settings`, `custom_settings_destroy` | `Deployer::user_settings` and automatic cleanup |
| `settings_get_config` | `UserSettings` reads the deployed configuration. |
| `customize_bool`, `customize_int`, `customize_double`, `customize_string` | `UserSettings::set_boolean`, `set_integer`, `set_double`, `set_string` |
| `customize_item` | `UserSettings::remove_customization` passes a null item to remove a patch key. Writing arbitrary trees is unsupported. |
| `settings_is_modified`, `save_settings` | `UserSettings::is_modified`, `save` |
| `switcher_settings_init`, `get_available_schema_list`, `get_selected_schema_list`, `schema_list_destroy` | `Deployer::switcher_schemas` and `switcher_details` |
| `get_schema_author`, `get_schema_description`, `get_hotkeys` | `Deployer::switcher_details` |
| `get_schema_version`, `get_schema_file_path` | `Deployer::schema_sources` copies source versions and file paths. |
| `select_schemas` | `Deployer::save_switcher_schemas` |
| `user_dict_iterator_init`, `next_user_dict`, `user_dict_iterator_destroy` | `Engine::user_dictionaries` and `Deployer::user_dictionaries` |
| `backup_user_dict`, `restore_user_dict` | `Deployer::backup_user_dictionary`, `restore_user_dictionary` |
| `export_user_dict`, `import_user_dict` | `Deployer::export_user_dictionary`, `import_user_dictionary` |

</details>

## Remaining gaps

These 19 native functions have no direct wrapper. The list describes current
limitations without committing to a release plan.

| Area | Native functions | What callers can do today |
| --- | --- | --- |
| Mutable configuration | `config_set_bool`, `config_set_int`, `config_set_double`, `config_set_string` | Stage scalar patches through `UserSettings`. Open `Config` handles are read-only. |
| Configuration trees | `config_get_item`, `config_set_item`, `config_clear`, `config_create_list`, `config_create_map` | Traverse lists and maps by path. |
| Configuration signatures | `config_update_signature` | Save customizations through levers. |
| Sessions | `cleanup_all_sessions` | Close individual sessions or stop an owned runtime. |
| State labels | `get_state_label_abbreviated` | Use `Session::state_label` for full labels. The [native abbreviation lookup](https://github.com/kaitoulapin/librime/blob/1.19.0-xbuild.2/src/rime/switches.cc#L149-L157) dereferences a potentially null value for a non-scalar abbreviation. |
| Candidate actions | `delete_candidate`, `delete_candidate_on_current_page` | Highlight or select by page or full-list index. Deletion is unavailable. |
| Candidate preview | `get_candidate_preview`, `free_candidate_preview` | `Context::commit_preview` provides the composition's commit text. A highlighted candidate has a separate preview API. |
| Modules and logs | `register_module`, `set_log_handler` | Select installed modules and configure logging through `Traits`. |
| First run | `is_first_run` | Settings loading checks for a missing customization file separately from load errors. |

## Intentional overlap

These three functions stay outside the used count. Calling them separately
would duplicate data or work already available through the safe API.

| Native function | Existing route |
| --- | --- |
| `candidate_list_begin` | [librime starts at index zero](https://github.com/kaitoulapin/librime/blob/1.19.0-xbuild.2/src/rime_api_impl.h#L395-L398). Use `session.candidates(0, limit)`. |
| `get_schema_id` | The available scheme list already supplies the ID. [The wrapper copies it](../src/settings.rs) into `Schema::id`. |
| `get_schema_name` | The same list supplies `Schema::name`. The enabled list contains IDs only. |

## Native stub

The pinned [switcher implementation](https://github.com/kaitoulapin/librime/blob/1.19.0-xbuild.2/src/rime/lever/switcher_settings.cc#L47-L50)
always returns false from `set_hotkeys`. It remains in the denominator because
the header declares it and does not mark it deprecated.

## Counting rules

1. Count each function pointer in the two linked tables once. Exclude the
   legacy standalone API and the eight deprecated slots below.
2. Count a function as used when production Rust code calls it, including
   calls through macros, stored function pointers and cleanup guards. Tests,
   availability checks and ABI offsets alone do not count.
3. When changing the SDK or wrappers, check the tables against [src](../src),
   update the affected rows, then reconcile the totals. The two expanded
   tables and the three unused categories should list every eligible slot once.

Excluded slots are the five old directory getters (`get_shared_data_dir`,
`get_user_data_dir`, `get_prebuilt_data_dir`, `get_staging_dir`, `get_sync_dir`)
and the three legacy serialization functions (`commit_proto`, `context_proto`,
`status_proto`).
