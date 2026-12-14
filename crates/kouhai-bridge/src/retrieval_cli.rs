//! Local JSON CLI. No implicit target, report file, source echo, or log of query text.
use kouhai_bridge::{retrieval::*, Error, Result};
use serde_json::json;
use std::{collections::BTreeMap, ffi::OsString, path::Path};
pub const HELP:&str="History Retrieval (read-only, offline, untrusted evidence)\n  kouhai-bridge memory search TEXT --target ABSOLUTE_PATH [--mode terms|phrase] [--limit 10] [--offset 0] [--conversation ID] [--role ROLE] [--author NAME] [--from UNIX_SECONDS] [--until UNIX_SECONDS] [--format json]\n  kouhai-bridge memory get --id CANONICAL_ID --target ABSOLUTE_PATH\n  kouhai-bridge memory conversation --id CONVERSATION_ID --target ABSOLUTE_PATH [--limit 100] [--offset 0]\n  kouhai-bridge memory context --id CANONICAL_ID --target ABSOLUTE_PATH [--ancestors 3] [--descendants 2] [--max-depth 16] [--max-nodes 32] [--batch ID] [--branch SOURCE_NODE_KEY]\n  kouhai-bridge memory evidence --query TEXT --target ABSOLUTE_PATH [--terms LITERAL] [--mode terms|phrase] [--intent origin|current|general|unknown] [--limit 40] [--max-spans 6] [--max-messages 64] [--max-characters 120000] [--max-candidates 40] [--per-conversation 3] [--policy default|c2|r1|r1-f1] [--trace|--confirmation-trace]\n  kouhai-bridge memory reconstruct --id CANONICAL_ID --target ABSOLUTE_PATH [--ancestors 6] [--descendants 12] [--batch ID]\n  kouhai-bridge memory rank --query TEXT --target ABSOLUTE_PATH [--explain] (same query and evidence options)\nDefault evidence profile: r1-f1 (selection v2, confirmation v2; ranking v1). Historical relations never grant runtime authority. Trace flags emit body-free diagnostics.\nAll C2 commands also accept --max-depth 16 --max-nodes 32 --format json. Characters are not model tokens.\nJSON only. Bounds: search/conversation 1..100; context ancestors/descendants 0..100, depth 1..64, nodes 1..201.\nTime range: inclusive from, exclusive until; missing timestamps excluded when bounded.\nDefault literal whitespace-separated terms ANDed; --mode phrase preserves the entire literal including spaces. Case sensitive; trigram terms <3 Unicode scalars cannot match.\nWAL/recovery state is refused before SQLite open. Exit 2 invalid input; 3 storage/integrity; 4 missing record; 5 recovery/WAL; 6 busy.\n";
fn json_output(v: &impl serde::Serialize) -> Result<String> {
    serde_json::to_string_pretty(v)
        .map(|s| s + "\n")
        .map_err(|_| Error("serialization_failed"))
}
pub fn exit_code(e: &Error) -> i32 {
    if e.0 == "store_busy" {
        6
    } else if e.0.contains("recovery") || e.0.contains("wal") {
        5
    } else if e.0.ends_with("not_found") {
        4
    } else if e.0.starts_with("invalid_")
        || e.0.contains("argument")
        || matches!(
            e.0,
            "empty_query" | "query_term_limit" | "core_absolute_target_required"
        )
    {
        2
    } else {
        3
    }
}
pub fn run(args: &[OsString]) -> Result<String> {
    #[cfg(unix)]
    if args.first().is_some_and(|a| a == "smoke") {
        return crate::smoke_cli::run(args);
    }
    if args.first().is_some_and(|a| a == "compile-context") {
        return crate::compiler_cli::run(args);
    }
    if args
        .first()
        .is_some_and(|a| a == "evidence" || a == "reconstruct" || a == "rank")
    {
        return crate::evidence_cli::run(args);
    }
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok(format!("{HELP}\nC3: kouhai-bridge memory compile-context --query TEXT --target ABSOLUTE_PATH --model-profile test-8k|test-32k|test-128k [--terms LITERAL] [--mode phrase|terms] [--intent origin|current|general|unknown] [--dry-run] [--show-sources] [--explain] [--mock] [--reserved-output 1024] [--minimum-output 256] [--from UNIX_SECONDS --until UNIX_SECONDS] [--profile-json PATH instead of --model-profile]\nC3 accepts r1-f1 only; body-free JSON; offline synthetic token profiles only; no external API calls.\n"));
    }
    let strings = args
        .iter()
        .map(|a| a.to_str().ok_or(Error("invalid_utf8")))
        .collect::<Result<Vec<_>>>()?;
    let cmd = *strings.first().ok_or(Error("invalid_arguments"))?;
    let allowed: &[&str] = match cmd {
        "search" => &[
            "--target",
            "--limit",
            "--offset",
            "--conversation",
            "--mode",
            "--role",
            "--author",
            "--from",
            "--until",
            "--format",
        ],
        "get" => &["--target", "--id", "--format"],
        "conversation" => &["--target", "--id", "--limit", "--offset", "--format"],
        "context" => &[
            "--target",
            "--id",
            "--ancestors",
            "--descendants",
            "--max-depth",
            "--max-nodes",
            "--batch",
            "--branch",
            "--format",
        ],
        _ => return Err(Error("invalid_arguments")),
    };
    let query = if cmd == "search" {
        Some(*strings.get(1).ok_or(Error("missing_argument"))?)
    } else {
        None
    };
    let mut flags = BTreeMap::new();
    let mut i = if query.is_some() { 2 } else { 1 };
    while i < strings.len() {
        let key = strings[i];
        if !allowed.contains(&key) {
            return Err(Error("invalid_argument"));
        }
        let value = *strings.get(i + 1).ok_or(Error("missing_argument"))?;
        if flags.insert(key, value).is_some() {
            return Err(Error("duplicate_argument"));
        }
        i += 2;
    }
    if flags.get("--format").is_some_and(|s| *s != "json") {
        return Err(Error("invalid_format"));
    }
    let required = |flag| {
        flags
            .get(flag)
            .copied()
            .ok_or(Error("explicit_argument_required"))
    };
    let number = |flag, default: u32| -> Result<u32> {
        flags
            .get(flag)
            .map(|s| s.parse().map_err(|_| Error("invalid_number")))
            .unwrap_or(Ok(default))
    };
    let reader = HistoryReader::open(Path::new(required("--target")?))?;
    let value = match cmd {
        "search" => {
            let mut q = RetrievalQuery::new(query.unwrap());
            q.mode = match flags.get("--mode").copied().unwrap_or("terms") {
                "terms" => QueryMode::LiteralTerms,
                "phrase" => QueryMode::LiteralPhrase,
                _ => return Err(Error("invalid_query_mode")),
            };
            q.limit = number("--limit", 10)?;
            q.offset = number("--offset", 0)?;
            q.filter.conversation_id = flags.get("--conversation").map(|s| s.to_string());
            q.filter.role = flags.get("--role").map(|s| s.to_string());
            q.filter.author = flags.get("--author").map(|s| s.to_string());
            q.filter.from = flags
                .get("--from")
                .map(|s| s.parse().map_err(|_| Error("invalid_time_range")))
                .transpose()?;
            q.filter.until = flags
                .get("--until")
                .map(|s| s.parse().map_err(|_| Error("invalid_time_range")))
                .transpose()?;
            return json_output(&reader.search(q)?);
        }
        "get" => {
            json!({"schema_version":FORMAT,"snapshot_digest":reader.snapshot_digest(),"result_count":1,"message":reader.get_message(required("--id")?)?.ok_or(Error("message_not_found"))?,"diagnostics":[]})
        }
        "conversation" => {
            let id = required("--id")?;
            let conversation = reader
                .get_conversation(id)?
                .ok_or(Error("conversation_not_found"))?;
            let limit = number("--limit", 100)?;
            let offset = number("--offset", 0)?;
            let messages = reader.list_conversation_messages(id, limit, offset)?;
            let more = !reader
                .list_conversation_messages(
                    id,
                    1,
                    offset
                        .checked_add(limit)
                        .ok_or(Error("invalid_pagination"))?,
                )?
                .is_empty();
            json!({"schema_version":FORMAT,"snapshot_digest":reader.snapshot_digest(),"result_count":messages.len(),"conversation":conversation,"messages":messages,"pagination":{"limit":limit,"offset":offset,"has_more":more,"next_offset":if more{Some(offset+limit)}else{None}},"diagnostics":[]})
        }
        "context" => {
            let o = ContextOptions {
                ancestors: number("--ancestors", 3)? as usize,
                descendants: number("--descendants", 2)? as usize,
                max_depth: number("--max-depth", 16)? as usize,
                max_nodes: number("--max-nodes", 32)? as usize,
                batch_id: flags.get("--batch").map(|s| s.to_string()),
                branch: flags.get("--branch").map(|s| s.to_string()),
            };
            return json_output(&reader.expand_context(required("--id")?, o)?);
        }
        _ => unreachable!(),
    };
    json_output(&value)
}
