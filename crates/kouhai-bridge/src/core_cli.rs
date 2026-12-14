//! Explicit-target Core operations. Default import and initialization are read-only.
use kouhai_bridge::{core_import, core_storage, Error, Result};
use serde::Serialize;
use std::{collections::BTreeMap, ffi::OsString, path::Path};
pub const HELP:&str="Memory Core (offline; no implicit target)\n  kouhai-bridge core init --target ABSOLUTE_PATH [--dry-run | --commit]\n  kouhai-bridge core verify --target ABSOLUTE_PATH\n  kouhai-bridge core import --source VERIFIED_ARCHIVE --target ABSOLUTE_PATH [--dry-run | --commit] [--report NEW_PRIVATE_FILE]\n  kouhai-bridge core backup --target ABSOLUTE_PATH --output NEW_BACKUP_PATH\n  kouhai-bridge core backup-verify --backup BACKUP_PATH\n  kouhai-bridge core restore --backup BACKUP_PATH --target NEW_ABSOLUTE_PATH\n  kouhai-bridge core recover --target ABSOLUTE_PATH\n  kouhai-bridge core rebuild-index --target ABSOLUTE_PATH --commit\n  kouhai-bridge core default-path\n\nInitialization/import default to dry run. Commit requires explicit target and --commit.\nEvidence is not semantic memory or consent. No network asset recovery or LLM calls.\nAll results are JSON without message bodies. --report uses a new file in a private directory.\nExit: 0 success/no-op; 2 arguments; 3 validation/runtime rejection; 4 identity conflict; 5 recovery required; 6 store busy.\n";
fn output<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string_pretty(v)
        .map(|s| s + "\n")
        .map_err(|_| Error("serialization_failed"))
}
pub fn exit_code(e: &Error) -> i32 {
    if e.0 == "conflicting_execution_modes" {
        2
    } else if e.0.contains("conflict") {
        4
    } else if e.0.contains("recovery") || e.0.contains("pending") {
        5
    } else if e.0 == "store_busy" {
        6
    } else if e.0.contains("argument") || e.0.contains("required") {
        2
    } else {
        3
    }
}
pub fn run(args: &[OsString]) -> Result<String> {
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok(HELP.into());
    }
    if args.len() == 1 && args[0] == "default-path" {
        let home = std::env::var_os("HOME").ok_or(Error("user_data_directory_unavailable"))?;
        let path = Path::new(&home).join("Library/Application Support/KOUHAI");
        return output(
            &serde_json::json!({"suggested_target":path,"writes_performed":false,"explicit_target_required":true}),
        );
    }
    let cmd = args
        .first()
        .and_then(|x| x.to_str())
        .ok_or(Error("invalid_arguments_use_help"))?;
    let allowed: &[&str] = match cmd {
        "init" => &["--target", "--dry-run", "--commit", "--report"],
        "import" => &["--source", "--target", "--dry-run", "--commit", "--report"],
        "verify" | "recover" => &["--target", "--report"],
        "backup" => &["--target", "--output", "--report"],
        "backup-verify" => &["--backup", "--report"],
        "restore" => &["--backup", "--target", "--report"],
        "rebuild-index" => &["--target", "--commit", "--report"],
        _ => return Err(Error("invalid_arguments_use_help")),
    };
    let mut flags = BTreeMap::new();
    let mut i = 1;
    while i < args.len() {
        let key = args[i]
            .to_str()
            .ok_or(Error("invalid_arguments_use_help"))?;
        if !allowed.contains(&key) {
            return Err(Error("invalid_arguments_use_help"));
        }
        let val = if key == "--commit" || key == "--dry-run" {
            OsString::new()
        } else {
            i += 1;
            args.get(i)
                .cloned()
                .ok_or(Error("missing_argument_value"))?
        };
        if flags.insert(key, val).is_some() {
            return Err(Error("duplicate_argument"));
        }
        i += 1;
    }
    if flags.contains_key("--dry-run") && flags.contains_key("--commit") {
        return Err(Error("conflicting_execution_modes"));
    }
    let required = |flag| -> Result<&Path> {
        flags
            .get(flag)
            .map(Path::new)
            .ok_or(Error("explicit_argument_required"))
    };
    let commit = flags.contains_key("--commit");
    let result = match cmd {
        "init" => output(&core_storage::init(required("--target")?, commit)?)?,
        "verify" => output(&core_import::verify(required("--target")?)?)?,
        "import" => output(&core_import::import(
            required("--source")?,
            required("--target")?,
            commit,
        )?)?,
        "backup" => output(&core_storage::backup(
            required("--target")?,
            required("--output")?,
        )?)?,
        "backup-verify" => output(&core_storage::verify_backup(required("--backup")?)?)?,
        "restore" => output(&core_storage::restore(
            required("--backup")?,
            required("--target")?,
        )?)?,
        "recover" => {
            let target = required("--target")?;
            if target.exists() {
                output(&core_import::recover(target)?)?
            } else {
                output(&core_storage::recover_bootstrap(target)?)?
            }
        }
        "rebuild-index" => {
            if !commit {
                return Err(Error("explicit_commit_required"));
            }
            output(&core_import::rebuild_index(required("--target")?)?)?
        }
        _ => return Err(Error("invalid_arguments_use_help")),
    };
    if let Some(path) = flags.get("--report") {
        core_storage::write_report(Path::new(path), result.as_bytes())?;
    }
    Ok(result)
}
