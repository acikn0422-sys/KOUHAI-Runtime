//! Strict CLI for the canonical import extension. Default mode is read-only.
use kouhai_bridge::{
    archive::canonical_import as store,
    canonical::{Fidelity, Field, Provenance},
    importer::{AdapterOptions, TimestampUnit},
    Error, Result,
};
use std::{collections::BTreeMap, ffi::OsString, io::Write, path::Path};
pub const HELP: &str = "Canonical import (offline; strict by default)\n  kouhai-bridge bridge import --source FILE --namespace ACCOUNT [--target STORE] [--dry-run] [--milliseconds] [--synthetic | --source-type chatgpt-export] [--json] [--report NEW_FILE]\n  Input bounds: --max-source-bytes N (default 16777216; hard 67108864), --max-conversations N (default 512; hard 4096), --max-nodes N (default 4096; hard 65536)\n  Exact empty objects only: --quarantine-empty-entries (retains raw/locator; other errors still reject)\n  kouhai-bridge bridge init --target NEW_PRIVATE_STORE [--isolated-real]\n  kouhai-bridge bridge import --source FILE --namespace ACCOUNT --target STORE --commit --synthetic [--json]\n  kouhai-bridge bridge import --source FILE --namespace ACCOUNT --target ISOLATED_STORE --commit --source-type chatgpt-export --isolated-real [--quarantine-empty-entries] [--json]\n  kouhai-bridge bridge recover --target STORE [--json] [--report NEW_FILE]\n  kouhai-bridge bridge verify --target STORE\n  kouhai-bridge bridge history --target STORE\n\nNo implicit initialization/migration/recovery or production target. Real writes require a new isolated_real Archive and explicit --isolated-real. No Memory Core/FTS/grants projection.\nReport parents must be private (0700), output files create-new (0600).\nExit: 0 success/no-op; 3 validation rejected; 2 runtime/recovery required or invalid arguments.\n";
pub fn run(args: &[OsString]) -> Result<(String, i32)> {
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok((HELP.into(), 0));
    }
    let cmd = args
        .first()
        .and_then(|s| s.to_str())
        .ok_or(Error("invalid_arguments_use_help"))?;
    let mut flags = BTreeMap::new();
    let mut i = 1;
    while i < args.len() {
        let k = args[i]
            .to_str()
            .ok_or(Error("invalid_arguments_use_help"))?;
        let value = if [
            "--source",
            "--namespace",
            "--target",
            "--report",
            "--source-type",
            "--max-source-bytes",
            "--max-conversations",
            "--max-nodes",
        ]
        .contains(&k)
        {
            i += 1;
            args.get(i)
                .cloned()
                .ok_or(Error("missing_argument_value"))?
        } else if [
            "--commit",
            "--dry-run",
            "--synthetic",
            "--milliseconds",
            "--json",
            "--isolated-real",
            "--quarantine-empty-entries",
        ]
        .contains(&k)
        {
            OsString::new()
        } else {
            return Err(Error("invalid_arguments_use_help"));
        };
        if flags.insert(k.to_owned(), value).is_some() {
            return Err(Error("duplicate_argument"));
        }
        i += 1;
    }
    let allowed = match cmd {
        "import" => vec![
            "--source",
            "--namespace",
            "--target",
            "--report",
            "--commit",
            "--dry-run",
            "--synthetic",
            "--milliseconds",
            "--json",
            "--source-type",
            "--max-source-bytes",
            "--max-conversations",
            "--max-nodes",
            "--isolated-real",
            "--quarantine-empty-entries",
        ],
        "recover" => vec!["--target", "--json", "--report"],
        "init" => vec!["--target", "--isolated-real"],
        "verify" | "history" => vec!["--target"],
        _ => return Err(Error("invalid_arguments_use_help")),
    };
    if flags.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(Error("invalid_arguments_use_help"));
    }
    let target = flags.get("--target").map(Path::new);
    let required = || target.ok_or(Error("explicit_target_required"));
    match cmd {
        "init" => {
            let isolated = flags.contains_key("--isolated-real");
            if isolated {
                store::init_isolated(required()?)?;
            } else {
                store::init(required()?)?;
            }
            return Ok((format!("{{\"status\":\"initialized\",\"execution_scope\":\"{}\",\"memory_core_initialized\":false}}\n", if isolated { "isolated_real" } else { "synthetic" }), 0));
        }
        "verify" => {
            store::verify(required()?)?;
            return Ok(("{\"status\":\"verified\"}\n".into(), 0));
        }
        "history" => {
            return Ok((
                serde_json::to_string_pretty(&store::history(required()?)?)
                    .map_err(|_| Error("serialization_failed"))?
                    + "\n",
                0,
            ));
        }
        _ => {}
    }
    let r = if cmd == "recover" {
        store::recover(required()?)
    } else {
        if flags.contains_key("--commit") && flags.contains_key("--dry-run") {
            return Err(Error("conflicting_execution_modes"));
        }
        let commit = flags.contains_key("--commit");
        if commit {
            required()?;
        }
        let source = flags.get("--source").ok_or(Error("source_required"))?;
        let namespace = flags
            .get("--namespace")
            .and_then(|s| s.to_str())
            .ok_or(Error("namespace_required"))?;
        if flags.contains_key("--synthetic") && flags.contains_key("--source-type") {
            return Err(Error("conflicting_source_types"));
        }
        if let Some(kind) = flags.get("--source-type") {
            if kind != "chatgpt-export" {
                return Err(Error("unsupported_source_type"));
            }
        }
        if flags.contains_key("--isolated-real")
            && (!flags.contains_key("--source-type") || flags.contains_key("--synthetic"))
        {
            return Err(Error("explicit_real_source_type_required"));
        }
        let mut config = store::ImportConfig {
            isolated_real: flags.contains_key("--isolated-real"),
            quarantine_empty_entries: flags.contains_key("--quarantine-empty-entries"),
            ..Default::default()
        };
        for (flag, bound) in [
            ("--max-source-bytes", &mut config.limits.max_bytes),
            ("--max-conversations", &mut config.limits.max_conversations),
            ("--max-nodes", &mut config.limits.max_nodes),
        ] {
            if let Some(value) = flags.get(flag) {
                *bound = value
                    .to_str()
                    .and_then(|v| v.parse::<usize>().ok())
                    .ok_or(Error("invalid_import_limits"))?;
            }
        }
        config
            .limits
            .validate()
            .map_err(|_| Error("invalid_import_limits"))?;
        let options = AdapterOptions {
            namespace: namespace.into(),
            batch_label: "import".into(),
            input_path_hint: Field::Missing,
            provenance: if flags.contains_key("--synthetic") {
                Provenance::Synthetic
            } else {
                Provenance::ClaimedOriginalExport
            },
            fidelity: Fidelity::VerbatimRecord,
            time_unit: if flags.contains_key("--milliseconds") {
                TimestampUnit::Milliseconds
            } else {
                TimestampUnit::Seconds
            },
        };
        store::import_with_config(Path::new(source), &options, target, commit, config)
    };
    // A report export error must not hide a successful durable commit.
    let output_failed = if let Some(path) = flags.get("--report") {
        if let Err(e) = store::write_report(Path::new(path), &r) {
            let _ = writeln!(
                std::io::stderr().lock(),
                "{{\"report_output_error\":\"{}\"}}",
                e.0
            );
            true
        } else {
            false
        }
    } else {
        false
    };
    let status = if output_failed {
        2
    } else {
        match r.final_status.as_str() {
            "rejected" => 3,
            "runtime_failed" | "recovery_required" => 2,
            _ => 0,
        }
    };
    let output = if flags.contains_key("--json") {
        serde_json::to_string_pretty(&r).map_err(|_| Error("serialization_failed"))? + "\n"
    } else {
        r.summary()
    };
    Ok((output, status))
}
