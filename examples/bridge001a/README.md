# BRIDGE-001-A synthetic fixtures

所有输入均为本次手工构造的虚构材料，**不是 ChatGPT 官方真实导出样本**。没有私人历史、附件文件或访问凭据。`fixture://`、路径穿越字符串和工具命令仅用于验证不可信资料保持惰性；不要访问/执行它们。

[manifest.json](manifest.json) 列出完整输入、SHA-256、对应 expected 或固定错误码。每个 canonical expected 内含原始输入全文、精确 byte ranges 与问题码，适合人工审阅和契约比较；不得以同样方式把真实资料提交进仓库。

| 输入 | 意图 |
| --- | --- |
| [ordinary.json](inputs/ordinary.json) | 普通多轮、无消息结构根、CJK/Unicode/emoji/组合字符/代码/CRLF |
| [branches.json](inputs/branches.json) | 编辑问题分支与重新生成回答分支；保留非当前分支 |
| [missing-unknown.json](inputs/missing-unknown.json) | 缺失/null/空值、未知角色/时间/内容、node ID 不匹配、惰性授权文本 |
| [tools.json](inputs/tools.json) | system/developer/assistant/tool、工具名称、recipient 和未解释 metadata |
| [multimodal.json](inputs/multimodal.json) | image/audio/video/file 引用、未知 part、缺失附件、危险路径、JSON Pointer 转义、大数 |
| [broken-graph.json](inputs/broken-graph.json) | 环、悬空父子、重复 message ID、无效 current_node；不线性化 |
| [batch-b.json](inputs/batch-b.json) | 与 ordinary 共享实体 ID；跨批数组位置/标题/内容变化 |
| [unsupported.json](inputs/unsupported.json) | 未知顶层形状作为 opaque document，整份字节保留 |
| [summary.md](inputs/summary.md) | 合成摘要、CRLF、惰性角色标题；不得改称逐字记录 |
| [malformed.json](inputs/malformed.json) | 截断 JSON，整批拒绝 |
| [duplicate-key.json](inputs/duplicate-key.json) | 嵌套重复 key，整批拒绝 |
| [invalid-utf8.bin](inputs/invalid-utf8.bin) | 非 UTF-8 字节，整批拒绝；调用方仍拥有原 bytes |

正常契约验证：

```sh
cargo test --offline --locked -p kouhai-bridge --test bridge001a
python3 tools/check_canonical_schema.py
```

维护者有意修改 synthetic dialect 后，显式更新并人工审阅 expected（普通测试不会更新）：

```sh
cargo test --offline --locked -p kouhai-bridge --test bridge001a regenerate_synthetic_goldens -- --ignored
```

若输入字节改变，另更新 manifest 的 hash 并审查新 schema/expected 与独立断言。不要单纯重新生成 expected 来掩盖契约错误。详细映射、语义约束、隐私及 B/C 交接在 [设计契约](../../docs/BRIDGE-001-A.md)。
